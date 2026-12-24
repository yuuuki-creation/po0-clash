use concord_common::ScriptNotification;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use concord_common::intercept::Offer;
use concord_common::sync::lock;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::limits::{PRESSURE_NO_BODIES, PRESSURE_NO_SCRIPTS, PRESSURE_NONE, PRESSURE_RELAY};
use crate::script::testkit::{FakeRuntime, sync_program};
use crate::script::{
    EVENT_ENGINE_STARTED, EVENT_NETWORK_CHANGED, ScriptError, ScriptProgram, ScriptResponse,
    ScriptResult, ScriptRuntime,
};
use crate::task::ScriptRunError;
use crate::testing::{
    Client, Handler, Reply, Rig, TestServer, echo, finish_offer, flow, header_value, leave_free,
    offer_on, rig_dialing, rig_for, start_server,
};
use concord_test_support::eventually;

async fn scripted(programs: Vec<(&str, Arc<dyn ScriptProgram>)>) -> (TestServer, Rig) {
    let server = start_server(true, &["http/1.1", "h2"], echo()).await;
    let rig = scripted_on(&server, programs);
    (server, rig)
}

/// A rig for `server` running each of `programs` as the script file of its name.
fn scripted_on(server: &TestServer, programs: Vec<(&str, Arc<dyn ScriptProgram>)>) -> Rig {
    let mut runtime = FakeRuntime::default();
    for (name, program) in &programs {
        runtime.0.insert((*name).to_string(), program.clone());
    }
    let rig = rig_for(server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    let names: Vec<_> = programs.iter().map(|(name, _)| *name).collect();
    write_scripts(&rig, &names);
    rig
}

/// Writes `<name>.js` holding its name, which is what a `FakeRuntime` knows a program by.
fn write_scripts(rig: &Rig, names: &[&str]) {
    std::fs::create_dir_all(rig.resources()).unwrap();
    for name in names {
        std::fs::write(rig.resources().join(format!("{name}.js")), name).unwrap();
    }
}

/// Reads from `socket` up to the end of the request head, or its close.
async fn read_request_head(socket: &mut TcpStream) -> Vec<u8> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = socket.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    head
}

/// Sends `request` as plain HTTP to `example.test` and reads until the engine closes.
async fn wire_exchange(rig: &Rig, request: impl Into<Vec<u8>>) -> Vec<u8> {
    let (mut client, mitm_side) = tokio::io::duplex(64 * 1024);
    let offer = rig
        .mitm
        .interceptor()
        .offer(
            &flow("example.test", 80),
            Box::new(mitm_side),
            request.into(),
        )
        .await;
    assert!(matches!(finish_offer(offer).await, Offer::Taken));
    let mut wire = Vec::new();
    client.read_to_end(&mut wire).await.unwrap();
    wire
}

/// The head of `wire` in lower case, and what follows it.
fn split_head(wire: &[u8]) -> (String, &[u8]) {
    let end = wire
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP head terminator");
    let head = String::from_utf8_lossy(&wire[..end]).to_ascii_lowercase();
    (head, &wire[end + 4..])
}

fn config(scripts: serde_json::Value) -> serde_json::Value {
    json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true, "script": scripts})
}

fn adds_header() -> Arc<dyn ScriptProgram> {
    sync_program(|invocation| {
        let mut header = invocation.request.as_ref().unwrap().header.clone();
        header.insert("X-Added".into(), vec!["from-script".into()]);
        Ok(ScriptResult {
            header: Some(header),
            ..ScriptResult::default()
        })
    })
}

#[tokio::test]
async fn a_request_script_rewrites_answers_and_aborts() {
    let answer = sync_program(|_| {
        Ok(ScriptResult {
            response: Some(ScriptResponse {
                status: 418,
                header: [(
                    "Content-Type".to_string(),
                    vec!["application/json".to_string()],
                )]
                .into(),
                body: Some(bytes::Bytes::from_static(b"tea")),
                trailers: None,
            }),
            ..ScriptResult::default()
        })
    });
    let abort = sync_program(|_| {
        Ok(ScriptResult {
            abort: true,
            ..ScriptResult::default()
        })
    });
    let never_ran = Arc::new(AtomicUsize::new(0));
    let never = {
        let never_ran = never_ran.clone();
        sync_program(move |_| {
            never_ran.fetch_add(1, Ordering::SeqCst);
            Ok(ScriptResult::default())
        })
    };
    let (server, rig) = scripted(vec![
        ("rewrite", adds_header()),
        ("answer", answer),
        ("abort", abort),
        ("never", never),
    ])
    .await;
    let errors = rig
        .config(config(json!([
            r"A = type=http-request,pattern=^https://example\.test/rewrite,script-path=rewrite.js",
            r"B = type=http-request,pattern=^https://example\.test/answer,script-path=answer.js",
            r"C = type=http-request,pattern=^https://example\.test/abort,script-path=abort.js",
            r"D = type=http-response,pattern=^https://example\.test/answer,script-path=never.js",
        ])))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    rig.mitm.set_capture(true);
    let mut client = rig.client().await;
    assert_eq!(
        client.get("/rewrite").await.text(),
        "example.test|/rewrite|from-script|"
    );
    let answered = client.get("/answer").await;
    assert_eq!(
        (
            answered.status.as_u16(),
            answered.text().as_str(),
            answered.header("content-type").as_str()
        ),
        (418, "tea", "application/json")
    );
    assert_eq!(
        never_ran.load(Ordering::SeqCst),
        0,
        "a response script ran on an answered request"
    );
    assert_eq!(
        server.requests().len(),
        1,
        "an answered request never reaches the server"
    );
    let mut second = rig.client().await;
    let request = second.request("GET", "/abort", &[], "");
    assert!(
        second.send(request).await.is_err(),
        "an abort drops the connection"
    );
    assert!(
        lock(&rig.dialer.closed)
            .iter()
            .any(|(_, chain)| chain == &["SCRIPT"])
    );
}

#[tokio::test]
async fn a_response_script_rewrites_status_and_body() {
    let program = sync_program(|invocation| {
        let body = invocation
            .response
            .as_ref()
            .unwrap()
            .body
            .clone()
            .unwrap_or_default();
        let mut changed = body.to_vec();
        changed.extend_from_slice(b"+script");
        Ok(ScriptResult {
            status: 201,
            body: Some(changed),
            ..ScriptResult::default()
        })
    });
    let (_server, rig) = scripted(vec![("respond", program)]).await;
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=respond.js",
    ]))).await;
    let mut client = rig.client().await;
    let answer = client.get("/p").await;
    assert_eq!(
        (answer.status.as_u16(), answer.text().as_str()),
        (201, "example.test|/p||+script")
    );
    assert_eq!(
        answer.header("content-length"),
        answer.body.len().to_string()
    );
}

#[tokio::test]
async fn a_failing_script_leaves_the_exchange_alone_and_the_first_match_runs() {
    let counted = Arc::new(AtomicUsize::new(0));
    let first = {
        let counted = counted.clone();
        sync_program(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Err(ScriptError("boom".into()))
        })
    };
    let (_server, rig) = scripted(vec![("first", first), ("second", adds_header())]).await;
    rig.config(config(json!([
        r"A = type=http-request,pattern=^https://example\.test/,script-path=first.js",
        r"B = type=http-request,pattern=^https://example\.test/,script-path=second.js",
    ])))
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.text(), "example.test|/p||");
    assert_eq!(counted.load(Ordering::SeqCst), 1);
}

fn appends(mark: &'static str) -> Arc<dyn ScriptProgram> {
    sync_program(move |invocation| {
        let mut body = invocation
            .response
            .as_ref()
            .unwrap()
            .body
            .as_deref()
            .unwrap_or_default()
            .to_vec();
        body.extend_from_slice(mark.as_bytes());
        Ok(ScriptResult {
            body: Some(body),
            ..ScriptResult::default()
        })
    })
}

#[tokio::test]
async fn a_script_runs_only_on_the_heads_its_conditions_match() {
    let (_server, rig) = scripted(vec![
        ("adds", adds_header()),
        ("missing", appends("+404")),
        ("found", appends("+found")),
    ])
    .await;
    rig.config(config(json!([
        r"A = type=http-request,pattern=^https://example\.test/,request-head=^POST,script-path=adds.js",
        r#"M = type=http-response,pattern=^https://example\.test/,response-head="^\S+ 404 ",requires-body=1,script-path=missing.js"#,
        r#"F = type=http-response,pattern=^https://example\.test/,request-head="^GET ",requires-body=1,script-path=found.js"#,
    ]))).await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.text(), "example.test|/p||+found");
    let request = client.request("POST", "/p", &[], "body");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "example.test|/p|from-script|body"
    );
}

#[tokio::test]
async fn pressure_sheds_scripts_then_bodies_then_the_relay() {
    let counted = Arc::new(AtomicUsize::new(0));
    let program = {
        let counted = counted.clone();
        sync_program(move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(ScriptResult::default())
        })
    };
    let (_server, rig) = scripted(vec![("count", program)]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "script": [r"A = type=http-request,pattern=^https://example\.test/,script-path=count.js"],
        "body-rewrite": [r"http-response ^https://example\.test/ world there"],
    }))
    .await;
    let mut client = rig.client().await;
    client.get("/a").await;
    assert_eq!(counted.load(Ordering::SeqCst), 1);

    rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
    let request = client.request("POST", "/b", &[], "hello world");
    assert!(
        client
            .send(request)
            .await
            .unwrap()
            .text()
            .ends_with("|hello there"),
        "bodies are still rewritten"
    );
    assert_eq!(counted.load(Ordering::SeqCst), 1, "scripts are paused");

    rig.mitm.set_pressure(PRESSURE_NO_BODIES);
    let request = client.request("POST", "/c", &[], "hello world");
    assert!(
        client
            .send(request)
            .await
            .unwrap()
            .text()
            .ends_with("|hello world")
    );

    rig.mitm.set_pressure(PRESSURE_RELAY);
    assert!(
        !rig.mitm
            .engine()
            .unwrap()
            .match_tcp(&flow("example.test", 443)),
        "decrypting under the relay level"
    );
    let (_near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    drop(_near);
    match tokio::time::timeout(Duration::from_secs(10), offer)
        .await
        .unwrap()
        .unwrap()
    {
        Offer::Declined { .. } => {}
        Offer::Taken | Offer::Serve(_) => panic!("a relay level takes no new connection"),
    }
}

#[tokio::test]
async fn sessions_past_the_limit_are_relayed() {
    let (_server, rig) = scripted(vec![]).await;
    rig.config(json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true, "limits": {"max-sessions": 1}})).await;
    let mut first = rig.client().await;
    first.get("/").await;
    let probe = flow("example.test", 443);
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), probe);
    let hello = crate::engine_tests::hello("example.test", &["http/1.1"]);
    tokio::io::AsyncWriteExt::write_all(&mut near, &hello)
        .await
        .unwrap();
    assert!(matches!(offer.await.unwrap(), Offer::Declined { .. }));
    let engine = rig.mitm.engine().unwrap();
    assert_eq!(engine.core.open_sessions(), 1);
    drop(first);
    assert!(eventually(|| engine.core.open_sessions() == 0).await);
}

#[tokio::test]
async fn captures_file_exchanges_under_their_connection() {
    let (_server, rig) = scripted(vec![]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "url-rewrite": [r"^https://example\.test/ad _ reject"],
        "map-local": [r#"^https://example\.test/local data-type=text data="{}""#],
    }))
    .await;
    rig.mitm.set_capture(true);
    let mut client = rig.client().await;
    client.get("/p?x=1").await;
    client.get("/ad").await;
    client.get("/local").await;
    let listed = rig.mitm.exchanges("conn-1");
    assert!(listed.capturing);
    let urls: Vec<&str> = listed.exchanges.iter().map(|e| e.url.as_str()).collect();
    assert_eq!(urls, ["https://example.test/p?x=1"]);
    assert_eq!(listed.exchanges[0].status, 200);
    let closed = lock(&rig.dialer.closed).clone();
    let chains: Vec<&str> = closed.iter().map(|(_, chain)| chain[0].as_str()).collect();
    assert_eq!(chains, ["REJECT", "MAP-LOCAL"]);
    let exchange = rig.mitm.exchange(listed.exchanges[0].id).unwrap();
    assert_eq!(exchange.connection, "conn-1");
    let body = rig.mitm.body(exchange.summary.id, true).unwrap();
    assert_eq!(body.data, b"example.test|/p?x=1||");
    rig.mitm.set_capture(false);
    client.get("/q").await;
    assert!(rig.mitm.exchanges("conn-1").exchanges.len() <= 1);
}

#[tokio::test]
async fn an_unreachable_server_is_listed_with_its_error() {
    let (_server, rig) = scripted(vec![]).await;
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "url-rewrite": [r"^https://example\.test/(.*) https://down.test/$1"],
    }))
    .await;
    rig.dialer.reject("down.test");
    rig.mitm.set_capture(true);
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.status.as_u16(), 502);
    let chains: Vec<String> = lock(&rig.dialer.closed)
        .iter()
        .map(|(_, chain)| chain.join(","))
        .collect();
    assert_eq!(chains, ["REJECT"]);
}

#[tokio::test]
async fn tasks_run_while_started_and_the_user_can_run_them() {
    let runs = Arc::new(AtomicUsize::new(0));
    let program = {
        let runs = runs.clone();
        sync_program(move |invocation| {
            runs.fetch_add(1, Ordering::SeqCst);
            if let Some(console) = &invocation.console {
                console("hello from the task");
            }
            Ok(ScriptResult {
                value: br#"{"ok":true}"#.to_vec(),
                ..ScriptResult::default()
            })
        })
    };
    let (_server, rig) = scripted(vec![("task", program)]).await;
    rig.config(config(json!([
        format!("Boot = type=event,event-name={EVENT_ENGINE_STARTED},script-path=task.js"),
        "Tool = script-path=task.js".to_string(),
    ])))
    .await;
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    rig.mitm.set_running(true);
    assert!(eventually(|| runs.load(Ordering::SeqCst) == 1).await);
    let output = rig.mitm.run_script("Tool").await.unwrap();
    assert_eq!(
        (output.logs.as_slice(), output.result.as_str()),
        (&["hello from the task".to_string()][..], r#"{"ok":true}"#)
    );
    assert!(matches!(
        rig.mitm.run_script("Nope").await,
        Err(ScriptRunError::NotFound(name)) if name == "Nope"
    ));
    rig.mitm.set_running(false);
    rig.mitm.notify(EVENT_ENGINE_STARTED);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_plain_http_side_works_without_decrypting_tls() {
    let server = start_server(false, &[], echo()).await;
    let rig = rig_for(&server, None);
    rig.config(json!({"enable": true, "hostname": ["example.test"], "decrypt-tls": false, "url-rewrite": [r"^http://example\.test/ad _ reject"]})).await;
    let mut client = Client::plain(&rig, "example.test", 80).await;
    assert_eq!(client.get("/ad").await.status.as_u16(), 404);
    let hello = crate::engine_tests::hello("example.test", &["http/1.1"]);
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    tokio::io::AsyncWriteExt::write_all(&mut near, &hello)
        .await
        .unwrap();
    assert!(matches!(offer.await.unwrap(), Offer::Declined { .. }));
}

#[tokio::test]
async fn only_the_expected_ca_decrypts_and_a_renewed_one_ends_sessions() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    let info = rig.mitm.certificate().unwrap().unwrap();
    rig.config(json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true, "ca-fingerprint": "00".repeat(32)})).await;
    let hello = crate::engine_tests::hello("example.test", &["http/1.1"]);
    let (mut near, offer) = offer_on(rig.mitm.interceptor(), flow("example.test", 443));
    tokio::io::AsyncWriteExt::write_all(&mut near, &hello)
        .await
        .unwrap();
    assert!(matches!(offer.await.unwrap(), Offer::Declined { .. }));

    let written = crate::ca::generate_ca(rig.mitm.authority().home()).unwrap();
    assert_ne!(written.fingerprint(), info.fingerprint);
    rig.config(json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true, "ca-fingerprint": written.fingerprint()})).await;
    assert_eq!(
        rig.mitm.authority().current().unwrap().fingerprint(),
        written.fingerprint(),
        "the CA another process wrote was not read"
    );
    let ours = rig.mitm.certificate().unwrap().unwrap();
    let (_, pem) = x509_parser::pem::parse_x509_pem(ours.pem.as_bytes()).unwrap();
    let mut rig = rig;
    rig.root = rustls::pki_types::CertificateDer::from(pem.contents);
    let mut client = rig.client().await;
    client.get("/").await;
    rig.mitm.generate_certificate().unwrap();
    let request = client.request("GET", "/again", &[], "");
    assert!(
        client.send(request).await.is_err(),
        "the renewed CA closes what the old one decrypted"
    );
}

#[tokio::test]
async fn a_request_script_sees_the_request_and_rewrites_its_url_and_body() {
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let program = {
        let seen = seen.clone();
        sync_program(move |invocation| {
            let request = invocation.request.as_ref().unwrap();
            *lock(&seen) = format!(
                "{} {} {} {} {} {}",
                invocation.kind,
                request.method,
                request.url,
                header_value(&request.header, "host"),
                String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()),
                !request.id.is_empty()
            );
            let mut header = request.header.clone();
            header.insert("X-Script".into(), vec!["yes".into()]);
            Ok(ScriptResult {
                url: "https://example.test/moved".into(),
                header: Some(header),
                body: Some(b"changed".to_vec()),
                ..ScriptResult::default()
            })
        })
    };
    let (_server, rig) = scripted(vec![("req", program)]).await;
    rig.config(config(json!([
        r"req = type=http-request,pattern=^https://example\.test/post,requires-body=true,script-path=req.js",
    ]))).await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/post", &[], "original");
    assert_eq!(
        client.send(request).await.unwrap().text(),
        "example.test|/moved||changed"
    );
    assert_eq!(
        *lock(&seen),
        "http-request POST https://example.test/post example.test original true"
    );
}

#[tokio::test]
async fn a_request_script_reads_a_gzip_body_an_unmatched_rewrite_collected() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let program = {
        let seen = seen.clone();
        sync_program(move |invocation| {
            let request = invocation.request.as_ref().unwrap();
            *lock(&seen) = request.body.as_deref().unwrap_or_default().to_vec();
            Ok(ScriptResult::default())
        })
    };
    let (_server, rig) = scripted(vec![("req", program)]).await;
    let mut settings = config(json!([
        r"req = type=http-request,pattern=^https://example\.test/post,requires-body=1,script-path=req.js",
    ]));
    settings["body-rewrite"] = json!([r"http-request ^https://example\.test/ never-matches x"]);
    rig.config(settings).await;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, b"original").unwrap();
    let wire = bytes::Bytes::from(gz.finish().unwrap());
    let mut client = rig.client().await;
    let request = client
        .request("POST", "/post", &[("Content-Encoding", "gzip")], "")
        .map(|_| http_body_util::Full::new(wire));
    assert_eq!(client.send(request).await.unwrap().status, 200);
    assert_eq!(*lock(&seen), b"original");
}

fn gzipped(plain: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, plain).unwrap();
    gz.finish().unwrap()
}

#[tokio::test]
async fn a_compressed_body_goes_on_as_it_came_unless_a_script_changes_it() {
    let plain = "compressible ".repeat(64).into_bytes();
    let wire = gzipped(&plain);
    let acts = sync_program(|invocation| {
        let request = invocation.request.as_ref().unwrap();
        let (header, body) = match &invocation.response {
            Some(response) => (&response.header, &response.body),
            None => (&request.header, &request.body),
        };
        let body = body.as_ref().unwrap().to_vec();
        let mut result = ScriptResult::default();
        match request.url.rsplit_once('?').unwrap().1 {
            "nothing" => {}
            "echo" => (result.header, result.body) = (Some(header.clone()), Some(body)),
            "headers" => {
                let mut header = header.clone();
                header.insert("X-Added".into(), vec!["yes".into()]);
                result.header = Some(header);
            }
            "fails" => return Err(ScriptError("fails".into())),
            _ => result.body = Some([body.as_slice(), b"changed"].concat()),
        }
        Ok(result)
    });
    let handler: Handler = {
        let wire = wire.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            body: wire.clone(),
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = scripted_on(&server, vec![("acts", acts)]);
    let errors = rig
        .config(config(json!([
            r"Q = type=http-request,pattern=^https://example\.test/,requires-body=1,script-path=acts.js",
            r"R = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=acts.js",
        ])))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let changed = [plain.as_slice(), b"changed"].concat();
    let mut client = rig.client().await;
    for case in ["nothing", "echo", "headers", "fails", "changes"] {
        let request = client
            .request(
                "POST",
                &format!("/p?{case}"),
                &[("Content-Encoding", "gzip")],
                "",
            )
            .map(|_| http_body_util::Full::new(bytes::Bytes::from(wire.clone())));
        let answer = client.send(request).await.unwrap();
        let sent = server.requests().pop().unwrap();
        let (body, coding) = match case {
            "changes" => (&changed, ""),
            _ => (&wire, "gzip"),
        };
        let length = body.len().to_string();
        let sent_coding = sent.headers.get("content-encoding");
        assert_eq!(&sent.body, body, "{case}: request");
        assert_eq!(sent.headers["content-length"], length, "{case}: request");
        assert_eq!(
            sent_coding.map_or("", |it| it.to_str().unwrap()),
            coding,
            "{case}: request"
        );
        assert_eq!(&answer.body, body, "{case}: response");
        assert_eq!(answer.header("content-length"), length, "{case}: response");
        assert_eq!(
            answer.header("content-encoding"),
            coding,
            "{case}: response"
        );
        if case == "headers" {
            assert_eq!(sent.headers["x-added"], "yes");
            assert_eq!(answer.header("x-added"), "yes");
        }
    }
}

#[tokio::test]
async fn a_compressed_response_made_a_304_states_no_length_of_the_decoded_body() {
    let back = sync_program(|invocation| {
        let read = invocation.response.as_ref().unwrap().body.as_ref();
        Ok(ScriptResult {
            status: 304,
            body: read.map(|body| body.to_vec()),
            ..ScriptResult::default()
        })
    });
    let wire = gzipped(&[b'a'; 4096]);
    let handler: Handler = Arc::new(move |_| Reply {
        status: 200,
        headers: vec![("Content-Encoding".into(), "gzip".into())],
        body: wire.clone(),
    });
    // Over h2: an HTTP/1 server leaves the length off a 304 by itself.
    let server = start_server(true, &["h2"], handler).await;
    let rig = scripted_on(&server, vec![("back", back)]);
    let mut raw = config(json!([
        r"B = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=back.js",
    ]));
    raw["h2"] = json!(true);
    rig.config(raw).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let answer = client.get("/p").await;
    assert_eq!(answer.status.as_u16(), 304);
    let length = answer.headers.get("content-length");
    assert!(length.is_none(), "{length:?}");
    assert!(answer.body.is_empty());
}

#[tokio::test]
async fn a_compressed_body_goes_on_with_its_trailers_or_those_a_script_gives() {
    let wire = gzipped(&[b'a'; 400]);
    let origin = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = origin.local_addr().unwrap();
    let served = wire.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = origin.accept().await.unwrap();
            read_request_head(&mut socket).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\
                 Trailer: x-sum\r\nConnection: close\r\n\r\n{:x}\r\n",
                served.len()
            );
            let reply = [head.as_bytes(), &served, b"\r\n0\r\nx-sum: came\r\n\r\n"].concat();
            socket.write_all(&reply).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    let acts = sync_program(|invocation| {
        let url = &invocation.request.as_ref().unwrap().url;
        let trailers = url
            .ends_with("/replaced")
            .then(|| [("x-sum".to_string(), vec!["replaced".to_string()])].into());
        Ok(ScriptResult {
            trailers,
            ..ScriptResult::default()
        })
    });
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("acts".into(), acts);
    let rig = rig_dialing(address, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    write_scripts(&rig, &["acts"]);
    let errors = rig
        .config(config(json!([
            r"R = type=http-response,pattern=^http://example\.test/,requires-body=1,script-path=acts.js",
        ])))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    for (path, sum) in [("/kept", "came"), ("/replaced", "replaced")] {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: example.test\r\nTE: trailers\r\nConnection: close\r\n\r\n"
        );
        let got = wire_exchange(&rig, request).await;
        let (head, body) = split_head(&got);
        assert!(head.contains("content-encoding: gzip"), "{path}: {head}");
        assert!(
            body.windows(wire.len()).any(|part| part == wire),
            "{path}: not the bytes that came"
        );
        let end = String::from_utf8_lossy(body).to_ascii_lowercase();
        assert!(
            end.ends_with(&format!("\r\n0\r\nx-sum: {sum}\r\n\r\n")),
            "{path}: {end:?}"
        );
    }
}

#[tokio::test]
async fn a_compressed_body_keeps_the_coding_the_sender_may_send() {
    let binary = gzipped(&[0xff; 64]);
    let text = gzipped(b"text");
    let handler: Handler = {
        let (binary, text) = (binary.clone(), text.clone());
        Arc::new(move |seen| {
            let mut headers = vec![("Content-Encoding".into(), "gzip".into())];
            let body = if seen.path == "/binary" {
                binary.clone()
            } else {
                headers.push(("Connection".into(), "Content-Encoding".into()));
                text.clone()
            };
            Reply {
                status: 200,
                headers,
                body,
            }
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let idle = sync_program(|_| Ok(ScriptResult::default()));
    let rig = scripted_on(&server, vec![("idle", idle)]);
    let errors = rig
        .config(config(json!([
            r"R = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=idle.js",
        ])))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let unrun = client.get("/binary").await;
    assert_eq!(unrun.header("content-encoding"), "gzip");
    assert_eq!(unrun.body, binary, "a text script cannot take it");
    let hop = client.get("/hop").await;
    assert_eq!(hop.header("content-encoding"), "");
    assert_eq!(hop.body, b"text", "a coding Connection names is not sent");
}

#[tokio::test]
async fn a_request_script_that_read_the_body_frames_it_by_what_it_returns() {
    let program = sync_program(|_| {
        Ok(ScriptResult {
            header: Some([("X-Edited".to_string(), vec!["yes".to_string()])].into()),
            body: Some(b"replaced".to_vec()),
            ..ScriptResult::default()
        })
    });
    let (server, rig) = scripted(vec![("req", program)]).await;
    rig.config(config(json!([
        r"req = type=http-request,pattern=^https://example\.test/post,requires-body=1,script-path=req.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/post", &[("Content-Encoding", "identity")], "old");
    assert_eq!(client.send(request).await.unwrap().status, 200);
    let sent = server.requests().remove(0);
    assert_eq!(sent.body, b"replaced");
    assert_eq!(sent.headers.get("content-length").unwrap(), "8");
    assert_eq!(sent.headers.get("x-edited").unwrap(), "yes");
    assert!(!sent.headers.contains_key("content-encoding"));
}

#[tokio::test]
async fn a_body_decoded_for_a_script_that_fails_goes_on_as_it_came() {
    let skipped = sync_program(|invocation| {
        assert!(invocation.input_pool.is_some(), "its input is not charged");
        Err(ScriptError("the MITM memory budget is full".into()))
    });
    let wire = gzipped(&[b'a'; 400]);
    let handler: Handler = {
        let wire = wire.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            body: wire.clone(),
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("skip".into(), skipped);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("skip.js"), "skip").unwrap();
    rig.config(config(json!([
        r"S = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=skip.js",
    ])))
    .await;
    let mut client = Client::tls(&rig, "example.test", 443, &["http/1.1"])
        .await
        .unwrap();
    let answer = client.get("/p").await;
    assert_eq!(answer.body, wire);
    assert_eq!(answer.header("content-encoding"), "gzip");
    assert_eq!(answer.header("content-length"), wire.len().to_string());
}

#[tokio::test]
async fn a_body_encoded_twice_over_two_fields_passes_untouched_and_takes_no_budget() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &[b'a'; 400]).unwrap();
    let wire = gz.finish().unwrap();
    let handler: Handler = Arc::new({
        let wire = wire.clone();
        move |_| Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into()); 2],
            body: wire.clone(),
        }
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let unreached = sync_program(|_| panic!("a body no decoder reads reached the script"));
    let rig = scripted_on(&server, vec![("skip", unreached)]);
    rig.config(config(json!([
        r"S = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=skip.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let untouched = |answer: crate::testing::Answer| {
        assert_eq!(answer.body, wire);
        let fields = answer.headers.get_all("content-encoding");
        assert_eq!(fields.iter().collect::<Vec<_>>(), ["gzip", "gzip"]);
    };
    untouched(client.get("/p").await);
    let bodies = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    let _full = bodies.try_acquire(bodies.limit() - bodies.used()).unwrap();
    let started = std::time::Instant::now();
    untouched(client.get("/p").await);
    assert!(
        started.elapsed() < crate::limits::BODY_WAIT,
        "refused before any budget is waited for"
    );
}

#[tokio::test]
async fn a_request_script_frames_and_overwrites_only_what_surge_lets_it() {
    let rewrite = sync_program(|invocation| {
        let request = invocation.request.as_ref().unwrap();
        let mut header = request.header.clone();
        // Each adds to the Content-Length it saw, which is 3, the body sent being 8.
        let path = request.url.rsplit('/').next().unwrap();
        let framed: &[(&str, &[&str])] = match path {
            "matched" => &[("Content-Length", &["8"])],
            "wrong" => &[("Content-Length", &["999"])],
            "mixed" => &[("Content-Length", &["3", "8"])],
            "invalid-value" => &[("Content-Length", &["8", "8\0"])],
            "signed" => &[("Content-Length", &["+4"])],
            "twice" => &[("Transfer-Encoding", &["chunked", "chunked"])],
            "invalid-coding" => &[("Transfer-Encoding", &["chunked\0"])],
            _ => &[],
        };
        for (name, values) in framed {
            let values = values.iter().map(ToString::to_string).collect();
            header.insert(name.to_string(), values);
        }
        Ok(ScriptResult {
            header: Some(header),
            body: Some(if path == "signed" {
                b"four".to_vec()
            } else {
                b"replaced".to_vec()
            }),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], crate::engine_tests::api_or_echo()).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("rewrite".into(), rewrite);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("rewrite.js"), "rewrite").unwrap();
    let mut raw = config(json!([
        r"S = type=http-request,pattern=^https://example\.test/,requires-body=1,script-path=rewrite.js",
    ]));
    raw["header-rewrite"] =
        json!([r"http-request ^https://example\.test/dropped header-del Expect"]);
    raw["request-body-mock"] =
        json!([r#"^https://example\.test/mocked data-type=text data="mock""#]);
    rig.config(raw).await;
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    let mut open = client().await.unwrap();
    // The Content-Length handed back as it came is not one the script gave.
    for (path, header, body) in [
        ("/echoed", &[][..], "replaced"),
        ("/matched", &[][..], "replaced"),
        ("/chunked", &[("Transfer-Encoding", "chunked")][..], "old"),
        ("/expect", &[("Expect", "100-continue")][..], "old"),
    ] {
        let request = open.request("POST", path, header, "old");
        let answer = open.send(request).await.unwrap();
        assert_eq!(answer.text(), format!("example.test|{path}||{body}"));
    }
    // A header rewrite that drops Expect does not make the body one to overwrite.
    let request = open.request("POST", "/dropped", &[("Expect", "100-continue")], "old");
    let answer = open.send(request).await.unwrap();
    assert_eq!(answer.text(), "example.test|/dropped||old");
    let request = open.request("POST", "/mocked", &[("Expect", "100-continue")], "old");
    let answer = open.send(request).await.unwrap();
    assert_eq!(answer.text(), "example.test|/mocked||mock");
    let sent = server.heads.load(std::sync::atomic::Ordering::SeqCst);
    for path in [
        "/wrong",
        "/mixed",
        "/twice",
        "/invalid-value",
        "/signed",
        "/invalid-coding",
    ] {
        let mut rejected = client().await.unwrap();
        let request = rejected.request("POST", path, &[], "old");
        let answer = rejected.send(request).await;
        assert!(
            answer.is_err(),
            "{path}: an ambiguously framed request is rejected"
        );
    }
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), sent);
}

#[tokio::test]
async fn a_head_only_response_script_keeps_how_the_unread_body_is_encoded() {
    let handler: Handler = Arc::new(|_| Reply {
        status: 200,
        headers: vec![("Content-Encoding".into(), "br".into())],
        body: b"opaque".to_vec(),
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let replace = sync_program(|_| {
        Ok(ScriptResult {
            header: Some([("X-A".to_string(), vec!["b".to_string()])].into()),
            ..ScriptResult::default()
        })
    });
    let rig = scripted_on(&server, vec![("replace", replace)]);
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=replace.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let answer = client.get("/p").await;
    assert_eq!(answer.header("x-a"), "b");
    assert_eq!(answer.header("content-encoding"), "br");
}

#[tokio::test]
async fn a_script_head_cannot_bring_back_what_its_connection_header_names() {
    let names = sync_program(|_| {
        let header = [("Connection", "Content-Encoding"), ("X-A", "b")]
            .map(|(name, value)| (name.to_string(), vec![value.to_string()]));
        Ok(ScriptResult {
            header: Some(header.into_iter().collect()),
            ..ScriptResult::default()
        })
    });
    let handler: Handler = Arc::new(|_| Reply {
        status: 200,
        headers: vec![("Content-Encoding".into(), "br".into())],
        body: b"opaque".to_vec(),
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = scripted_on(&server, vec![("names", names)]);
    rig.config(config(json!([
        r"Q = type=http-request,pattern=^https://example\.test/,script-path=names.js",
        r"R = type=http-response,pattern=^https://example\.test/,script-path=names.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/p", &[("Content-Encoding", "br")], "sealed");
    let answer = client.send(request).await.unwrap();
    assert_eq!(answer.header("x-a"), "b");
    assert!(!answer.headers.contains_key("content-encoding"));
    let sent = server.requests().remove(0);
    assert_eq!(sent.headers.get("x-a").unwrap(), "b");
    assert!(!sent.headers.contains_key("content-encoding"));
}

#[tokio::test]
async fn a_length_a_script_head_names_in_connection_stays_out() {
    let drops = sync_program(|_| {
        let header = [("Connection", "Content-Length"), ("Content-Length", "10")]
            .map(|(name, value)| (name.to_string(), vec![value.to_string()]));
        Ok(ScriptResult {
            header: Some(header.into()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("0123456789"))).await;
    let rig = scripted_on(&server, vec![("drops", drops)]);
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=drops.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("HEAD", "/p", &[], "");
    let head = client.send(request).await.unwrap();
    assert!(!head.headers.contains_key("content-length"));
}

#[tokio::test]
async fn an_answer_a_script_makes_204_carries_nothing_over_http2() {
    let gone = sync_program(|_| {
        Ok(ScriptResult {
            status: 204,
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["h2"], Arc::new(|_| Reply::ok("0123456789"))).await;
    let rig = scripted_on(&server, vec![("gone", gone)]);
    let mut raw = config(json!([
        r"G = type=http-response,pattern=^https://example\.test/,script-path=gone.js",
    ]));
    raw["h2"] = json!(true);
    rig.config(raw).await;
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let answer = client.get("/p").await;
    assert_eq!(answer.status.as_u16(), 204);
    assert!(!answer.headers.contains_key("content-length"));
    assert!(answer.body.is_empty());
}

#[tokio::test]
async fn a_response_rule_reads_the_request_line_its_connection_took() {
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("ok"))).await;
    let rig = rig_for(&server, None);
    let mut raw = config(json!([]));
    raw["header-rewrite"] = json!([
        r"http-response ^https://example\.test/ request-head HTTP/1\.1 header-add X-Line h1",
    ]);
    raw["h2"] = json!(true);
    let errors = rig.config(raw).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    assert_eq!(client.get("/p").await.header("x-line"), "h1");
}

#[tokio::test]
async fn a_response_script_reads_the_head_that_was_sent() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let reads = {
        let seen = seen.clone();
        sync_program(move |invocation| {
            *lock(&seen) = invocation.request.as_ref().map(|r| r.header.clone());
            Ok(ScriptResult::default())
        })
    };
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = scripted_on(&server, vec![("reads", reads)]);
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=reads.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let headers = [("Connection", "x-hop"), ("X-Hop", "1"), ("X-Kept", "1")];
    let request = client.request("GET", "/p", &headers, "");
    client.send(request).await.unwrap();
    let header = lock(&seen).take().unwrap();
    assert_eq!(header["X-Kept"], ["1"]);
    assert_eq!(header["Host"], ["example.test"]);
    assert!(!header.contains_key("X-Hop"));
}

#[tokio::test]
async fn a_response_script_head_leaves_the_length_to_the_answer() {
    let adds = sync_program(|_| {
        Ok(ScriptResult {
            header: Some([("X-Added".into(), vec!["1".into()])].into()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("0123456789"))).await;
    let rig = scripted_on(&server, vec![("adds", adds)]);
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=adds.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("HEAD", "/p", &[], "");
    let head = client.send(request).await.unwrap();
    assert_eq!(head.header("x-added"), "1");
    assert_eq!(head.header("content-length"), "10");
}

#[tokio::test]
async fn a_304_a_script_makes_200_states_the_length_of_what_it_sends() {
    let revives = sync_program(|_| {
        Ok(ScriptResult {
            status: 200,
            header: Some([("X-Added".into(), vec!["1".into()])].into()),
            ..ScriptResult::default()
        })
    });
    // Written by hand: a test server leaves the length off its own 304.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        read_request_head(&mut socket).await;
        let reply =
            b"HTTP/1.1 304 Not Modified\r\nContent-Length: 123\r\nConnection: close\r\n\r\n";
        socket.write_all(reply).await.unwrap();
        let _ = socket.shutdown().await;
    });
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("revives".into(), revives);
    let rig = rig_dialing(addr, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    write_scripts(&rig, &["revives"]);
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "script": [r"R = type=http-response,pattern=^http://example\.test/,script-path=revives.js"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    rig.mitm.set_capture(true);
    let request = "GET /p HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
    let wire = wire_exchange(&rig, request).await;
    let (head, body) = split_head(&wire);
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(head.contains("content-length: 0"), "{head}");
    assert!(body.is_empty());
    // The wire alone would not tell: the server writing it corrects a length its body belies.
    let answered = rig.mitm.exchange(1).unwrap().response_header.unwrap();
    assert_eq!(answered["Content-Length"], ["0"]);
    origin.await.unwrap();
}

#[tokio::test]
async fn a_trailer_a_script_declares_for_an_unread_body_decides_what_frames_it() {
    let declares = sync_program(|request| {
        let url = &request.request.as_ref().unwrap().url;
        let framing = if url.ends_with("/counted") {
            ("Content-Length", "04")
        } else {
            ("Transfer-Encoding", "chunked")
        };
        let header = [framing, ("Trailer", "x-sum")]
            .map(|(name, value)| (name.to_string(), vec![value.to_string()]));
        Ok(ScriptResult {
            header: Some(header.into()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = scripted_on(&server, vec![("declare", declares)]);
    rig.config(config(json!([
        r"Q = type=http-request,pattern=^https://example\.test/,script-path=declare.js",
    ])))
    .await;
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    let mut counted = client().await.unwrap();
    let request = counted.request("POST", "/counted", &[], "body");
    assert!(
        counted.send(request).await.is_err(),
        "a length beside a trailer"
    );
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let mut chunked = client().await.unwrap();
    let request = chunked.request("POST", "/chunked", &[], "body");
    assert_eq!(chunked.send(request).await.unwrap().status, 200);
    let sent = server.requests().remove(0);
    assert_eq!(sent.headers.get("trailer").unwrap(), "x-sum");
    assert_eq!(sent.headers.get("transfer-encoding").unwrap(), "chunked");
    assert!(!sent.headers.contains_key("content-length"));
    assert_eq!(sent.body, b"body");
}

#[tokio::test]
async fn an_encoding_a_script_names_for_an_unread_body_stands_over_the_one_recorded() {
    let renames = sync_program(|invocation| {
        let mut header = ["Content-Encoding", "Trailer"]
            .map(|name| (name.to_string(), vec!["x-named".to_string()]))
            .into_iter()
            .collect::<crate::script::HeaderList>();
        if invocation.response.is_some() {
            header.insert("Content-Length".into(), vec!["999".into()]);
            header.insert("Transfer-Encoding".into(), vec!["identity".into()]);
        }
        Ok(ScriptResult {
            header: Some(header),
            ..ScriptResult::default()
        })
    });
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, b"unmatched").unwrap();
    let wire = gz.finish().unwrap();
    let handler: Handler = {
        let wire = wire.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            body: wire.clone(),
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = scripted_on(&server, vec![("rename", renames)]);
    let mut raw = config(json!([
        r"Q = type=http-request,pattern=^https://example\.test/,script-path=rename.js",
        r"R = type=http-response,pattern=^https://example\.test/,script-path=rename.js",
    ]));
    // Rewrites with no room for their output, so the encoding is recorded as it came.
    raw["limits"] = json!({"max-body-size": 64, "body-buffer": 512});
    let grown = "x".repeat(600);
    raw["body-rewrite"] = json!([
        format!(r"http-request ^https://example\.test/ body {grown}"),
        format!(r"http-response ^https://example\.test/ unmatched {grown}"),
    ]);
    rig.config(raw).await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/p", &[("Content-Encoding", "identity")], "body");
    let answer = client.send(request).await.unwrap();
    let sent = server.requests().remove(0).headers;
    assert_eq!(sent.get("content-encoding").unwrap(), "x-named");
    assert!(!sent.contains_key("trailer"), "no field of it ever came");
    assert_eq!(answer.header("content-encoding"), "x-named");
    assert!(!answer.headers.contains_key("trailer"));
    assert!(!answer.headers.contains_key("transfer-encoding"));
    assert_eq!(answer.header("content-length"), wire.len().to_string());
    assert_eq!(answer.body, wire);
}

#[tokio::test]
async fn a_response_script_reads_the_length_of_the_body_a_rewrite_left() {
    let seen = Arc::new(std::sync::Mutex::new(String::new()));
    let sink = seen.clone();
    let reads = sync_program(move |invocation| {
        let response = invocation.response.as_ref().unwrap();
        *lock(&sink) = crate::testing::header_value(&response.header, "content-length");
        Ok(ScriptResult::default())
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("a"))).await;
    let rig = scripted_on(&server, vec![("reads", reads)]);
    let mut raw = config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=reads.js",
    ]));
    raw["body-rewrite"] = json!([r"http-response ^https://example\.test/ a aaaa"]);
    let errors = rig.config(raw).await;
    assert!(errors.is_empty(), "{errors:?}");
    let answer = rig.client().await.get("/p").await;
    assert_eq!(answer.text(), "aaaa");
    assert_eq!(*lock(&seen), "4");
}

#[tokio::test]
async fn a_head_only_response_script_keeps_the_length_when_inflation_passes_the_limit() {
    let limit = 128;
    let plain = vec![b'a'; 4096];
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, &plain).unwrap();
    let wire = gz.finish().unwrap();
    assert!(wire.len() < limit && limit < plain.len());
    let length = wire.len().to_string();
    let handler: Handler = {
        let wire = wire.clone();
        let length = length.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: vec![
                ("Content-Encoding".into(), "gzip".into()),
                ("Content-Length".into(), length.clone()),
            ],
            body: wire.clone(),
        })
    };
    let replace = sync_program(|_| {
        Ok(ScriptResult {
            header: Some([("X-Added".into(), vec!["from-script".into()])].into()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = scripted_on(&server, vec![("replace", replace)]);
    let mut raw = config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=replace.js",
    ]));
    raw["limits"] = json!({"max-body-size": limit, "body-buffer": 2048});
    raw["body-rewrite"] = json!([r"http-response ^https://example\.test/ ^a+$ changed"]);
    let errors = rig.config(raw).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let answer = client.get("/p").await;
    assert_eq!(answer.header("x-added"), "from-script");
    assert_eq!(answer.header("content-encoding"), "gzip");
    assert_eq!(answer.body, wire);
    assert_eq!(
        (
            answer.header("content-length"),
            answer.headers.get("transfer-encoding"),
        ),
        (length, None),
    );
}

#[tokio::test]
async fn a_replayed_body_loses_an_encoding_its_connection_header_names() {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, b"hello world").unwrap();
    let wire = gz.finish().unwrap();
    let handler: Handler = {
        let wire = wire.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: vec![
                ("Content-Encoding".into(), "gzip".into()),
                ("Connection".into(), "Content-Encoding".into()),
            ],
            body: wire.clone(),
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = rig_for(&server, None);
    let mut raw = config(json!([]));
    raw["limits"] = json!({"max-body-size": 128, "body-buffer": 2048});
    let grown = "x".repeat(600);
    raw["body-rewrite"] = json!([format!(
        r"http-response ^https://example\.test/ world {grown}"
    )]);
    let errors = rig.config(raw).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let answer = client.get("/p").await;
    assert_eq!(answer.body, wire);
    assert!(!answer.headers.contains_key("content-encoding"));
}

#[tokio::test]
async fn a_body_a_rewrite_read_whole_is_framed_by_what_it_holds_not_by_a_scripts_trailer() {
    let declares = sync_program(|_| {
        Ok(ScriptResult {
            header: Some([("Trailer".into(), vec!["x-named".into()])].into()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("as it came"))).await;
    let rig = scripted_on(&server, vec![("declare", declares)]);
    let mut raw = config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=declare.js",
    ]));
    raw["body-rewrite"] = json!([r"http-response ^https://example\.test/ unmatched changed"]);
    let errors = rig.config(raw).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let answer = client.get("/p").await;
    assert_eq!(answer.header("content-length"), "10");
    assert!(!answer.headers.contains_key("trailer"));
    assert!(!answer.headers.contains_key("transfer-encoding"));
    assert_eq!(answer.text(), "as it came");
}

#[tokio::test]
async fn a_response_script_gets_a_decoded_body_and_the_request_id() {
    let ids = Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let tag = {
        let ids = ids.clone();
        sync_program(move |invocation| {
            lock(&ids).0 = invocation.request.as_ref().unwrap().id.clone();
            Ok(ScriptResult::default())
        })
    };
    let respond = {
        let ids = ids.clone();
        sync_program(move |invocation| {
            lock(&ids).1 = invocation.request.as_ref().unwrap().id.clone();
            let response = invocation.response.as_ref().unwrap();
            if !header_value(&response.header, "content-encoding").is_empty() {
                return Err(ScriptError("the script got an encoded body".into()));
            }
            let mut header = response.header.clone();
            header.insert("X-Status".into(), vec![response.status.to_string()]);
            let body = String::from_utf8(response.body.as_deref().unwrap_or_default().to_vec())
                .unwrap()
                .replace(r#""ad":true"#, r#""ad":false"#);
            Ok(ScriptResult {
                status: 299,
                header: Some(header),
                body: Some(body.into_bytes()),
                ..ScriptResult::default()
            })
        })
    };
    let handler: Handler = Arc::new(|seen| {
        assert_eq!(seen.headers.get("accept-encoding").unwrap(), "identity");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, br#"{"ad":true,"items":[]}"#).unwrap();
        Reply {
            status: 200,
            headers: vec![("Content-Encoding".into(), "gzip".into())],
            body: gz.finish().unwrap(),
        }
    });
    let server = start_server(true, &["h2", "http/1.1"], handler).await;
    let rig = scripted_on(&server, vec![("tag", tag), ("resp", respond)]);
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "h2": true,
        "script": [
            r"tag = type=http-request,pattern=^https://example\.test/api,script-path=tag.js",
            r"resp = type=http-response,pattern=^https://example\.test/api,requires-body=true,script-path=resp.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = client.request("GET", "/api", &[("Accept-Encoding", "gzip")], "");
    let answer = client.send(request).await.unwrap();
    assert_eq!(
        (
            answer.status.as_u16(),
            answer.header("x-status").as_str(),
            answer.text().as_str()
        ),
        (299, "200", r#"{"ad":false,"items":[]}"#)
    );
    assert_eq!(answer.header("content-encoding"), "");
    let (request_id, response_id) = lock(&ids).clone();
    assert!(!request_id.is_empty() && request_id == response_id);
}

#[tokio::test]
async fn scripts_leave_what_they_fail_on_time_out_on_or_cannot_read() {
    let runs = Arc::new(AtomicUsize::new(0));
    let counted = |result: fn() -> Result<ScriptResult, ScriptError>| {
        let runs = runs.clone();
        sync_program(move |_| {
            runs.fetch_add(1, Ordering::SeqCst);
            result()
        })
    };
    let hangs: Arc<dyn ScriptProgram> = {
        let runs = runs.clone();
        Arc::new(crate::script::testkit::FakeProgram(Arc::new(move |_| {
            runs.fetch_add(1, Ordering::SeqCst);
            Box::pin(std::future::pending())
        })))
    };
    fn replace(text: &str) -> Result<ScriptResult, ScriptError> {
        Ok(ScriptResult {
            body: Some(text.as_bytes().to_vec()),
            ..ScriptResult::default()
        })
    }
    let handler: Handler = Arc::new(|seen| match seen.path.as_str() {
        "/binary" => Reply {
            status: 200,
            headers: Vec::new(),
            body: vec![0xff, 0xfe, 0x00],
        },
        _ => Reply::ok("upstream body"),
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let mut runtime = FakeRuntime::default();
    for (name, program) in [
        (
            "throws",
            counted(|| Err(ScriptError("TypeError: undefined is not a function".into()))),
        ),
        ("hangs", hangs),
        ("small", counted(|| replace("small"))),
        ("text", counted(|| replace("text"))),
    ] {
        runtime.0.insert(name.into(), program);
    }
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    for name in ["throws", "hangs", "small", "text"] {
        std::fs::write(rig.resources().join(format!("{name}.js")), name).unwrap();
    }
    let errors = rig.config(config(json!([
        "throws = type=http-response,pattern=/throws,requires-body=1,script-path=throws.js",
        "hangs = type=http-response,pattern=/hangs,requires-body=1,timeout=0.2,script-path=hangs.js",
        "small = type=http-response,pattern=/small,requires-body=1,max-size=4,script-path=small.js",
        "text = type=http-response,pattern=/binary,requires-body=1,script-path=text.js",
    ]))).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    for path in ["/throws", "/hangs", "/small"] {
        let started = std::time::Instant::now();
        let answer = client.get(path).await;
        assert_eq!(
            (answer.status.as_u16(), answer.text().as_str()),
            (200, "upstream body"),
            "{path}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{path} took {:?}",
            started.elapsed()
        );
    }
    assert_eq!(client.get("/binary").await.body, [0xff, 0xfe, 0x00]);
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "only the scripts whose bodies fit ran"
    );
}

#[derive(Clone, Debug, PartialEq)]
struct Run {
    name: String,
    kind: String,
    cronexp: String,
    event: String,
    trigger: String,
    argument: Option<serde_json::Value>,
}

fn recording(runs: Arc<std::sync::Mutex<Vec<Run>>>) -> Arc<dyn ScriptProgram> {
    sync_program(move |invocation| {
        lock(&runs).push(Run {
            name: invocation.name.clone(),
            kind: invocation.kind.clone(),
            cronexp: invocation.cronexp.clone(),
            event: invocation
                .event
                .as_ref()
                .map(|event| event.name.clone())
                .unwrap_or_default(),
            trigger: invocation.trigger.clone(),
            argument: invocation.argument.clone(),
        });
        Ok(ScriptResult::default())
    })
}

#[tokio::test]
async fn cron_scripts_run_while_started() {
    let runs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (_server, rig) = scripted(vec![("tick", recording(runs.clone()))]).await;
    rig.config(config(json!([
        r#"Tick = type=cron,cronexp="* * * * * *",script-path=tick.js,argument=a"#,
    ])))
    .await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(lock(&runs).is_empty(), "a cron script ran while stopped");
    rig.mitm.set_running(true);
    assert!(eventually(|| !lock(&runs).is_empty()).await);
    assert_eq!(
        lock(&runs)[0],
        Run {
            name: "Tick".into(),
            kind: "cron".into(),
            cronexp: "* * * * * *".into(),
            event: String::new(),
            trigger: String::new(),
            argument: Some(json!("a")),
        }
    );
    rig.mitm.set_running(false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let stopped = lock(&runs).len();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        lock(&runs).len(),
        stopped,
        "a cron script ran after the stop"
    );
}

#[tokio::test]
async fn event_scripts_run_on_their_event_while_started() {
    let runs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (_server, rig) = scripted(vec![("net", recording(runs.clone()))]).await;
    rig.config(config(json!([format!(
        "Net = type=event,event-name={EVENT_NETWORK_CHANGED},script-path=net.js"
    ),])))
        .await;
    rig.mitm.notify(EVENT_NETWORK_CHANGED);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(lock(&runs).is_empty(), "ran while stopped");
    rig.mitm.set_running(true);
    rig.mitm.notify(EVENT_ENGINE_STARTED);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(lock(&runs).is_empty(), "ran on another event");
    rig.mitm.notify(EVENT_NETWORK_CHANGED);
    assert!(eventually(|| !lock(&runs).is_empty()).await);
    assert_eq!(lock(&runs)[0].event, EVENT_NETWORK_CHANGED);
}

#[tokio::test]
async fn the_user_runs_a_task_and_sees_what_it_wrote() {
    let tool = sync_program(|invocation| {
        if let Some(console) = &invocation.console {
            console(&format!("hello {}", invocation.trigger));
        }
        Ok(ScriptResult {
            value: br#"{"title":"IP"}"#.to_vec(),
            ..ScriptResult::default()
        })
    });
    let (release, released) = tokio::sync::watch::channel(false);
    let slow: Arc<dyn ScriptProgram> =
        Arc::new(crate::script::testkit::FakeProgram(Arc::new(move |_| {
            let mut released = released.clone();
            Box::pin(async move {
                let _ = released.wait_for(|done| *done).await;
                Ok(ScriptResult::default())
            })
        })));
    let (_server, rig) = scripted(vec![("tool", tool), ("slow", slow)]).await;
    rig.config(config(json!([
        "Tool = type=generic,script-path=tool.js",
        "Slow = type=generic,script-path=slow.js",
        "Sample = type=http-response,pattern=a,script-path=tool.js",
    ])))
    .await;
    let output = rig.mitm.run_script("Tool").await.unwrap();
    assert_eq!(
        (
            output.logs.as_slice(),
            output.result.as_str(),
            output.error.as_str()
        ),
        (&["hello button".to_string()][..], r#"{"title":"IP"}"#, "")
    );
    assert!(
        matches!(
            rig.mitm.run_script("Sample").await,
            Err(ScriptRunError::NotFound(_))
        ),
        "an http script ran without a request"
    );

    let running = tokio::spawn({
        let mitm_engine = rig.mitm.engine().unwrap();
        async move { mitm_engine.run_script("Slow").await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = rig.mitm.run_script("Slow").await.unwrap();
    assert_eq!(second.error, "the script is still running");
    release.send(true).unwrap();
    assert_eq!(running.await.unwrap().unwrap().error, "");

    rig.config(config(json!([
        "Tool = type=generic,script-path=tool.js",
        r#"Tool = type=cron,cronexp="0 * * * *",script-path=tool.js"#,
    ])))
    .await;
    assert!(
        matches!(
            rig.mitm.run_script("Tool").await,
            Err(ScriptRunError::Ambiguous(name)) if name == "Tool"
        ),
        "one of two scripts of the same name ran"
    );
}

#[tokio::test]
async fn a_grpc_response_a_binary_script_rewrites_keeps_its_trailers() {
    use http_body_util::{BodyExt, StreamBody};

    use crate::testing::{Service, Wire, start_service};

    let service: Service = Arc::new(|_request| {
        Box::pin(async {
            let mut trailers = http::HeaderMap::new();
            trailers.insert("grpc-status", http::HeaderValue::from_static("0"));
            let frames = futures_util::stream::iter([
                Ok(hyper::body::Frame::data(bytes::Bytes::from_static(b"ad"))),
                Ok(hyper::body::Frame::trailers(trailers)),
            ]);
            http::Response::builder()
                .header("Content-Type", "application/grpc")
                .body(StreamBody::new(frames).boxed())
                .unwrap()
        })
    });
    let seen = Arc::new(std::sync::Mutex::new(None));
    let program = {
        let seen = seen.clone();
        sync_program(move |invocation| {
            let response = invocation.response.as_ref().unwrap();
            *lock(&seen) = response.trailers.clone();
            Ok(ScriptResult {
                body: Some(b"ok".to_vec()),
                ..ScriptResult::default()
            })
        })
    };
    let server = start_service(&["h2"], service).await;
    let rig = scripted_on(&server, vec![("grpc", program)]);
    rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "h2": true,
        "script": [
            r"grpc = type=http-response,pattern=^https://example\.test/,requires-body=1,binary-body-mode=1,script-path=grpc.js",
        ],
    })).await;
    let client = Client::tls(&rig, "example.test", 443, &["h2"])
        .await
        .unwrap();
    let request = http::Request::builder()
        .method("POST")
        .uri("https://example.test/svc/Method")
        .header("Content-Type", "application/grpc")
        .header("TE", "trailers")
        .body(http_body_util::Full::new(bytes::Bytes::new()))
        .unwrap();
    let Wire::H2(sender) = &client.wire else {
        panic!("not h2")
    };
    let response = sender.clone().send_request(request).await.unwrap();
    let collected = response.into_body().collect().await.unwrap();
    let trailers = collected.trailers().cloned().unwrap_or_default();
    assert_eq!(&collected.to_bytes()[..], b"ok");
    assert_eq!(trailers.get("grpc-status").unwrap(), "0");
    let seen = lock(&seen).clone().unwrap();
    assert_eq!(seen["Grpc-Status"], ["0"]);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_quantumult_x_modules_body_script_runs_on_a_binary_response() {
    use std::collections::BTreeMap;

    use concord_config::mitm::MitmDef;
    use concord_config::mitm::module::{Environment, ModuleInput, read_module};
    use concord_config::mitm::modules::{AppliedModule, ModuleSpec, compose};

    use crate::config::RawConfig;

    let handler: Handler = Arc::new(|request| {
        let kind = if request.path == "/grpc" {
            "application/grpc"
        } else {
            "application/x-protobuf"
        };
        Reply {
            status: 200,
            headers: vec![("Content-Type".into(), kind.into())],
            body: vec![0x0a, 0xff, 0x01],
        }
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(
        rig.resources().join("reverse.js"),
        "$done({bodyBytes: new Uint8Array($response.bodyBytes).slice().reverse().buffer})",
    )
    .unwrap();
    let text = r"^https://example\.test/ url script-response-body https://cdn.test/reverse.js";
    let none = BTreeMap::new();
    let environment = Environment {
        system: String::new(),
        language: String::new(),
    };
    let def = read_module(
        text,
        &ModuleInput {
            arguments: &none,
            attachments: &none,
            environment: &environment,
        },
    );
    let module = AppliedModule {
        spec: ModuleSpec::default(),
        text: text.to_string(),
        def,
        problem: None,
        refused_rules: Vec::new(),
    };
    let own =
        json!({"enable": true, "hostname": ["example.test"], "skip-server-cert-verify": true});
    let own = MitmDef::read(&serde_json::from_value::<RawConfig>(own).unwrap());
    let section = compose(&own, &[module], |_| Some("reverse.js".to_string()));
    let errors = rig.config_def(section).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    for path in ["/protobuf", "/grpc"] {
        assert_eq!(client.get(path).await.body, [0x01, 0xff, 0x0a], "{path}");
    }
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_text_script_leaves_a_grpc_response_alone_though_it_is_utf8() {
    let handler: Handler = Arc::new(|request| {
        let kind = if request.path == "/grpc" {
            "application/grpc"
        } else {
            "text/plain"
        };
        Reply {
            status: 200,
            headers: vec![("Content-Type".into(), kind.into())],
            body: b"text".to_vec(),
        }
    });
    let server = start_server(true, &["http/1.1"], handler).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("ran.js"), "$done({body: 'ran'})").unwrap();
    rig.config(config(json!([
        r"S = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=ran.js",
    ])))
    .await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/plain").await.body, b"ran");
    assert_eq!(client.get("/grpc").await.body, b"text");
}

#[tokio::test]
async fn a_script_line_asks_for_full_header_mode() {
    let asked = Arc::new(std::sync::Mutex::new(None));
    let program = {
        let asked = asked.clone();
        sync_program(move |invocation| {
            *lock(&asked) = Some(invocation.full_header);
            Ok(ScriptResult::default())
        })
    };
    let (_server, rig) = scripted(vec![("full", program)]).await;
    rig.config(config(json!([
        r"F = type=http-request,pattern=^https://example\.test/,full-header-mode=true,script-path=full.js",
    ]))).await;
    let mut client = rig.client().await;
    client.get("/p").await;
    assert_eq!(*lock(&asked), Some(true));
}

#[tokio::test]
async fn max_size_minus_one_reads_a_body_past_the_engine_limit_for_one() {
    let default_body = crate::limits::Limits::defaults().max_body_size;
    let big = vec![b'a'; usize::try_from(default_body).unwrap() + (1 << 20)];
    let handler: Handler = {
        let big = big.clone();
        Arc::new(move |_| Reply {
            status: 200,
            headers: Vec::new(),
            body: big.clone(),
        })
    };
    let server = start_server(true, &["http/1.1"], handler).await;
    let replaces = sync_program(|_| {
        Ok(ScriptResult {
            body: Some(b"read".to_vec()),
            ..ScriptResult::default()
        })
    });
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("all".into(), replaces.clone());
    runtime.0.insert("default".into(), replaces);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    for name in ["all", "default"] {
        std::fs::write(rig.resources().join(format!("{name}.js")), name).unwrap();
    }
    let errors = rig
        .config(config(json!([
            "all = type=http-response,pattern=/all,requires-body=1,max-size=-1,script-path=all.js",
            "default = type=http-response,pattern=/default,requires-body=1,script-path=default.js",
        ])))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    assert_eq!(client.get("/all").await.text(), "read");
    assert_eq!(client.get("/default").await.body.len(), big.len());
}

fn posts_a_notice() -> Arc<dyn ScriptProgram> {
    sync_program(|invocation| {
        let notify = invocation
            .notify
            .as_ref()
            .expect("a sink for notifications");
        notify(ScriptNotification {
            script: invocation.name.clone(),
            title: "t".into(),
            subtitle: String::new(),
            body: "b".into(),
            url: "https://a.test/".into(),
            at: std::time::SystemTime::now(),
            connection: None,
            exchange: None,
        });
        Ok(ScriptResult::default())
    })
}

#[tokio::test]
async fn a_script_notification_goes_out_as_an_event() {
    let (_server, rig) = scripted(vec![("notes", posts_a_notice())]).await;
    rig.config(config(json!([
        r"N = type=http-request,pattern=^https://example\.test/,script-path=notes.js",
        r"R = type=http-response,pattern=^https://example\.test/,script-path=notes.js",
    ])))
    .await;
    let mut client = rig.client().await;
    client.get("/p").await;
    rig.mitm.set_capture(true);
    client.get("/q").await;
    let notices = rig.notices.taken();
    assert_eq!(
        notices
            .iter()
            .map(|notice| (notice.script.as_str(), notice.url.as_str()))
            .collect::<Vec<_>>(),
        [("N", "https://a.test/"), ("R", "https://a.test/")].repeat(2)
    );
    let captured = rig.mitm.exchanges("conn-1").exchanges;
    let exchange = Some(captured[0].id);
    assert_eq!(
        notices
            .iter()
            .map(|notice| (notice.connection, notice.exchange))
            .collect::<Vec<_>>(),
        [
            (Some(1), None),
            (Some(1), None),
            (Some(1), exchange),
            (Some(1), exchange)
        ],
        "a notice names the connection, and the exchange while capture is on"
    );
}

#[tokio::test]
async fn a_notice_on_a_request_bound_elsewhere_names_no_connection_until_it_is_sent() {
    let (_server, rig) = scripted(vec![("notes", posts_a_notice())]).await;
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "url-rewrite": [r"^https://example\.test/away https://other.test/away"],
            "script": [
                r"N = type=http-request,pattern=^https://other\.test/,script-path=notes.js",
                r"R = type=http-response,pattern=^https://other\.test/,script-path=notes.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    client.get("/away").await;
    let notices = rig.notices.taken();
    let named: Vec<_> = notices
        .iter()
        .map(|notice| (notice.script.as_str(), notice.connection))
        .collect();
    assert_eq!(named.len(), 2, "{named:?}");
    assert_eq!(named[0], ("N", None));
    assert!(
        named[1].0 == "R" && named[1].1.is_some_and(|seq| seq != 1),
        "the response names the connection to other.test: {named:?}"
    );
}

#[tokio::test]
async fn stage_boundaries_rescan_url_after_whole_head_url_rewrite_and_request_script() {
    let seen_ids = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let req_ids = seen_ids.clone();
    let req_script = sync_program(move |inv| {
        lock(&req_ids).push(inv.request.as_ref().unwrap().id.clone());
        Ok(ScriptResult {
            url: "https://example.test/three".to_string(),
            ..ScriptResult::default()
        })
    });
    let resp_ids = seen_ids.clone();
    let resp_script = sync_program(move |inv| {
        lock(&resp_ids).push(inv.request.as_ref().unwrap().id.clone());
        let mut header = inv.response.as_ref().unwrap().header.clone();
        header.insert("X-Resp-Script".to_string(), vec!["ran".to_string()]);
        Ok(ScriptResult {
            header: Some(header),
            ..ScriptResult::default()
        })
    });

    // Case A: whole-head rewrites /A%2fb?q=%2B -> /one, url-rewrite -> /two, map-local hits /two.
    let (_server, rig) = scripted(vec![("req", req_script), ("resp", resp_script)]).await;
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "header-rewrite": [
            r"http-request ^https://example\.test/A%2fb\?q=%2B header-text-replace ^(GET\s+)/A%2fb\?q=%2B(\s+HTTP/) $1/one$2",
        ],
        "url-rewrite": [
            r"^https://example\.test/one https://example.test/two header",
        ],
        "map-local": [
            r#"^https://example\.test/two data-type=text data="local-two" status-code=200"#,
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let reply = client.get("/A%2fb?q=%2B").await;
    assert_eq!(reply.text(), "local-two");

    // Case B: no map-local; request script rewrites /two -> /three; response rules + script hit /three
    // and both request & response scripts receive the same non-empty request ID.
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "header-rewrite": [
            r"http-request ^https://example\.test/A%2fb\?q=%2B header-text-replace ^(GET\s+)/A%2fb\?q=%2B(\s+HTTP/) $1/one$2",
            r"http-response ^https://example\.test/three header-add X-Resp-Rule yes",
        ],
        "url-rewrite": [
            r"^https://example\.test/one https://example.test/two header",
        ],
        "script": [
            r"req = type=http-request,pattern=^https://example\.test/two,script-path=req.js",
            r"resp = type=http-response,pattern=^https://example\.test/three,script-path=resp.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let reply = client.get("/A%2fb?q=%2B").await;
    assert_eq!(reply.header("x-resp-rule"), "yes");
    assert_eq!(reply.header("x-resp-script"), "ran");
    let ids = lock(&seen_ids).clone();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(!ids[0].is_empty() && ids[0] == ids[1], "{ids:?}");
}

#[tokio::test]
async fn response_precheck_preserves_identity_fallback_sent_headers_and_response_only_id() {
    use crate::testing::{Service, start_service};
    use http_body_util::BodyExt as _;

    let saw_accept_encoding = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mode_on = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ae_log = saw_accept_encoding.clone();
    let mode_flag = mode_on.clone();
    let service: Service = Arc::new(move |req| {
        let ae = req
            .headers()
            .get(http::header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        lock(&ae_log).push(ae);
        let on = mode_flag.load(std::sync::atomic::Ordering::Relaxed);
        Box::pin(async move {
            let mut builder = http::Response::builder().status(200);
            if on {
                builder = builder.header("X-Mode", "on");
            }
            builder
                .body(
                    http_body_util::Full::new(bytes::Bytes::from_static(b"body"))
                        .map_err(|never| match never {})
                        .boxed(),
                )
                .unwrap()
        })
    });

    let ran = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let ran1 = ran.clone();
    let first = sync_program(move |inv| {
        lock(&ran1).push((
            "first".to_string(),
            inv.request.as_ref().unwrap().id.clone(),
        ));
        Ok(ScriptResult::default())
    });
    let ran2 = ran.clone();
    let second = sync_program(move |inv| {
        lock(&ran2).push((
            "second".to_string(),
            inv.request.as_ref().unwrap().id.clone(),
        ));
        Ok(ScriptResult::default())
    });

    let server = start_service(&["http/1.1"], service).await;
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("first".into(), first);
    runtime.0.insert("second".into(), second);
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("first.js"), "first").unwrap();
    std::fs::write(rig.resources().join("second.js"), "second").unwrap();

    // Two response scripts on the same URL: first requires-body + X-Mode: on, second unconditional.
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "script": [
            r"s1 = type=http-response,pattern=^https://example\.test/item,requires-body=1,response-head=X-Mode:\s*on,script-path=first.js",
            r"s2 = type=http-response,pattern=^https://example\.test/item,script-path=second.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    client.get("/item").await;
    mode_on.store(true, std::sync::atomic::Ordering::Relaxed);
    client.get("/item").await;

    let ae = lock(&saw_accept_encoding).clone();
    assert_eq!(ae, vec!["identity", "identity"]);
    let log = lock(&ran).clone();
    assert_eq!(log.len(), 2, "{log:?}");
    assert_eq!(log[0].0, "second");
    assert!(
        !log[0].1.is_empty(),
        "response-only script must have non-empty request ID"
    );
    assert_eq!(log[1].0, "first");
    assert!(!log[1].1.is_empty());

    // Response header rewrite with request-head condition sees rewritten request header even with NO scripts.
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "header-rewrite": [
            r"http-request ^https://example\.test/cond header-add X-Tag matched",
            r"http-response ^https://example\.test/cond request-head X-Tag:\s*matched header-add X-Saw-Tag yes",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let reply = client.get("/cond").await;
    assert_eq!(reply.header("x-saw-tag"), "yes");
}

#[tokio::test]
async fn body_rewrite_to_script_handoff_respects_limits_buffer_and_pressure() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let avail_during = Arc::new(std::sync::Mutex::new(Vec::<usize>::new()));
    let bodies_slot: Arc<std::sync::Mutex<Option<Arc<crate::body_pool::BodyPool>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let program = {
        let seen = seen.clone();
        let avail_during = avail_during.clone();
        let bodies_slot = bodies_slot.clone();
        sync_program(move |inv| {
            let body = inv
                .response
                .as_ref()
                .and_then(|r| r.body.as_deref())
                .unwrap_or_default();
            let text = String::from_utf8_lossy(body).into_owned();
            lock(&seen).push(text.clone());
            if let Some(sem) = lock(&bodies_slot).as_ref() {
                lock(&avail_during).push(sem.available_permits());
            }
            Ok(ScriptResult {
                body: Some(format!("{text}+script").into_bytes()),
                ..ScriptResult::default()
            })
        })
    };
    let (_server, rig) = scripted(vec![("post", program)]).await;
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {"max-body-size": 160, "body-buffer": 8448},
        "body-rewrite": [
            r"http-response ^https://example\.test/same foo bar",
            r"http-response ^https://example\.test/grow X XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",
            r"http-response ^https://example\.test/big foo bar",
        ],
        "script": [
            r"s1 = type=http-response,pattern=^https://example\.test/same,requires-body=1,script-path=post.js",
            r"s2 = type=http-response,pattern=^https://example\.test/grow,requires-body=1,max-size=128,script-path=post.js",
            r"s3 = type=http-response,pattern=^https://example\.test/big,requires-body=1,max-size=-1,script-path=post.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");
    let bodies = rig.mitm.engine().unwrap().core.shared.bodies.clone();
    *lock(&bodies_slot) = Some(bodies.clone());

    let mut client = Client::tls(&rig, "example.test", 443, &["http/1.1"])
        .await
        .unwrap();
    let _ballast = leave_free(&bodies, 256).await;

    let req = client.request("POST", "/same", &[], "hello foo");
    let reply = client.send(req).await.unwrap();
    assert_eq!(reply.text(), "example.test|/same||hello bar+script");
    assert_eq!(lock(&seen).last().unwrap(), "example.test|/same||hello bar");
    assert!(
        *lock(&avail_during).last().unwrap() < 256,
        "permits must remain held during script execution"
    );
    assert_eq!(bodies.available_permits(), 256);

    let req = client.request("POST", "/grow", &[], "X");
    let reply = client.send(req).await.unwrap();
    let expected_grown = format!("example.test|/grow||{}", "X".repeat(64));
    assert_eq!(reply.text(), format!("{expected_grown}+script"));
    let held = 256 - *lock(&avail_during).last().unwrap();
    assert!(
        held >= expected_grown.len(),
        "permits ({held}) must cover expanded body ({})",
        expected_grown.len()
    );
    assert_eq!(bodies.available_permits(), 256);

    // With only 56 permits free, expanding 21 B -> 84 B overflows the body lease so the rewrite
    // discards the expansion and bypasses further body processing in this direction (downstream
    // requires-body scripts do not re-buffer), forwarding the original 21 B body untouched.
    let taken = bodies.try_acquire(200).unwrap();
    let count_before = lock(&seen).len();
    let req = client.request("POST", "/grow", &[], "X");
    let reply = client.send(req).await.unwrap();
    assert_eq!(
        reply.text(),
        "example.test|/grow||X",
        "over-budget body expansion overflows cleanly back to original bytes and bypasses downstream scripts"
    );
    assert_eq!(lock(&seen).len(), count_before);
    drop(taken);
    assert_eq!(bodies.available_permits(), 256);

    // With only 10 permits free (< 21 B response), both rewrite and script pass through untouched.
    let taken = bodies.try_acquire(246).unwrap();
    let count_before = lock(&seen).len();
    let req = client.request("POST", "/grow", &[], "X");
    let reply = client.send(req).await.unwrap();
    assert_eq!(reply.text(), "example.test|/grow||X");
    assert_eq!(lock(&seen).len(), count_before);
    drop(taken);
    assert_eq!(bodies.available_permits(), 256);

    let count_before = lock(&seen).len();
    let req = client.request("POST", "/grow", &[], "XX");
    let reply = client.send(req).await.unwrap();
    assert_eq!(
        reply.text(),
        format!("example.test|/grow||{}", "X".repeat(128))
    );
    assert_eq!(lock(&seen).len(), count_before);

    let over_max = format!("{}foo", "z".repeat(160));
    let req = client.request("POST", "/big", &[], &over_max);
    let reply = client.send(req).await.unwrap();
    assert_eq!(
        reply.text(),
        format!("example.test|/big||{over_max}+script")
    );
    assert_eq!(bodies.available_permits(), 256);

    let count_before = lock(&seen).len();
    rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
    let req = client.request("POST", "/same", &[], "hello foo");
    assert_eq!(
        client.send(req).await.unwrap().text(),
        "example.test|/same||hello bar"
    );
    assert_eq!(lock(&seen).len(), count_before);

    rig.mitm.set_pressure(PRESSURE_NO_BODIES);
    let req = client.request("POST", "/same", &[], "hello foo");
    assert_eq!(
        client.send(req).await.unwrap().text(),
        "example.test|/same||hello foo"
    );
    assert_eq!(lock(&seen).len(), count_before);
}

struct HoldProgram {
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    value: &'static str,
}
#[async_trait::async_trait]
impl ScriptProgram for HoldProgram {
    async fn run(
        &self,
        _inv: crate::script::ScriptInvocation,
    ) -> Result<ScriptResult, ScriptError> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(ScriptResult {
            value: self.value.as_bytes().to_vec(),
            ..ScriptResult::default()
        })
    }
}

#[tokio::test]
async fn tasks_skipped_under_pressure_do_not_run_when_a_slot_opens() {
    use futures_util::FutureExt;

    let runs = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("task".into(), recording(runs.clone()));
    let rig = rig_dialing(([127, 0, 0, 1], 0).into(), Some(Arc::new(runtime)));
    write_scripts(&rig, &["task"]);
    let errors = rig
        .config(json!({
            "enable": true,
            "limits": { "script-concurrency": 1 },
            "script": [
                r#"Tick = type=cron, cronexp="0 * * * *", script-path=task.js"#,
                format!("Net = type=event, event-name={EVENT_NETWORK_CHANGED}, script-path=task.js"),
                "Tool = type=generic, script-path=task.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let engine = rig.mitm.engine().unwrap();
    for name in ["Tick", "Net", "Tool"] {
        let slot = engine
            .core
            .shared
            .script_pool
            .enter(Duration::ZERO)
            .await
            .unwrap();
        rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
        let mut run = std::pin::pin!(engine.run_script(name));
        let first = run.as_mut().now_or_never();
        rig.mitm.set_pressure(PRESSURE_NONE);
        drop(slot);
        let immediate = first.is_some();
        let output = match first {
            Some(done) => done,
            None => run.await,
        }
        .unwrap();
        assert_eq!(lock(&runs).len(), 0, "{name} ran after pressure cleared");
        assert!(
            immediate && output.error.contains("memory is short"),
            "{output:?}"
        );

        assert!(engine.run_script(name).await.unwrap().error.is_empty());
        assert_eq!(lock(&runs).len(), 1);
        lock(&runs).clear();
    }
}

#[tokio::test]
async fn memory_pressure_pauses_task_scripts_but_not_rule_or_dns_ones() {
    use concord_common::scripts::{DnsScriptAnswer, RuleScriptRequest};
    use futures_util::FutureExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let runs = Arc::new(AtomicUsize::new(0));
    let counted = |value: &'static str| {
        let runs = runs.clone();
        sync_program(move |_| {
            runs.fetch_add(1, Ordering::SeqCst);
            Ok(ScriptResult {
                value: value.as_bytes().to_vec(),
                ..ScriptResult::default()
            })
        })
    };
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (server, rig) = scripted(vec![
        ("task", counted("\"ran\"")),
        ("rule", counted(r#"{"matched":true}"#)),
        ("dns", counted(r#"{"address":"192.0.2.1"}"#)),
        (
            "hold",
            Arc::new(HoldProgram {
                entered: entered.clone(),
                release: release.clone(),
                value: "",
            }),
        ),
    ])
    .await;
    let errors = rig
        .config(json!({
            "enable": true,
            "limits": { "script-concurrency": 1 },
            "script": [
                "Task = type=generic, script-path=task.js",
                "Rule = type=rule, script-path=rule.js",
                "Dns = type=dns, script-path=dns.js",
                "Hold = type=generic, script-path=hold.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let hooks = rig.mitm.script_hooks();
    let request = RuleScriptRequest::default();

    rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
    let output = rig.mitm.run_script("Task").await.unwrap();
    assert!(output.error.contains("memory is short"), "{}", output.error);
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    assert!(hooks.rule("Rule", &request).await);
    assert_ne!(
        hooks.dns("Dns", "example.test").await,
        DnsScriptAnswer::Resolve
    );
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    rig.mitm.set_pressure(PRESSURE_NONE);
    assert_eq!(rig.mitm.run_script("Task").await.unwrap().error, "");
    assert_eq!(runs.load(Ordering::SeqCst), 3);

    let engine = rig.mitm.engine().unwrap();
    let holder = tokio::spawn(async move { engine.run_script("Hold").await });
    entered.notified().await;
    let mut waiter = std::pin::pin!(rig.mitm.run_script("Task"));
    assert!(waiter.as_mut().now_or_never().is_none());
    rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
    release.notify_one();
    holder.await.unwrap().unwrap();
    let output = waiter.await.unwrap();
    assert!(
        output.error.contains("memory is short"),
        "it was already waiting for the slot: {:?}",
        output.error
    );
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    drop(server);
}

#[tokio::test]
async fn script_pool_shares_concurrency_and_per_slot_memory_across_all_kinds() {
    use concord_common::scripts::RuleScriptRequest;

    let observed = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let record = |seen: &Arc<std::sync::Mutex<Vec<u64>>>, value: &'static str| {
        let seen = seen.clone();
        sync_program(move |invocation| {
            lock(&seen).push(invocation.memory_limit);
            Ok(ScriptResult {
                value: value.as_bytes().to_vec(),
                ..ScriptResult::default()
            })
        })
    };

    let http_entered = Arc::new(tokio::sync::Notify::new());
    let http_release = Arc::new(tokio::sync::Notify::new());
    let task_entered = Arc::new(tokio::sync::Notify::new());
    let task_release = Arc::new(tokio::sync::Notify::new());
    let rule_started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rule_prog = {
        let flag = rule_started.clone();
        let seen = observed.clone();
        sync_program(move |invocation| {
            flag.store(true, Ordering::SeqCst);
            lock(&seen).push(invocation.memory_limit);
            Ok(ScriptResult {
                value: br#"{"matched":true}"#.to_vec(),
                ..ScriptResult::default()
            })
        })
    };

    let (server, rig) = scripted(vec![
        ("req", record(&observed, "")),
        ("task1", record(&observed, "\"t1\"")),
        ("rule", rule_prog),
        (
            "hold_http",
            Arc::new(HoldProgram {
                entered: http_entered.clone(),
                release: http_release.clone(),
                value: "",
            }),
        ),
        (
            "hold_task",
            Arc::new(HoldProgram {
                entered: task_entered.clone(),
                release: task_release.clone(),
                value: "\"held\"",
            }),
        ),
    ])
    .await;

    // Defaults: C = 4, script-memory = 480 MiB -> 120 MiB per slot
    // across HTTP, task, and hook scripts (not divided by script-kind gate count).
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "script": [
                "http-request ^https://example\\.test/ script-path=req.js, tag=Req",
                "Task1 = type=generic, script-path=task1.js",
                "Rule = type=rule, script-path=rule.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    assert_eq!(client.get("/mixed").await.status, 200);
    let _ = rig.mitm.run_script("Task1").await.unwrap();
    assert!(
        rig.mitm
            .script_hooks()
            .rule(
                "Rule",
                &RuleScriptRequest {
                    hostname: Some("example.test".to_string()),
                    ..RuleScriptRequest::default()
                }
            )
            .await
    );
    assert_eq!(*lock(&observed), vec![120 << 20, 120 << 20, 120 << 20]);
    drop(client);
    lock(&observed).clear();

    // Global C = 2 gate: 1 HTTP + 1 Task in flight block a 3rd script (Rule hook) until a slot frees.
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 2, "script-memory": 64 << 20 },
            "script": [
                "http-request ^https://example\\.test/ script-path=hold_http.js, tag=HoldHttp",
                "HoldTask = type=generic, script-path=hold_task.js",
                "Rule = type=rule, script-path=rule.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    rule_started.store(false, Ordering::SeqCst);

    let mut client = rig.client().await;
    let http_fut = tokio::spawn(async move { client.get("/hold").await });
    let engine = rig.mitm.engine().unwrap();
    let task_fut = tokio::spawn(async move { engine.run_script("HoldTask").await });
    http_entered.notified().await;
    task_entered.notified().await;

    let hooks = rig.mitm.script_hooks();
    let rule_fut = tokio::spawn(async move {
        hooks
            .rule(
                "Rule",
                &RuleScriptRequest {
                    hostname: Some("example.test".to_string()),
                    ..RuleScriptRequest::default()
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !rule_started.load(Ordering::SeqCst),
        "3rd concurrent script across kinds must wait for engine-wide C=2 pool"
    );

    task_release.notify_one();
    let _ = task_fut.await.unwrap().unwrap();
    assert!(rule_fut.await.unwrap());
    assert!(rule_started.load(Ordering::SeqCst));
    assert_eq!(*lock(&observed), vec![32 << 20]);

    http_release.notify_one();
    assert_eq!(http_fut.await.unwrap().status, 200);
    drop(server);
}

#[tokio::test]
async fn script_permit_held_until_runtime_thread_exits_and_shared_across_reloads() {
    use std::sync::atomic::AtomicBool;

    struct ThreadedPermitProgram {
        started: Arc<tokio::sync::Notify>,
        release: Arc<std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>>,
    }
    #[async_trait::async_trait]
    impl ScriptProgram for ThreadedPermitProgram {
        async fn run(
            &self,
            invocation: crate::script::ScriptInvocation,
        ) -> Result<ScriptResult, ScriptError> {
            let rx = lock(&self.release).take().expect("release channel");
            let started = self.started.clone();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                // Move permit onto the runtime OS thread, matching QuickJS execution.
                let _permit = invocation.permit;
                started.notify_one();
                let _ = rx.recv();
                let _ = done_tx.send(Ok(ScriptResult {
                    value: b"\"done\"".to_vec(),
                    ..ScriptResult::default()
                }));
            });
            done_rx.await.map_err(|_| ScriptError("stopped".into()))?
        }
    }

    let next_ran = Arc::new(AtomicBool::new(false));
    let next_prog = {
        let next_ran = next_ran.clone();
        sync_program(move |_| {
            next_ran.store(true, Ordering::SeqCst);
            Ok(ScriptResult {
                value: b"\"next\"".to_vec(),
                ..ScriptResult::default()
            })
        })
    };

    let started1 = Arc::new(tokio::sync::Notify::new());
    let (tx1, rx1) = std::sync::mpsc::channel();
    let started2 = Arc::new(tokio::sync::Notify::new());
    let (tx2, rx2) = std::sync::mpsc::channel();

    let (server, rig) = scripted(vec![
        (
            "slow1",
            Arc::new(ThreadedPermitProgram {
                started: started1.clone(),
                release: Arc::new(std::sync::Mutex::new(Some(rx1))),
            }),
        ),
        (
            "slow2",
            Arc::new(ThreadedPermitProgram {
                started: started2.clone(),
                release: Arc::new(std::sync::Mutex::new(Some(rx2))),
            }),
        ),
        ("next", next_prog),
    ])
    .await;

    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 1, "script-memory": 16 << 20 },
            "script": [
                "Slow1 = type=generic, script-path=slow1.js",
                "Slow2 = type=generic, script-path=slow2.js",
                "Next = type=generic, script-path=next.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");

    // Case 1: cancelling the caller future must NOT release the slot until the OS thread exits.
    let gen1 = rig.mitm.engine().unwrap();
    let slow_handle = tokio::spawn({
        let engine = gen1.clone();
        async move { engine.run_script("Slow1").await }
    });
    started1.notified().await;
    slow_handle.abort();
    let _ = slow_handle.await;

    let next_handle = tokio::spawn({
        let engine = gen1.clone();
        async move { engine.run_script("Next").await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !next_ran.load(Ordering::SeqCst),
        "slot must stay occupied after caller cancel until runtime thread exits"
    );
    tx1.send(()).unwrap();
    next_handle.await.unwrap().unwrap();
    assert!(next_ran.load(Ordering::SeqCst));

    // Case 2: reloading config shares the same ScriptPool so gen 2 waits for gen 1's active slot.
    next_ran.store(false, Ordering::SeqCst);
    let slow2_handle = tokio::spawn({
        let engine = gen1.clone();
        async move { engine.run_script("Slow2").await }
    });
    started2.notified().await;

    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 1, "script-memory": 16 << 20 },
            "script": ["Next = type=generic, script-path=next.js"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");

    let gen2 = rig.mitm.engine().unwrap();
    let gen2_handle = tokio::spawn(async move { gen2.run_script("Next").await });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !next_ran.load(Ordering::SeqCst),
        "config reload must share the script pool with draining generation 1"
    );
    tx2.send(()).unwrap();
    let _ = slow2_handle.await.unwrap();
    gen2_handle.await.unwrap().unwrap();
    assert!(next_ran.load(Ordering::SeqCst));
    drop(server);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_bad_framing_value_a_script_hands_back_reaches_the_check() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(
        rig.resources().join("frames.js"),
        r"
        const length = ['Content-Length', '3'];
        const answers = {
            '/value': { 'Content-Length': ['3', '3\u0001'] },
            '/alias': { 'content-length': '9', 'Content-Length': '3' },
            '/coding': { 'Content-Length': '3', 'Transfer-Encoding': 'chunked\u0001' },
            '/entries': [
                { field: length[0], value: length[1] },
                { field: length[0], value: '3\u0001' },
            ],
            '/plain': { 'Content-Length': '3', 'X-Bad': 'a\u0001' },
        };
        $done({ headers: answers['/' + $request.url.split('/').pop()] });
        ",
    )
    .unwrap();
    rig.config(config(json!([
        r"F = type=http-request,pattern=^https://example\.test/,requires-body=1,script-path=frames.js",
    ])))
    .await;
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    for path in ["/value", "/alias", "/coding", "/entries"] {
        let mut rejected = client().await.unwrap();
        let request = rejected.request("POST", path, &[], "old");
        assert!(rejected.send(request).await.is_err(), "{path}");
    }
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let mut plain = client().await.unwrap();
    let request = plain.request("POST", "/plain", &[], "old");
    assert_eq!(plain.send(request).await.unwrap().status, 200);
    assert!(!server.requests().remove(0).headers.contains_key("x-bad"));
}

#[tokio::test]
async fn a_response_script_without_the_body_may_not_return_one() {
    let replaces = sync_program(|_| {
        Ok(ScriptResult {
            body: Some(b"replaced".to_vec()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok("secret"))).await;
    let rig = scripted_on(&server, vec![("replaces", replaces)]);
    rig.config(config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,script-path=replaces.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("GET", "/p", &[], "");
    assert!(client.send(request).await.is_err());
}

#[cfg(feature = "script")]
#[tokio::test]
async fn an_unpaired_surrogate_does_not_pass_a_result_unjudged() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(
        rig.resources().join("length.js"),
        r"$done({ headers: { 'Content-Length': '3\ud800' } });",
    )
    .unwrap();
    std::fs::write(rig.resources().join("body.js"), r"$done('\ud800');").unwrap();
    rig.config(config(json!([
        r"L = type=http-request,pattern=^https://example\.test/length,requires-body=1,script-path=length.js",
        r"B = type=http-response,pattern=^https://example\.test/body,script-path=body.js",
    ])))
    .await;
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    let mut rejected = client().await.unwrap();
    let request = rejected.request("POST", "/length", &[], "old");
    assert!(rejected.send(request).await.is_err());
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let mut aborted = client().await.unwrap();
    let request = aborted.request("GET", "/body", &[], "");
    assert!(aborted.send(request).await.is_err());
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_field_the_host_cannot_read_does_not_pass_a_result_unjudged() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(
        rig.resources().join("holes.js"),
        r"
        const padding = ['a', 'b'];
        delete padding[0];
        $done({ headers: { 'Content-Length': '9', 'X-A': padding } });
        ",
    )
    .unwrap();
    std::fs::write(
        rig.resources().join("status.js"),
        r"$done({ status: 1e30, body: 'unasked' });",
    )
    .unwrap();
    rig.config(config(json!([
        r"H = type=http-request,pattern=^https://example\.test/holes,requires-body=1,script-path=holes.js",
        r"S = type=http-response,pattern=^https://example\.test/status,script-path=status.js",
    ])))
    .await;
    let client = || Client::tls(&rig, "example.test", 443, &["http/1.1"]);
    let mut rejected = client().await.unwrap();
    let request = rejected.request("POST", "/holes", &[], "old");
    assert!(rejected.send(request).await.is_err());
    assert_eq!(server.heads.load(std::sync::atomic::Ordering::SeqCst), 0);
    let mut aborted = client().await.unwrap();
    let request = aborted.request("GET", "/status", &[], "");
    assert!(aborted.send(request).await.is_err());
}

#[tokio::test]
async fn an_empty_body_a_rewrite_gave_up_on_is_not_handed_to_a_script() {
    let replaces = sync_program(|_| {
        Ok(ScriptResult {
            body: Some(b"given".to_vec()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], Arc::new(|_| Reply::ok(""))).await;
    let rig = scripted_on(&server, vec![("replaces", replaces)]);
    let mut raw = config(json!([
        r"R = type=http-response,pattern=^https://example\.test/,requires-body=1,script-path=replaces.js",
    ]));
    raw["limits"] = json!({"max-body-size": 64, "body-buffer": 512});
    raw["body-rewrite"] = json!([format!(
        r"http-response ^https://example\.test/ ^ {}",
        "x".repeat(600)
    )]);
    rig.config(raw).await;
    let mut client = rig.client().await;
    assert_eq!(client.get("/p").await.text(), "");
}

#[tokio::test]
async fn a_request_that_had_no_body_takes_the_one_its_script_gives() {
    let fills = sync_program(|invocation| {
        assert!(invocation.request.as_ref().unwrap().body.is_none());
        Ok(ScriptResult {
            body: Some(b"given".to_vec()),
            ..ScriptResult::default()
        })
    });
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = scripted_on(&server, vec![("fills", fills)]);
    rig.config(config(json!([
        r"F = type=http-request,pattern=^https://example\.test/,requires-body=1,script-path=fills.js",
    ])))
    .await;
    let mut client = rig.client().await;
    let request = client.request("POST", "/p", &[("content-encoding", "gzip")], "");
    assert_eq!(client.send(request).await.unwrap().status, 200);
    let sent = server.requests().remove(0);
    assert_eq!(sent.body, b"given");
    assert_eq!(sent.headers["content-length"], "5");
    assert!(!sent.headers.contains_key("content-encoding"));
}

#[cfg(feature = "script")]
#[tokio::test]
async fn quickjs_runtime_enforces_per_slot_memory_share() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    std::fs::create_dir_all(rig.resources()).unwrap();
    // Allocates ~16 MiB and sets x-added (echoed by TestServer's echo() as host|path|x-added|body).
    std::fs::write(
        rig.resources().join("alloc.js"),
        b"const a = []; for (let i = 0; i < 16; i++) a.push(new Uint8Array(1024 * 1024).fill(1)); $done({ headers: { 'x-added': 'ran' } });",
    )
    .unwrap();

    // Control: 64 MiB pool / 2 slots = 32 MiB per slot -> 16 MiB allocation succeeds.
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 2, "script-memory": 64 << 20 },
            "script": ["http-request ^https://example\\.test/ script-path=alloc.js, tag=Alloc"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let ok_reply = client.get("/oom-check").await;
    assert_eq!(ok_reply.status, 200);
    assert_eq!(
        ok_reply.text(),
        "example.test|/oom-check|ran|",
        "control with 32 MiB per-slot share must execute and rewrite x-added"
    );
    drop(client);

    // Tight share: 32 MiB pool / 4 slots = 8 MiB per slot -> 16 MiB allocation hits QuickJS OOM
    // even though the 32 MiB total pool would fit it.
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 4, "script-memory": 32 << 20 },
            "script": ["http-request ^https://example\\.test/ script-path=alloc.js, tag=Alloc"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let mut client = rig.client().await;
    let oom_reply = client.get("/oom-check").await;
    assert_eq!(oom_reply.status, 200);
    assert_eq!(
        oom_reply.text(),
        "example.test|/oom-check||",
        "script exceeding its 8 MiB per-slot share must OOM and pass request through unchanged"
    );
    drop(client);
    drop(server);
}

#[tokio::test]
async fn mitm_starts_on_its_default_limits_and_rejects_invalid_ones() {
    use concord_config::mitm::MitmDef;
    use concord_platform::HomeDir;
    use concord_tls::TrustStore;

    use crate::config::RawConfig;
    use crate::cron::UtcClock;
    use crate::facade::{Mitm, MitmEnv};
    use crate::limits::Limits;
    use crate::testing::{Notices, TestDialer};

    let server = start_server(true, &["http/1.1"], echo()).await;
    let home = tempfile::tempdir().unwrap();
    let observed = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let mut runtime = FakeRuntime::default();
    runtime.0.insert("probe".to_string(), {
        let seen = observed.clone();
        sync_program(move |invocation| {
            lock(&seen).push(invocation.memory_limit);
            Ok(ScriptResult {
                value: b"\"ok\"".to_vec(),
                ..ScriptResult::default()
            })
        })
    });
    let mitm = Mitm::new(MitmEnv {
        home: Arc::new(HomeDir::new(home.path())),
        trust: TrustStore::new(&[], Vec::new()),
        dialer: TestDialer::new(server.addr),
        clock: Arc::new(UtcClock),
        runtime: Some(Arc::new(runtime)),
        events: Arc::new(Notices::default()),
        tasks: concord_common::Tasks::current(Default::default(), Default::default()),
    });
    mitm.generate_certificate().unwrap();
    std::fs::create_dir_all(mitm.authority().resources_dir()).unwrap();
    std::fs::write(mitm.authority().resources_dir().join("probe.js"), "probe").unwrap();

    let raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "script": ["Probe = type=generic, script-path=probe.js"],
    }))
    .unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let def = MitmDef::read(&raw);
    let limits = crate::resolve_limits(def.limits).unwrap();
    let prepared = mitm
        .prepare(
            crate::PrepareTarget::from_def(
                def,
                limits,
                mitm.current_trust(),
                std::collections::HashMap::new(),
                Default::default(),
            ),
            &tasks,
        )
        .await
        .unwrap();
    let errors = mitm.commit(prepared, tasks.clone()).errors;
    assert!(errors.is_empty(), "{errors:?}");

    let expected = Limits {
        max_body_size: 10 << 20,
        body_buffer: 80 << 20,
        certificate_cache: 1024,
        max_sessions: 0,
        script_concurrency: 4,
        script_memory: 480 << 20,
        capture_entries: 2000,
        capture_bytes: 64 << 20,
    };
    assert_eq!(mitm.engine().unwrap().core.config.limits, expected);

    let _ = mitm.run_script("Probe").await.unwrap();
    assert_eq!(*lock(&observed), vec![120 << 20]);

    // Invalid limits (script pool too small) must be rejected by resolve_limits before prepare and keep
    // the active engine intact.
    let bad: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": { "script-concurrency": 4, "script-memory": 2 },
        "script": ["Probe = type=generic, script-path=probe.js"],
    }))
    .unwrap();
    assert!(
        crate::resolve_limits(MitmDef::read(&bad).limits).is_err(),
        "a script pool below one byte a slot must be rejected"
    );
    assert_eq!(
        mitm.engine().unwrap().core.config.limits,
        expected,
        "rejected limits must not replace the active engine"
    );
    drop(server);
}

#[tokio::test]
async fn shrink_reload_caps_delayed_old_gen_and_blocks_new_until_old_exits() {
    struct HoldWithObserved {
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        seen: Arc<std::sync::Mutex<Vec<u64>>>,
    }
    #[async_trait::async_trait]
    impl ScriptProgram for HoldWithObserved {
        async fn run(
            &self,
            invocation: crate::script::ScriptInvocation,
        ) -> Result<ScriptResult, ScriptError> {
            lock(&self.seen).push(invocation.memory_limit);
            self.entered.notify_one();
            self.release.notified().await;
            Ok(ScriptResult {
                value: b"\"held\"".to_vec(),
                ..ScriptResult::default()
            })
        }
    }

    let seen = Arc::new(std::sync::Mutex::new(Vec::<u64>::new()));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let record = |seen: &Arc<std::sync::Mutex<Vec<u64>>>| {
        let seen = seen.clone();
        sync_program(move |invocation| {
            lock(&seen).push(invocation.memory_limit);
            Ok(ScriptResult {
                value: b"\"ok\"".to_vec(),
                ..ScriptResult::default()
            })
        })
    };
    let (server, rig) = scripted(vec![
        (
            "hold",
            Arc::new(HoldWithObserved {
                entered: entered.clone(),
                release: release.clone(),
                seen: seen.clone(),
            }),
        ),
        ("probe", record(&seen)),
    ])
    .await;

    // Gen 1: 64 MiB pool, C = 2 -> 32 MiB per slot.
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 2, "script-memory": 64 << 20 },
            "script": [
                "Hold = type=generic, script-path=hold.js",
                "Probe = type=generic, script-path=probe.js",
            ],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let gen1 = rig.mitm.engine().unwrap();
    let held_task = tokio::spawn({
        let engine = gen1.clone();
        async move { engine.run_script("Hold").await }
    });
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .expect("the first script is admitted");
    assert_eq!(*lock(&seen), vec![32 << 20]);

    // Reload to Gen 2: shrink to 16 MiB pool, C = 2 -> 8 MiB per slot.
    // Gen 1's active 32 MiB runtime exceeds Gen 2's entire 16 MiB pool, so Gen 2 must wait.
    let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "limits": { "script-concurrency": 2, "script-memory": 16 << 20 },
            "script": ["Probe = type=generic, script-path=probe.js"],
        }))
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let gen2 = rig.mitm.engine().unwrap();

    let gen2_task = tokio::spawn({
        let engine = gen2.clone();
        async move { engine.run_script("Probe").await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        lock(&seen).len(),
        1,
        "Gen 2 must not admit an 8 MiB runtime while Gen 1 still holds 32 MiB (> 16 MiB pool)"
    );

    release.notify_one();
    held_task.await.unwrap().unwrap();
    gen2_task.await.unwrap().unwrap();
    assert_eq!(*lock(&seen), vec![32 << 20, 8 << 20]);

    // A delayed Gen 1 call entering AFTER Gen 2 took effect must receive Gen 2's 8 MiB quota,
    // never Gen 1's stale 32 MiB config quota.
    lock(&seen).clear();
    gen1.run_script("Probe").await.unwrap();
    assert_eq!(*lock(&seen), vec![8 << 20]);
    drop(server);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn committed_background_compile_queues_behind_busy_slot_and_installs_after_release() {
    use concord_config::mitm::MitmDef;
    use concord_platform::HomeDir;
    use concord_tls::TrustStore;

    use crate::config::RawConfig;
    use crate::cron::UtcClock;
    use crate::facade::{Mitm, MitmEnv};
    use crate::testing::{Notices, TestDialer};

    let server = start_server(true, &["http/1.1"], echo()).await;
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let mitm = Arc::new(Mitm::new(MitmEnv {
        home,
        trust: TrustStore::new(&[], Vec::new()),
        dialer: TestDialer::new(server.addr),
        clock: Arc::new(UtcClock),
        runtime: None,
        events: Arc::new(Notices::default()),
        tasks: tasks.clone(),
    }));
    mitm.generate_certificate().unwrap();
    std::fs::create_dir_all(mitm.authority().resources_dir()).unwrap();
    let big_src = format!(
        "const s = \"{}\"; $done({{ ok: true }});",
        "a".repeat(256 * 1024)
    );
    std::fs::write(mitm.authority().resources_dir().join("big.js"), &big_src).unwrap();
    std::fs::write(
        mitm.authority().resources_dir().join("small.js"),
        "$done({ ok: true });",
    )
    .unwrap();

    // Start with a tiny 32 KiB script pool (16 KiB/slot) that cannot syntax-check `big.js`.
    let tiny_raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "script-concurrency": 2,
            "script-memory": 32 * 1024,
            "capture-bytes": 1 << 20,
        },
        "script": [],
    }))
    .unwrap();
    let prepared = mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&tiny_raw), mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(mitm.commit(prepared, tasks.clone()).errors.is_empty());

    // Cold `big.js` under tight 16 KiB candidate slot must fail identically in BOTH validate and
    // prepare/apply (verifying validate respects candidate single-slot memory limit).
    let tiny_with_big: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "script-concurrency": 1,
            "script-memory": 16 * 1024,
            "capture-bytes": 1 << 20,
        },
        "script": ["Big = type=generic, script-path=big.js"],
    }))
    .unwrap();
    let validated = mitm.validate(&tiny_with_big);
    assert!(
        validated
            .issues
            .get("script")
            .is_some_and(|issues| !issues.is_empty()),
        "validate must fail cold big.js under tight 16 KiB candidate slot: {validated:?}"
    );
    let tiny_big_prep = mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&tiny_with_big), mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(
        !mitm.commit(tiny_big_prep, tasks.clone()).errors.is_empty(),
        "apply must likewise fail cold big.js under tight 16 KiB candidate slot"
    );

    // Expanding to 16 MiB/C=1 with cold `big.js` prepares on a blocking thread using the
    // candidate 16 MiB single-slot compile limit outside the live ScriptPool.
    let big_raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "script-concurrency": 1,
            "script-memory": 16 << 20,
            "capture-bytes": 1 << 20,
        },
        "script": ["Big = type=generic, script-path=big.js"],
    }))
    .unwrap();
    let prepared = mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&big_raw), mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(mitm.commit(prepared, tasks.clone()).errors.is_empty());
    let out = mitm.run_script("Big").await.unwrap();
    assert!(out.error.is_empty(), "{}", out.error);
    assert_eq!(out.result, r#"{"ok":true}"#);

    let held = mitm
        .engine()
        .unwrap()
        .core
        .shared
        .script_pool
        .enter(Duration::ZERO)
        .await
        .unwrap();
    let small_raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "script-concurrency": 1,
            "script-memory": 16 << 20,
            "capture-bytes": 1 << 20,
        },
        "script": ["Small = type=generic, script-path=small.js"],
    }))
    .unwrap();
    let prepared = tokio::time::timeout(
        Duration::from_secs(2),
        mitm.prepare(
            crate::testing::target_from_def(MitmDef::read(&small_raw), mitm.current_trust()),
            &tasks,
        ),
    )
    .await
    .expect("compile outside ScriptPool must not block on held script slot")
    .unwrap();
    assert!(mitm.commit(prepared, tasks.clone()).errors.is_empty());
    assert_eq!(
        mitm.engine().unwrap().core.config.script_names(),
        vec!["Small"],
        "new generation committed immediately even while live script slot stayed held"
    );

    drop(held);
    let out = mitm.run_script("Small").await.unwrap();
    assert!(out.error.is_empty(), "{}", out.error);
    assert_eq!(out.result, r#"{"ok":true}"#);
    drop(server);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_compile_does_not_pollute_program_cache_or_overwrite_newer_generation() {
    use concord_config::mitm::MitmDef;
    use concord_platform::HomeDir;
    use concord_tls::TrustStore;

    use crate::config::RawConfig;
    use crate::cron::UtcClock;
    use crate::facade::{Mitm, MitmEnv};
    use crate::script::{CompileError, ScriptProgram, ScriptResult, ScriptRuntime};
    use crate::testing::{Notices, TestDialer};

    struct BlockingRuntime {
        entered: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
        release: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
        finished: Arc<tokio::sync::Notify>,
    }

    impl ScriptRuntime for BlockingRuntime {
        fn compile(
            &self,
            name: &str,
            _source: &[u8],
            _memory_limit: usize,
        ) -> Result<Arc<dyn ScriptProgram>, CompileError> {
            if name == "stale.js" {
                *concord_common::sync::lock(&self.entered.0) = true;
                self.entered.1.notify_all();
                let g = concord_common::sync::lock(&self.release.0);
                let _ = self
                    .release
                    .1
                    .wait_timeout_while(g, Duration::from_secs(2), |done| !*done);
                self.finished.notify_waiters();
            }
            Ok(sync_program(|_| Ok(ScriptResult::default())))
        }
    }

    let server = start_server(true, &["http/1.1"], echo()).await;
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let entered = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let finished = Arc::new(tokio::sync::Notify::new());
    let initial_trust = TrustStore::new(&[], Vec::new());
    let mitm = Arc::new(Mitm::new(MitmEnv {
        home,
        trust: initial_trust.clone(),
        dialer: TestDialer::new(server.addr),
        clock: Arc::new(UtcClock),
        runtime: Some(Arc::new(BlockingRuntime {
            entered: entered.clone(),
            release: release.clone(),
            finished: finished.clone(),
        })),
        events: Arc::new(Notices::default()),
        tasks: tasks.clone(),
    }));
    std::fs::create_dir_all(mitm.authority().resources_dir()).unwrap();
    std::fs::write(mitm.authority().resources_dir().join("stale.js"), "stale").unwrap();
    std::fs::write(mitm.authority().resources_dir().join("fresh.js"), "fresh").unwrap();

    let gen1: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "script": ["Stale = type=generic, script-path=stale.js"],
    }))
    .unwrap();
    let cancel_trust = TrustStore::new(&[], Vec::new());
    let prep1 = tokio::spawn({
        let mitm = mitm.clone();
        let tasks = tasks.clone();
        let trust = cancel_trust.clone();
        async move {
            mitm.prepare(
                crate::testing::target_from_def(MitmDef::read(&gen1), trust),
                &tasks,
            )
            .await
        }
    });
    tokio::task::spawn_blocking({
        let entered = entered.clone();
        move || {
            let g = concord_common::sync::lock(&entered.0);
            let (g, _) = entered
                .1
                .wait_timeout_while(g, Duration::from_secs(2), |hit| !*hit)
                .unwrap();
            assert!(*g, "gen 1 entered blocking compile");
        }
    })
    .await
    .unwrap();

    // Cancel gen 1 during prepare, then prepare + commit gen 2.
    prep1.abort();
    let gen2: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "script": ["Fresh = type=generic, script-path=fresh.js"],
    }))
    .unwrap();
    let fresh_trust = TrustStore::new(&[], Vec::new());
    let prepared2 = tokio::time::timeout(
        Duration::from_secs(2),
        mitm.prepare(
            crate::testing::target_from_def(MitmDef::read(&gen2), fresh_trust.clone()),
            &tasks,
        ),
    )
    .await
    .expect("gen 2 prepared")
    .unwrap();
    assert!(mitm.commit(prepared2, tasks.clone()).errors.is_empty());
    assert_eq!(
        mitm.engine().unwrap().core.config.script_names(),
        vec!["Fresh"]
    );
    assert!(mitm.engine().unwrap().trusts(&fresh_trust));
    assert_eq!(mitm.cached_script_count(), 1);

    // Release gen 1's detached blocking thread and deterministically wait for it to exit
    // before asserting cache and active state remain untouched.
    let done_wait = finished.notified();
    tokio::pin!(done_wait);
    done_wait.as_mut().enable();
    *concord_common::sync::lock(&release.0) = true;
    release.1.notify_all();
    tokio::time::timeout(Duration::from_secs(2), done_wait)
        .await
        .expect("gen 1 detached compile thread finished");
    assert_eq!(
        mitm.engine().unwrap().core.config.script_names(),
        vec!["Fresh"]
    );
    assert!(mitm.engine().unwrap().trusts(&fresh_trust));
    assert_eq!(
        mitm.cached_script_count(),
        1,
        "cancelled prepare must not insert stale program into shared cache"
    );
    drop(server);
}

#[tokio::test]
async fn wire_http1_gzip_chunked_trailers_preserved_on_chained_overflow_and_clean_rewrite() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use tokio::net::TcpListener;

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(b"alpha beta").unwrap();
    let gz_bytes = enc.finish().unwrap();

    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let gz_srv = gz_bytes.clone();
    let srv_task = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = upstream.accept().await.unwrap();
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await.unwrap();
            let head = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Encoding: gzip\r\n",
                "Transfer-Encoding: chunked\r\n",
                "Trailer: x-checksum\r\n",
                "Connection: close\r\n",
                "\r\n",
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            let chunk_hdr = format!("{:x}\r\n", gz_srv.len());
            sock.write_all(chunk_hdr.as_bytes()).await.unwrap();
            sock.write_all(&gz_srv).await.unwrap();
            sock.write_all(b"\r\n0\r\nx-checksum: keep-me\r\n\r\n")
                .await
                .unwrap();
            sock.shutdown().await.unwrap();
        }
    });

    let rig = rig_dialing(upstream_addr, None);
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "limits": {"max-body-size": 64, "body-buffer": 256},
        "body-rewrite": [
            r"http-response ^http://example\.test/over alpha ALPHA",
            r"http-response ^http://example\.test/over beta 0123456789012345678901234567890123456789012345678901234567890123456789",
            r"http-response ^http://example\.test/ok alpha ALPHA",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");

    let get = |path: &str| {
        format!(
            "GET {path} HTTP/1.1\r\nHost: example.test\r\nTE: trailers\r\nConnection: close\r\n\r\n"
        )
    };

    // Case 1: rule 1 rewrote, rule 2 overflowed -> original gzip bytes, encoding, chunked, trailer.
    let over_wire = wire_exchange(&rig, get("/over")).await;
    let (head_lower, body_wire) = split_head(&over_wire);
    assert!(
        head_lower.contains("content-encoding: gzip"),
        "{head_lower}"
    );
    assert!(
        head_lower.contains("transfer-encoding: chunked"),
        "{head_lower}"
    );
    assert!(!head_lower.contains("content-length:"), "{head_lower}");
    assert!(
        body_wire
            .windows(gz_bytes.len())
            .any(|w| w == gz_bytes.as_slice()),
        "overflow must forward exact untouched raw gzip bytes"
    );
    assert!(
        String::from_utf8_lossy(body_wire)
            .to_ascii_lowercase()
            .contains("x-checksum: keep-me"),
        "overflow must preserve HTTP/1.1 trailers on wire; got head={head_lower:?} body={:?}",
        String::from_utf8_lossy(body_wire)
    );

    // Case 2: clean rewrite -> rewritten bytes, Content-Encoding removed, chunked + trailer intact.
    let ok_wire = wire_exchange(&rig, get("/ok")).await;
    let (head_lower, ok_body) = split_head(&ok_wire);
    assert!(!head_lower.contains("content-encoding:"), "{head_lower}");
    assert!(
        head_lower.contains("transfer-encoding: chunked"),
        "{head_lower}"
    );
    assert!(!head_lower.contains("content-length:"), "{head_lower}");
    let tail = String::from_utf8_lossy(ok_body);
    assert!(tail.contains("ALPHA beta"), "{tail}");
    assert!(
        tail.to_ascii_lowercase().contains("x-checksum: keep-me"),
        "clean rewrite must preserve HTTP/1.1 trailers on wire: {tail}"
    );

    srv_task.await.unwrap();
}

#[tokio::test]
async fn wire_overflow_bypasses_noop_scripts_and_preserves_h1_h2_framing_trailers_and_get_body() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use concord_common::intercept::Offer;
    use concord_config::mitm::MitmDef;
    use concord_platform::HomeDir;
    use concord_tls::TrustStore;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode};
    use http_body_util::{BodyExt, combinators::UnsyncBoxBody};
    use hyper::body::Frame;
    use std::io::Write as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::config::RawConfig;
    use crate::cron::UtcClock;
    use crate::facade::{Mitm, MitmEnv};
    use crate::script::{CompileError, ScriptProgram, ScriptResult, ScriptRuntime};
    use crate::testing::{Notices, TestDialer, start_service};

    struct CountNoopRuntime(Arc<AtomicUsize>);
    impl ScriptRuntime for CountNoopRuntime {
        fn compile(
            &self,
            _name: &str,
            _source: &[u8],
            _memory_limit: usize,
        ) -> Result<Arc<dyn ScriptProgram>, CompileError> {
            let count = self.0.clone();
            Ok(sync_program(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(ScriptResult::default())
            }))
        }
    }

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(b"alpha beta").unwrap();
    let gz_bytes = enc.finish().unwrap();

    // 1. Plain HTTP/1.1 origin: handles (a) GET /undeclared (undeclared trailer + gzip) and
    //    (b) GET /get-body (asserts non-empty chunked gzip body arrived on GET request).
    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let h1_gz = gz_bytes.clone();
    let seen_get_req = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let seen_get_srv = seen_get_req.clone();
    let h1_srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = h1_listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let head_end;
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    head_end = buf.len();
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    head_end = pos + 4;
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&buf[..head_end]).into_owned();
            if head_str.starts_with("GET /get-body ") {
                // Bounded read of chunked body to terminating `0\r\n\r\n` so missing chunked
                // framing fails deterministically rather than deadlocking both sides.
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    while !buf[head_end..].windows(5).any(|w| w == b"0\r\n\r\n") {
                        let n = sock.read(&mut tmp).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                })
                .await;
                *concord_common::sync::lock(&seen_get_srv) = buf;
                let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                sock.write_all(resp).await.unwrap();
            } else {
                // Deliberately omit `Trailer:` declaration header while sending a chunked trailer.
                let mut reply = Vec::new();
                reply.extend_from_slice(
                    b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                );
                reply.extend_from_slice(format!("{:x}\r\n", h1_gz.len()).as_bytes());
                reply.extend_from_slice(&h1_gz);
                reply.extend_from_slice(b"\r\n0\r\nx-undeclared: hidden\r\n\r\n");
                sock.write_all(&reply).await.unwrap();
            }
            let _ = sock.shutdown().await;
        }
    });

    // 2. TLS H2 origin: echoes request gzip + trailers and responds with explicit Content-Length
    //    AND an H2 trailing HEADERS frame `x-h2-sig: ok`.
    let h2_gz = gz_bytes.clone();
    let seen_h2_req = Arc::new(std::sync::Mutex::new((
        String::new(),
        Vec::<u8>::new(),
        Option::<String>::None,
    )));
    let seen_h2_srv = seen_h2_req.clone();
    let h2_server = start_service(
        &["h2"],
        Arc::new(move |req: Request<hyper::body::Incoming>| {
            let h2_gz = h2_gz.clone();
            let seen_h2_srv = seen_h2_srv.clone();
            Box::pin(async move {
                let enc_hdr = req
                    .headers()
                    .get("content-encoding")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let mut req_bytes = Vec::new();
                let mut req_trailer = None;
                let mut body = req.into_body();
                while let Some(frame) = body.frame().await {
                    let frame = frame.unwrap();
                    match frame.into_data() {
                        Ok(data) => req_bytes.extend_from_slice(&data),
                        Err(frame) => {
                            if let Ok(tr) = frame.into_trailers() {
                                req_trailer = tr
                                    .get("x-req-tr")
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_string);
                            }
                        }
                    }
                }
                if !req_bytes.is_empty() {
                    *concord_common::sync::lock(&seen_h2_srv) = (enc_hdr, req_bytes, req_trailer);
                }
                let mut trailers = HeaderMap::new();
                trailers.insert(
                    HeaderName::from_static("x-h2-sig"),
                    HeaderValue::from_static("ok"),
                );
                let data_len = h2_gz.len();
                let stream = futures_util::stream::iter(vec![
                    Ok::<_, std::convert::Infallible>(Frame::data(bytes::Bytes::from(h2_gz))),
                    Ok(Frame::trailers(trailers)),
                ]);
                let resp_body = http_body_util::StreamBody::new(stream)
                    .map_err(|never| match never {})
                    .boxed();
                Response::builder()
                    .status(StatusCode::OK)
                    .header("content-encoding", "gzip")
                    .header("content-length", data_len.to_string())
                    .body(resp_body)
                    .unwrap()
            })
        }),
    )
    .await;

    let script_runs = Arc::new(AtomicUsize::new(0));
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );
    let dialer = TestDialer::new(h1_addr);
    dialer.route("h2origin.test", h2_server.addr);
    let mitm = Mitm::new(MitmEnv {
        home,
        trust: TrustStore::new(&[], Vec::new()),
        dialer,
        clock: Arc::new(UtcClock),
        runtime: Some(Arc::new(CountNoopRuntime(script_runs.clone()))),
        events: Arc::new(Notices::default()),
        tasks: tasks.clone(),
    });
    let info = mitm.generate_certificate().unwrap();
    let (_, pem) = x509_parser::pem::parse_x509_pem(info.pem.as_bytes()).unwrap();
    let root_cert = rustls::pki_types::CertificateDer::from(pem.contents);
    std::fs::create_dir_all(mitm.authority().resources_dir()).unwrap();
    std::fs::write(mitm.authority().resources_dir().join("noop.js"), "noop").unwrap();

    let raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "h2": true,
        "hostname": ["example.test", "h2origin.test"],
        "skip-server-cert-verify": true,
        "limits": {"max-body-size": 64, "body-buffer": 512},
        "body-rewrite": [
            r"http-response ^http://example\.test/undeclared alpha ALPHA",
            r"http-response ^http://example\.test/undeclared beta 0123456789012345678901234567890123456789012345678901234567890123456789",
            r"http-request ^http://example\.test/get-body alpha 0123456789012345678901234567890123456789012345678901234567890123456789",
            r"http-response ^https://h2origin\.test/ beta 0123456789012345678901234567890123456789012345678901234567890123456789",
            r"http-request ^https://h2origin\.test/h2-over beta 0123456789012345678901234567890123456789012345678901234567890123456789",
        ],
        "script": [
            r"RespNoop = type=http-response, pattern=^http://example\.test/undeclared, requires-body=1, script-path=noop.js",
            r"ReqNoop = type=http-request, pattern=^http://example\.test/get-body, requires-body=1, script-path=noop.js",
            r"H2RespNoop = type=http-response, pattern=^https://h2origin\.test/, requires-body=1, script-path=noop.js",
            r"H2ReqNoop = type=http-request, pattern=^https://h2origin\.test/h2-over, requires-body=1, script-path=noop.js",
        ],
    }))
    .unwrap();
    let prepared = mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&raw), mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(mitm.commit(prepared, tasks).errors.is_empty());

    // (1) H1 response with UNDECLARED trailer + overflow + no-op requires-body script.
    {
        let (mut client, mitm_side) = tokio::io::duplex(64 * 1024);
        let req = b"GET /undeclared HTTP/1.1\r\nHost: example.test\r\nTE: trailers\r\nConnection: close\r\n\r\n";
        let offer = mitm
            .interceptor()
            .offer(&flow("example.test", 80), Box::new(mitm_side), req.to_vec())
            .await;
        assert!(matches!(finish_offer(offer).await, Offer::Taken));
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        let text = String::from_utf8_lossy(&wire);
        let split = text.find("\r\n\r\n").unwrap();
        let head = text[..split].to_ascii_lowercase();
        assert!(head.contains("content-encoding: gzip"), "{head}");
        assert!(head.contains("transfer-encoding: chunked"), "{head}");
        assert!(head.contains("trailer: x-undeclared"), "{head}");
        assert!(!head.contains("content-length:"), "{head}");
        let body = &wire[split + 4..];
        let (payload, trailers, consumed) = parse_h1_chunked(body);
        assert_eq!(
            payload, gz_bytes,
            "exact gzip payload mismatch on H1 undeclared trailer"
        );
        assert_eq!(
            trailers,
            vec![("x-undeclared".to_string(), "hidden".to_string())]
        );
        assert_eq!(
            consumed,
            body.len(),
            "unexpected trailing bytes after chunked stream"
        );
    }

    // (2) H1 GET request with chunked gzip body, which a matching body rewrite leaves unmodified.
    {
        let (mut client, mitm_side) = tokio::io::duplex(64 * 1024);
        let mut req = Vec::new();
        req.extend_from_slice(
            b"GET /get-body HTTP/1.1\r\nHost: example.test\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        req.extend_from_slice(format!("{:x}\r\n", gz_bytes.len()).as_bytes());
        req.extend_from_slice(&gz_bytes);
        req.extend_from_slice(b"\r\n0\r\n\r\n");
        let offer = mitm
            .interceptor()
            .offer(&flow("example.test", 80), Box::new(mitm_side), req)
            .await;
        assert!(matches!(finish_offer(offer).await, Offer::Taken));
        let mut wire = Vec::new();
        client.read_to_end(&mut wire).await.unwrap();
        assert!(String::from_utf8_lossy(&wire).contains("200 OK"));
        let got_req = concord_common::sync::lock(&seen_get_req).clone();
        let got_str = String::from_utf8_lossy(&got_req);
        let split = got_str.find("\r\n\r\n").unwrap();
        let head = got_str[..split].to_ascii_lowercase();
        assert!(head.contains("transfer-encoding: chunked"), "{head}");
        assert!(head.contains("content-encoding: gzip"), "{head}");
        let req_body = &got_req[split + 4..];
        let (payload, trailers, consumed) = parse_h1_chunked(req_body);
        assert_eq!(
            payload, gz_bytes,
            "GET chunked request body must match original gzip bytes exactly"
        );
        assert!(trailers.is_empty(), "{trailers:?}");
        assert_eq!(consumed, req_body.len());
    }

    // (3) Cross-protocol H2 upstream (Content-Length + trailer) -> H1 TLS client + overflow.
    {
        let (client_io, mitm_io) = tokio::io::duplex(64 * 1024);
        let interceptor = mitm.interceptor();
        let server_side = tokio::spawn(async move {
            let offer = interceptor
                .offer(&flow("h2origin.test", 443), Box::new(mitm_io), Vec::new())
                .await;
            assert!(matches!(finish_offer(offer).await, Offer::Taken));
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(root_cert.clone()).unwrap();
        let mut tls_cfg = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
        let name = rustls::pki_types::ServerName::try_from("h2origin.test".to_string()).unwrap();
        let mut tls = connector.connect(name, client_io).await.unwrap();
        tls.write_all(
            b"GET /cross HTTP/1.1\r\nHost: h2origin.test\r\nTE: trailers\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut wire = Vec::new();
        tls.read_to_end(&mut wire).await.unwrap();
        server_side.await.unwrap();

        let text = String::from_utf8_lossy(&wire);
        let split = text.find("\r\n\r\n").unwrap();
        let head = text[..split].to_ascii_lowercase();
        assert!(head.contains("content-encoding: gzip"), "{head}");
        assert!(head.contains("transfer-encoding: chunked"), "{head}");
        assert!(head.contains("trailer: x-h2-sig"), "{head}");
        assert!(
            !head.contains("content-length:"),
            "H2->H1 fallback with trailers must remove Content-Length: {head}"
        );
        let body = &wire[split + 4..];
        let (payload, trailers, consumed) = parse_h1_chunked(body);
        assert_eq!(
            payload, gz_bytes,
            "exact gzip payload mismatch on H2->H1 fallback"
        );
        assert_eq!(trailers, vec![("x-h2-sig".to_string(), "ok".to_string())]);
        assert_eq!(consumed, body.len());
    }

    // (4) H2 client -> H2 upstream request + response overflow with trailers and no-op scripts.
    {
        let (client_io, mitm_io) = tokio::io::duplex(64 * 1024);
        let interceptor = mitm.interceptor();
        let server_side = tokio::spawn(async move {
            let offer = interceptor
                .offer(&flow("h2origin.test", 443), Box::new(mitm_io), Vec::new())
                .await;
            assert!(matches!(finish_offer(offer).await, Offer::Taken));
        });
        let mut roots = rustls::RootCertStore::empty();
        roots.add(root_cert).unwrap();
        let mut tls_cfg = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls_cfg.alpn_protocols = vec![b"h2".to_vec()];
        let connector = tokio_rustls::TlsConnector::from(Arc::new(tls_cfg));
        let name = rustls::pki_types::ServerName::try_from("h2origin.test".to_string()).unwrap();
        let tls = connector.connect(name, client_io).await.unwrap();
        let (mut sender, conn) = hyper::client::conn::http2::handshake(
            hyper_util::rt::TokioExecutor::new(),
            hyper_util::rt::TokioIo::new(tls),
        )
        .await
        .unwrap();
        let conn_task = tokio::spawn(conn);
        let mut req_trailers = HeaderMap::new();
        req_trailers.insert(
            HeaderName::from_static("x-req-tr"),
            HeaderValue::from_static("req-ok"),
        );
        let req_stream = futures_util::stream::iter(vec![
            Ok::<_, std::convert::Infallible>(Frame::data(bytes::Bytes::from(gz_bytes.clone()))),
            Ok(Frame::trailers(req_trailers)),
        ]);
        let req = Request::builder()
            .method("POST")
            .uri("https://h2origin.test/h2-over")
            .header("content-encoding", "gzip")
            .body(UnsyncBoxBody::new(http_body_util::StreamBody::new(
                req_stream,
            )))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.headers().get("content-encoding").unwrap(), "gzip");
        let mut resp_bytes = Vec::new();
        let mut resp_trailer = None;
        let mut rbody = resp.into_body();
        while let Some(frame) = rbody.frame().await {
            let frame = frame.unwrap();
            match frame.into_data() {
                Ok(data) => resp_bytes.extend_from_slice(&data),
                Err(frame) => {
                    if let Ok(tr) = frame.into_trailers() {
                        resp_trailer = tr
                            .get("x-h2-sig")
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                    }
                }
            }
        }
        assert_eq!(resp_bytes, gz_bytes);
        assert_eq!(resp_trailer.as_deref(), Some("ok"));
        drop(rbody);
        drop(sender);
        let _ = conn_task.await;
        server_side.await.unwrap();

        let (seen_enc, seen_body, seen_tr) = concord_common::sync::lock(&seen_h2_req).clone();
        // Rewritten within the request limit, and then past the script's own.
        assert_eq!(seen_enc, "");
        assert_eq!(
            seen_body,
            b"alpha 0123456789012345678901234567890123456789012345678901234567890123456789"
        );
        assert_eq!(seen_tr.as_deref(), Some("req-ok"));
    }

    assert_eq!(
        script_runs.load(Ordering::SeqCst),
        1,
        "only the script of the chunked GET runs: a response overflow bypasses its script, and the rewritten H2 request is past its script's limit"
    );

    h1_srv.await.unwrap();
    drop(h2_server);
}

/// Complete RFC 9112 §7.1 HTTP/1.1 chunked-transfer parser returning `(payload, trailers, end)`.
fn parse_h1_chunked(wire: &[u8]) -> (Vec<u8>, Vec<(String, String)>, usize) {
    let mut pos = 0;
    let mut payload = Vec::new();
    loop {
        let crlf = wire[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or_else(|| panic!("missing chunk-size CRLF at {pos}: {:?}", &wire[pos..]));
        let size_line = std::str::from_utf8(&wire[pos..pos + crlf]).unwrap();
        let size_hex = size_line.split(';').next().unwrap().trim();
        let size = usize::from_str_radix(size_hex, 16)
            .unwrap_or_else(|err| panic!("invalid chunk size {size_hex:?}: {err}"));
        pos += crlf + 2;
        if size == 0 {
            break;
        }
        assert!(
            pos + size + 2 <= wire.len(),
            "truncated chunk payload of {size} bytes at {pos}"
        );
        payload.extend_from_slice(&wire[pos..pos + size]);
        pos += size;
        assert_eq!(&wire[pos..pos + 2], b"\r\n", "missing chunk data CRLF");
        pos += 2;
    }
    let mut trailers = Vec::new();
    loop {
        let crlf = wire[pos..]
            .windows(2)
            .position(|w| w == b"\r\n")
            .unwrap_or_else(|| panic!("missing trailer CRLF at {pos}: {:?}", &wire[pos..]));
        if crlf == 0 {
            pos += 2;
            break;
        }
        let line = std::str::from_utf8(&wire[pos..pos + crlf]).unwrap();
        let (k, v) = line
            .split_once(':')
            .unwrap_or_else(|| panic!("malformed trailer line {line:?}"));
        trailers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        pos += crlf + 2;
    }
    (payload, trailers, pos)
}

#[tokio::test]
async fn wire_http1_connection_trailer_and_header_only_script_after_bypass_preserve_framing() {
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write as _;
    use tokio::net::TcpListener;

    use std::collections::BTreeMap;

    use crate::CompileError;

    struct ReplaceHeadersRuntime(Arc<AtomicUsize>);

    impl ScriptRuntime for ReplaceHeadersRuntime {
        fn compile(
            &self,
            _name: &str,
            _source: &[u8],
            _memory_limit: usize,
        ) -> Result<Arc<dyn ScriptProgram>, CompileError> {
            let runs = self.0.clone();
            Ok(sync_program(move |invocation| {
                runs.fetch_add(1, Ordering::SeqCst);
                // Replaces ALL headers, omitting Content-Encoding & Trailer, and gives a
                // response a conflicting Content-Length.
                let mut header =
                    BTreeMap::from([("X-Header-Script".to_string(), vec!["ran".to_string()])]);
                if invocation.response.is_some() {
                    header.insert("Content-Length".to_string(), vec!["999".to_string()]);
                }
                Ok(ScriptResult {
                    header: Some(header),
                    ..ScriptResult::default()
                })
            }))
        }
    }

    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(b"alpha beta").unwrap();
    let gz_bytes = enc.finish().unwrap();

    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let seen_reqs = Arc::new(std::sync::Mutex::new(Vec::<Vec<u8>>::new()));
    let h1_srv = tokio::spawn({
        let gz_bytes = gz_bytes.clone();
        let seen_reqs = seen_reqs.clone();
        async move {
            for _ in 0..2 {
                let (mut sock, _) = h1_listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = tokio::time::timeout(Duration::from_secs(2), async {
                    loop {
                        let n = sock.read(&mut tmp).await.unwrap();
                        if n == 0 {
                            return buf.len();
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            return pos + 4;
                        }
                    }
                })
                .await
                .expect("origin read request headers");
                let _ = tokio::time::timeout(Duration::from_secs(2), async {
                    while !buf[head_end..].ends_with(b"\r\n\r\n") {
                        let n = sock.read(&mut tmp).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                })
                .await;
                concord_common::sync::lock(&seen_reqs).push(buf);

                // Inbound response explicitly names `Trailer` inside `Connection:` so
                // `remove_hop_by_hop` strips inbound `Trailer` before outbound finalization.
                let mut reply = Vec::new();
                reply.extend_from_slice(
                    b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nTrailer: x-resp-tr\r\nConnection: close, Trailer\r\n\r\n",
                );
                reply.extend_from_slice(format!("{:x}\r\n", gz_bytes.len()).as_bytes());
                reply.extend_from_slice(&gz_bytes);
                reply.extend_from_slice(b"\r\n0\r\nx-resp-tr: yes\r\n\r\n");
                sock.write_all(&reply).await.unwrap();
                let _ = sock.shutdown().await;
            }
        }
    });

    let script_runs = Arc::new(AtomicUsize::new(0));
    let rig = rig_dialing(
        h1_addr,
        Some(Arc::new(ReplaceHeadersRuntime(script_runs.clone()))),
    );
    write_scripts(&rig, &["hdr"]);

    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "limits": {"max-body-size": 64, "body-buffer": 512},
        "body-rewrite": [
            r"http-request ^http://example\.test/ alpha 0123456789012345678901234567890123456789012345678901234567890123456789",
            r"http-response ^http://example\.test/ alpha 0123456789012345678901234567890123456789012345678901234567890123456789",
        ],
        "script": [
            r"ReqHdr = type=http-request, pattern=^http://example\.test/with-script, requires-body=0, script-path=hdr.js",
            r"RespHdr = type=http-response, pattern=^http://example\.test/with-script, requires-body=0, script-path=hdr.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");

    // (1) Pure Connection: Trailer (no script) on both request and response.
    // (2) Connection: Trailer + requires-body=false script replacing headers after a sealed replay.
    for (idx, path, expect_script) in [
        (0usize, "/conn-trailer", false),
        (1usize, "/with-script", true),
    ] {
        let mut req = Vec::new();
        req.extend_from_slice(
            format!(
                "POST {path} HTTP/1.1\r\nHost: example.test\r\nTE: trailers\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nTrailer: x-req-tr\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        req.extend_from_slice(format!("{:x}\r\n", gz_bytes.len()).as_bytes());
        req.extend_from_slice(&gz_bytes);
        req.extend_from_slice(b"\r\n0\r\nx-req-tr: ok\r\n\r\n");
        let wire = tokio::time::timeout(Duration::from_secs(2), wire_exchange(&rig, req))
            .await
            .expect("client read full response");

        let (resp_head, resp_body) = split_head(&wire);
        assert!(resp_head.contains("content-encoding: gzip"), "{resp_head}");
        assert!(
            resp_head.contains("transfer-encoding: chunked"),
            "{resp_head}"
        );
        assert!(resp_head.contains("trailer: x-resp-tr"), "{resp_head}");
        assert!(!resp_head.contains("content-length:"), "{resp_head}");
        if expect_script {
            assert!(resp_head.contains("x-header-script: ran"), "{resp_head}");
        }
        let (resp_payload, resp_trailers, resp_end) = parse_h1_chunked(resp_body);
        assert_eq!(resp_payload, gz_bytes);
        assert_eq!(
            resp_trailers,
            vec![("x-resp-tr".to_string(), "yes".to_string())]
        );
        assert_eq!(resp_end, resp_body.len());

        let got_req = concord_common::sync::lock(&seen_reqs)[idx].clone();
        let (req_head, req_body) = split_head(&got_req);
        assert!(
            req_head.contains("transfer-encoding: chunked"),
            "{req_head}"
        );
        assert!(!req_head.contains("content-length:"), "{req_head}");
        if expect_script {
            assert!(req_head.contains("x-header-script: ran"), "{req_head}");
        }
        let (req_payload, req_trailers, req_end) = parse_h1_chunked(req_body);
        assert_eq!(req_payload, gz_bytes);
        assert!(req_head.contains("content-encoding: gzip"), "{req_head}");
        assert!(req_head.contains("trailer: x-req-tr"), "{req_head}");
        assert_eq!(
            req_trailers,
            vec![("x-req-tr".to_string(), "ok".to_string())]
        );
        assert_eq!(req_end, req_body.len());
    }
    assert_eq!(script_runs.load(Ordering::SeqCst), 2);
    h1_srv.await.unwrap();
}

#[tokio::test]
async fn outbound_framing_clears_or_renames_trailers_and_preserves_trailers_when_text_script_skips_binary()
 {
    use std::collections::BTreeMap;
    use tokio::net::TcpListener;

    use crate::CompileError;

    struct TrailerScriptRuntime;

    impl ScriptRuntime for TrailerScriptRuntime {
        fn compile(
            &self,
            name: &str,
            _source: &[u8],
            _memory_limit: usize,
        ) -> Result<Arc<dyn ScriptProgram>, CompileError> {
            match name {
                "clear.js" => Ok(sync_program(|_| {
                    Ok(ScriptResult {
                        body: Some(b"cleared".to_vec()),
                        trailers: Some(BTreeMap::new()),
                        ..ScriptResult::default()
                    })
                })),
                "rename.js" => Ok(sync_program(|_| {
                    Ok(ScriptResult {
                        body: Some(b"renamed".to_vec()),
                        trailers: Some(BTreeMap::from([(
                            "x-renamed".to_string(),
                            vec!["v2".to_string()],
                        )])),
                        ..ScriptResult::default()
                    })
                })),
                _ => Ok(sync_program(|_| {
                    panic!("text script must not execute on non-UTF-8 binary body");
                })),
            }
        }
    }

    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let bin_bytes: &[u8] = &[0xff, 0xfe, 0x00, 0x80];
    let h1_srv = tokio::spawn(async move {
        for _ in 0..3 {
            let (mut sock, _) = h1_listener.accept().await.unwrap();
            let buf = read_request_head(&mut sock).await;
            let head = String::from_utf8_lossy(&buf);
            let mut reply = Vec::new();
            if head.starts_with("GET /binary ") {
                reply.extend_from_slice(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: x-bin-tr\r\nConnection: close\r\n\r\n",
                );
                reply.extend_from_slice(format!("{:x}\r\n", bin_bytes.len()).as_bytes());
                reply.extend_from_slice(bin_bytes);
                reply.extend_from_slice(b"\r\n0\r\nx-bin-tr: ok\r\n\r\n");
            } else {
                reply.extend_from_slice(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: x-orig\r\nConnection: close\r\n\r\n4\r\nbody\r\n0\r\nx-orig: v1\r\n\r\n",
                );
            }
            sock.write_all(&reply).await.unwrap();
            let _ = sock.shutdown().await;
        }
    });

    let rig = rig_dialing(h1_addr, Some(Arc::new(TrailerScriptRuntime)));
    write_scripts(&rig, &["clear", "rename", "text"]);
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "script": [
            r"Clear = type=http-response, pattern=^http://example\.test/clear, requires-body=1, script-path=clear.js",
            r"Rename = type=http-response, pattern=^http://example\.test/rename, requires-body=1, script-path=rename.js",
            r"TextOnly = type=http-response, pattern=^http://example\.test/binary, requires-body=1, script-path=text.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");

    let fetch_wire = |path: &str| {
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: example.test\r\nTE: trailers\r\nConnection: close\r\n\r\n"
        );
        wire_exchange(&rig, request)
    };

    // (a) Script clearing trailers removes stale `Trailer:` header and writes exact Content-Length.
    let wire_clear = fetch_wire("/clear").await;
    let (head, body) = split_head(&wire_clear);
    assert!(
        !head.contains("trailer:"),
        "cleared trailers must strip stale Trailer header: {head}"
    );
    assert!(
        head.contains("content-length: 7"),
        "cleared trailers must emit exact Content-Length: {head}"
    );
    assert!(!head.contains("transfer-encoding:"), "{head}");
    assert_eq!(body, b"cleared");

    // (b) Script renaming trailers replaces `Trailer:` header with ONLY the new trailer name.
    let wire_rename = fetch_wire("/rename").await;
    let (head, body) = split_head(&wire_rename);
    assert!(head.contains("transfer-encoding: chunked"), "{head}");
    assert!(head.contains("trailer: x-renamed"), "{head}");
    assert!(
        !head.contains("x-orig"),
        "renamed trailers must not retain old Trailer name: {head}"
    );
    assert!(!head.contains("content-length:"), "{head}");
    let (payload, trailers, consumed) = parse_h1_chunked(body);
    assert_eq!(payload, b"renamed");
    assert_eq!(trailers, vec![("x-renamed".to_string(), "v2".to_string())]);
    assert_eq!(consumed, body.len());

    // (c) Text script skipping buffered non-UTF-8 body STILL preserves chunked Trailer framing.
    let wire_bin = fetch_wire("/binary").await;
    let (head, body) = split_head(&wire_bin);
    assert!(head.contains("transfer-encoding: chunked"), "{head}");
    assert!(head.contains("trailer: x-bin-tr"), "{head}");
    assert!(!head.contains("content-length:"), "{head}");
    let (payload, trailers, consumed) = parse_h1_chunked(body);
    assert_eq!(payload, bin_bytes);
    assert_eq!(trailers, vec![("x-bin-tr".to_string(), "ok".to_string())]);
    assert_eq!(consumed, body.len());

    h1_srv.await.unwrap();
}

#[tokio::test]
async fn rest_fallback_hands_prefix_permit_to_larger_script_without_body_wait() {
    use tokio::net::TcpListener;

    let expected_body: Vec<u8> = [b'a'; 40]
        .into_iter()
        .chain([b'b'; 40])
        .chain([b'c'; 16])
        .collect();
    assert_eq!(expected_body.len(), 96);

    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let h1_srv = tokio::spawn(async move {
        let (mut sock, _) = h1_listener.accept().await.unwrap();
        read_request_head(&mut sock).await;
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        for chunk in [&[b'a'; 40][..], &[b'b'; 40][..], &[b'c'; 16][..]] {
            sock.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await
                .unwrap();
            sock.write_all(chunk).await.unwrap();
            sock.write_all(b"\r\n").await.unwrap();
            sock.flush().await.unwrap();
        }
        sock.write_all(b"0\r\n\r\n").await.unwrap();
        let _ = sock.shutdown().await;
    });

    let script_ran = Arc::new(AtomicUsize::new(0));
    let mut runtime = FakeRuntime::default();
    runtime.0.insert(
        "rewrite".to_string(),
        sync_program({
            let script_ran = script_ran.clone();
            let expected_body = expected_body.clone();
            move |invocation| {
                script_ran.fetch_add(1, Ordering::SeqCst);
                let got = invocation
                    .response
                    .as_ref()
                    .and_then(|resp| resp.body.as_deref())
                    .unwrap_or_default();
                assert_eq!(got, expected_body.as_slice());
                Ok(ScriptResult {
                    body: Some(b"script-rewrote-96b".to_vec()),
                    ..ScriptResult::default()
                })
            }
        }),
    );

    let rig = rig_dialing(h1_addr, Some(Arc::new(runtime)));
    write_scripts(&rig, &["rewrite"]);
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "limits": { "max-body-size": 64, "body-buffer": 1024 },
        "body-rewrite": [
            r"http-response ^http://example\.test/chunked never_matches replaced",
        ],
        "script": [
            r"R = type=http-response, pattern=^http://example\.test/chunked, requires-body=1, max-size=-1, script-path=rewrite.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");

    let wire = wire_exchange(
        &rig,
        b"GET /chunked HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n",
    )
    .await;

    assert_eq!(script_ran.load(Ordering::SeqCst), 1);
    assert_eq!(split_head(&wire).1, b"script-rewrote-96b");

    h1_srv.await.unwrap();
}

#[tokio::test]
async fn gzip_unchanged_reuses_permit_for_script_and_request_script_101_is_rejected() {
    use std::io::Write;
    use tokio::net::TcpListener;

    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(b"hello-gzip-unchanged-body").unwrap();
    let gz_bytes = enc.finish().unwrap();

    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let h1_srv = tokio::spawn({
        let gz_bytes = gz_bytes.clone();
        async move {
            let (mut sock, _) = h1_listener.accept().await.unwrap();
            read_request_head(&mut sock).await;
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                gz_bytes.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(&gz_bytes).await.unwrap();
            let _ = sock.shutdown().await;
        }
    });

    let script_ran = Arc::new(AtomicUsize::new(0));
    let mut runtime = FakeRuntime::default();
    runtime.0.insert(
        "gzip_script".to_string(),
        sync_program({
            let script_ran = script_ran.clone();
            move |invocation| {
                script_ran.fetch_add(1, Ordering::SeqCst);
                let got = invocation
                    .response
                    .as_ref()
                    .and_then(|resp| resp.body.as_deref())
                    .unwrap_or_default();
                assert_eq!(got, b"hello-gzip-unchanged-body");
                Ok(ScriptResult {
                    body: Some(b"gzip-script-ok".to_vec()),
                    ..ScriptResult::default()
                })
            }
        }),
    );
    runtime.0.insert(
        "bad_101".to_string(),
        sync_program(|_| {
            Ok(ScriptResult {
                response: Some(ScriptResponse {
                    status: 101,
                    header: Default::default(),
                    body: None,
                    trailers: None,
                }),
                ..ScriptResult::default()
            })
        }),
    );

    let rig = rig_dialing(h1_addr, Some(Arc::new(runtime)));
    write_scripts(&rig, &["gzip_script", "bad_101"]);
    // A pool that holds the wire bytes and the decoded body and little more: were the script to charge the unchanged gzip body
    // a second time, it would find no room and be skipped.
    let errors = rig.config(json!({
        "enable": true,
        "hostname": ["example.test"],
        "limits": { "max-body-size": 64, "body-buffer": 128 },
        "body-rewrite": [
            r"http-response ^http://example\.test/gz never_matches replaced",
        ],
        "script": [
            r"G = type=http-response, pattern=^http://example\.test/gz, requires-body=1, max-size=64, script-path=gzip_script.js",
            r"S = type=http-request, pattern=^http://example\.test/upgrade101, script-path=bad_101.js",
        ],
    })).await;
    assert!(errors.is_empty(), "{errors:?}");

    // 1. Gzip Unchanged hands permit to response script without BODY_WAIT deadlock.
    let wire = wire_exchange(
        &rig,
        b"GET /gz HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(script_ran.load(Ordering::SeqCst), 1);
    assert_eq!(split_head(&wire).1, b"gzip-script-ok");
    h1_srv.await.unwrap();

    // 2. Request script directly returning 101 Switching Protocols must still fail with 502.
    let wire2 = wire_exchange(
        &rig,
        b"GET /upgrade101 HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n",
    )
    .await;
    let text2 = String::from_utf8_lossy(&wire2);
    assert!(
        text2.starts_with("HTTP/1.1 502 "),
        "request script returning 101 without upstream upgrade must yield 502: {text2}"
    );
}

#[tokio::test]
async fn rest_topup_across_reload_shrink_does_not_wait_and_rising_pressure_stops_the_script() {
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    let reload_done = Arc::new(Notify::new());
    let pressure_raised = Arc::new(Notify::new());
    let chunk1_sent_p = Arc::new(Notify::new());

    let expected_96: Vec<u8> = [b'a'; 40]
        .into_iter()
        .chain([b'b'; 40])
        .chain([b'c'; 16])
        .collect();

    let h1_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let h1_addr = h1_listener.local_addr().unwrap();
    let h1_srv = tokio::spawn({
        let reload_done = Arc::clone(&reload_done);
        let pressure_raised = Arc::clone(&pressure_raised);
        let chunk1_sent_p = Arc::clone(&chunk1_sent_p);
        async move {
            for _ in 0..2 {
                let (mut sock, _) = h1_listener.accept().await.unwrap();
                let buf = read_request_head(&mut sock).await;
                let head = String::from_utf8_lossy(&buf);
                sock.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
                if head.starts_with("GET /reload-shrink ") {
                    sock.write_all(b"28\r\n").await.unwrap();
                    sock.write_all(&[b'a'; 40]).await.unwrap();
                    sock.write_all(b"\r\n").await.unwrap();
                    sock.flush().await.unwrap();
                    reload_done.notified().await;
                    for chunk in [&[b'b'; 40][..], &[b'c'; 16][..]] {
                        sock.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                            .await
                            .unwrap();
                        sock.write_all(chunk).await.unwrap();
                        sock.write_all(b"\r\n").await.unwrap();
                    }
                    sock.write_all(b"0\r\n\r\n").await.unwrap();
                } else {
                    sock.write_all(b"5\r\nhello\r\n").await.unwrap();
                    sock.flush().await.unwrap();
                    chunk1_sent_p.notify_one();
                    pressure_raised.notified().await;
                    sock.write_all(b"6\r\n-world\r\n0\r\n\r\n").await.unwrap();
                }
                let _ = sock.shutdown().await;
            }
        }
    });

    let script_runs = Arc::new(AtomicUsize::new(0));
    let mut runtime = FakeRuntime::default();
    runtime.0.insert(
        "s".to_string(),
        sync_program({
            let script_runs = Arc::clone(&script_runs);
            move |invocation| {
                script_runs.fetch_add(1, Ordering::SeqCst);
                let got = invocation
                    .response
                    .as_ref()
                    .and_then(|resp| resp.body.as_deref())
                    .unwrap_or_default();
                let mut out = got.to_vec();
                out.extend_from_slice(b"+script");
                Ok(ScriptResult {
                    body: Some(out),
                    ..ScriptResult::default()
                })
            }
        }),
    );

    let rig = rig_dialing(h1_addr, Some(Arc::new(runtime)));
    write_scripts(&rig, &["s"]);

    let apply_cfg = |body_buffer: i64| {
        let rig = &rig;
        async move {
            let errors = rig.config(json!({
                    "enable": true,
                    "hostname": ["example.test"],
                    "limits": { "max-body-size": 64, "body-buffer": body_buffer },
                    "body-rewrite": [
                        r"http-response ^http://example\.test/reload-shrink never_matches replaced",
                    ],
                    "script": [
                        r"R = type=http-response, pattern=^http://example\.test/reload-shrink, requires-body=1, max-size=-1, script-path=s.js",
                        r"P = type=http-response, pattern=^http://example\.test/pressure-rises, requires-body=1, max-size=64, script-path=s.js",
                    ],
            })).await;
            assert!(errors.is_empty(), "{errors:?}");
        }
    };

    // 1. Cross-reload shrink: Gen 1 rewrite holds 64 B, reload shrinks pool 128 -> 96 while Gen 1
    //    script wants 128; top-up must fail immediately without BODY_WAIT and stream 96 B untouched.
    apply_cfg(128).await;
    let engine1 = rig.mitm.engine().unwrap();
    let (mut client1, mitm_side1) = tokio::io::duplex(64 * 1024);
    let interceptor1 = rig.mitm.interceptor();
    let serve1 = tokio::spawn(async move {
        let offer1 = interceptor1
            .offer(
                &flow("example.test", 80),
                Box::new(mitm_side1),
                b"GET /reload-shrink HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            )
            .await;
        assert!(matches!(finish_offer(offer1).await, Offer::Taken));
    });
    assert!(eventually(|| engine1.core.shared.bodies.used() == 64).await);
    apply_cfg(96).await;
    assert_eq!(engine1.core.shared.bodies.limit(), 96);
    reload_done.notify_one();

    let mut wire1 = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), client1.read_to_end(&mut wire1))
        .await
        .expect("cross-reload shrink top-up must not wait on BODY_WAIT")
        .unwrap();
    serve1.await.unwrap();
    assert_eq!(script_runs.load(Ordering::SeqCst), 0);
    let (payload1, _, _) = parse_h1_chunked(split_head(&wire1).1);
    assert_eq!(payload1, expected_96);
    assert!(eventually(|| engine1.core.shared.bodies.used() == 0).await);

    // 2. Pressure raised mid-body-read: the script does not start and the whole body goes on.
    let (mut client2, mitm_side2) = tokio::io::duplex(64 * 1024);
    let interceptor2 = rig.mitm.interceptor();
    let serve2 = tokio::spawn(async move {
        let offer2 = interceptor2
            .offer(
                &flow("example.test", 80),
                Box::new(mitm_side2),
                b"GET /pressure-rises HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n"
                    .to_vec(),
            )
            .await;
        assert!(matches!(finish_offer(offer2).await, Offer::Taken));
    });
    chunk1_sent_p.notified().await;
    assert!(eventually(|| engine1.core.shared.bodies.used() == 64).await);
    rig.mitm.set_pressure(PRESSURE_NO_SCRIPTS);
    pressure_raised.notify_one();

    let mut wire2 = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), client2.read_to_end(&mut wire2))
        .await
        .unwrap()
        .unwrap();
    serve2.await.unwrap();
    assert_eq!(script_runs.load(Ordering::SeqCst), 0);
    assert_eq!(split_head(&wire2).1, b"hello-world");

    h1_srv.await.unwrap();
}

#[cfg(feature = "script")]
mod returned_bodies {
    use super::*;

    /// A rig whose one script is `source`, run by the real runtime on the `kind` phase.
    async fn returning(rig: &Rig, kind: &str, source: &str) -> Arc<crate::body_pool::BodyPool> {
        std::fs::create_dir_all(rig.resources()).unwrap();
        std::fs::write(rig.resources().join("returns.js"), source).unwrap();
        let errors = rig
        .config(json!({
            "enable": true,
            "hostname": ["example.test"],
            "limits": {
                "max-body-size": 32 << 20,
                "body-buffer": 128 << 20,
                "script-concurrency": 1,
                "script-memory": 512 << 20,
            },
            "script": [format!(
                r"S = type={kind},pattern=^http://example\.test/,requires-body=1,script-path=returns.js"
            )],
        }))
        .await;
        assert!(errors.is_empty(), "{errors:?}");
        rig.mitm.engine().unwrap().core.shared.bodies.clone()
    }

    async fn plain_origin(headers: Vec<(String, String)>, body: Vec<u8>) -> TestServer {
        let handler: Handler = Arc::new(move |_| Reply {
            status: 200,
            headers: headers.clone(),
            body: body.clone(),
        });
        start_server(false, &[], handler).await
    }

    /// Sends `request` as plain HTTP and reads up to the end of the answer's head, leaving the
    /// rest of the answer unread behind a small buffer.
    async fn answer_head(rig: &Rig, request: &str) -> (tokio::io::DuplexStream, Vec<u8>) {
        let (mut client, mitm_side) = tokio::io::duplex(4096);
        let offer = rig
            .mitm
            .interceptor()
            .offer(
                &flow("example.test", 80),
                Box::new(mitm_side),
                request.as_bytes().to_vec(),
            )
            .await;
        tokio::spawn(finish_offer(offer));
        let mut wire = Vec::new();
        let mut chunk = [0u8; 1024];
        while !wire.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = client.read(&mut chunk).await.unwrap();
            assert!(n > 0, "the connection closed before its head");
            wire.extend_from_slice(&chunk[..n]);
        }
        (client, wire)
    }

    const GET_PLAIN: &str = "GET / HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn a_body_a_response_script_returns_is_charged_until_it_is_sent() {
        let server = plain_origin(Vec::new(), b"x".to_vec()).await;
        let rig = rig_for(&server, None);
        let bodies = returning(&rig, "http-response", "$done({body: 'y'.repeat(524288)})").await;
        let (mut client, mut wire) = answer_head(&rig, GET_PLAIN).await;
        assert!(bodies.used() >= 524288, "{}", bodies.used());
        client.read_to_end(&mut wire).await.unwrap();
        assert_eq!(split_head(&wire).1, vec![b'y'; 524288]);
        assert!(eventually(|| bodies.used() == 0).await);
    }

    #[tokio::test]
    async fn an_answer_a_script_gives_is_charged_until_it_is_sent() {
        let server = plain_origin(Vec::new(), b"x".to_vec()).await;
        let rig = rig_for(&server, None);
        let answer = "$done({response: {status: 200, body: 'y'.repeat(524288)}})";
        let bodies = returning(&rig, "http-request", answer).await;
        let (mut client, mut wire) = answer_head(&rig, GET_PLAIN).await;
        assert!(bodies.used() >= 524288, "{}", bodies.used());
        client.read_to_end(&mut wire).await.unwrap();
        assert_eq!(split_head(&wire).1, vec![b'y'; 524288]);
        assert!(eventually(|| bodies.used() == 0).await);
    }

    #[tokio::test]
    async fn a_body_a_request_script_returns_is_charged_until_it_is_sent() {
        // More than loopback socket buffers take, so it is still being sent while nobody reads.
        const RETURNED: usize = 16 << 20;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rig = rig_dialing(listener.local_addr().unwrap(), None);
        let grow = "$done({body: 'y'.repeat(16777216)})";
        let bodies = returning(&rig, "http-request", grow).await;
        let request = "POST / HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\nContent-Length: 1\r\n\r\nx";
        let answered = tokio::spawn(async move {
            let (mut client, mut wire) = answer_head(&rig, request).await;
            client.read_to_end(&mut wire).await.unwrap();
            wire
        });
        let (mut origin, _) = listener.accept().await.unwrap();
        let mut came = read_request_head(&mut origin).await;
        assert!(bodies.used() >= RETURNED, "{}", bodies.used());
        let end = came.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let mut left = RETURNED - (came.len() - end);
        came.resize(1 << 16, 0);
        while left > 0 {
            let n = origin.read(&mut came).await.unwrap();
            assert!(n > 0, "the body ended early");
            left -= n;
        }
        origin
            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let wire = answered.await.unwrap();
        assert!(split_head(&wire).0.starts_with("http/1.1 204"));
        assert!(eventually(|| bodies.used() == 0).await);
    }

    /// What `source` makes of a plain `GET` while the pool cannot take what it returns, and
    /// the origin it may have reached.
    async fn without_room(kind: &str, source: &str) -> (Vec<u8>, TestServer) {
        let server = plain_origin(Vec::new(), b"x".to_vec()).await;
        let rig = rig_for(&server, None);
        let bodies = returning(&rig, kind, source).await;
        let _ballast = leave_free(&bodies, 64 << 10).await;
        let (mut client, mitm_side) = tokio::io::duplex(4096);
        let request = GET_PLAIN.as_bytes().to_vec();
        let interceptor = rig.mitm.interceptor();
        let offer = interceptor
            .offer(&flow("example.test", 80), Box::new(mitm_side), request)
            .await;
        tokio::spawn(finish_offer(offer));
        let mut wire = Vec::new();
        let _ = client.read_to_end(&mut wire).await;
        (wire, server)
    }

    #[tokio::test]
    async fn a_rewrite_there_is_no_room_for_leaves_the_response_as_it_was() {
        let source = "$done({status: 201, headers: {'X-Added': 'yes'}, body: 'y'.repeat(524288)})";
        let (wire, _server) = without_room("http-response", source).await;
        let (head, body) = split_head(&wire);
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert!(!head.contains("x-added"), "{head}");
        assert_eq!(body, b"x");
    }

    #[tokio::test]
    async fn an_answer_there_is_no_room_for_lets_the_request_through() {
        let source = "$done({response: {status: 201, body: 'y'.repeat(524288)}})";
        let (wire, server) = without_room("http-request", source).await;
        let (head, body) = split_head(&wire);
        assert!(head.starts_with("http/1.1 200"), "{head}");
        assert_eq!(body, b"x");
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn a_script_slot_stays_taken_until_the_caller_has_what_it_returned() {
        let server = plain_origin(Vec::new(), b"x".to_vec()).await;
        let rig = rig_for(&server, None);
        returning(&rig, "http-response", "$done({body: 'y'})").await;
        let core = rig.mitm.engine().unwrap().core.clone();
        let kind = crate::script::ScriptKind::HttpResponse;
        let script = core.config.rules.script_by_name(kind, "S").unwrap();
        let dial = Arc::new(crate::quickjs::tests::Loopback(None));
        let mut invocation = crate::ScriptInvocation::base(dial);
        invocation.request = Some(crate::script::ScriptRequest {
            id: String::new(),
            url: "http://example.test/".into(),
            method: "GET".into(),
            header: Default::default(),
            body: None,
        });
        invocation.response = Some(ScriptResponse {
            status: 200,
            header: Default::default(),
            body: Some(bytes::Bytes::from_static(b"x")),
            trailers: None,
        });
        let (result, slot) = core.invoke(script, invocation).await.unwrap();
        assert_eq!(result.body.as_deref(), Some(b"y".as_slice()));
        // The runtime's thread has let go of the slot once the caller holds the only handle.
        assert!(eventually(|| Arc::strong_count(&slot) == 1).await);
        assert_eq!(core.shared.script_pool.active_count(), 1);
        drop(slot);
        assert_eq!(core.shared.script_pool.active_count(), 0);
    }

    #[tokio::test]
    async fn an_ambiguously_framed_request_is_rejected_whatever_room_there_is() {
        let source = "$done({headers: {'Content-Length': '999'}, body: 'y'.repeat(524288)})";
        let (wire, server) = without_room("http-request", source).await;
        assert!(
            !wire.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&wire)
        );
        assert!(server.requests().is_empty());
    }

    #[tokio::test]
    async fn an_abort_holds_whatever_body_comes_with_it() {
        let source = "$done({abort: true, body: 'y'.repeat(524288)})";
        let (wire, _server) = without_room("http-response", source).await;
        assert!(
            !wire.starts_with(b"HTTP/1.1 200"),
            "{}",
            String::from_utf8_lossy(&wire)
        );
    }

    #[tokio::test]
    async fn a_body_an_answer_without_one_drops_needs_no_room() {
        let source = "$done({status: 304, body: 'y'.repeat(524288)})";
        let (wire, _server) = without_room("http-response", source).await;
        let (head, body) = split_head(&wire);
        assert!(head.starts_with("http/1.1 304"), "{head}");
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn a_compressed_body_a_script_hands_back_keeps_no_charge_of_its_own() {
        let packed = gzipped(&[b'a'; 4096]);
        let coding = vec![("Content-Encoding".to_string(), "gzip".to_string())];
        let server = plain_origin(coding, packed.clone()).await;
        let rig = rig_for(&server, None);
        let bodies = returning(&rig, "http-response", "$done({body: $response.body})").await;
        let (mut client, mut wire) = answer_head(&rig, GET_PLAIN).await;
        client.read_to_end(&mut wire).await.unwrap();
        let (head, body) = split_head(&wire);
        assert!(head.contains("content-encoding: gzip"), "{head}");
        assert_eq!(body, packed);
        assert!(eventually(|| bodies.used() == 0).await);
    }
}
