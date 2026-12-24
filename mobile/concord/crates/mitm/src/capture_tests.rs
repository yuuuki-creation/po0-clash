use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use concord_common::exchange_query::{ContentKind, ExchangeQuery, StatusClass};
use concord_common::sync::lock;
use http_body_util::{BodyExt, StreamBody};
use serde_json::json;

use concord_config::mitm::MitmDef;

use crate::capture::{Action, AnsweredBy, ExchangeSummary};
use crate::limits::PRESSURE_NO_BODIES;
use crate::script::testkit::{FakeRuntime, sync_program};
use crate::script::{ScriptProgram, ScriptResponse, ScriptResult, ScriptRuntime};
use crate::testing::{
    Client, Handler, Reply, Rig, Service, TEST_APP, TestServer, Wire, decrypting, echo,
    header_value, rig_for, start_server, start_service,
};
use concord_test_support::eventually;

async fn capture(rig: &Rig, section: serde_json::Value) {
    let errors = rig.config(section).await;
    assert!(errors.is_empty(), "{errors:?}");
    rig.mitm.set_capture(true);
}

/// Waits for the handlers to finish what their clients already read.
async fn settled(rig: &Rig, connection: &str, count: usize) -> Vec<ExchangeSummary> {
    for _ in 0..400 {
        let list = rig.mitm.exchanges(connection);
        if list.exchanges.len() == count && list.exchanges.iter().all(|e| !e.pending) {
            return list.exchanges;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "{connection} holds {:?}, want {count} settled exchanges",
        rig.mitm.exchanges(connection).exchanges
    );
}

fn header(list: Option<&crate::script::HeaderList>, name: &str) -> String {
    list.map(|list| header_value(list, name))
        .unwrap_or_default()
}

fn action(kind: &'static str, phase: &str, detail: &str) -> Action {
    Action {
        kind,
        phase: phase.into(),
        detail: detail.into(),
        module: String::new(),
    }
}

async fn tls_rig(handler: Handler, alpn: &[&str]) -> (TestServer, Rig) {
    let server = start_server(true, alpn, handler).await;
    let rig = rig_for(&server, None);
    (server, rig)
}

#[tokio::test]
async fn exchanges_are_filed_under_the_connection_they_went_out_on() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    capture(
        &rig,
        decrypting(json!({
            "url-rewrite": [
                r"^https://example\.test/ad _ reject-img",
                r"^https://example\.test/old/(.*) https://example.test/new/$1",
            ],
            "header-rewrite": [r"http-request ^https://example\.test header-add X-Added yes"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    client.get("/ad").await;
    client.get("/old/x").await;
    let request = client.request("POST", "/echo", &[], "payload");
    client.send(request).await.unwrap();

    assert_eq!(rig.dialer.dialed().len(), 1);
    assert_eq!(
        rig.dialer.marks(),
        vec![Some(concord_common::intercept::ConnMark::Decrypted)]
    );
    let exchanges = settled(&rig, "conn-1", 2).await;
    let rewritten = rig.mitm.exchange(exchanges[0].id).unwrap();
    assert_eq!(
        (
            rewritten.summary.url.as_str(),
            rewritten.original_url.as_str(),
            rewritten.summary.status,
            rewritten.proto.as_str(),
            rewritten.connection.as_str()
        ),
        (
            "https://example.test/new/x",
            "https://example.test/old/x",
            200,
            "HTTP/1.1",
            "conn-1"
        )
    );
    assert_eq!(header(Some(&rewritten.request_header), "x-added"), "yes");
    assert_eq!(
        header(Some(&rewritten.request_header), "host"),
        "example.test"
    );
    assert_eq!(
        header(rewritten.response_header.as_ref(), "x-upstream"),
        "yes"
    );
    assert!(
        rewritten
            .actions
            .contains(&action("url-rewrite", "", "header"))
            && rewritten.actions.contains(&action(
                "header-rewrite",
                "request",
                "header-add X-Added yes"
            )),
        "{:?}",
        rewritten.actions
    );
    let posted = &exchanges[1];
    assert_eq!(
        (
            posted.method.as_str(),
            posted.request_size,
            posted.response_size
        ),
        (
            "POST",
            "payload".len() as i64,
            "example.test|/echo|yes|payload".len() as i64
        )
    );

    let rejected = rig.mitm.exchange(exchanges[0].id - 1).unwrap();
    assert!(
        rejected.connection.starts_with("closed-"),
        "{}",
        rejected.connection
    );
    assert_eq!(rejected.summary.status, 200);
    assert_eq!(
        header(rejected.response_header.as_ref(), "content-type"),
        "image/gif"
    );
    assert!(
        rejected
            .actions
            .contains(&action("url-rewrite", "", "reject-img"))
    );
}

#[tokio::test]
async fn the_capture_across_connections_names_the_app_and_connection_of_each_exchange() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    capture(
        &rig,
        decrypting(json!({
            "url-rewrite": [r"^https://example\.test/ad _ reject-img"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    client.get("/ad").await;
    client.get("/page").await;
    settled(&rig, "conn-1", 1).await;

    let answer = rig.mitm.query(&ExchangeQuery::default());
    let summary = |summary: &ExchangeSummary| {
        (
            summary.path.clone(),
            summary.host.clone(),
            summary.rewritten,
            summary.app.as_ref().map(|app| app.process.clone()),
        )
    };
    let app = Some(TEST_APP.to_string());
    assert_eq!(
        answer.exchanges.iter().map(summary).collect::<Vec<_>>(),
        [
            ("/page".into(), "example.test".into(), false, app.clone()),
            ("/ad".into(), "example.test".into(), true, app),
        ]
    );
    let (page, ad) = (&answer.exchanges[0], &answer.exchanges[1]);
    assert_eq!(page.connection_id, Some(1));
    assert!(
        ad.connection_id.is_some_and(|id| id != 1),
        "the rejected request is listed on a closed connection of its own: {:?}",
        ad.connection_id
    );
    assert_eq!(
        [(page.kind, page.status_class), (ad.kind, ad.status_class)],
        [
            (ContentKind::Other, StatusClass::Success),
            (ContentKind::Image, StatusClass::Success)
        ]
    );
}

#[tokio::test]
async fn a_request_answered_in_place_is_listed_as_a_connection() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let mut runtime = FakeRuntime::default();
    let answer: Arc<dyn ScriptProgram> = sync_program(|_| {
        Ok(ScriptResult {
            response: Some(ScriptResponse {
                status: 203,
                header: Default::default(),
                body: None,
                trailers: None,
            }),
            ..ScriptResult::default()
        })
    });
    let abort: Arc<dyn ScriptProgram> = sync_program(|_| {
        Ok(ScriptResult {
            abort: true,
            ..ScriptResult::default()
        })
    });
    runtime.0.insert("answer".into(), answer);
    runtime.0.insert("abort".into(), abort);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    for name in ["answer", "abort"] {
        std::fs::write(rig.resources().join(format!("{name}.js")), name).unwrap();
    }
    capture(
        &rig,
        decrypting(json!({
            "url-rewrite": [
                r"^https://example\.test/ad _ reject",
                r"^https://example\.test/moved https://example.test:8443/new 302",
            ],
            "map-local": [r#"^https://example\.test/local data-type=text data="{}""#],
            "script": [
                r"answer = type=http-request,pattern=^https://example\.test/answer,script-path=answer.js",
                r"abort = type=http-request,pattern=^https://example\.test/abort,script-path=abort.js",
            ],
        })),
    ).await;
    let want = [
        ("/ad", "REJECT", AnsweredBy::Reject, "url-rewrite"),
        ("/moved", "REDIRECT", AnsweredBy::Redirect, "url-rewrite"),
        ("/local", "MAP-LOCAL", AnsweredBy::MapLocal, "map-local"),
        ("/answer", "SCRIPT", AnsweredBy::Script, "script"),
        ("/abort", "SCRIPT", AnsweredBy::Script, "script"),
    ];
    for (path, ..) in want {
        let mut client = rig.client().await;
        let request = client.request("POST", path, &[], "");
        let _ = client.send(request).await;
    }

    let closed = lock(&rig.dialer.closed).clone();
    let ids = lock(&rig.dialer.closed_ids).clone();
    assert_eq!(closed.len(), want.len(), "{closed:?}");
    for ((host, chain), id) in closed.iter().zip(&ids) {
        let list = rig.mitm.exchanges(id).exchanges;
        assert_eq!(list.len(), 1, "{id} holds {list:?}");
        let path = list[0].url.trim_start_matches("https://example.test");
        let (_, expected, answer, kind) = want.iter().find(|(p, ..)| *p == path).unwrap();
        assert_eq!(
            (host.as_str(), chain.as_slice()),
            ("example.test", &[expected.to_string()][..]),
            "{path}"
        );
        assert_eq!(
            (list[0].answer, list[0].action_kinds.as_slice()),
            (Some(*answer), &[*kind][..]),
            "{path}"
        );
    }

    rig.mitm.set_capture(false);
    let mut client = rig.client().await;
    client.get("/ad").await;
    assert_eq!(
        lock(&rig.dialer.closed).len(),
        want.len(),
        "a request answered while capture was off joined the connections"
    );
}

#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = "a loopback server that closes every connection"
)]
async fn a_request_whose_server_was_not_reached_is_listed_with_its_error() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    let broken = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let broken_addr = broken.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = broken.accept().await {
            drop(stream);
        }
    });
    rig.dialer.reject("blocked.test");
    rig.dialer.route("broken.test", broken_addr);
    capture(
        &rig,
        decrypting(json!({
            "url-rewrite": [
                r"^https://example\.test/blocked https://blocked.test/",
                r"^https://example\.test/broken https://broken.test/",
            ],
        })),
    )
    .await;
    let mut client = rig.client().await;
    for path in ["/blocked", "/broken"] {
        assert_eq!(client.get(path).await.status.as_u16(), 502, "{path}");
    }

    let closed = lock(&rig.dialer.closed).clone();
    assert_eq!(
        closed,
        vec![("blocked.test".to_string(), vec!["REJECT".to_string()])]
    );
    let blocked_id = lock(&rig.dialer.closed_ids)[0].clone();
    let broken_id = format!(
        "conn-{}",
        blocked_id
            .trim_start_matches("closed-")
            .parse::<u32>()
            .unwrap()
            + 1
    );
    assert_eq!(
        rig.dialer.dialed()[2],
        ("broken.test".to_string(), 443),
        "{broken_id} is the dial to the broken server"
    );
    for (connection, url) in [
        (blocked_id.as_str(), "https://blocked.test/"),
        (broken_id.as_str(), "https://broken.test/"),
    ] {
        let exchanges = settled(&rig, connection, 1).await;
        assert_eq!(exchanges[0].url, url);
        assert!(!exchanges[0].error.is_empty(), "{connection}: no error");
    }
}

#[tokio::test]
async fn http2_streams_are_kept_on_their_connection() {
    let handler: Handler =
        Arc::new(|seen| Reply::ok(seen.path.split("n=").nth(1).unwrap_or_default()));
    let (_server, rig) = tls_rig(handler, &["h2"]).await;
    capture(&rig, decrypting(json!({"h2": true}))).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    client.get("/?n=warm").await;
    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let streams = (0..10).map(|n| {
        let mut sender = sender.clone();
        let request = client.request("GET", &format!("/?n={n}"), &[], "");
        async move {
            let response = sender.send_request(request).await.unwrap();
            response.into_body().collect().await.unwrap();
        }
    });
    futures_util::future::join_all(streams).await;

    assert_eq!(rig.dialer.dialed().len(), 1);
    for summary in settled(&rig, "conn-1", 11).await {
        let exchange = rig.mitm.exchange(summary.id).unwrap();
        assert_eq!(
            (exchange.proto.as_str(), exchange.summary.status),
            ("HTTP/2.0", 200)
        );
    }
}

#[tokio::test]
async fn the_handshake_of_a_websocket_is_recorded() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    capture(&rig, decrypting(json!({}))).await;
    let (_tls, _offer) = rig.websocket().await;

    let exchanges = settled(&rig, "conn-1", 1).await;
    let handshake = rig.mitm.exchange(exchanges[0].id).unwrap();
    assert_eq!(handshake.summary.status, 101);
    assert_eq!(
        header(handshake.response_header.as_ref(), "upgrade"),
        "websocket"
    );
    assert_eq!(
        header(Some(&handshake.request_header), "upgrade"),
        "websocket"
    );
}

const BODY_TEXT: &str = "the body of a test of a test of a test of a test of a test of a test of a test of a test of a test of a test of a test";

fn brotli_body() -> Vec<u8> {
    let mut brotli = vec![0xa0, 0x00, 0x10];
    brotli.extend_from_slice(b"brotli body");
    brotli.push(0x03);
    brotli
}

fn zstd_body() -> Vec<u8> {
    let mut zstd = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x09, 0x49, 0x00, 0x00];
    zstd.extend_from_slice(b"zstd body");
    zstd
}

fn encoding_handler() -> Handler {
    Arc::new(|seen| {
        let coding = seen.path.trim_start_matches('/');
        let body = match coding {
            "gzip" => {
                let mut w =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                w.write_all(BODY_TEXT.as_bytes()).unwrap();
                w.finish().unwrap()
            }
            "deflate" => {
                let mut w =
                    flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                w.write_all(BODY_TEXT.as_bytes()).unwrap();
                w.finish().unwrap()
            }
            "br" => brotli_body(),
            "zstd" => zstd_body(),
            "compress" => b"raw bytes".to_vec(),
            _ => BODY_TEXT.as_bytes().to_vec(),
        };
        let reply = Reply {
            status: 200,
            headers: Vec::new(),
            body,
        };
        if coding == "plain" {
            reply
        } else {
            reply.with("Content-Encoding", coding)
        }
    })
}

/// Sends each request on one decrypted connection and answers the ids of
/// their records by path.
async fn captured_paths(rig: &Rig, paths: &[&str]) -> Vec<(String, i64)> {
    let mut client = rig.client().await;
    for path in paths {
        client.get(path).await;
    }
    settled(rig, "conn-1", paths.len())
        .await
        .into_iter()
        .map(|e| {
            (
                e.url.trim_start_matches("https://example.test").to_string(),
                e.id,
            )
        })
        .collect()
}

fn section(limits: serde_json::Value) -> serde_json::Value {
    decrypting(json!({"limits": limits}))
}

#[tokio::test]
async fn the_body_of_each_side_is_kept() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    capture(&rig, section(json!({}))).await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/echo", &[], "payload");
    client.send(request).await.unwrap();
    let id = settled(&rig, "conn-1", 1).await[0].id;
    let request = rig.mitm.body(id, false).unwrap();
    assert_eq!(
        (request.data.as_slice(), request.truncated),
        (&b"payload"[..], false)
    );
    assert_eq!(
        rig.mitm.body(id, true).unwrap().data,
        b"example.test|/echo||payload"
    );
    assert!(rig.mitm.body(id + 1, true).is_none(), "a body of no record");
}

#[tokio::test]
async fn bodies_are_decoded_from_their_content_encoding() {
    let (_server, rig) = tls_rig(encoding_handler(), &["http/1.1"]).await;
    capture(&rig, section(json!({}))).await;
    let ids = captured_paths(
        &rig,
        &["/plain", "/gzip", "/deflate", "/br", "/zstd", "/compress"],
    )
    .await;
    for (path, id) in ids {
        let body = rig.mitm.body(id, true).unwrap();
        let (data, encoding): (&[u8], &str) = match path.as_str() {
            "/br" => (b"brotli body", ""),
            "/zstd" => (b"zstd body", ""),
            "/compress" => (b"raw bytes", "compress"),
            _ => (BODY_TEXT.as_bytes(), ""),
        };
        assert_eq!(
            (body.data.as_slice(), body.encoding.as_str(), body.truncated),
            (data, encoding, false),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_body_is_kept_up_to_the_size_limit() {
    let (_server, rig) = tls_rig(encoding_handler(), &["http/1.1"]).await;
    capture(
        &rig,
        section(json!({"max-body-size": 16, "body-buffer": 8192})),
    )
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/plain").await.text(), BODY_TEXT);
    let id = settled(&rig, "conn-1", 1).await[0].id;
    let body = rig.mitm.body(id, true).unwrap();
    assert_eq!(
        (body.data.as_slice(), body.truncated),
        (&BODY_TEXT.as_bytes()[..16], true)
    );
}

#[tokio::test]
async fn bodies_are_left_out_and_let_go_under_memory_pressure() {
    let (_server, rig) = tls_rig(encoding_handler(), &["http/1.1"]).await;
    capture(&rig, section(json!({}))).await;
    let mut client = rig.client().await;
    client.get("/plain").await;
    let kept = settled(&rig, "conn-1", 1).await[0].id;
    assert_eq!(
        rig.mitm.body(kept, true).unwrap().data,
        BODY_TEXT.as_bytes()
    );
    let captures = rig.mitm.engine().unwrap().core.shared.captures.clone();
    let held = captures.tracked_bytes();

    rig.mitm.set_pressure(PRESSURE_NO_BODIES);
    let body = rig.mitm.body(kept, true).unwrap();
    assert!(body.data.is_empty() && body.truncated);
    assert!(captures.tracked_bytes() <= held - BODY_TEXT.len() as i64);

    client.get("/plain").await;
    let summaries = settled(&rig, "conn-1", 2).await;
    let body = rig.mitm.body(summaries[1].id, true).unwrap();
    assert!(body.data.is_empty() && body.truncated, "{body:?}");
}

#[tokio::test]
async fn the_memory_a_body_holds_is_counted() {
    const SIZE: usize = 100_000;
    let service: Service = Arc::new(|request| {
        Box::pin(async move {
            let chunks = (0..SIZE / 1000).map(|_| {
                Ok::<_, std::io::Error>(hyper::body::Frame::data(Bytes::from(vec![b'x'; 1000])))
            });
            match request.uri().path() {
                "/declared" => http::Response::builder()
                    .header("Content-Length", SIZE)
                    .body(BodyExt::boxed(StreamBody::new(futures_util::stream::iter(
                        chunks,
                    ))))
                    .unwrap(),
                _ => http::Response::builder()
                    .body(BodyExt::boxed(StreamBody::new(futures_util::stream::iter(
                        chunks,
                    ))))
                    .unwrap(),
            }
        })
    });
    let server = start_service(&["http/1.1"], service).await;
    let rig = rig_for(&server, None);
    capture(&rig, section(json!({}))).await;
    let captures = rig.mitm.engine().unwrap().core.shared.captures.clone();
    let mut client = rig.client().await;
    let mut before = captures.tracked_bytes();
    for (index, path) in ["/declared", "/chunked"].into_iter().enumerate() {
        assert_eq!(client.get(path).await.body.len(), SIZE);
        let id = settled(&rig, "conn-1", index + 1).await[index].id;
        assert_eq!(rig.mitm.body(id, true).unwrap().data.len(), SIZE);
        let grew = captures.tracked_bytes() - before;
        assert!(grew >= SIZE as i64, "{path} counted {grew}");
        if path == "/declared" {
            assert!(
                grew < SIZE as i64 + 4096,
                "a declared body took {grew} bytes for {SIZE}"
            );
        }
        before = captures.tracked_bytes();
    }
}

#[tokio::test]
async fn an_answer_that_became_204_is_recorded_without_a_length() {
    let gone = sync_program(|_| {
        Ok(ScriptResult {
            status: 204,
            ..ScriptResult::default()
        })
    });
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("gone".into(), gone);
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("0123456789"))).await;
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("gone.js"), "gone").unwrap();
    capture(
        &rig,
        decrypting(json!({
            "map-local": [r#"^https://example\.test/local data-type=text data="" status-code=204"#],
            "script": [r"G = type=http-response,pattern=^https://example\.test/,script-path=gone.js"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/upstream").await.status.as_u16(), 204);
    let upstream = settled(&rig, "conn-1", 1).await[0].id;
    assert_eq!(client.get("/local").await.status.as_u16(), 204);
    // A request answered without dialing is listed apart from the connection.
    for id in [upstream, upstream + 1] {
        let recorded = rig.mitm.exchange(id).unwrap();
        assert_eq!(recorded.summary.status, 204);
        let answered = recorded.response_header.as_ref();
        assert_eq!(
            header(answered, "content-length"),
            "",
            "{}",
            recorded.summary.url
        );
    }
}

#[tokio::test]
async fn a_status_rewrite_is_framed_by_what_the_answer_carries_over_http2() {
    let status = sync_program(|invocation| {
        let url = &invocation.request.as_ref().unwrap().url;
        Ok(ScriptResult {
            status: if url.ends_with("/gone") { 204 } else { 200 },
            body: url.ends_with("/made").then(|| b"made".to_vec()),
            ..ScriptResult::default()
        })
    });
    let handler: Handler = Arc::new(|seen| {
        if seen.path == "/gone" {
            return Reply::ok("0123456789");
        }
        Reply {
            status: 304,
            headers: vec![
                ("Content-Length".into(), "123".into()),
                ("Content-Encoding".into(), "gzip".into()),
            ],
            body: Vec::new(),
        }
    });
    let server = start_server(true, &["h2"], handler).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("status".into(), status);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("status.js"), "status").unwrap();
    capture(
        &rig,
        decrypting(json!({
            "h2": true,
            "header-rewrite": [r"http-response ^https://example\.test/gone header-add Trailer x-sum"],
            "script": [r"G = type=http-response,pattern=^https://example\.test/gone,script-path=status.js", r"S = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=status.js"],
        })),
    )
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let made = client.get("/same").await;
    assert_eq!(made.status.as_u16(), 200);
    assert_eq!(made.header("content-length"), "0");
    assert!(made.body.is_empty());
    let gone = client.get("/gone").await;
    assert_eq!(gone.status.as_u16(), 204);
    assert!(!gone.headers.contains_key("trailer"));
    let filled = client.get("/made").await;
    assert_eq!(filled.status.as_u16(), 200);
    assert_eq!(filled.header("content-length"), "4");
    assert_eq!(filled.header("content-encoding"), "");
    assert_eq!(filled.body, b"made");
    let head = client.request("HEAD", "/same", &[], "");
    let head = client.send(head).await.unwrap();
    assert_eq!(head.headers["content-length"], "123");
    let listed = settled(&rig, "conn-1", 4).await;
    assert_eq!(
        rig.mitm.body(listed[2].id, true).unwrap().data,
        &b"made"[..]
    );
    for (exchange, length) in listed.iter().zip(["0", ""]) {
        let recorded = rig.mitm.exchange(exchange.id).unwrap();
        let answered = recorded.response_header.as_ref();
        assert_eq!(header(answered, "content-length"), length);
        assert_eq!(header(answered, "trailer"), "");
    }
}

#[tokio::test]
async fn a_body_given_to_a_request_without_one_is_captured() {
    let fills = sync_program(|_| {
        Ok(ScriptResult {
            body: Some(b"given".to_vec()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok(""))).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("fills".into(), fills);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("fills.js"), "fills").unwrap();
    capture(
        &rig,
        decrypting(json!({
            "script": [r"F = type=http-request,pattern=^https://example\.test/,requires-body=1,script-path=fills.js"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    client.get("/p").await;
    let listed = settled(&rig, "conn-1", 1).await;
    assert_eq!(
        rig.mitm.body(listed[0].id, false).unwrap().data,
        &b"given"[..]
    );
}

/// A 304 stating how the representation it stands for is encoded and how long it is, and the
/// script that acts by the path asked.
async fn standing_for(whole_heads: [(bool, &str, &str); 5]) -> (TestServer, Rig) {
    let script = sync_program(|invocation| {
        let url = &invocation.request.as_ref().unwrap().url;
        let mut result = ScriptResult::default();
        if url.ends_with("/headers") {
            result.header = invocation
                .response
                .as_ref()
                .map(|answer| answer.header.clone());
        } else if url.ends_with("/trailers") {
            result.trailers = Some(Default::default());
        } else if url.ends_with("-restored") {
            result.status = 200;
            result.trailers = Some(Default::default());
        } else {
            result.body = Some(b"given".to_vec());
        }
        Ok(result)
    });
    let handler: Handler = Arc::new(|seen| {
        if seen.path.starts_with("/full") {
            return Reply::ok("full");
        }
        Reply {
            status: 304,
            headers: vec![
                ("Content-Length".into(), "123".into()),
                ("Content-Encoding".into(), "br".into()),
            ],
            body: Vec::new(),
        }
    });
    let server = start_server(true, &["h2"], handler).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("stand".into(), script);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("stand.js"), "stand").unwrap();
    let raw = serde_json::from_value(decrypting(json!({
        "h2": true,
        "header-rewrite": whole_heads.map(|(response, path, _)| {
            let phase = if response { "http-response" } else { "http-request" };
            format!(r"{phase} ^https://example\.test{path} header-del X-None")
        }),
        "script": [r"S = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=stand.js"],
    })))
    .unwrap();
    let mut def = MitmDef::read(&raw);
    for (line, (_, _, edit)) in def.header_rewrite.iter_mut().zip(whole_heads) {
        let (pattern, with) = edit.split_once(" => ").unwrap();
        line.read.as_mut().unwrap().edit =
            concord_config::mitm::HeaderEditDef::Text(pattern.into(), with.into());
    }
    assert!(rig.config_def(def).await.is_empty());
    rig.mitm.set_capture(true);
    (server, rig)
}

#[tokio::test]
async fn an_answer_without_content_states_no_length_a_script_could_not_know() {
    let (_server, rig) = standing_for([
        (true, "/made", "304 Not Modified => 200 OK"),
        (false, "/full-ask-head", "^GET => HEAD"),
        (false, "/full-ask-get", "^HEAD => GET"),
        (true, "/full-304-restored", "200 OK => 304 Not Modified"),
        (true, "/full-204-restored", "200 OK => 204 No Content"),
    ])
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let cases = [
        ("GET", "/stays", 304, "", "br", ""),
        ("HEAD", "/stays", 304, "", "br", ""),
        ("GET", "/trailers", 304, "123", "br", ""),
        ("HEAD", "/trailers", 304, "123", "br", ""),
        ("GET", "/made", 200, "5", "", "given"),
        ("GET", "/full-ask-head", 200, "5", "", "given"),
        ("HEAD", "/full-ask-get", 200, "", "", ""),
        ("GET", "/headers", 304, "123", "br", ""),
        ("HEAD", "/headers", 304, "123", "br", ""),
        ("GET", "/full-304-restored", 200, "4", "", "full"),
        ("GET", "/full-204-restored", 200, "4", "", "full"),
    ];
    for (n, (method, path, status, length, coding, body)) in cases.into_iter().enumerate() {
        let request = client.request(method, path, &[], "");
        let answer = client.send(request).await.unwrap();
        let seen = (
            answer.status.as_u16(),
            answer.header("content-length"),
            answer.header("content-encoding"),
        );
        let expected = (status, length.to_string(), coding.to_string());
        assert_eq!(seen, expected, "{method} {path}");
        assert_eq!(answer.body, body.as_bytes(), "{method} {path}");
        let listed = settled(&rig, "conn-1", n + 1).await;
        let recorded = rig.mitm.exchange(listed[n].id).unwrap();
        let answered = recorded.response_header.as_ref();
        assert_eq!(
            header(answered, "content-length"),
            length,
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn a_head_a_script_answers_states_no_length() {
    let answers = sync_program(|_| {
        Ok(ScriptResult {
            response: Some(ScriptResponse {
                status: 200,
                header: Default::default(),
                body: Some(Bytes::from_static(b"four")),
                trailers: None,
            }),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], echo()).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("answers".into(), answers);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("answers.js"), "answers").unwrap();
    capture(
        &rig,
        decrypting(json!({
            "h2": true,
            "script": [r"A = type=http-request,pattern=^https://example\.test/,script-path=answers.js"],
        })),
    )
    .await;
    let mut id = 0;
    for alpn in ["h2", "http/1.1"] {
        let mut client = Client::tls(&rig, "example.test", 443, &[alpn])
            .await
            .unwrap();
        for (method, length) in [("GET", "4"), ("HEAD", "")] {
            let request = client.request(method, "/p", &[], "");
            let answer = client.send(request).await.unwrap();
            assert_eq!(answer.header("content-length"), length, "{alpn} {method}");
            id += 1;
            let recorded = rig.mitm.exchange(id).unwrap();
            let answered = recorded.response_header.as_ref();
            assert_eq!(
                header(answered, "content-length"),
                length,
                "{alpn} {method}"
            );
        }
    }
}

#[tokio::test]
async fn a_head_answered_locally_records_no_body_and_the_length_it_stands_for() {
    let (_server, rig) = tls_rig(Arc::new(|_| Reply::ok("")), &["http/1.1"]).await;
    capture(
        &rig,
        decrypting(json!({
            "h2": true,
            "map-local": [
                r#"^https://example\.test/unchanged data-type=text data="mocked" status-code=304"#,
                r#"^https://example\.test/ data-type=text data="mocked""#,
            ],
        })),
    )
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = client.request("HEAD", "/p", &[], "");
    assert_eq!(client.send(request).await.unwrap().status.as_u16(), 200);
    assert_eq!(client.get("/unchanged").await.status.as_u16(), 304);
    for (id, length) in [(1, "6"), (2, "")] {
        let recorded = rig.mitm.exchange(id).unwrap();
        assert_eq!(recorded.summary.response_size, 0);
        assert_eq!(
            header(recorded.response_header.as_ref(), "content-length"),
            length
        );
    }
}

#[tokio::test]
async fn no_length_goes_beside_a_declared_trailer_over_http2() {
    let (server, rig) = tls_rig(Arc::new(|_| Reply::ok("reply")), &["h2"]).await;
    capture(
        &rig,
        decrypting(json!({
            "h2": true,
            "header-rewrite": [
                r"http-request ^https://example\.test/ header-add Trailer x-sum",
                r"http-response ^https://example\.test/ header-add Trailer x-sum",
            ],
        })),
    )
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = client.request("POST", "/p", &[], "body");
    let answer = client.send(request).await.unwrap();
    assert_eq!(answer.header("trailer"), "x-sum");
    assert!(!answer.headers.contains_key("content-length"));
    assert_eq!(answer.text(), "reply");
    let seen = lock(&server.seen)[0].headers.clone();
    assert_eq!(seen["trailer"], "x-sum");
    assert!(!seen.contains_key("content-length"));
    let exchange = settled(&rig, "conn-1", 1).await[0].id;
    let recorded = rig.mitm.exchange(exchange).unwrap();
    assert_eq!(header(Some(&recorded.request_header), "content-length"), "");
}

#[tokio::test]
async fn a_request_that_has_ended_declares_no_trailer() {
    let (server, rig) = tls_rig(Arc::new(|_| Reply::ok("")), &["http/1.1"]).await;
    capture(
        &rig,
        decrypting(json!({
            "header-rewrite": [r"http-request ^https://example\.test/ header-add Trailer x-sum"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.status.as_u16(), 200);
    assert!(!lock(&server.seen)[0].headers.contains_key("trailer"));
    let exchange = settled(&rig, "conn-1", 1).await[0].id;
    let recorded = rig.mitm.exchange(exchange).unwrap();
    for name in ["trailer", "transfer-encoding"] {
        assert_eq!(header(Some(&recorded.request_header), name), "", "{name}");
    }
}

#[tokio::test]
async fn a_length_the_http2_connection_states_is_recorded_as_sent() {
    let (server, rig) = tls_rig(Arc::new(|_| Reply::ok("")), &["h2"]).await;
    capture(&rig, decrypting(json!({}))).await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/p", &[], "");
    assert_eq!(client.send(request).await.unwrap().status.as_u16(), 200);
    assert_eq!(lock(&server.seen)[0].headers["content-length"], "0");
    let exchange = settled(&rig, "conn-1", 1).await[0].id;
    let recorded = rig.mitm.exchange(exchange).unwrap();
    assert_eq!(
        header(Some(&recorded.request_header), "content-length"),
        "0"
    );
}

#[tokio::test]
async fn the_head_recorded_as_sent_is_the_one_the_server_was_sent() {
    let (server, rig) = tls_rig(Arc::new(|_| Reply::ok("")), &["http/1.1"]).await;
    std::fs::create_dir_all(rig.resources()).unwrap();
    let large = "m".repeat(crate::rules::LOCAL_PIECE + 1);
    std::fs::write(rig.resources().join("mock.txt"), large).unwrap();
    capture(
        &rig,
        decrypting(json!({
            "request-body-mock": [r#"^https://example\.test/ data="mock.txt""#],
            "header-rewrite": [r"http-response ^https://example\.test/ header-add X-Seen yes"],
        })),
    )
    .await;
    let mut client = rig.client().await;
    let request = client.request(
        "POST",
        "/p",
        &[("Connection", "x-hop"), ("X-Hop", "1")],
        "original",
    );
    assert_eq!(client.send(request).await.unwrap().status.as_u16(), 200);
    assert!(!lock(&server.seen)[0].headers.contains_key("x-hop"));
    let exchange = settled(&rig, "conn-1", 1).await[0].id;
    let recorded = rig.mitm.exchange(exchange).unwrap();
    let sent = Some(&recorded.request_header);
    assert_eq!(header(sent, "x-hop"), "");
    assert_eq!(header(sent, "transfer-encoding"), "chunked");
    assert_eq!(header(sent, "host"), "example.test");
}

#[tokio::test]
async fn a_captured_request_goes_out_framed_for_the_body_it_was_given() {
    let lengths = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let reading = |lengths: &Arc<std::sync::Mutex<Vec<String>>>| {
        let lengths = lengths.clone();
        sync_program(move |invocation| {
            let request = invocation.request.as_ref().unwrap();
            lock(&lengths).push(header_value(&request.header, "content-length"));
            Ok(ScriptResult::default())
        })
    };
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("before".into(), reading(&lengths));
    runtime.0.insert("after".into(), reading(&lengths));
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    for name in ["before", "after"] {
        std::fs::write(rig.resources().join(format!("{name}.js")), name).unwrap();
    }
    capture(
        &rig,
        decrypting(json!({
            "body-rewrite": [
                r"http-request ^https://example\.test/long a aaaa",
                r"http-request ^https://example\.test/short aaaa a",
                r"http-request ^https://example\.test/read a aaaa",
            ],
            "script": [
                r"B = type=http-request,pattern=^https://example\.test/(gzip|read),requires-body=1,script-path=before.js",
                r"A = type=http-response,pattern=^https://example\.test/,script-path=after.js",
            ],
        })),
    )
    .await;
    let mut packed = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    packed.write_all(&[b'h'; 64]).unwrap();
    let packed = Bytes::from(packed.finish().unwrap());
    let packed_length = packed.len().to_string();
    let one = Bytes::from_static(b"a");
    let four = Bytes::from_static(b"aaaa");

    let mut client = rig.client().await;
    // No request script runs on the first two, so nothing but the rewrite framed them. The
    // one that reads `/gzip` sees it decoded and leaves it, so it goes out as it came.
    for (index, (path, coding, sent, expected, read)) in [
        ("/long", "identity", one.clone(), four.clone(), vec!["4"]),
        ("/short", "identity", four.clone(), one.clone(), vec!["1"]),
        (
            "/gzip",
            "gzip",
            packed.clone(),
            packed,
            vec!["64", &packed_length],
        ),
        ("/read", "identity", one, four, vec!["4", "4"]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut request = client.request("POST", path, &[("Content-Encoding", coding)], "");
        *request.body_mut() = http_body_util::Full::new(sent);
        assert_eq!(client.send(request).await.unwrap().status.as_u16(), 200);
        let length = expected.len().to_string();
        {
            let seen = lock(&server.seen);
            let upstream = &seen[index];
            assert_eq!(upstream.body[..], expected[..], "{path}");
            assert_eq!(upstream.headers["content-length"], length, "{path}");
        }
        let exchange = settled(&rig, "conn-1", index + 1).await[index].id;
        let recorded = rig.mitm.exchange(exchange).unwrap();
        assert_eq!(
            header(Some(&recorded.request_header), "content-length"),
            length,
            "{path}"
        );
        assert_eq!(*lock(&lengths), read, "{path}");
        lock(&lengths).clear();
    }
}

#[tokio::test]
async fn bodies_count_against_the_byte_limit() {
    let handler: Handler = Arc::new(|seen| match seen.path.as_str() {
        "/large" => Reply::ok(&"x".repeat(4096)),
        _ => Reply::ok(""),
    });
    let (_server, rig) = tls_rig(handler, &["http/1.1"]).await;
    capture(&rig, section(json!({"capture-bytes": 2048}))).await;
    let mut client = rig.client().await;
    client.get("/small").await;
    settled(&rig, "conn-1", 1).await;
    client.get("/large").await;
    assert!(eventually(|| rig.mitm.exchanges("conn-1").exchanges.is_empty()).await);
}

#[tokio::test]
async fn each_action_names_its_line_and_the_module_it_came_from() {
    let (_server, rig) = tls_rig(echo(), &["http/1.1"]).await;
    let section = |value| MitmDef::read(&serde_json::from_value(value).unwrap());
    let mut def = section(decrypting(json!({
        "header-rewrite": [r"http-request ^https://example\.test header-add X-Added yes"],
        "body-rewrite": [r"http-response ^https://example\.test/new yes YES"],
    })));
    let mut module = section(json!({
        "url-rewrite": [r"^https://example\.test/old/(.*) https://example.test/new/$1"],
        "header-rewrite": [
            r"http-request ^https://example\.test header-add X-Sample 1",
            r"http-request ^https://example\.test header-del X-Sample-Too",
        ],
        "body-rewrite": [r"http-response-jq ^https://example\.test/new '.a'"],
    }));
    module.mark_origin(&Arc::from("Sample"));
    def.url_rewrite.append(&mut module.url_rewrite);
    def.header_rewrite.append(&mut module.header_rewrite);
    def.body_rewrite.append(&mut module.body_rewrite);
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let target = crate::testing::target_from_def(def, rig.mitm.current_trust());
    let prepared = rig.mitm.prepare(target, &tasks).await.unwrap();
    assert!(rig.mitm.commit(prepared, tasks).errors.is_empty());
    rig.mitm.set_capture(true);
    let mut client = rig.client().await;
    assert_eq!(
        client.get("/old/x").await.text(),
        "example.test|/new/x|YES|"
    );

    let exchanges = settled(&rig, "conn-1", 1).await;
    let actions = rig.mitm.exchange(exchanges[0].id).unwrap().actions;
    let from = |kind: &'static str, phase: &str, detail: &str, module: &str| Action {
        module: module.into(),
        ..action(kind, phase, detail)
    };
    assert_eq!(
        actions,
        [
            from("header-rewrite", "request", "header-add X-Added yes", ""),
            from(
                "header-rewrite",
                "request",
                "header-add X-Sample 1",
                "Sample"
            ),
            from("url-rewrite", "", "header", "Sample"),
            from("body-rewrite", "response", "yes YES", ""),
            from("body-rewrite", "response", "jq .a", "Sample"),
        ]
    );
}
