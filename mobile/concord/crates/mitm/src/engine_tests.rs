use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use concord_common::intercept::{ConnMark, FlowName, Offer};
use concord_common::sync::lock;
use concord_common::{Address, ConnStep, InboundKind};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::testing::{
    Client, Diagnostics, Handler, Reply, Rig, Service, Wire, client_config, decrypting, echo, flow,
    flow_of, full_body, leave_free, offer_on, rig_for, start_server, start_service,
};
use concord_test_support::eventually;

/// `echo`, except `/api` answers a JSON document for the body rewrites to edit.
pub(crate) fn api_or_echo() -> Handler {
    let echo = echo();
    Arc::new(move |seen| match seen.path.as_str() {
        "/api" => Reply::ok(r#"{"ad":true,"items":[]}"#).with("X-Upstream", "yes"),
        _ => echo(seen),
    })
}

async fn rig(handler: Handler, tls: bool, alpn: &[&str]) -> (crate::testing::TestServer, Rig) {
    let server = start_server(tls, alpn, handler).await;
    let rig = rig_for(&server, None);
    (server, rig)
}

/// `api_or_echo` behind TLS, with a section that only decrypts it.
async fn decrypting_rig() -> (crate::testing::TestServer, Rig) {
    let (server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(decrypting(json!({}))).await;
    (server, rig)
}

#[tokio::test]
async fn rewrites_decrypted_requests() {
    let (server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig.config(decrypting(json!({
        "url-rewrite": [
            r"^https://example\.test/ad _ reject",
            r"^https://example\.test/go https://elsewhere.test/ 302",
            r"^https://example\.test/old/(.*) https://example.test/new/$1",
        ],
        "header-rewrite": [
            r"http-request ^https://example\.test header-add X-Added yes",
            r"http-response ^https://example\.test header-del X-Upstream",
        ],
        "body-rewrite": [r#"http-response ^https://example\.test/api "\"ad\":true" "\"ad\":false""#],
        "map-local": [r#"^https://example\.test/local data-type=text data="{}" header="Content-Type:application/json""#],
    }))).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;

    let answer = client.get("/ad").await;
    assert_eq!((answer.status.as_u16(), answer.body.len()), (404, 0));
    let answer = client.get("/go").await;
    assert_eq!(
        (answer.status.as_u16(), answer.header("location").as_str()),
        (302, "https://elsewhere.test/")
    );
    let answer = client.get("/local").await;
    assert_eq!(
        (
            answer.status.as_u16(),
            answer.text(),
            answer.header("content-type")
        ),
        (200, "{}".to_string(), "application/json".to_string())
    );
    assert_eq!(
        rig.dialer.dialed().len(),
        1,
        "only the dial made before the handshake"
    );

    let answer = client.get("/old/x?y=1").await;
    assert_eq!(answer.text(), "example.test|/new/x?y=1|yes|");
    assert_eq!(answer.header("x-upstream"), "");
    let answer = client.get("/api").await;
    assert_eq!(answer.text(), r#"{"ad":false,"items":[]}"#);
    assert_eq!(
        answer.header("content-length"),
        answer.body.len().to_string()
    );
    let request = client.request("POST", "/echo", &[], "payload");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "example.test|/echo|yes|payload"
    );
    assert_eq!(rig.dialer.dialed(), vec![("example.test".to_string(), 443)]);
    assert_eq!(
        server.connections.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn rewrites_json_bodies_with_jq() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(decrypting(json!({
            "body-rewrite": [
                r"http-response-jq ^https://example\.test/api '.ad = false | del(.items)'",
                r"http-request-jq ^https://example\.test/echo '.a = 2'",
                r"http-response-jq ^https://example\.test/echo '.x = 1'",
                r"http-response-jq ^https://example\.test/bad '.a = '",
            ],
        })))
        .await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("invalid jq expression"), "{errors:?}");
    let mut client = rig.client().await;
    let answer = client.get("/api").await;
    assert_eq!(answer.text(), r#"{"ad":false}"#);
    assert_eq!(
        answer.header("content-length"),
        answer.body.len().to_string()
    );
    let request = client.request("POST", "/echo", &[], r#"{"a":1}"#);
    assert_eq!(
        client.send(request).await.unwrap().text(),
        r#"example.test|/echo||{"a":2}"#,
        "the request body is rewritten, the echo that is not JSON is kept"
    );
}

#[tokio::test]
async fn a_request_body_is_rewritten_as_the_surge_manual_says() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(decrypting(json!({
            "body-rewrite": [r"http-request ^https://example\.test/ ^.*$ new"],
        })))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    let mut open = client().await.unwrap();
    assert_eq!(open.get("/none").await.text(), "example.test|/none||new");
    for (name, value) in [("Transfer-Encoding", "chunked"), ("Expect", "100-continue")] {
        let request = open.request("POST", "/as-is", &[(name, value)], "old");
        let answer = open.send(request).await.unwrap();
        assert_eq!(answer.text(), "example.test|/as-is||old", "{name}");
    }
}

/// A request one byte past the rewrite limit, with or without a declared length.
async fn past_the_limit(alpn: &str, declared: bool, encoding: &str) {
    let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler: Handler = Arc::new({
        let reached = reached.clone();
        move |_| {
            reached.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Reply::ok("")
        }
    });
    let (server, rig) = rig(handler, true, &[alpn]).await;
    assert!(rig.config(limited(alpn == "h2")).await.is_empty());
    // Routes each request by its URL, so that routing one is seen.
    rig.dialer.route_url("/elsewhere", "OTHER", None);
    let over = bytes::Bytes::from(vec![b'a'; crate::limits::REQUEST_REWRITE_LIMIT + 1]);
    let exchange = async {
        if declared {
            let mut client = Client::tls(&rig, "example.test", 443, &[alpn])
                .await
                .unwrap();
            let (parts, _) = client.request("POST", "/over", &[], "").into_parts();
            let request = http::Request::from_parts(parts, http_body_util::Full::new(over));
            client.send(request).await.map(drop)
        } else {
            crate::testing::post_undeclared(&rig, encoding, over).await
        }
    };
    let answer = tokio::time::timeout(Duration::from_secs(20), exchange).await;
    // A body no rewrite collects is found past the limit only as it is sent.
    if encoding != "br" {
        let routed = lock(&rig.dialer.routed);
        assert!(!routed.iter().flatten().any(|url| url.contains("/over")));
        assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
    let answer = answer.expect("the exchange ends");
    assert!(answer.is_err(), "the exchange is cut, not answered");
    assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 0);
}

fn limited(h2: bool) -> serde_json::Value {
    decrypting(json!({
        "h2": h2,
        "body-rewrite": [r"http-request ^https://example\.test/ ^.*$ new"],
    }))
}

#[tokio::test]
async fn a_declared_length_past_the_request_limit_cuts_the_exchange() {
    past_the_limit("http/1.1", true, "identity").await;
}

#[tokio::test]
async fn a_declared_length_past_the_request_limit_cuts_before_any_body_arrives() {
    let (server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    assert!(rig.config(limited(false)).await.is_empty());
    let (near, _offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    let name = rustls::pki_types::ServerName::try_from("example.test").unwrap();
    let connector = tokio_rustls::TlsConnector::from(client_config(&rig.root, &["http/1.1"]));
    let mut tls = connector.connect(name, near).await.unwrap();
    let head = format!(
        "POST /over HTTP/1.1\r\nHost: example.test\r\nContent-Length: {}\r\n\r\n",
        crate::limits::REQUEST_REWRITE_LIMIT + 1
    );
    tls.write_all(head.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    let mut answer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut answer)).await;
    assert!(
        read.is_ok(),
        "the exchange is cut without waiting for the body"
    );
    assert!(answer.is_empty(), "cut, not answered");
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_collected_body_past_the_request_limit_cuts_the_exchange() {
    past_the_limit("h2", false, "identity").await;
}

#[tokio::test]
async fn a_streamed_body_past_the_request_limit_cuts_the_exchange() {
    past_the_limit("h2", false, "br").await;
}

#[tokio::test]
async fn url_and_header_rejects_by_the_request_head() {
    let config = decrypting(json!({
        "h2": true,
        "url-rewrite": [
            r#"^https?://example\.test/d "\r\nUser-Agent: httpdns[^\r\n]*\r\n" url-and-header reject-dict"#,
            r"^https?://example\.test/d ^POST\s url-and-header reject",
            r"^https?://example\.test/d \r\nHost:\sexample\.test\r\n url-and-header reject-array",
        ],
    }));
    let (_plain, plain) = rig(api_or_echo(), false, &[]).await;
    assert!(plain.config(config.clone()).await.is_empty());
    let mut client = Client::plain(&plain, "example.test", 80).await;
    let request = client.request("GET", "/d", &[("User-Agent", "httpdns/2.1")], "");
    assert_eq!(client.send(request).await.unwrap().text(), "{}");
    let request = client.request("POST", "/d", &[("User-Agent", "app/1")], "x");
    assert_eq!(client.send(request).await.unwrap().status.as_u16(), 404);
    let request = client.request("GET", "/d?x", &[("User-Agent", "Httpdns/2.1")], "");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "[]",
        "matching is case-sensitive, so only the Host line matches"
    );

    let (_tls, tls) = rig(api_or_echo(), true, &["h2"]).await;
    assert!(tls.config(config).await.is_empty());
    let mut client = Client::tls(&tls, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = client.request("GET", "/d", &[("User-Agent", "httpdns/2.1")], "");
    assert_eq!(client.send(request).await.unwrap().text(), "{}");
    let request = client.request("GET", "/d", &[("User-Agent", "app/1")], "");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "[]",
        "an HTTP/2 request's authority is its Host line"
    );
}

#[tokio::test]
async fn rewrites_follow_the_status_and_both_heads() {
    let handler: Handler = Arc::new(|seen| {
        let reply = match seen.path.as_str() {
            "/gone" => Reply {
                status: 404,
                ..Reply::ok("")
            },
            _ => Reply::ok(r#"{"ad":true}"#),
        };
        reply.with("X-Upstream", "yes")
    });
    let (_server, rig) = rig(handler, true, &["http/1.1"]).await;
    let errors = rig.config(decrypting(json!({
        "header-rewrite": [
            r"http-response ^https://example\.test/ response-head ^HTTP/\S+\s200\s header-add X-Ok yes",
            r"http-response ^https://example\.test/ request-head (\r\n)X-Want:\sit\r\n header-add X-Wanted yes",
        ],
        "body-rewrite": [r"http-response-jq ^https://example\.test/ request-head ^POST\s '.ad = false'"],
    }))).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let answer = client.get("/api").await;
    assert_eq!(
        (
            answer.header("x-ok"),
            answer.header("x-wanted"),
            answer.text()
        ),
        (
            "yes".to_string(),
            String::new(),
            r#"{"ad":true}"#.to_string()
        )
    );
    let answer = client.get("/gone").await;
    assert_eq!(
        (answer.status.as_u16(), answer.header("x-ok")),
        (404, String::new())
    );
    let request = client.request("POST", "/api", &[("X-Want", "it")], "x");
    let answer = client.send(request).await.unwrap();
    assert_eq!(
        (answer.header("x-wanted"), answer.text()),
        ("yes".to_string(), r#"{"ad":false}"#.to_string())
    );
    assert_eq!(
        answer.header("content-length"),
        answer.body.len().to_string()
    );
}

#[tokio::test]
async fn a_whole_head_rewrite_changes_the_head_but_not_the_host() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig.config(decrypting(json!({
        "header-rewrite": [
            r#"http-request ^https://example\.test/old/ header-text-replace "^GET /old/(\S*) " "GET /new/${1} ""#,
            r#"http-request ^https://example\.test/ header-text-replace "(\r\n)User-Agent:[^\r]*(\r\n)" "${1}X-Added: from-ua${2}""#,
            r#"http-request ^https://example\.test/host header-text-replace "Host: example\.test" "Host: other.test""#,
            r#"http-response ^https://example\.test/r header-text-replace "(\r\n)X-Upstream: yes(\r\n)" "${1}Cache-Control: no-store${2}""#,
            r#"http-response ^https://example\.test/teapot header-text-replace "^(\S+) 200 OK" "${1} 418 I'm a teapot""#,
            r#"http-response ^https://example\.test/broken header-text-replace "(\r\n)X-Upstream" "${1}Bad Name""#,
        ],
    }))).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    assert_eq!(
        client.get("/old/x?y=1").await.text(),
        "example.test|/new/x?y=1||"
    );
    let request = client.request("GET", "/ua", &[("User-Agent", "app/1")], "");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "example.test|/ua|from-ua|"
    );
    assert_eq!(
        client.get("/host").await.text(),
        "example.test|/host||",
        "the request keeps going to its host"
    );
    let answer = client.get("/r").await;
    assert_eq!(
        (
            answer.header("x-upstream"),
            answer.header("cache-control"),
            answer.text()
        ),
        (
            String::new(),
            "no-store".to_string(),
            "example.test|/r||".to_string()
        )
    );
    let answer = client.get("/teapot").await;
    assert_eq!(
        (answer.status.as_u16(), answer.text()),
        (418, "example.test|/teapot||".to_string())
    );
    assert_eq!(
        client.get("/broken").await.header("x-upstream"),
        "yes",
        "a rewrite that leaves no head keeps the one it had"
    );
}

#[tokio::test]
async fn map_local_and_request_body_mocks_read_the_request_head() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
        let errors = rig
            .config(decrypting(json!({
                "map-local": [r#"^https://example\.test/m$ request-head ^POST\s data-type=text data="{}""#],
                "request-body-mock": [
                    r#"^https://example\.test/mock data-type=text data="mocked" header="Content-Type:application/json""#,
                    r#"^https://example\.test/only request-head (\r\n)X-Want:\sit\r\n data-type=base64 data="aGk=""#,
                ],
                "body-rewrite": [r"http-request ^https://example\.test/mock mocked changed"],
            })))
            .await;
        assert!(errors.is_empty(), "{errors:?}");
        let mut client = rig.client().await;
        let request = client.request("POST", "/m", &[], "x");
        assert_eq!(client.send(request).await.unwrap().text(), "{}");
        assert_eq!(client.get("/m").await.text(), "example.test|/m||");
        assert_eq!(
            client.get("/mock").await.text(),
            "example.test|/mock||changed",
            "a request without a body goes with the mock, which later rules see"
        );
        let request = client.request("POST", "/mock", &[], "original");
        assert_eq!(
            client.send(request).await.unwrap().text(),
            "example.test|/mock||changed"
        );
        let request = client.request("POST", "/only", &[("X-Want", "it")], "original");
        assert_eq!(
            client.send(request).await.unwrap().text(),
            "example.test|/only||hi"
        );
        let request = client.request("POST", "/only", &[], "original");
        assert_eq!(
            client.send(request).await.unwrap().text(),
            "example.test|/only||original"
        );
    })
    .await
    .expect("map_local_and_request_body_mocks_read_the_request_head timed out");
}

#[tokio::test]
async fn request_body_mock_exceeding_rewrite_cap_preserves_mock_content_length() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
        let big_mock = "0123456789abcdefghijklmn"; // 24 bytes > max-body-size 16
        let errors = rig
            .config(decrypting(json!({
                "limits": { "max-body-size": 16, "body-buffer": 8192 },
                "request-body-mock": [
                    format!(r#"^https://example\.test/over data-type=text data="{big_mock}""#),
                ],
                "body-rewrite": [r"http-request ^https://example\.test/over never matched"],
            })))
            .await;
        assert!(errors.is_empty(), "{errors:?}");
        let mut client = rig.client().await;
        // Original Content-Length is 4 ("orig"), mock is 24 bytes (> cap 16) and rewrite hits Rest.
        let request = client.request("POST", "/over", &[], "orig");
        assert_eq!(
            client.send(request).await.unwrap().text(),
            format!("example.test|/over||{big_mock}"),
            "bypassed rewrite step must preserve incoming mock Content-Length (24, not stale 4)"
        );
    })
    .await
    .expect("request_body_mock_exceeding_rewrite_cap_preserves_mock_content_length timed out");
}

#[tokio::test]
async fn diagnostics_report_map_local_and_cross_host_rewrites() {
    let said = Diagnostics::installed();
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(decrypting(json!({
            "header-rewrite": [
                r"http-request ^https://example\.test/ header-add X-A 1",
                r#"http-request ^https://example\.test/head header-text-replace "Host: " "Host ""#,
                r#"http-request ^https://example\.test/line header-text-replace "^GET /line" "GET line""#,
                r#"http-request ^https://\S*example\.test/host header-text-replace "Host: [^\r]*" "Host: k9mark.test""#,
                r"http-response ^https://example\.test/ header-add X-B 1",
                r#"http-response ^https://example\.test/head header-text-replace "^HTTP" "nothing""#,
            ],
            "url-rewrite": [
                r"^https://example\.test/moved https://example.test/to?token=k9mark 302",
                r"^https://example\.test/kept(.*) https://example.test/p$1 header",
                r"^https://example\.test/bad(.*) nowhere$1 header",
                r"^https://example\.test/no _ reject",
            ],
            "map-local": [r#"^https://example\.test/local data-type=text data="x""#],
            "request-body-mock": [r#"^https://example\.test/mock data-type=text data="x""#],
            "body-rewrite": [
                r"http-request ^https://example\.test/body a b",
                r"http-response ^https://example\.test/body a b",
            ],
        })))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    for path in [
        "head", "line", "host", "moved", "kept", "bad", "no", "local", "mock", "body",
    ] {
        let path = format!("/{path}?token=k9mark");
        let mut request = client.request("GET", &path, &[("Authorization", "k9mark")], "");
        if path.starts_with("/host") {
            let authority = "k9mark@example.test".parse().unwrap();
            request.headers_mut().insert("host", authority);
        }
        client.send(request).await.unwrap();
    }
    let said = said.text();
    assert!(
        said.contains("[MITM] map local https://example.test/local?token=k9mark"),
        "{said}"
    );
    assert!(said.contains("named another host"), "{said}");
}

#[tokio::test]
async fn a_local_answer_is_framed_by_its_body_whatever_its_rule_says() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(decrypting(json!({
            "map-local": [r#"^https://example\.test/m data-type=text data="mocked" header="Transfer-Encoding:chunked|Trailer:x-sum|X-Kept:1""#],
        })))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let answer = rig.client().await.get("/m").await;
    assert_eq!(answer.text(), "mocked");
    assert_eq!(answer.header("content-length"), "6");
    assert_eq!(answer.header("x-kept"), "1");
    assert!(!answer.headers.contains_key("transfer-encoding"));
    assert!(!answer.headers.contains_key("trailer"));
}

#[tokio::test]
async fn a_map_local_file_larger_than_a_piece_is_read_from_disk_at_each_answer() {
    let (server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let resources = rig.resources();
    std::fs::create_dir_all(&resources).unwrap();
    let large: Vec<u8> = (0..crate::rules::LOCAL_PIECE * 3 + 7)
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    std::fs::write(resources.join("large.txt"), &large).unwrap();
    let errors = rig
        .config(decrypting(json!({
            "map-local": [r#"^https://example\.test/large data="large.txt""#],
            "request-body-mock": [r#"^https://example\.test/mock data="large.txt""#],
        })))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;

    let answer = client.get("/large").await;
    assert_eq!(answer.status.as_u16(), 200);
    assert!(!answer.headers.contains_key("content-length"));
    assert!(answer.body == large);
    let request = client.request("POST", "/mock", &[], "original");
    let echoed = client.send(request).await.unwrap().text();
    assert_eq!(
        echoed
            .strip_prefix("example.test|/mock||")
            .map(str::as_bytes),
        Some(large.as_slice())
    );
    let sent = lock(&server.seen).last().unwrap().headers.clone();
    assert!(!sent.contains_key("content-length"), "{sent:?}");

    std::fs::remove_file(resources.join("large.txt")).unwrap();
    assert_eq!(client.get("/large").await.status.as_u16(), 502);
}

#[tokio::test]
async fn skips_verifying_only_the_hosts_listed_for_it() {
    let wire = hello("example.test", &["http/1.1"]);
    for (listed, decrypted) in [("example.test", true), ("other.test", false)] {
        let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
        let errors = rig
            .config(json!({
                "enable": true,
                "hostname": ["example.test", "other.test"],
                "skip-server-cert-verify-hostname": [listed],
            }))
            .await;
        assert!(errors.is_empty(), "{errors:?}");
        if decrypted {
            let mut client = rig.client().await;
            assert_eq!(client.get("/p").await.text(), "example.test|/p||");
        } else {
            assert_eq!(
                declined(&rig, flow("example.test", 443), &wire).await,
                wire,
                "the self-signed server of a host not listed still fails verification"
            );
        }
    }
}

#[tokio::test]
async fn a_pinned_ca_decrypts_only_while_the_host_finds_it_trusted() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let fingerprint = rig
        .mitm
        .authority()
        .current()
        .unwrap()
        .fingerprint()
        .to_string();
    let pinned =
        json!({"enable": true, "hostname": ["example.test"], "ca-fingerprint": fingerprint});
    let decrypts = |trusted: Option<&str>| {
        rig.mitm.set_trusted_ca(trusted.map(str::to_string));
        rig.mitm
            .engine()
            .unwrap()
            .match_tcp(&flow("example.test", 443))
    };
    rig.config(pinned).await;
    assert!(decrypts(None));
    assert!(!decrypts(Some("")));
    assert!(decrypts(Some(&fingerprint.replace(':', "").to_lowercase())));
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    assert!(
        decrypts(Some("")),
        "a config that pins no CA decrypts whatever the host found"
    );
}

/// How a TLS connection to `example.test` was set up, `None` when it is left to be relayed.
async fn handshake_kind(
    rig: &Rig,
    client: &Arc<rustls::ClientConfig>,
) -> Option<rustls::HandshakeKind> {
    use tokio::io::AsyncReadExt;
    let (near, mut offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    let name = rustls::pki_types::ServerName::try_from("example.test").unwrap();
    let connect = tokio_rustls::TlsConnector::from(client.clone()).connect(name, near);
    let exchange = async {
        let mut tls = tokio::select! {
            tls = connect => tls.unwrap(),
            _ = &mut offer => return None,
        };
        let request = b"GET / HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
        tls.write_all(request).await.unwrap();
        let mut answer = Vec::new();
        let _ = tls.read_to_end(&mut answer).await;
        assert!(answer.starts_with(b"HTTP/1.1 200 "));
        tls.get_ref().1.handshake_kind()
    };
    tokio::time::timeout(Duration::from_secs(10), exchange)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_resumed_session_is_authorized_again() {
    use rustls::HandshakeKind::{Full, Resumed};
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let pin = rig.mitm.authority().current().unwrap();
    rig.config(decrypting(json!({"ca-fingerprint": pin.fingerprint()})))
        .await;
    let client = unverifying_client(&["http/1.1"]);
    assert_eq!(handshake_kind(&rig, &client).await, Some(Full));
    assert_eq!(handshake_kind(&rig, &client).await, Some(Resumed));

    rig.mitm.set_trusted_ca(Some(String::new()));
    assert_eq!(handshake_kind(&rig, &client).await, None);
    rig.mitm.set_trusted_ca(None);
    assert_eq!(handshake_kind(&rig, &client).await, Some(Resumed));
}

/// A client that has just resumed its session through the rig.
async fn resuming_rig() -> (crate::testing::TestServer, Rig, Arc<rustls::ClientConfig>) {
    use rustls::HandshakeKind::{Full, Resumed};
    let (server, rig) = decrypting_rig().await;
    let client = unverifying_client(&["http/1.1"]);
    assert_eq!(handshake_kind(&rig, &client).await, Some(Full));
    assert_eq!(handshake_kind(&rig, &client).await, Some(Resumed));
    (server, rig, client)
}

/// How `client` is answered by the CA itself, whether or not the section decrypts.
async fn handshake_with_the_ca(
    rig: &Rig,
    client: &Arc<rustls::ClientConfig>,
) -> Option<rustls::HandshakeKind> {
    let ca = rig.mitm.authority().current().unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let config = ca
        .server_config_async("example.test", &["http/1.1"], &tasks)
        .await
        .unwrap();
    let (near, far) = tokio::io::duplex(64 << 10);
    let name = rustls::pki_types::ServerName::try_from("example.test").unwrap();
    let (near, far) = tokio::join!(
        tokio_rustls::TlsConnector::from(client.clone()).connect(name, near),
        tokio_rustls::TlsAcceptor::from(config).accept(far),
    );
    far.unwrap();
    near.unwrap().get_ref().1.handshake_kind()
}

#[tokio::test]
async fn applying_the_same_section_again_forgets_the_sessions() {
    use rustls::HandshakeKind::{Full, Resumed};
    let (_server, rig, client) = resuming_rig().await;
    rig.config(decrypting(json!({}))).await;
    assert_eq!(handshake_kind(&rig, &client).await, Some(Full));
    assert_eq!(handshake_kind(&rig, &client).await, Some(Resumed));
}

#[tokio::test]
async fn a_changed_hostname_list_forgets_the_sessions() {
    let (_server, rig, client) = resuming_rig().await;
    rig.config(decrypting(
        json!({"hostname": ["example.test", "other.test"]}),
    ))
    .await;
    assert_eq!(
        handshake_kind(&rig, &client).await,
        Some(rustls::HandshakeKind::Full)
    );
}

#[tokio::test]
async fn turning_mitm_off_forgets_the_sessions() {
    use rustls::HandshakeKind::{Full, Resumed};
    let (_server, rig, client) = resuming_rig().await;
    assert_eq!(handshake_with_the_ca(&rig, &client).await, Some(Resumed));
    rig.config(json!({"enable": false})).await;
    assert_eq!(handshake_with_the_ca(&rig, &client).await, Some(Full));
}

#[tokio::test]
async fn a_replaced_ca_forgets_the_sessions() {
    use rustls::HandshakeKind::{Full, Resumed};
    let (_server, rig, client) = resuming_rig().await;
    rig.mitm.authority().renew().unwrap();
    assert_eq!(handshake_kind(&rig, &client).await, Some(Full));
    assert_eq!(handshake_kind(&rig, &client).await, Some(Resumed));
}

#[tokio::test]
async fn decrypts_only_for_the_clients_listed() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "url-rewrite": [r"^http://example\.test/ad _ reject"],
        "client-source-address": ["-127.0.0.1, 0.0.0.0/0"],
    }))
    .await;
    let engine = rig.mitm.engine().unwrap();
    assert!(!engine.match_tcp(&flow("example.test", 443)));
    assert!(!engine.match_tcp(&flow("example.test", 80)));
    let mut lan = flow("example.test", 443);
    lan.meta.src = "192.168.1.9:50000".parse().unwrap();
    assert!(engine.match_tcp(&lan));
    let errors = rig
        .config(json!({"enable": true, "client-source-address": ["lan"]}))
        .await;
    assert_eq!(errors.len(), 1, "{errors:?}");
}

#[tokio::test]
async fn dials_the_host_a_rewrite_moves_to() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(decrypting(json!({
        "url-rewrite": [r"^https://example\.test/(.*) https://other.test:8443/$1"],
    })))
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.text(), "other.test:8443|/p||");
    assert_eq!(rig.dialer.dialed()[1], ("other.test".to_string(), 8443));
}

#[tokio::test]
async fn decodes_a_gzip_body_it_rewrites() {
    let handler: Handler = Arc::new(|seen| {
        assert_eq!(seen.headers.get("accept-encoding").unwrap(), "identity");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"hello ad").unwrap();
        Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            body: gz.finish().unwrap(),
        }
    });
    let (_server, rig) = rig(handler, true, &["http/1.1"]).await;
    rig.config(decrypting(json!({
        "body-rewrite": [r"http-response ^https://example\.test/ ad world"],
    })))
    .await;
    let mut client = rig.client().await;
    let request = client.request("GET", "/", &[("Accept-Encoding", "gzip")], "");
    let answer = client.send(request).await.unwrap();
    assert_eq!(
        (
            answer.text().as_str(),
            answer.header("content-encoding").as_str()
        ),
        ("hello world", "")
    );
}

#[tokio::test]
async fn relays_a_websocket() {
    let (_server, rig) = decrypting_rig().await;
    let (mut tls, offer) = rig.websocket().await;
    tls.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    tls.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    drop(tls);
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(outcome, Offer::Taken));
}

/// A stream whose shutdown fails, saying so once it has been asked.
struct FailsShutdown(
    tokio::io::DuplexStream,
    Option<tokio::sync::oneshot::Sender<()>>,
);

impl tokio::io::AsyncRead for FailsShutdown {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for FailsShutdown {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(asked) = self.1.take() {
            let _ = asked.send(());
        }
        std::task::Poll::Ready(Err(std::io::ErrorKind::NotConnected.into()))
    }
}

#[tokio::test]
async fn a_failed_shutdown_leaves_the_other_direction_of_a_relay_to_drain() {
    let (mut client, near) = tokio::io::duplex(64);
    let (far, mut server) = tokio::io::duplex(64);
    let (asked, was_asked) = tokio::sync::oneshot::channel();
    let relay = tokio::spawn(crate::exchange::splice(
        near,
        FailsShutdown(far, Some(asked)),
    ));
    client.shutdown().await.unwrap();
    was_asked.await.unwrap();
    server.write_all(b"tail").await.unwrap();
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got).await.unwrap();
    assert_eq!(got, b"tail");
    relay.await.unwrap().unwrap();
}

#[tokio::test]
async fn serves_plain_http() {
    let (_server, rig) = rig(api_or_echo(), false, &[]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "url-rewrite": [r"^http://example\.test/ad _ reject-dict"],
    }))
    .await;
    let mut client = Client::plain(&rig, "example.test", 80).await;
    let answer = client.get("/ad").await;
    assert_eq!(
        (answer.status.as_u16(), answer.text().as_str()),
        (200, "{}")
    );
    assert_eq!(client.get("/x").await.text(), "example.test|/x||");
}

async fn declined(
    rig: &Rig,
    flow: concord_common::intercept::InterceptFlow,
    wire: &[u8],
) -> Vec<u8> {
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow);
    near.write_all(wire).await.unwrap();
    match tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .unwrap()
        .unwrap()
    {
        Offer::Declined { mut stream, head } => {
            let mut head = head.to_vec();
            let mut rest = vec![0u8; wire.len()];
            let read = tokio::time::timeout(
                Duration::from_millis(200),
                tokio::io::AsyncReadExt::read(&mut stream, &mut rest),
            )
            .await;
            if let Ok(Ok(read)) = read {
                head.extend_from_slice(&rest[..read]);
            }
            head
        }
        Offer::Taken | Offer::Serve(_) => panic!("the connection was taken"),
    }
}

fn unverifying_client(alpn: &[&str]) -> Arc<rustls::ClientConfig> {
    let provider = rustls::crypto::aws_lc_rs::default_provider();
    let mut config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify))
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|p| p.as_bytes().to_vec()).collect();
    Arc::new(config)
}

pub(crate) fn hello(name: &str, alpn: &[&str]) -> Vec<u8> {
    let mut conn = rustls::ClientConnection::new(
        unverifying_client(alpn),
        rustls::pki_types::ServerName::try_from(name.to_string()).unwrap(),
    )
    .unwrap();
    let mut out = Vec::new();
    conn.write_tls(&mut out).unwrap();
    out
}

#[derive(Debug)]
struct NoVerify;

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
        ]
    }
}

#[tokio::test]
async fn leaves_what_it_cannot_decrypt() {
    let (_server, rig) = decrypting_rig().await;

    let unlisted = hello("unlisted.test", &["http/1.1"]);
    assert_eq!(
        declined(&rig, flow("unlisted.test", 443), &unlisted).await,
        unlisted
    );
    let listed = flow("example.test", 443);
    let h2_only = hello("example.test", &["h2"]);
    assert_eq!(declined(&rig, listed.clone(), &h2_only).await, h2_only);
    let ssh = b"SSH-2.0-OpenSSH_9.9\r\n".to_vec();
    assert!(declined(&rig, listed, &ssh).await.starts_with(b"SSH-2.0"));
    assert!(
        rig.dialer.dialed().is_empty(),
        "no dial for a connection that is left alone"
    );
}

#[tokio::test]
async fn leaves_a_connection_its_server_fails() {
    let (_server, rig) = decrypting_rig().await;
    rig.dialer.reject("example.test");
    let wire = hello("example.test", &["http/1.1"]);
    assert_eq!(declined(&rig, flow("example.test", 443), &wire).await, wire);
    assert_eq!(rig.dialer.marks().len(), 0);

    let (server, rig) = self::rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    let wire = hello("example.test", &["http/1.1"]);
    assert_eq!(
        declined(&rig, flow("example.test", 443), &wire).await,
        wire,
        "the self-signed server fails verification"
    );
    drop(server);
}

#[tokio::test]
async fn reads_the_server_name_when_only_the_address_is_known() {
    let (_server, rig) = decrypting_rig().await;
    let address = Address::new("203.0.113.9", 443);
    let flow = flow_of(InboundKind::Tun, address);
    let engine = rig.mitm.engine().unwrap();
    assert!(
        !engine.match_tcp(&flow_of(
            InboundKind::Tun,
            Address::new("203.0.113.9", 8443)
        )),
        "a bare address off port 443 is not offered"
    );
    let mut client = Client::tls_flow(&rig, flow, "example.test", &["http/1.1"])
        .await
        .unwrap();
    assert_eq!(client.get("/p").await.text(), "example.test|/p||");
    let (dialed, _) = lock(&rig.dialer.flows)[0].clone();
    assert_eq!(
        (dialed.dst_ip, dialed.name),
        (
            Some("203.0.113.9".parse().unwrap()),
            FlowName::Sniffed {
                name: "example.test".into(),
                dialed: None
            }
        ),
        "the address is dialed with the name the client sent"
    );
    let unlisted = flow_of(InboundKind::Tun, Address::new("203.0.113.10", 443));
    let wire = hello("unlisted.test", &["http/1.1"]);
    assert_eq!(declined(&rig, unlisted, &wire).await, wire);
}

#[tokio::test]
async fn marks_and_keeps_what_decrypting_a_client_refused() {
    let (_server, rig) = decrypting_rig().await;

    let mut client = rig.client().await;
    client.get("/").await;
    assert_eq!(rig.dialer.marks(), vec![Some(ConnMark::Decrypted)]);
    assert_eq!(rig.dialer.steps(), vec![vec![ConnStep::TargetTls]]);

    let (near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    let empty = rustls::RootCertStore::empty();
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(empty)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("example.test").unwrap();
    let refused = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, near)
        .await;
    assert!(refused.is_err());
    drop(refused);
    let _ = tokio::time::timeout(Duration::from_secs(10), offer).await;
    assert!(eventually(|| rig.dialer.marks().len() == 2 && rig.dialer.marks()[1].is_some()).await);
    assert_eq!(rig.dialer.marks()[1], Some(ConnMark::Refused));

    let mut again = rig.client().await;
    assert_eq!(
        again.get("/p").await.text(),
        "example.test|/p||",
        "the host is still decrypted after a refusal"
    );
}

#[tokio::test]
async fn leaves_the_cores_own_connections_alone() {
    let (_server, rig) = decrypting_rig().await;
    let inner = flow_of(InboundKind::Inner, Address::new("example.test", 443));
    let wire = hello("example.test", &["http/1.1"]);
    assert_eq!(declined(&rig, inner, &wire).await, wire);
}

#[tokio::test]
async fn leaves_the_hosts_own_connections_alone() {
    let server = start_server(false, &[], api_or_echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({
        "enable": true,
        "hostname": ["listed.test"],
        "url-rewrite": [r"^http://other\.test/never _ reject"],
        "skip-server-cert-verify": true,
    }))
    .await;
    let engine = rig.mitm.engine().unwrap();
    for (host, port) in [
        ("listed.test", 443),
        ("listed.test", 80),
        ("other.test", 80),
    ] {
        let ordinary = flow_of(InboundKind::Http, Address::new(host, port));
        assert!(engine.match_tcp(&ordinary), "{host}:{port}");
        let mut own = ordinary.clone();
        own.meta.inbound.host = true;
        assert!(!engine.match_tcp(&own), "{host}:{port}");
    }
}

#[tokio::test]
async fn drops_quic_to_listed_hosts() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    let interceptor = rig.mitm.interceptor();
    assert!(interceptor.drop_quic(&flow("example.test", 443)));
    assert!(!interceptor.drop_quic(&flow("other.test", 443)));
    let by_address = flow_of(InboundKind::Tun, Address::new("203.0.113.9", 443));
    assert!(
        !interceptor.drop_quic(&by_address),
        "a bare address matches no host"
    );
    rig.config(json!({"enable": true, "hostname": ["example.test"], "auto-quic-block": false}))
        .await;
    assert!(!interceptor.drop_quic(&flow("example.test", 443)));
    rig.config(json!({"enable": true, "hostname": ["example.test"], "decrypt-tls": false}))
        .await;
    assert!(!interceptor.drop_quic(&flow("example.test", 443)));
}

#[tokio::test]
async fn offers_http2_to_clients_only_when_asked_and_reaches_servers_over_it() {
    let (server, rig) = rig(api_or_echo(), true, &["h2", "http/1.1"]).await;
    rig.config(decrypting(json!({
        "header-rewrite": [r"http-request ^https://example\.test header-add X-Added yes"],
    })))
    .await;
    let mut h1 = Client::tls(&rig, "example.test", 443, &["h2", "http/1.1"])
        .await
        .unwrap();
    assert_eq!(
        h1.alpn.as_deref(),
        Some(&b"http/1.1"[..]),
        "h2 is off for clients by default"
    );
    h1.get("/one").await;
    assert_eq!(
        server.requests()[0].version,
        http::Version::HTTP_2,
        "servers are offered h2 regardless"
    );

    rig.config(decrypting(json!({
        "h2": true,
        "header-rewrite": [r"http-request ^https://example\.test header-add X-Added yes"],
    })))
    .await;
    let mut h2 = Client::tls(&rig, "example.test", 443, &["h2", "http/1.1"])
        .await
        .unwrap();
    assert_eq!(h2.alpn.as_deref(), Some(&b"h2"[..]));
    let first = h2.get("/two").await;
    assert_eq!(first.text(), "example.test|/two|yes|");
    let before = server.connections.load(Ordering::SeqCst);
    let (a, b) = (
        h2.request("GET", "/a", &[], ""),
        h2.request("GET", "/b", &[], ""),
    );
    let Wire::H2(sender) = &mut h2.wire else {
        panic!("not h2")
    };
    let (mut left, mut right) = (sender.clone(), sender.clone());
    let (ra, rb) = tokio::join!(left.send_request(a), right.send_request(b));
    assert!(ra.unwrap().status().is_success() && rb.unwrap().status().is_success());
    assert_eq!(
        server.connections.load(Ordering::SeqCst),
        before,
        "streams share the one upstream connection"
    );
}

#[tokio::test]
async fn grpc_bodies_are_left_untouched() {
    let handler: Handler =
        Arc::new(|_| Reply::ok("ad ad").with("Content-Type", "application/grpc"));
    let (_server, rig) = rig(handler, true, &["h2"]).await;
    rig.config(decrypting(json!({
        "h2": true,
        "body-rewrite": [r"http-response ^https://example\.test/ ad world"],
    })))
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    assert_eq!(client.get("/svc").await.text(), "ad ad");
}

#[tokio::test]
async fn a_connection_dropped_before_decrypting_lists_as_plain() {
    let (_server, rig) = decrypting_rig().await;
    let (near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    let mut near = near;
    tokio::io::AsyncWriteExt::write_all(&mut near, &hello("example.test", &["http/1.1"]))
        .await
        .unwrap();
    drop(near);
    let _ = tokio::time::timeout(Duration::from_secs(10), offer).await;
    assert!(eventually(|| rig.dialer.marks() == vec![Some(ConnMark::Plain)]).await);
}

#[tokio::test]
async fn widens_a_bare_entry_to_a_port_it_sniffed_a_name_on() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test", "-skip.test"]}))
        .await;
    let engine = rig.mitm.engine().unwrap();
    let mut sniffed = flow_of(InboundKind::Tun, Address::new("203.0.113.7", 8443));
    sniffed.name.sniff_unnamed("example.test");
    assert!(engine.match_tcp(&sniffed));
    assert!(
        !engine.match_tcp(&flow("example.test", 8443)),
        "a bare entry covers 8443 only for a sniffed name"
    );
    sniffed.name = FlowName::Sniffed {
        name: "skip.test".into(),
        dialed: None,
    };
    assert!(!engine.match_tcp(&sniffed));
}

#[tokio::test]
async fn rewrites_plain_http_without_decrypting_tls() {
    let config = |decrypt: bool| {
        let mut config = json!({
            "enable": true,
            "hostname": ["example.test"],
            "url-rewrite": [r"^http://example\.test/ad _ reject-dict"],
        });
        if !decrypt {
            config["decrypt-tls"] = json!(false);
        }
        config
    };
    let server = start_server(false, &[], api_or_echo()).await;
    let without_ca = crate::testing::rig_without_ca(&server, None);
    without_ca.config(config(true)).await;
    let decrypt_off = rig_for(&server, None);
    decrypt_off.config(config(false)).await;
    for rig in [&without_ca, &decrypt_off] {
        let engine = rig.mitm.engine().unwrap();
        assert!(!engine.match_tcp(&flow("example.test", 443)));
        assert!(engine.match_tcp(&flow("example.test", 80)));
        let mut client = Client::plain(rig, "example.test", 80).await;
        let answer = client.get("/ad").await;
        assert_eq!(
            (answer.status.as_u16(), answer.text().as_str()),
            (200, "{}")
        );
        let wire = hello("example.test", &["http/1.1"]);
        assert_eq!(declined(rig, flow("example.test", 8443), &wire).await, wire);
    }
}

#[tokio::test]
async fn reads_plain_http_to_any_host_while_a_rule_acts_on_requests() {
    let server = start_server(false, &[], api_or_echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({"enable": true, "hostname": ["listed.test"]}))
        .await;
    let engine = rig.mitm.engine().unwrap();
    let ip = flow_of(InboundKind::Tun, Address::new("203.107.1.33", 80));
    assert!(!engine.match_tcp(&ip), "no rule, no reason to read it");
    assert!(!engine.match_tcp(&flow("other.test", 80)));

    rig.config(json!({
        "enable": true,
        "hostname": ["listed.test"],
        "url-rewrite": [
            r#"^http://203\.107\.1\.33/d "\r\nUser-Agent: httpdns[^\r\n]*\r\n" url-and-header reject-dict"#,
        ],
    })).await;
    let engine = rig.mitm.engine().unwrap();
    assert!(engine.match_tcp(&ip));
    assert!(engine.match_tcp(&flow("other.test", 80)));
    assert!(!engine.match_tcp(&flow("other.test", 443)));
    assert!(!engine.match_tcp(&flow("other.test", 8080)));
    let wire = b"SSH-2.0-OpenSSH_9.9\r\n".to_vec();
    assert_eq!(declined(&rig, ip.clone(), &wire).await, wire);
}

#[tokio::test]
async fn plain_http_leaves_an_excluded_host_alone() {
    let server = start_server(false, &[], api_or_echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({
        "enable": true,
        "hostname": ["-*.bank.test", "-203.0.113.9", "listed.test"],
        "url-rewrite": [r"^http://other\.test/never _ reject"],
    }))
    .await;
    let engine = rig.mitm.engine().unwrap();
    assert!(!engine.match_tcp(&flow("www.bank.test", 80)));
    assert!(!engine.match_tcp(&flow_of(InboundKind::Tun, Address::new("203.0.113.9", 80))));
    assert!(engine.match_tcp(&flow("other.test", 80)));
    assert!(engine.match_tcp(&flow_of(InboundKind::Tun, Address::new("203.0.113.10", 80))));
}

#[tokio::test]
async fn plain_http_to_an_unlisted_host_is_not_peeked_without_a_rule() {
    let server = start_server(false, &[], api_or_echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({"enable": true, "hostname": ["listed.test"]}))
        .await;
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let (_near, offer) = offer_on(
        rig.mitm.interceptor(),
        flow_of(InboundKind::Tun, Address::new("203.107.1.33", 80)),
    );
    let Offer::Declined { head, .. } = offer.await.unwrap() else {
        panic!("taken")
    };
    assert!(head.is_empty());
    assert_eq!(
        started.elapsed(),
        Duration::ZERO,
        "a peek waits for the first byte, so the clock would have moved"
    );
}

#[tokio::test]
async fn the_certificate_cache_follows_the_limit() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(
        json!({"enable": true, "hostname": ["example.test"], "limits": {"certificate-cache": 2}}),
    )
    .await;
    let ca = rig.mitm.authority().current().unwrap();
    for host in ["a.test", "b.test", "c.test"] {
        ca.issue_pem(host).unwrap();
    }
    assert_eq!(ca.cached_leaves(), 2);

    rig.mitm.authority().reload().unwrap();
    let reloaded = rig.mitm.authority().current().unwrap();
    for host in ["d.test", "e.test", "f.test"] {
        reloaded.issue_pem(host).unwrap();
    }
    assert_eq!(reloaded.cached_leaves(), 2);

    rig.mitm.generate_certificate().unwrap();
    let renewed = rig.mitm.authority().current().unwrap();
    for host in ["g.test", "h.test", "i.test"] {
        renewed.issue_pem(host).unwrap();
    }
    assert_eq!(renewed.cached_leaves(), 2);
}

#[tokio::test]
async fn sni_recheck_declines_tls_on_port_80_and_mismatched_ip_443() {
    let server = start_server(false, &[], api_or_echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({
        "enable": true,
        "url-rewrite": [r"^http://example\.test/ad _ reject"],
    }))
    .await;
    let (mut near, offer) = offer_on(
        rig.mitm.interceptor(),
        flow_of(InboundKind::Tun, Address::new("example.test", 80)),
    );
    let sni_hello = hello("example.test", &[]);
    near.write_all(&sni_hello).await.unwrap();
    let Offer::Declined { head, .. } = offer.await.unwrap() else {
        panic!("TLS on port 80 with empty hostlist must be declined after SNI recheck");
    };
    assert_eq!(head, sni_hello);

    rig.config(json!({
        "enable": true,
        "hostname": ["allowed.a.test"],
    }))
    .await;
    let (mut near, offer) = offer_on(
        rig.mitm.interceptor(),
        flow_of(InboundKind::Tun, Address::new("203.0.113.10", 443)),
    );
    let other_hello = hello("other.a.test", &[]);
    near.write_all(&other_hello).await.unwrap();
    let Offer::Declined { head, .. } = offer.await.unwrap() else {
        panic!("IP:443 with non-matching SNI must be declined");
    };
    assert_eq!(head, other_hello);
}

#[tokio::test]
async fn a_full_body_buffer_passes_bodies_on() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(decrypting(json!({
        "body-rewrite": [r#"http-response ^https://example\.test/api "\"ad\":true" "\"ad\":false""#],
        "limits": {"max-body-size": 1024, "body-buffer": 9216},
    }))).await;
    let bodies = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    let mut client = rig.client().await;
    let _rest = leave_free(&bodies, 1024).await;
    let taken = bodies.try_acquire(1024).unwrap();
    assert_eq!(
        client.get("/api").await.text(),
        r#"{"ad":true,"items":[]}"#,
        "with the buffer full"
    );
    drop(taken);
    assert_eq!(
        client.get("/api").await.text(),
        r#"{"ad":false,"items":[]}"#
    );
    assert!(
        bodies.try_acquire(1024).is_some(),
        "the exchange gave its room back"
    );
}

#[tokio::test]
async fn speaks_http2_with_clients_when_asked_and_rewrites_its_bodies() {
    let handler: Handler = Arc::new(|seen| {
        let added = seen
            .headers
            .get("x-added")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        Reply::ok(&format!(r#"{{"ad":true,"added":"{added}"}}"#))
            .with("Content-Type", "application/json")
    });
    let (server, rig) = rig(handler, true, &["h2", "http/1.1"]).await;
    rig.config(decrypting(json!({
        "h2": true,
        "header-rewrite": [r"http-request ^https://example\.test header-add X-Added yes"],
        "body-rewrite": [r#"http-response ^https://example\.test/api "\"ad\":true" "\"ad\":false""#],
    }))).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    assert_eq!(client.alpn.as_deref(), Some(&b"h2"[..]));
    assert_eq!(
        client.get("/api").await.text(),
        r#"{"ad":false,"added":"yes"}"#
    );
    assert_eq!(server.requests()[0].version, http::Version::HTTP_2);
}

fn upgrading_service() -> Service {
    Arc::new(|mut request| {
        Box::pin(async move {
            if request.version() != http::Version::HTTP_11 {
                return http::Response::builder()
                    .status(505)
                    .body(full_body(format!("upgrade over {:?}", request.version())))
                    .unwrap();
            }
            let upgrade = hyper::upgrade::on(&mut request);
            tokio::spawn(async move {
                let Ok(upgraded) = upgrade.await else { return };
                let mut io = hyper_util::rt::TokioIo::new(upgraded);
                let mut line = Vec::new();
                while let Ok(byte) = io.read_u8().await {
                    line.push(byte);
                    if byte == b'\n' {
                        break;
                    }
                }
                let mut echoed = b"echo ".to_vec();
                echoed.extend_from_slice(&line);
                let _ = io.write_all(&echoed).await;
            });
            http::Response::builder()
                .status(101)
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .body(full_body(""))
                .unwrap()
        })
    })
}

#[tokio::test]
async fn sends_an_upgrade_over_http1_to_a_server_that_speaks_http2() {
    let server = start_service(&["h2", "http/1.1"], upgrading_service()).await;
    let rig = rig_for(&server, None);
    rig.config(decrypting(json!({"h2": true}))).await;
    let (mut tls, offer) = rig.websocket().await;
    tls.write_all(b"ping\n").await.unwrap();
    let mut echoed = [0u8; 10];
    tls.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"echo ping\n");
    drop(tls);
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .expect("the offer did not end once the WebSocket closed")
        .unwrap();
    assert!(matches!(outcome, Offer::Taken));
}

#[tokio::test]
async fn carries_http2_streams_large_bodies_and_cancellations() {
    use futures_util::StreamExt;
    use http_body_util::{BodyExt, StreamBody};
    use sha2::{Digest, Sha256};

    const LARGE: usize = 16 << 20;
    let large: bytes::Bytes = b"0123456789abcdef".repeat(LARGE / 16).into();
    let (abandoned_tx, abandoned) = tokio::sync::oneshot::channel::<()>();
    let abandoned_tx = Arc::new(std::sync::Mutex::new(Some(abandoned_tx)));
    let service: Service = {
        let large = large.clone();
        Arc::new(move |request| {
            let (large, abandoned_tx) = (large.clone(), abandoned_tx.clone());
            Box::pin(async move {
                match request.uri().path() {
                    "/large" => http::Response::builder()
                        .header("Content-Length", large.len())
                        .body(full_body(large))
                        .unwrap(),
                    "/hang" => {
                        let (tx, rx) = tokio::sync::mpsc::channel::<
                            Result<hyper::body::Frame<bytes::Bytes>, std::io::Error>,
                        >(1);
                        tx.send(Ok(hyper::body::Frame::data(bytes::Bytes::from_static(
                            b"x",
                        ))))
                        .await
                        .unwrap();
                        tokio::spawn(async move {
                            tx.closed().await;
                            if let Some(abandoned) = lock(&abandoned_tx).take() {
                                let _ = abandoned.send(());
                            }
                        });
                        let stream = tokio_stream_from(rx);
                        http::Response::builder()
                            .body(BodyExt::boxed(StreamBody::new(stream)))
                            .unwrap()
                    }
                    _ => {
                        let n = request
                            .uri()
                            .query()
                            .unwrap_or_default()
                            .trim_start_matches("n=")
                            .to_string();
                        http::Response::builder().body(full_body(n)).unwrap()
                    }
                }
            })
        })
    };
    let server = start_service(&["h2"], service).await;
    let rig = rig_for(&server, None);
    rig.config(decrypting(json!({"h2": true}))).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    assert_eq!(client.get("/?n=warm").await.text(), "warm");

    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let sender = sender.clone();
    let streams = (0..20).map(|n| {
        let mut sender = sender.clone();
        let request = client.request("GET", &format!("/?n={n}"), &[], "");
        async move {
            let response = sender.send_request(request).await.unwrap();
            assert_eq!(response.version(), http::Version::HTTP_2);
            let body = response.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, n.to_string().as_bytes(), "stream {n}");
        }
    });
    futures_util::future::join_all(streams).await;

    let answer = client.get("/large").await;
    assert_eq!(answer.header("content-length"), LARGE.to_string());
    assert_eq!(
        Sha256::digest(&answer.body),
        Sha256::digest(&large),
        "{} bytes",
        answer.body.len()
    );

    let mut sender = sender;
    let hung = sender
        .send_request(client.request("GET", "/hang", &[], ""))
        .await
        .unwrap();
    let mut body = hung.into_body().into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), &b"x"[..]);
    drop(body);
    tokio::time::timeout(Duration::from_secs(10), abandoned)
        .await
        .expect("the server never saw the stream cancelled")
        .unwrap();
    assert_eq!(
        server.connections.load(Ordering::SeqCst),
        1,
        "the streams were multiplexed upstream"
    );
}

fn tokio_stream_from<T: Send + 'static>(
    mut rx: tokio::sync::mpsc::Receiver<T>,
) -> impl futures_util::Stream<Item = T> + Send + 'static {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[tokio::test]
async fn leaves_grpc_as_it_is() {
    use http_body_util::{BodyExt, StreamBody};

    const MESSAGE: &[u8] = b"\x00\x00\x00\x00\x02ad";
    let received = Arc::new(std::sync::Mutex::new(Vec::new()));
    let service: Service = {
        let received = received.clone();
        Arc::new(move |request| {
            let received = received.clone();
            Box::pin(async move {
                let body = request.into_body().collect().await.unwrap().to_bytes();
                *lock(&received) = body.to_vec();
                let mut trailers = http::HeaderMap::new();
                trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
                let frames = futures_util::stream::iter([
                    Ok(hyper::body::Frame::data(bytes::Bytes::from_static(MESSAGE))),
                    Ok(hyper::body::Frame::trailers(trailers)),
                ]);
                http::Response::builder()
                    .header("Content-Type", "application/grpc")
                    .body(StreamBody::new(frames).boxed())
                    .unwrap()
            })
        })
    };
    let server = start_service(&["h2"], service).await;
    let rig = rig_for(&server, None);
    rig.config(decrypting(json!({
        "h2": true,
        "body-rewrite": [
            r"http-request ^https://example\.test ad ok",
            r"http-response ^https://example\.test ad ok",
        ],
    })))
    .await;
    let client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = http::Request::builder()
        .method("POST")
        .uri("https://example.test/svc/Method")
        .header("Content-Type", "application/grpc")
        .header("TE", "trailers")
        .body(http_body_util::Full::new(bytes::Bytes::from_static(
            MESSAGE,
        )))
        .unwrap();
    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let response = sender.clone().send_request(request).await.unwrap();
    let collected = response.into_body().collect().await.unwrap();
    let trailers = collected.trailers().cloned().unwrap_or_default();
    assert_eq!(&collected.to_bytes()[..], MESSAGE);
    assert_eq!(lock(&received).as_slice(), MESSAGE);
    assert_eq!(trailers.get("grpc-status").unwrap(), "0");
}

/// CPU time this process has used.
fn cpu_us() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("Linux only");
    let fields: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap()
        .split_whitespace()
        .collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    ticks * 10_000
}

/// What reading plain HTTP on port 80 costs once a rule acts on requests, run on the Linux VM:
/// `cargo test -p concord-mitm --release plain_http_cost -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement, run by hand on the Linux VM"]
async fn plain_http_cost() {
    let rounds: usize = std::env::var("MM_ROUNDS").map_or(5000, |n| n.parse().unwrap());
    let server = start_server(false, &[], api_or_echo()).await;
    let plain = rig_for(&server, None);
    plain
        .config(json!({"enable": true, "hostname": ["listed.test"]}))
        .await;
    let ruled = rig_for(&server, None);
    ruled
        .config(json!({
            "enable": true,
            "hostname": ["listed.test"],
            "url-rewrite": [r"^http://other\.test/never _ reject"],
        }))
        .await;
    let ssh = b"SSH-2.0-OpenSSH_9.9\r\n";

    let peek = |rig: &Rig| {
        let interceptor = rig.mitm.interceptor();
        async move {
            let (mut near, offer) = offer_on(interceptor, flow("other.test", 80));
            near.write_all(ssh).await.unwrap();
            assert!(matches!(offer.await.unwrap(), Offer::Declined { .. }));
        }
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "a loopback relay standing in for the core's, not a proxied socket"
    )]
    async fn relayed_get(rig: &Rig, server: std::net::SocketAddr) {
        let (near, offer) = offer_on(rig.mitm.interceptor(), flow("other.test", 80));
        let relay = tokio::spawn(async move {
            let Offer::Declined { stream, head } = offer.await.unwrap() else {
                panic!("taken")
            };
            let mut stream = concord_common::PeekedStream::new(head, stream);
            let mut upstream = tokio::net::TcpStream::connect(server).await.unwrap();
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
        });
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(near))
                .await
                .unwrap();
        let conn = tokio::spawn(conn);
        let request = http::Request::get("/x")
            .header("Host", "other.test")
            .body(http_body_util::Empty::<bytes::Bytes>::new())
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        use http_body_util::BodyExt;
        response.into_body().collect().await.unwrap();
        drop(sender);
        let _ = conn.await;
        let _ = relay.await;
    }
    async fn engine_get(rig: &Rig) {
        let mut client = Client::plain(rig, "other.test", 80).await;
        assert_eq!(client.get("/x").await.status.as_u16(), 200);
    }

    for (name, per) in [("connection, not HTTP", true), ("HTTP request", false)] {
        let mut arms = Vec::new();
        for (arm, rig) in [("no rule", &plain), ("a rule", &ruled)] {
            let started = cpu_us();
            let wall = std::time::Instant::now();
            for _ in 0..rounds {
                match (per, arm) {
                    (true, _) => peek(rig).await,
                    (false, "no rule") => relayed_get(rig, server.addr).await,
                    (false, _) => engine_get(rig).await,
                }
            }
            let us = (cpu_us() - started) as f64 / rounds as f64;
            println!(
                "MM-COST {name} | {arm}: {us:.1} CPU-us each, {:.1} us wall",
                wall.elapsed().as_micros() as f64 / rounds as f64
            );
            arms.push(us);
        }
        println!("MM-COST {name} | added: {:.1} CPU-us", arms[1] - arms[0]);
    }
}

/// What a head condition and a whole-head rewrite cost a request over a plain header rewrite,
/// run on the Linux VM: `cargo test -p concord-mitm --release head_rewrite_cost -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement, run by hand on the Linux VM"]
async fn head_rewrite_cost() {
    let rounds: usize = std::env::var("MM_ROUNDS").map_or(5000, |n| n.parse().unwrap());
    let server = start_server(false, &[], api_or_echo()).await;
    let arms = [
        (
            "plain",
            vec![
                r"http-request ^http://example\.test/ header-add X-Added yes",
                r"http-response ^http://example\.test/ header-add X-Seen yes",
            ],
        ),
        (
            "request-head, response-head",
            vec![
                r"http-request ^http://example\.test/ request-head ^GET\s header-add X-Added yes",
                r"http-response ^http://example\.test/ response-head ^HTTP/\S+\s200\s header-add X-Seen yes",
            ],
        ),
        (
            "header-text-replace",
            vec![
                r#"http-request ^http://example\.test/ header-text-replace "^GET /x " "GET /y ""#,
                r#"http-response ^http://example\.test/ header-text-replace "(\r\n)X-Upstream: yes" "${1}X-Seen: yes""#,
            ],
        ),
    ];
    let mut costs = Vec::new();
    for (name, lines) in arms {
        let rig = rig_for(&server, None);
        let errors = rig
            .config(json!({
                "enable": true,
                "hostname": ["example.test"],
                "header-rewrite": lines,
            }))
            .await;
        assert!(errors.is_empty(), "{errors:?}");
        let mut client = Client::plain(&rig, "example.test", 80).await;
        assert_eq!(client.get("/x").await.header("x-seen"), "yes");
        let started = cpu_us();
        let wall = std::time::Instant::now();
        for _ in 0..rounds {
            assert_eq!(client.get("/x").await.status.as_u16(), 200);
        }
        let us = (cpu_us() - started) as f64 / rounds as f64;
        println!(
            "MM-COST {name}: {us:.1} CPU-us each, {:.1} us wall",
            wall.elapsed().as_micros() as f64 / rounds as f64
        );
        costs.push(us);
    }
    println!(
        "MM-COST added: conditions {:.1}, whole head {:.1} CPU-us",
        costs[1] - costs[0],
        costs[2] - costs[0]
    );
}

/// Takes requests on one connection and answers each with `ok`; `closed` is set once the
/// connection ends.
#[allow(
    clippy::disallowed_methods,
    reason = "a loopback origin outside the core"
)]
async fn keep_alive_origin() -> (std::net::SocketAddr, Arc<std::sync::atomic::AtomicBool>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = closed.clone();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(count) => seen.extend_from_slice(&buf[..count]),
            }
            while let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                seen.drain(..end + 4);
                let _ = stream
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                    .await;
            }
        }
        flag.store(true, Ordering::SeqCst);
    });
    (addr, closed)
}

#[tokio::test]
async fn the_upstream_of_a_session_still_open_closes_when_the_engine_stops() {
    let (_server, rig) = rig(api_or_echo(), false, &[]).await;
    let tracker = tokio_util::task::TaskTracker::new();
    let stop = tokio_util::sync::CancellationToken::new();
    rig.config_on(
        json!({
            "enable": true,
            "hostname": ["example.test"],
            "url-rewrite": [r"^http://example\.test/ad _ reject-dict"],
        }),
        concord_common::Tasks::current(tracker.clone(), stop.clone()),
    )
    .await;
    let (origin, closed) = keep_alive_origin().await;
    rig.dialer.route("example.test", origin);
    let mut client = Client::plain(&rig, "example.test", 80).await;
    assert_eq!(client.get("/x").await.text(), "ok");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!closed.load(Ordering::SeqCst));

    stop.cancel();
    tracker.close();
    tokio::time::timeout(Duration::from_secs(2), tracker.wait())
        .await
        .expect("the session's tasks outlived the stop");
    assert!(eventually(|| closed.load(Ordering::SeqCst)).await);
    drop(client);
}

#[tokio::test]
async fn an_h2_stream_held_on_its_upstream_ends_when_the_client_leaves() {
    use http_body_util::{BodyExt, StreamBody};

    let service: Service = Arc::new(|_request| {
        Box::pin(async move {
            let held = futures_util::stream::pending::<
                Result<hyper::body::Frame<bytes::Bytes>, std::io::Error>,
            >();
            http::Response::builder()
                .body(StreamBody::new(held).boxed())
                .unwrap()
        })
    });
    let server = start_service(&["h2"], service).await;
    let rig = rig_for(&server, None);
    let tracker = tokio_util::task::TaskTracker::new();
    rig.config_on(
        decrypting(json!({
            "h2": true,
        })),
        concord_common::Tasks::current(tracker.clone(), Default::default()),
    )
    .await;
    let client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let request = client.request("GET", "/held", &[], "");
    let response =
        tokio::time::timeout(Duration::from_secs(5), sender.clone().send_request(request))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(response.status(), 200);
    assert!(!tracker.is_empty());

    drop(response);
    drop(client);
    tracker.close();
    tokio::time::timeout(Duration::from_secs(2), tracker.wait())
        .await
        .expect("a stream outlived its client");
}

#[tokio::test]
async fn a_relay_ends_when_its_ca_is_retired() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let tracker = tokio_util::task::TaskTracker::new();
    rig.config_on(
        decrypting(json!({})),
        concord_common::Tasks::current(tracker.clone(), Default::default()),
    )
    .await;
    let (mut tls, _offer) = rig.websocket().await;
    tls.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    tls.read_exact(&mut echoed).await.unwrap();

    rig.mitm.generate_certificate().unwrap();
    let mut rest = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), tls.read(&mut rest)).await;
    assert!(
        matches!(read, Ok(Ok(0) | Err(_))),
        "the relay outlived its CA: {read:?}"
    );
    tracker.close();
    tokio::time::timeout(Duration::from_secs(2), tracker.wait())
        .await
        .expect("the session's tasks outlived its CA");
}

#[tokio::test(start_paused = true)]
async fn a_body_holding_budget_does_not_queue_for_more() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    let core = rig.mitm.engine().unwrap().core.clone();
    let pool = core.shared.bodies.clone();
    let mut lease = crate::body_pool::BodyLease::empty(pool.clone());
    assert!(lease.ensure(8));
    let _full = pool.try_acquire(pool.limit() - 8).unwrap();
    let session = crate::session::Session::new(
        core,
        crate::session::Scheme::Http,
        "example.test".into(),
        flow("example.test", 80),
    );
    let before = tokio::time::Instant::now();
    let refused = session
        .top_up_body_lease(
            &mut lease,
            "example.test",
            crate::body::Coding::Identity,
            Some(64),
            1024,
        )
        .await;
    assert_eq!((refused, lease.accounted()), (false, 8));
    assert_eq!(before.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn a_finished_session_ends_the_tasks_that_still_hold_it() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let tracker = tokio_util::task::TaskTracker::new();
    rig.config_on(
        json!({"enable": true, "hostname": ["example.test"]}),
        concord_common::Tasks::current(tracker.clone(), Default::default()),
    )
    .await;
    let core = rig.mitm.engine().unwrap().core.clone();
    let session = crate::session::Session::new(
        core,
        crate::session::Scheme::Http,
        "example.test".into(),
        flow("example.test", 80),
    );
    let holder = session.clone();
    session.spawn_relay(async move {
        let _session = holder;
        std::future::pending::<()>().await
    });
    let (client, server) = tokio::io::duplex(64);
    drop(client);
    let retired = tokio_util::sync::CancellationToken::new();
    retired.cancel();
    session.serve_until_retired(server, false, &retired).await;
    drop(session);

    tracker.close();
    tokio::time::timeout(Duration::from_secs(2), tracker.wait())
        .await
        .expect("a task holding the session outlived it");
}

/// Polls the session for a few turns of the runtime, during which it must not end.
async fn keeps_serving(mut serving: std::pin::Pin<&mut impl Future<Output = ()>>) {
    for _ in 0..8 {
        tokio::select! {
            biased;
            () = &mut serving => panic!("the session ended"),
            () = tokio::task::yield_now() => {}
        }
    }
}

#[test]
fn a_request_accepted_as_the_session_goes_idle_is_still_answered() {
    let mut builder = tokio::runtime::Builder::new_current_thread();
    builder.enable_all().start_paused(true);
    // The engine's tasks have a runtime of their own, so that an h2 stream is first
    // polled only when the test drives it.
    let streams = builder.build().unwrap();
    let main = builder.build().unwrap();
    let (_server, rig) = main.block_on(rig(api_or_echo(), true, &["h2"]));
    main.block_on(rig.config_on(
        json!({
            "enable": true,
            "hostname": ["example.test"],
            "map-local": [r#"^http://example\.test/local data-type=text data="mocked""#],
        }),
        concord_common::Tasks::new(
            Default::default(),
            Default::default(),
            streams.handle().clone(),
        ),
    ));
    let session = crate::session::Session::new(
        rig.mitm.engine().unwrap().core.clone(),
        crate::session::Scheme::Http,
        "example.test".into(),
        flow("example.test", 80),
    );
    let (client, server) = tokio::io::duplex(1 << 16);
    let mut serving = std::pin::pin!(session.serve(server, true));
    // The sender is kept: dropping it would close the connection from the client's side.
    let (_sender, answer) = main.block_on(async {
        let (mut sender, connection) = hyper::client::conn::http2::handshake(
            hyper_util::rt::TokioExecutor::new(),
            hyper_util::rt::TokioIo::new(client),
        )
        .await
        .unwrap();
        tokio::spawn(connection);
        keeps_serving(serving.as_mut()).await;
        let request = http::Request::get("http://example.test/local")
            .body(http_body_util::Full::<bytes::Bytes>::default())
            .unwrap();
        let response = sender.send_request(request);
        let answer = tokio::spawn(async {
            let body = response.await.unwrap().into_body();
            http_body_util::BodyExt::collect(body)
                .await
                .unwrap()
                .to_bytes()
        });
        keeps_serving(serving.as_mut()).await;
        tokio::time::advance(Duration::from_secs(60)).await;
        keeps_serving(serving.as_mut()).await;
        (sender, answer)
    });
    // The request's end is timed on this clock, which has to agree with the session's.
    streams.block_on(tokio::time::advance(Duration::from_secs(60)));
    for _ in 0..8 {
        streams.block_on(tokio::task::yield_now());
        main.block_on(keeps_serving(serving.as_mut()));
    }
    assert!(answer.is_finished(), "the request was not answered");
    assert_eq!(main.block_on(answer).unwrap(), "mocked");
}

fn section(rewrite: &str) -> serde_json::Value {
    decrypting(json!({
        "h2": true,
        "url-rewrite": [format!(r"^https://example\.test/{rewrite} _ reject")],
    }))
}

fn closed(client: &Client) -> bool {
    match &client.wire {
        Wire::H1(sender) => sender.is_closed(),
        Wire::H2(sender) => sender.is_closed(),
    }
}

fn held_origin() -> (Service, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    let (entered, release) = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let service: Service = {
        let (entered, release) = (entered.clone(), release.clone());
        Arc::new(move |_request| {
            let (entered, release) = (entered.clone(), release.clone());
            Box::pin(async move {
                entered.notify_one();
                release.notified().await;
                http::Response::builder().body(full_body("done")).unwrap()
            })
        })
    };
    (service, entered, release)
}

#[tokio::test]
async fn a_replaced_engine_closes_its_idle_sessions_and_is_dropped() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(section("a")).await;
    let old = Arc::downgrade(&rig.mitm.engine().unwrap().core);
    let mut client = rig.client().await;
    assert_eq!(client.get("/x").await.status, 200);

    rig.config(section("b")).await;
    assert!(eventually(|| closed(&client)).await);
    assert!(eventually(|| old.upgrade().is_none()).await);
}

#[tokio::test]
async fn an_apply_of_the_same_section_leaves_the_sessions_open() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(section("a")).await;
    let old = Arc::downgrade(&rig.mitm.engine().unwrap().core);
    let mut client = rig.client().await;
    assert_eq!(client.get("/x").await.status, 200);

    rig.config(section("a")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!closed(&client));
    assert_eq!(client.get("/y").await.status, 200);
    assert!(old.upgrade().is_some());
}

#[tokio::test]
async fn turning_mitm_off_closes_the_idle_sessions() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(section("a")).await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/x").await.status, 200);

    rig.config(json!({"enable": false})).await;
    assert!(eventually(|| closed(&client)).await);
}

#[tokio::test]
async fn a_request_under_way_when_its_engine_is_replaced_is_answered_in_full() {
    let (service, entered, release) = held_origin();
    let server = start_service(&["http/1.1"], service).await;
    let rig = rig_for(&server, None);
    rig.config(section("a")).await;
    let mut client = rig.client().await;
    let request = client.request("GET", "/slow", &[], "");
    let pending = tokio::spawn(async move {
        let answer = client.send(request).await;
        (client, answer)
    });
    entered.notified().await;

    rig.config(section("b")).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    release.notify_one();
    let (client, answer) = pending.await.unwrap();
    assert_eq!(answer.unwrap().text(), "done");
    assert!(eventually(|| closed(&client)).await);
}

#[tokio::test]
async fn an_h2_client_of_a_replaced_engine_gets_goaway_and_its_open_stream_finishes() {
    use http_body_util::BodyExt;

    let (service, entered, release) = held_origin();
    let server = start_service(&["h2"], service).await;
    let rig = rig_for(&server, None);
    rig.config(section("a")).await;
    let client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let get = |path: &str| client.request("GET", path, &[], "");
    let mut first = sender.clone();
    let slow = get("/slow");
    let open = tokio::spawn(async move { first.send_request(slow).await });
    entered.notified().await;

    rig.config(section("b")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let refused = tokio::time::timeout(
        Duration::from_secs(2),
        sender.clone().send_request(get("/next")),
    )
    .await
    .expect("a new stream after GOAWAY hung");
    assert!(refused.is_err(), "a stream opened after GOAWAY was served");

    release.notify_one();
    let response = open.await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&body[..], b"done");
    assert!(eventually(|| closed(&client)).await);
}

#[tokio::test]
async fn a_websocket_keeps_its_replaced_engine_until_it_closes() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(section("a")).await;
    let old = Arc::downgrade(&rig.mitm.engine().unwrap().core);
    let (mut tls, _offer) = rig.websocket().await;

    rig.config(section("b")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    tls.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    tls.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    assert!(old.upgrade().is_some());

    drop(tls);
    assert!(eventually(|| old.upgrade().is_none()).await);
}

#[tokio::test]
async fn an_address_token_leaves_a_connection_with_no_name_but_its_address() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(
        json!({"enable": true, "hostname": ["-<ip-address>, *"], "skip-server-cert-verify": true}),
    )
    .await;
    let bare = flow_of(InboundKind::Tun, Address::new("203.0.113.9", 443));
    let wire = hello("203.0.113.9", &["http/1.1"]);
    assert_eq!(declined(&rig, bare.clone(), &wire).await, wire);

    let mut client = Client::tls_flow(&rig, bare, "example.test", &["http/1.1"])
        .await
        .unwrap();
    assert_eq!(client.get("/p").await.text(), "example.test|/p||");
}

#[tokio::test]
async fn a_disabled_hostname_is_taken_out_of_the_list_as_written() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["a.test, b.test, *.c.test"],
            "hostname-disabled": ["b.test, x.c.test"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let engine = rig.mitm.engine().unwrap();
    assert!(engine.match_tcp(&flow("a.test", 443)));
    assert!(!engine.match_tcp(&flow("b.test", 443)));
    assert!(
        engine.match_tcp(&flow("x.c.test", 443)),
        "only an entry written the same is taken out"
    );
}

#[tokio::test]
async fn header_rewrite_comes_before_the_url_rewrite_as_in_surge() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let errors = rig
        .config(decrypting(json!({
            "url-rewrite": [r"^https://example\.test/old https://example.test/new"],
            "header-rewrite": [r"http-request ^https://example\.test/old header-add X-Added yes"],
        })))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    assert_eq!(
        client.get("/old").await.text(),
        "example.test|/new|yes|",
        "the header rewrite matched the URL the client asked for"
    );
}

#[test]
fn leaf_signing_times_out_when_the_blocking_pool_is_full() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
        let errors = rig.config(decrypting(json!({}))).await;
        assert!(errors.is_empty(), "{errors:?}");
        let ca = rig.mitm.authority().current().unwrap();

        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let blocker = tokio::task::spawn_blocking(move || {
            let _ = entered_tx.send(());
            let _ = release_rx.recv();
        });
        entered_rx.await.unwrap();

        let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
        near.write_all(&hello("example.test", &["http/1.1"]))
            .await
            .unwrap();
        assert!(
            eventually(|| ca.inflight_len() == 1).await,
            "offer_tls should reach leaf signing"
        );

        tokio::time::pause();
        tokio::time::advance(crate::engine::ACCEPT_TIMEOUT + Duration::from_millis(100)).await;
        for _ in 0..16 {
            if offer.is_finished() {
                break;
            }
            tokio::task::yield_now().await;
        }
        tokio::time::resume();
        assert!(
            offer.is_finished(),
            "offer_tls hung past ACCEPT_TIMEOUT while blocking pool was full"
        );
        let outcome = offer.await.unwrap();
        assert!(matches!(outcome, Offer::Taken));
        assert_eq!(rig.dialer.marks(), vec![Some(ConnMark::Plain)]);

        drop(release_tx);
        blocker.await.unwrap();
        assert!(eventually(|| ca.inflight_len() == 0).await);
        assert_eq!(ca.cached_leaves(), 1);

        let mut client = rig.client().await;
        assert_eq!(client.get("/ok").await.text(), "example.test|/ok||");
    });
}

#[tokio::test]
async fn request_permits_release_before_long_streaming_response_ends() {
    use bytes::Bytes;
    use http_body_util::BodyExt;
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::task::{Context, Poll};

    struct ChanBody(Mutex<tokio::sync::mpsc::Receiver<Bytes>>);
    impl hyper::body::Body for ChanBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, std::io::Error>>> {
            lock(&self.0)
                .poll_recv(cx)
                .map(|opt| opt.map(|chunk| Ok(hyper::body::Frame::data(chunk))))
        }
    }

    let (req_seen_tx, req_seen_rx) = tokio::sync::oneshot::channel::<Bytes>();
    let req_seen_tx = Arc::new(Mutex::new(Some(req_seen_tx)));
    let (stream_tx, stream_rx) = tokio::sync::mpsc::channel::<Bytes>(2);
    let stream_rx = Arc::new(Mutex::new(Some(stream_rx)));

    let service: Service = Arc::new(move |request| {
        let req_seen_tx = Arc::clone(&req_seen_tx);
        let stream_rx = Arc::clone(&stream_rx);
        Box::pin(async move {
            let path = request.uri().path().to_string();
            let body = request.into_body().collect().await.unwrap().to_bytes();
            if path == "/stream" {
                if let Some(tx) = lock(&req_seen_tx).take() {
                    let _ = tx.send(body);
                }
                let rx = lock(&stream_rx)
                    .take()
                    .expect("stream endpoint called once");
                return http::Response::builder()
                    .status(200)
                    .body(ChanBody(Mutex::new(rx)).boxed())
                    .unwrap();
            }
            http::Response::builder()
                .status(200)
                .body(full_body(body))
                .unwrap()
        })
    });

    let server = start_service(&["http/1.1"], service).await;
    let rig = rig_for(&server, None);
    rig.config(decrypting(json!({
        "body-rewrite": [r"http-request ^https://example\.test/ a A"],
        "limits": {"max-body-size": 64, "body-buffer": 8192},
    })))
    .await;

    let bodies = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    let payload = "a".repeat(40);
    let expected = "A".repeat(40);

    let mut client1 = rig.client().await;
    let mut client2 = rig.client().await;
    let _ballast = leave_free(&bodies, 96).await;

    // 1. Exchange 1 sends a 40-byte rewritten request and receives an open streaming response.
    let length = payload.len().to_string();
    let req1 = client1.request("POST", "/stream", &[("Content-Length", &length)], &payload);
    let Wire::H1(ref mut sender1) = client1.wire else {
        panic!("expected h1");
    };
    stream_tx.send(Bytes::from_static(b"part1-")).await.unwrap();
    let mut resp1 = sender1.send_request(req1).await.unwrap();
    assert_eq!(resp1.status(), http::StatusCode::OK);
    let seen = req_seen_rx.await.unwrap();
    assert_eq!(&seen[..], expected.as_bytes());
    let first_chunk = resp1
        .body_mut()
        .frame()
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert_eq!(&first_chunk[..], b"part1-");

    // 2. While Exchange 1's streaming response is STILL OPEN AND PAUSED, its 40-byte request
    //    permits MUST already be released so Exchange 2 rewrites immediately without BODY_WAIT.
    assert!(
        eventually(|| bodies.available_permits() == 96).await,
        "request permits must be released once request send completes, not held until streaming response ends (used={})",
        bodies.used()
    );
    let req2 = client2.request("POST", "/second", &[("Content-Length", &length)], &payload);
    let answer2 = tokio::time::timeout(Duration::from_secs(2), client2.send(req2))
        .await
        .expect(
            "second exchange must not stall on BODY_WAIT while first streaming response is open",
        )
        .unwrap();
    assert_eq!(answer2.text(), expected);

    // 3. Finish Exchange 1's streaming response cleanly.
    stream_tx.send(Bytes::from_static(b"part2")).await.unwrap();
    drop(stream_tx);
    let tail = resp1.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(&tail[..], b"part2");
    assert_eq!(bodies.available_permits(), 96);
}

/// The engine's end of an offered connection, publishing how many bytes the engine had read
/// each time it found nothing more to read.
struct Watched {
    inner: tokio::io::DuplexStream,
    read: usize,
    waiting: tokio::sync::watch::Sender<Option<usize>>,
}

impl tokio::io::AsyncRead for Watched {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        if polled.is_pending() {
            let read = self.read;
            self.waiting.send_replace(Some(read));
        } else {
            self.read += buf.filled().len() - before;
        }
        polled
    }
}

impl tokio::io::AsyncWrite for Watched {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl concord_common::Stream for Watched {}

/// An offer of `flow`, with the bytes read when its engine last waited for more.
fn offer_watched(
    rig: &Rig,
    flow: concord_common::intercept::InterceptFlow,
) -> (
    tokio::io::DuplexStream,
    tokio::sync::watch::Receiver<Option<usize>>,
    tokio::task::JoinHandle<Offer>,
) {
    let (near, inner) = tokio::io::duplex(1 << 20);
    let (waiting, waits) = tokio::sync::watch::channel(None);
    let far = Watched {
        inner,
        read: 0,
        waiting,
    };
    let interceptor = rig.mitm.interceptor();
    let offer = tokio::spawn(async move {
        crate::testing::finish_offer(interceptor.offer(&flow, Box::new(far), Vec::new()).await)
            .await
    });
    (near, waits, offer)
}

/// Returns once the engine has read `read` bytes and waits for more.
async fn waiting_after(waits: &mut tokio::sync::watch::Receiver<Option<usize>>, read: usize) {
    tokio::time::timeout(
        Duration::from_secs(10),
        waits.wait_for(|w| *w == Some(read)),
    )
    .await
    .expect("the engine never waited there")
    .unwrap();
}

/// What `offer` returned before the paused clock moved `by` on, which it moves only once every
/// task has run as far as it can; `None` while it still runs.
async fn ended_within(offer: &mut tokio::task::JoinHandle<Offer>, by: Duration) -> Option<Offer> {
    let joined = tokio::time::timeout(by, offer).await.ok()?;
    Some(joined.unwrap())
}

async fn reject_rig() -> (crate::testing::TestServer, Rig) {
    let (server, rig) = rig(api_or_echo(), false, &[]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "url-rewrite": [r"^http://example\.test/ad _ reject-dict"],
    }))
    .await;
    (server, rig)
}

#[tokio::test]
async fn a_kept_alive_connection_stays_open_for_thirty_idle_seconds() {
    let (_server, rig) = reject_rig().await;
    let (mut near, mut offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 80));
    near.write_all(b"GET /ad HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"{}") {
        let mut chunk = [0u8; 1024];
        let read = near.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0, "closed before answering");
        answer.extend_from_slice(chunk.get(..read).unwrap());
    }

    tokio::time::pause();
    assert!(
        ended_within(&mut offer, Duration::from_secs(29))
            .await
            .is_none(),
        "closed within 30 idle seconds"
    );
    assert!(
        matches!(
            ended_within(&mut offer, Duration::from_secs(1)).await,
            Some(Offer::Taken)
        ),
        "still open after 30 idle seconds"
    );
}

#[tokio::test]
async fn an_idle_h2_connection_is_closed_after_thirty_seconds() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(decrypting(json!({
        "h2": true,
    })))
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    assert_eq!(client.alpn.as_deref(), Some(&b"h2"[..]));
    assert_eq!(client.get("/x").await.status, 200);
    let engine = rig.mitm.engine().unwrap();
    assert_eq!(engine.core.open_sessions(), 1);

    tokio::time::pause();
    assert!(
        ended_within(&mut client.offer, Duration::from_secs(29))
            .await
            .is_none(),
        "closed within 30 idle seconds"
    );
    assert_eq!(engine.core.open_sessions(), 1);
    assert!(
        matches!(
            ended_within(&mut client.offer, Duration::from_secs(1)).await,
            Some(Offer::Taken)
        ),
        "an idle h2 connection kept its session"
    );
    assert_eq!(engine.core.open_sessions(), 0);
}

#[tokio::test]
async fn a_request_head_sent_a_byte_a_second_is_closed_at_the_idle_limit() {
    let (_server, rig) = reject_rig().await;
    tokio::time::pause();
    let (mut near, mut offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 80));
    near.write_all(b"GET /ad HTTP/1.1\r\nHost: example.test\r\nX-Slow: ")
        .await
        .unwrap();
    assert!(
        ended_within(&mut offer, Duration::from_millis(1))
            .await
            .is_none()
    );
    for _ in 0..29 {
        tokio::time::advance(Duration::from_secs(1)).await;
        near.write_all(b"a").await.unwrap();
    }
    assert!(
        ended_within(&mut offer, Duration::from_millis(500))
            .await
            .is_none(),
        "closed before the idle limit"
    );
    assert!(
        matches!(
            ended_within(&mut offer, Duration::from_secs(1)).await,
            Some(Offer::Taken)
        ),
        "a head trickling in a byte a second kept its session"
    );
}

#[tokio::test]
async fn a_client_that_hangs_up_on_a_silent_upstream_frees_its_session() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let silent = listener.local_addr().unwrap();
    let (asked, request) = tokio::sync::oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut head = [0u8; 1024];
        let _ = socket.read(&mut head).await;
        let _ = asked.send(());
        std::future::pending::<()>().await;
        drop(socket);
    });
    let (_server, rig) = rig(api_or_echo(), false, &[]).await;
    rig.dialer.route("example.test", silent);
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 80));
    near.write_all(b"GET /never HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), request)
        .await
        .expect("the request never reached the upstream")
        .unwrap();
    drop(near);
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .expect("the session outlived its client")
        .unwrap();
    assert!(matches!(outcome, Offer::Taken));
    upstream.abort();
}

#[tokio::test]
async fn trust_restored_while_the_first_byte_is_awaited_is_used_for_the_hello() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let fingerprint = rig
        .mitm
        .authority()
        .current()
        .unwrap()
        .fingerprint()
        .to_string();
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test:8443"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": fingerprint.clone(),
    }))
    .await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    let (mut near, mut waits, _offer) = offer_watched(&rig, flow("example.test", 8443));
    waiting_after(&mut waits, 0).await;
    rig.mitm.set_trusted_ca(Some(fingerprint));
    near.write_all(&hello("example.test", &["http/1.1"]))
        .await
        .unwrap();
    let mut first = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(10), near.read_exact(&mut first))
        .await
        .expect("the hello was relayed as is under a CA trusted again")
        .unwrap();
    assert_eq!(first, [0x16], "a TLS handshake record");
}

/// A connection whose handshake the engine has answered and now waits on.
async fn mid_handshake(rig: &Rig) -> (tokio::io::DuplexStream, tokio::task::JoinHandle<Offer>) {
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    near.write_all(&hello("example.test", &["http/1.1"]))
        .await
        .unwrap();
    let mut first = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(10), near.read_exact(&mut first))
        .await
        .expect("no handshake answered")
        .unwrap();
    assert_eq!(first, [0x16], "a TLS handshake record");
    (near, offer)
}

async fn assert_given_up(rig: &Rig, offer: &mut tokio::task::JoinHandle<Offer>) {
    let outcome = ended_within(offer, Duration::from_secs(1)).await;
    assert!(
        matches!(outcome, Some(Offer::Taken)),
        "the handshake went on without trust"
    );
    assert_eq!(rig.mitm.engine().unwrap().core.open_sessions(), 0);
}

async fn pinned_rig() -> (crate::testing::TestServer, Rig, String) {
    let (server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let fingerprint = rig
        .mitm
        .authority()
        .current()
        .unwrap()
        .fingerprint()
        .to_string();
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": fingerprint.clone(),
    }))
    .await;
    (server, rig, fingerprint)
}

#[tokio::test]
async fn trust_withdrawn_in_handshake_stays_withdrawn_for_that_connection() {
    let (_server, rig, fingerprint) = pinned_rig().await;
    let (_near, mut offer) = mid_handshake(&rig).await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    rig.mitm.set_trusted_ca(Some(fingerprint));
    assert_given_up(&rig, &mut offer).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["http/1.1"])
        .await
        .expect("a connection that starts after the restore is decrypted");
    assert_eq!(client.get("/api").await.status, 200);
}

#[tokio::test]
async fn a_section_naming_another_ca_ends_the_handshakes_under_the_old_one() {
    let (_server, rig, _fingerprint) = pinned_rig().await;
    let old = rig.mitm.engine().unwrap();
    let (_near, mut offer) = mid_handshake(&rig).await;
    let another = ["AA"; 32].join(":");
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": another,
    }))
    .await;
    assert_given_up(&rig, &mut offer).await;
    assert_eq!(old.core.open_sessions(), 0);
}

#[tokio::test]
async fn a_section_that_first_names_a_ca_ends_the_handshakes_under_none() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let mut section = decrypting(json!({}));
    rig.config(section.clone()).await;
    let (_near, mut offer) = mid_handshake(&rig).await;
    section["ca-fingerprint"] = json!(["AA"; 32].join(":"));
    rig.config(section).await;
    assert_given_up(&rig, &mut offer).await;
}

#[tokio::test]
async fn a_section_that_stops_decrypting_ends_its_handshakes() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    let mut section = decrypting(json!({}));
    for off in [json!({ "enable": false }), {
        let mut plain = section.clone();
        plain["decrypt-tls"] = json!(false);
        plain
    }] {
        section["enable"] = json!(true);
        rig.config(section.clone()).await;
        let engine = rig.mitm.engine().unwrap();
        let (_near, mut offer) = mid_handshake(&rig).await;
        rig.config(off).await;
        let outcome = ended_within(&mut offer, Duration::from_secs(1)).await;
        assert!(matches!(outcome, Some(Offer::Taken)));
        assert_eq!(engine.core.open_sessions(), 0);
    }
}

#[tokio::test]
async fn a_commit_carries_the_hosts_withdrawal_with_the_section() {
    let (_server, rig, fingerprint) = pinned_rig().await;
    let (_near, mut offer) = mid_handshake(&rig).await;
    let raw = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": fingerprint,
    }))
    .unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let target = crate::testing::target_from_def(
        concord_config::mitm::MitmDef::read(&raw),
        rig.mitm.current_trust(),
    );
    let prepared = rig.mitm.prepare(target, &tasks).await.unwrap();
    let _ = rig
        .mitm
        .commit(prepared.trusting(Some(String::new())), tasks);
    assert_given_up(&rig, &mut offer).await;
    assert_eq!(rig.mitm.trusted_ca_fingerprint().as_deref(), Some(""));
}

/// A connection chosen under the pin, held with its Finished still to be sent.
async fn before_finished(
    rig: &Rig,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Offer>,
    Vec<u8>,
) {
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    let mut client = rustls::ClientConnection::new(
        crate::testing::client_config(&rig.root, &["http/1.1"]),
        "example.test".try_into().unwrap(),
    )
    .unwrap();
    let mut sent = Vec::new();
    client.write_tls(&mut sent).unwrap();
    near.write_all(&sent).await.unwrap();
    let mut chunk = [0u8; 4096];
    while client.is_handshaking() && client.wants_read() {
        let read = near.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        client.read_tls(&mut &chunk[..read]).unwrap();
        client.process_new_packets().unwrap();
    }
    let mut finished = Vec::new();
    while client.wants_write() {
        client.write_tls(&mut finished).unwrap();
    }
    (near, offer, finished)
}

fn unpinned() -> serde_json::Value {
    json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true})
}

fn first_mark(rig: &Rig) -> Option<concord_common::intercept::ConnMark> {
    let held = lock(&rig.dialer.held).first().cloned().unwrap();
    *lock(&held.mark)
}

async fn assert_never_decrypted(
    rig: &Rig,
    near: &mut tokio::io::DuplexStream,
    offer: &mut tokio::task::JoinHandle<Offer>,
    finished: &[u8],
) {
    // The handshake may already be over, so there may be nobody to send it to.
    let _ = near.write_all(finished).await;
    assert_given_up(rig, offer).await;
    // A replaced engine also ends what it admitted, so the mark tells the two apart.
    assert_eq!(
        first_mark(rig),
        Some(concord_common::intercept::ConnMark::Plain),
        "decrypted without trust"
    );
    let mut client = Client::tls(rig, "example.test", 443, &["http/1.1"])
        .await
        .expect("a connection that starts after the restore is decrypted");
    assert_eq!(client.get("/api").await.status, 200);
}

/// A session admitted to decryption may stay open, so its mark is awaited, not its end.
async fn assert_decrypted(rig: &Rig, near: &mut tokio::io::DuplexStream, finished: &[u8]) {
    near.write_all(finished).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while first_mark(rig) != Some(concord_common::intercept::ConnMark::Decrypted) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the handshake the leave covers is admitted");
}

#[tokio::test]
async fn dropping_only_the_pin_lets_the_handshake_it_chose_finish() {
    let (_server, rig, _) = pinned_rig().await;
    let (mut near, _offer, finished) = before_finished(&rig).await;
    rig.config(unpinned()).await;
    assert_decrypted(&rig, &mut near, &finished).await;
}

#[tokio::test]
async fn the_hosts_word_does_not_revoke_what_an_unpinned_section_chose() {
    let (_server, rig, _) = pinned_rig().await;
    rig.config(unpinned()).await;
    let (mut near, _offer, finished) = before_finished(&rig).await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    assert_decrypted(&rig, &mut near, &finished).await;
}

#[tokio::test]
async fn trust_withdrawn_after_the_pin_was_dropped_stays_withdrawn_once_restored() {
    let (_server, rig, fingerprint) = pinned_rig().await;
    let (mut near, mut offer, finished) = before_finished(&rig).await;
    rig.config(unpinned()).await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    rig.mitm.set_trusted_ca(Some(fingerprint));
    assert_never_decrypted(&rig, &mut near, &mut offer, &finished).await;
}

#[tokio::test]
async fn a_commit_dropping_the_pin_and_the_trust_binds_what_the_pin_chose() {
    let (_server, rig, fingerprint) = pinned_rig().await;
    let (mut near, mut offer, finished) = before_finished(&rig).await;
    let raw = serde_json::from_value(unpinned()).unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let target = crate::testing::target_from_def(
        concord_config::mitm::MitmDef::read(&raw),
        rig.mitm.current_trust(),
    );
    let prepared = rig.mitm.prepare(target, &tasks).await.unwrap();
    let _ = rig
        .mitm
        .commit(prepared.trusting(Some(String::new())), tasks);
    rig.mitm.set_trusted_ca(Some(fingerprint));
    assert_never_decrypted(&rig, &mut near, &mut offer, &finished).await;
}

#[tokio::test]
async fn removing_a_host_and_withdrawing_trust_refuses_its_pending_pinned_handshake() {
    let (_server, rig, _) = pinned_rig().await;
    let (mut near, mut offer, finished) = before_finished(&rig).await;
    let mut next = unpinned();
    next["hostname"] = json!(["other.test"]);
    let errors = rig.config(next).await;
    assert!(errors.is_empty(), "{errors:?}");
    rig.mitm.set_trusted_ca(Some(String::new()));

    let _ = near.write_all(&finished).await;
    assert_given_up(&rig, &mut offer).await;
    assert_eq!(
        first_mark(&rig),
        Some(concord_common::intercept::ConnMark::Plain),
        "the old handshake entered decryption after trust was withdrawn"
    );
}

#[tokio::test]
async fn a_replaced_section_cannot_sign_for_its_host_under_the_next_ones_ca() {
    let (_server, rig, _fingerprint) = pinned_rig().await;
    let (entered, resume) = (
        Arc::<tokio::sync::Notify>::default(),
        Arc::<tokio::sync::Notify>::default(),
    );
    *lock(&rig.dialer.stall) = Some((entered.clone(), resume.clone()));
    let (mut near, mut offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    near.write_all(&hello("example.test", &["http/1.1"]))
        .await
        .unwrap();
    entered.notified().await;
    let next = rig.mitm.generate_certificate().unwrap().fingerprint;
    rig.config(json!({
        "enable": true,
        "hostname": ["other.test"],
        "ca-fingerprint": next,
    }))
    .await;
    resume.notify_one();
    let outcome = ended_within(&mut offer, Duration::from_secs(1)).await;
    assert!(
        matches!(outcome, Some(Offer::Declined { .. })),
        "signed under a CA the section never chose"
    );
}

#[tokio::test]
async fn a_ca_replaced_in_handshake_leaves_the_connection_undecrypted() {
    let (_server, rig) = decrypting_rig().await;
    let (_near, mut offer) = mid_handshake(&rig).await;
    rig.mitm.generate_certificate().unwrap();
    assert_given_up(&rig, &mut offer).await;
}

#[tokio::test]
async fn a_decrypted_connection_outlives_a_withdrawn_pin() {
    let (_server, rig, _fingerprint) = pinned_rig().await;
    let mut client = rig.client().await;
    client.get("/api").await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    assert_eq!(client.get("/api").await.status, 200);
}

#[tokio::test]
async fn a_full_memory_budget_relays_a_hello_untouched() {
    let (_server, rig) = decrypting_rig().await;
    let bodies = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    let _taken = leave_free(&bodies, 0).await;
    let wire = hello("example.test", &["http/1.1"]);
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    near.write_all(&wire).await.unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .expect("a hello over the budget was taken")
        .unwrap();
    let Offer::Declined { mut stream, head } = outcome else {
        panic!("a hello over the budget was taken");
    };
    let mut relayed = head.to_vec();
    near.shutdown().await.unwrap();
    stream.read_to_end(&mut relayed).await.unwrap();
    assert_eq!(relayed, wire, "relayed as it came");
}

#[tokio::test]
async fn a_hello_left_to_the_tunnel_keeps_its_budget_until_dropped() {
    let (_server, rig, _fingerprint) = pinned_rig().await;
    let pool = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    near.write_all(&hello("example.test", &["spdy/1"]))
        .await
        .unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .unwrap()
        .unwrap();
    let Offer::Declined { head, .. } = outcome else {
        panic!("a protocol not served here was taken");
    };
    assert!(pool.used() >= head.len() && !head.is_empty());
    drop(head);
    assert_eq!(pool.used(), 0);
}

#[tokio::test]
async fn trust_withdrawn_while_the_hello_arrives_leaves_the_connection_undecrypted() {
    let (_server, rig, _fingerprint) = pinned_rig().await;
    let wire = hello("example.test", &["http/1.1"]);
    let (mut near, mut waits, offer) = offer_watched(&rig, flow("example.test", 443));
    near.write_all(wire.get(..1).unwrap()).await.unwrap();
    waiting_after(&mut waits, 1).await;
    rig.mitm.set_trusted_ca(Some(String::new()));
    near.write_all(wire.get(1..).unwrap()).await.unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .expect("the offer went on to a handshake")
        .unwrap();
    assert!(
        matches!(outcome, Offer::Declined { .. }),
        "decrypted under a CA the host no longer trusts"
    );
}

#[tokio::test]
async fn a_retirable_connection_holds_what_it_serves_once() {
    let (_server, rig) = rig(api_or_echo(), true, &["http/1.1"]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test"]}))
        .await;
    let session = crate::session::Session::new(
        rig.mitm.engine().unwrap().core.clone(),
        crate::session::Scheme::Http,
        "example.test".into(),
        flow("example.test", 80),
    );
    let retired = tokio_util::sync::CancellationToken::new();
    let plain = size_of_val(&session.serve(tokio::io::duplex(64).0, false));
    let retirable =
        size_of_val(&session.serve_until_retired(tokio::io::duplex(64).0, false, &retired));
    assert!(
        retirable < plain + 512,
        "{retirable} bytes against {plain} without the retirement"
    );
}
