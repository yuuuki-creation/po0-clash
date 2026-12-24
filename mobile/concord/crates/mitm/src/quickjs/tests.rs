use concord_common::ScriptNotification;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use concord_common::BoxStream;
use concord_common::sync::lock;
use concord_config::mitm::ScriptBodyMode;
use concord_platform::HomeDir;
use concord_tls::TrustStore;

use super::QuickJs;
use crate::script::{
    HeaderList, ScriptDial, ScriptError, ScriptEvent, ScriptInvocation, ScriptRequest,
    ScriptResponse, ScriptResult, ScriptRuntime,
};
use crate::testing::{Reply, start_server};

pub(crate) struct Loopback(pub(crate) Option<SocketAddr>);

#[async_trait]
impl ScriptDial for Loopback {
    #[allow(
        clippy::disallowed_methods,
        reason = "the test dials its own loopback server"
    )]
    async fn dial(&self, _host: &str, _port: u16) -> io::Result<BoxStream> {
        match self.0 {
            Some(addr) => Ok(Box::new(tokio::net::TcpStream::connect(addr).await?)),
            None => Err(io::Error::other("no route")),
        }
    }

    fn tasks(&self) -> concord_common::Tasks {
        concord_common::Tasks::current(Default::default(), Default::default())
    }
}

struct Rig {
    runtime: Arc<QuickJs>,
    _home: tempfile::TempDir,
    dir: std::path::PathBuf,
}

fn rig() -> Rig {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().to_path_buf();
    let runtime = QuickJs::new(
        Arc::new(HomeDir::new(&dir)),
        Arc::new(arc_swap::ArcSwap::new(TrustStore::new(&[], Vec::new()))),
    );
    Rig {
        runtime,
        _home: home,
        dir,
    }
}

fn headers(pairs: &[(&str, &[&str])]) -> HeaderList {
    pairs
        .iter()
        .map(|(name, values)| {
            (
                name.to_string(),
                values.iter().map(ToString::to_string).collect(),
            )
        })
        .collect()
}

fn request_invocation() -> ScriptInvocation {
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(None)));
    invocation.name = "test".into();
    invocation.kind = "http-request".into();
    invocation.max_body_size = 1 << 20;
    invocation.input_pool = Some(crate::body_pool::BodyPool::new(1 << 20));
    invocation.request = Some(ScriptRequest {
        id: "id-1".into(),
        url: "https://example.test/a?b=1".into(),
        method: "POST".into(),
        header: headers(&[
            ("Host", &["example.test"]),
            ("User-Agent", &["App/1.0"]),
            ("Cookie", &["a=1"]),
        ]),
        body: Some(Bytes::from_static(br#"{"ad":true}"#)),
    });
    invocation
}

fn response_invocation() -> ScriptInvocation {
    let mut invocation = request_invocation();
    invocation.kind = "http-response".into();
    if let Some(request) = invocation.request.as_mut() {
        request.body = None;
    }
    invocation.response = Some(ScriptResponse {
        status: 200,
        header: headers(&[
            ("Content-Type", &["application/json"]),
            (
                "Set-Cookie",
                &["a=1; Path=/", "b=2; Expires=Wed, 21 Oct 2026 07:28:00 GMT"],
            ),
        ]),
        body: Some(Bytes::from_static(br#"{"ad":true,"items":[1,2]}"#)),
        trailers: None,
    });
    invocation
}

async fn run(
    rig: &Rig,
    source: &str,
    invocation: ScriptInvocation,
) -> Result<ScriptResult, ScriptError> {
    let program = rig
        .runtime
        .compile("test.js", source.as_bytes(), 0)
        .map_err(|err| ScriptError(err.to_string()))?;
    tokio::time::timeout(Duration::from_secs(10), program.run(invocation))
        .await
        .expect("the script did not finish")
}

#[tokio::test]
async fn a_text_body_that_is_not_utf_8_is_repaired_within_the_pool_its_run_brings() {
    let rig = rig();
    let with = |byte: u8, pool: &Arc<crate::body_pool::BodyPool>| {
        let mut invocation = response_invocation();
        invocation.response.as_mut().unwrap().body = Some(vec![byte; 1000].into());
        invocation.input_pool = Some(pool.clone());
        invocation
    };
    let small = crate::body_pool::BodyPool::new(2000);
    let err = run(&rig, "$done({})", with(0xff, &small)).await;
    assert_eq!(err.unwrap_err().0, "the MITM memory budget is full");
    run(&rig, "$done({})", with(b'a', &small)).await.unwrap();
    let pool = crate::body_pool::BodyPool::new(1 << 16);
    run(&rig, "$done({})", with(0xff, &pool)).await.unwrap();
    assert_eq!((small.used(), pool.used()), (0, 0));
}

#[tokio::test]
async fn a_body_over_the_runs_memory_limit_fails_the_script() {
    let rig = rig();
    for mode in [ScriptBodyMode::Text, ScriptBodyMode::Binary] {
        for (size, fits) in [(1000, true), (8 << 20, false)] {
            let mut invocation = response_invocation();
            invocation.body_mode = mode;
            invocation.memory_limit = 4 << 20;
            invocation.response.as_mut().unwrap().body = Some(vec![b'a'; size].into());
            let outcome = run(&rig, "$done({})", invocation).await;
            assert_eq!(outcome.is_ok(), fits, "{mode:?} {size}");
        }
    }
}

#[tokio::test]
async fn a_response_script_sees_and_replaces_the_trailers_after_the_body() {
    let rig = rig();
    let source = r#"$done({trailers: $response.trailers === undefined ? {} : {...$response.trailers, 'grpc-message': 'ok'}})"#;
    let mut invocation = response_invocation();
    invocation.response.as_mut().unwrap().trailers = Some(headers(&[("grpc-status", &["0"])]));
    let result = run(&rig, source, invocation).await.unwrap();
    assert_eq!(
        result.trailers,
        Some(headers(&[
            ("Grpc-Status", &["0"]),
            ("Grpc-Message", &["ok"])
        ]))
    );
    let result = run(&rig, source, response_invocation()).await.unwrap();
    assert_eq!(result.trailers, Some(headers(&[])));
}

#[tokio::test]
async fn full_header_mode_shows_trailers_as_entries_and_takes_them_back() {
    let rig = rig();
    let mut invocation = response_invocation();
    invocation.full_header = true;
    invocation.response.as_mut().unwrap().trailers = Some(headers(&[("grpc-status", &["0"])]));
    let result = run(
        &rig,
        r"$done({trailers: [...$response.trailers, {field: 'grpc-message', value: $response.trailers[0].field}]})",
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        result.trailers,
        Some(headers(&[
            ("Grpc-Status", &["0"]),
            ("Grpc-Message", &["grpc-status"])
        ]))
    );
}

#[tokio::test]
async fn an_unpaired_surrogate_reaches_the_host_replaced() {
    let rig = rig();
    let result = run(
        &rig,
        r"$done({headers: {'X-A': 'a\ud800'}, body: 'b\udc00'})",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.header, Some(headers(&[("X-A", &["a\u{fffd}"])])));
    assert_eq!(result.body.as_deref(), Some("b\u{fffd}".as_bytes()));
    let bare = run(&rig, r"$done('\ud800')", response_invocation())
        .await
        .unwrap();
    assert_eq!(bare.body.as_deref(), Some("\u{fffd}".as_bytes()));
}

#[tokio::test]
async fn holes_and_a_status_out_of_range_leave_the_result_readable() {
    let rig = rig();
    let result = run(
        &rig,
        r"
        const values = ['1', '2', '3'];
        delete values[1];
        $done({url: $request.url, headers: {'X-A': values}, response: {status: 1e300, headers: {'X-B': values}}});
        ",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.header, Some(headers(&[("X-A", &["1", "3"])])));
    let answer = result.response.unwrap();
    assert_eq!(answer.status, 0);
    assert_eq!(answer.header, headers(&[("X-B", &["1", "3"])]));
    let top = run(
        &rig,
        "$done({status: -1e300, body: 'b'})",
        response_invocation(),
    )
    .await
    .unwrap();
    assert_eq!((top.status, top.body.as_deref()), (0, Some(&b"b"[..])));
}

#[tokio::test]
async fn an_unreadable_result_is_not_quoted_back() {
    let rig = rig();
    let failed = run(
        &rig,
        r#"JSON.stringify = () => '{"status":"k6mark"}'; $done({});"#,
        request_invocation(),
    )
    .await
    .unwrap_err();
    assert_eq!(failed.0, "the script's result is unreadable");
}

#[tokio::test]
async fn a_notification_carries_the_url_each_app_names_it_by() {
    let rig = rig();
    let posted = Arc::new(std::sync::Mutex::new(Vec::new()));
    let said = crate::testing::Diagnostics::installed();
    let mut invocation = request_invocation();
    invocation.name = "notes".into();
    invocation.notify = Some({
        let posted = posted.clone();
        Arc::new(move |notice| lock(&posted).push(notice))
    });
    run(
        &rig,
        r#"
        $notification.post('a', 's', 'b', {url: 'https://a.test/1'});
        $notification.post('a', '', '', {'open-url': 'https://a.test/2'});
        $notification.post('a', '', '', {openUrl: 'https://a.test/3'});
        $notification.post('a', '', '', 'https://a.test/4');
        $notification.post(1, null);
        $notification.post('k7mark', 'k7mark', 'k7mark');
        $done({});
        "#,
        invocation,
    )
    .await
    .unwrap();
    let said = said.text();
    assert!(
        said.contains(r#"notes notifies "k7mark" "k7mark" "k7mark""#),
        "{said}"
    );
    let posted = lock(&posted);
    let urls: Vec<&str> = posted.iter().map(|notice| notice.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "https://a.test/1",
            "https://a.test/2",
            "https://a.test/3",
            "https://a.test/4",
            "",
            ""
        ]
    );
    assert_eq!(
        posted[0],
        ScriptNotification {
            script: "notes".into(),
            title: "a".into(),
            subtitle: "s".into(),
            body: "b".into(),
            url: "https://a.test/1".into(),
            at: posted[0].at,
            connection: None,
            exchange: None,
        }
    );
    assert_eq!(
        (posted[4].title.as_str(), posted[4].subtitle.as_str()),
        ("1", "")
    );
}

#[tokio::test]
async fn full_header_mode_hands_each_header_value_and_takes_entries_back() {
    let rig = rig();
    let mut invocation = response_invocation();
    invocation.full_header = true;
    let result = run(
        &rig,
        r#"
        const cookies = $response.headers.filter((entry) => entry.field === 'Set-Cookie');
        $done({headers: [...cookies, {field: 'x-count', value: String(cookies.length)}, {field: 'bad name', value: 'x'}]});
        "#,
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        result.header,
        Some(headers(&[
            (
                "Set-Cookie",
                &["a=1; Path=/", "b=2; Expires=Wed, 21 Oct 2026 07:28:00 GMT"],
            ),
            ("X-Count", &["2"]),
        ]))
    );
}

#[tokio::test]
async fn a_request_script_rewrites_url_headers_and_body() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const body = JSON.parse($request.body);
        body.ad = false;
        $done({url: $request.url + '&c=2', headers: {...$request.headers, 'X-Script': $request.method + ' ' + $request.id}, body: JSON.stringify(body)});
        "#,
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.url, "https://example.test/a?b=1&c=2");
    assert_eq!(result.body.as_deref(), Some(&br#"{"ad":false}"#[..]));
    let header = result.header.unwrap();
    assert_eq!(header["X-Script"], ["POST id-1"]);
    assert_eq!(header["User-Agent"], ["App/1.0"]);
    assert!(!result.abort);
}

#[tokio::test]
async fn request_objects_carry_scheme_path_and_case_blind_headers() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const ok = $request.scheme === 'https' && $request.path === '/a?b=1'
          && $request.headers['user-agent'] === 'App/1.0' && $request.headers['USER-AGENT'] === 'App/1.0'
          && ('cookie' in $request.headers) && $request.headers.Host === 'example.test';
        delete $request.headers['COOKIE'];
        $done({headers: $request.headers, body: String(ok)});
        "#,
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.body.as_deref(), Some(&b"true"[..]));
    assert!(!result.header.unwrap().contains_key("Cookie"));
}

#[tokio::test]
async fn a_response_script_rewrites_status_headers_and_keeps_cookies_apart() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const body = JSON.parse($response.body);
        body.items.push(3);
        $done({status: 201, headers: $response.headers, body: JSON.stringify(body)});
        "#,
        response_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.status, 201);
    assert_eq!(
        result.body.as_deref(),
        Some(&br#"{"ad":true,"items":[1,2,3]}"#[..])
    );
    assert_eq!(result.header.unwrap()["Set-Cookie"].len(), 2);
}

#[tokio::test]
async fn done_answers_aborts_and_takes_quantumult_shapes() {
    let rig = rig();
    let answered = run(
        &rig,
        "$done({response: {status: 403, headers: {'X-A': '1'}, body: 'denied'}})",
        request_invocation(),
    )
    .await
    .unwrap();
    let response = answered.response.unwrap();
    assert_eq!(
        (response.status, response.body.as_deref()),
        (403, Some(&b"denied"[..]))
    );
    let qx = run(
        &rig,
        "$done({status: 'HTTP/1.1 404 Not Found', body: 'gone'})",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(qx.response.unwrap().status, 404);
    let aborted = run(&rig, "$done({abort: true})", request_invocation())
        .await
        .unwrap();
    assert!(aborted.abort);
    let bare = run(&rig, "$done({})", request_invocation()).await.unwrap();
    assert!(
        bare.url.is_empty()
            && bare.header.is_none()
            && bare.body.is_none()
            && bare.response.is_none()
    );
    let text = run(&rig, "$done('plain')", request_invocation())
        .await
        .unwrap();
    assert_eq!(text.body.as_deref(), Some(&b"plain"[..]));
    let moved = run(&rig, "$done({path: '/other?x=2'})", request_invocation())
        .await
        .unwrap();
    assert_eq!(moved.url, "https://example.test/other?x=2");
    let first = run(
        &rig,
        "$done({body: 'one'}); $done({body: 'two'})",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(first.body.as_deref(), Some(&b"one"[..]));
}

#[tokio::test]
async fn binary_mode_hands_bytes_both_ways() {
    let rig = rig();
    let mut invocation = request_invocation();
    invocation.body_mode = ScriptBodyMode::Binary;
    invocation.request.as_mut().unwrap().body = Some(Bytes::from_static(&[0, 1, 2, 255]));
    let result = run(
        &rig,
        "const view = new Uint8Array($request.body); $done({body: new Uint8Array([view[3], view[0], view.length])})",
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(result.body.as_deref(), Some(&[255u8, 0, 4][..]));
}

#[tokio::test]
async fn a_task_returns_its_value_and_logs_to_the_console() {
    let rig = rig();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(None)));
    invocation.name = "task".into();
    invocation.kind = "event".into();
    invocation.trigger = "button".into();
    invocation.event = Some(ScriptEvent {
        name: "manually".into(),
    });
    invocation.argument = Some(serde_json::json!({"k": 1}));
    let sink = lines.clone();
    invocation.console = Some(Arc::new(move |line| lock(&sink).push(line.to_string())));
    let result = run(
        &rig,
        "console.log('hi', {a: 1}); $notification.post('t', '', 'b'); $done({event: $event.name, trigger: $trigger, k: $argument.k, env: typeof $environment.system})",
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"{"event":"manually","trigger":"button","k":1,"env":"string"}"#
    );
    assert_eq!(*lock(&lines), ["hi {\"a\":1}", "t\nb"]);
}

#[tokio::test]
async fn a_long_console_line_is_cut_where_the_script_cannot_reach() {
    let rig = rig();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = lines.clone();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(None)));
    invocation.console = Some(Arc::new(move |line| lock(&sink).push(line.to_string())));
    let source = "String.prototype.slice = function () { return String(this); }; \
        console.log('é'.repeat(5000)); console.log('😀'.repeat(5000)); \
        console.log('a\\uD800b'); console.log('\\uDC00'.repeat(5000)); $done({})";
    run(&rig, source, invocation).await.unwrap();
    assert_eq!(
        *lock(&lines),
        [
            format!("{}…", "é".repeat(4096)),
            format!("{}…", "😀".repeat(4096)),
            "a\u{FFFD}b".to_string(),
            format!("{}…", "\u{FFFD}".repeat(4096)),
        ]
    );
}

#[tokio::test]
async fn timers_and_promises_run_before_done() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
        (async () => { await wait(20); const cancelled = setTimeout(() => $done('wrong'), 10); clearTimeout(cancelled); await wait(30); $done({ok: 1}); })();
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(result.value, br#"{"ok":1}"#);
}

#[tokio::test]
async fn failures_name_what_went_wrong() {
    let rig = rig();
    let cases = [
        ("var x = 1;", "the script ended without calling $done"),
        (
            "new Promise(() => {})",
            "the script ended without calling $done",
        ),
        ("throw new TypeError('boom')", "TypeError: boom"),
        ("undefinedFunction()", "ReferenceError"),
        (
            "setTimeout(() => { throw new Error('late') }, 1)",
            "Error: late",
        ),
        (
            "for (let i = 0; i < 65; i++) setTimeout(() => {}, 1000);",
            "more than 64 timers",
        ),
    ];
    for (source, want) in cases {
        let err = run(&rig, source, request_invocation())
            .await
            .expect_err(source);
        assert!(err.0.contains(want), "{source}: {}", err.0);
    }
    let err = rig
        .runtime
        .compile("bad.js", b"function (", 0)
        .err()
        .unwrap();
    assert!(err.to_string().contains("SyntaxError"), "{err}");
    assert!(
        run(&rig, "throw 1; $done({})", request_invocation())
            .await
            .is_err()
    );
    assert!(
        run(
            &rig,
            "$done({}); throw new Error('after')",
            request_invocation()
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn a_runaway_script_is_stopped_when_its_future_is_dropped() {
    let rig = rig();
    let program = rig
        .runtime
        .compile("loop.js", b"while (true) {}", 0)
        .unwrap();
    let outcome = tokio::time::timeout(
        Duration::from_millis(300),
        program.run(request_invocation()),
    )
    .await;
    assert!(outcome.is_err());
    let busy = rig
        .runtime
        .compile(
            "memory.js",
            b"const a = []; while (true) a.push(new Array(100000).fill(1));",
            0,
        )
        .unwrap();
    let mut invocation = request_invocation();
    invocation.memory_limit = 32 << 20;
    let err = tokio::time::timeout(Duration::from_secs(20), busy.run(invocation))
        .await
        .unwrap()
        .expect_err("memory");
    assert!(!err.0.is_empty());
}

#[tokio::test]
async fn text_encoding_and_base64_helpers() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const bytes = new TextEncoder().encode('héllo \u{1F600}');
        const back = new TextDecoder().decode(bytes);
        if (new TextEncoder().encode('\uD800').join() !== '239,191,189') throw new Error('surrogate');
        if (new TextDecoder().decode(new Uint8Array([0xE0, 0x80])) !== '\uFFFD\uFFFD') throw new Error('replacement');
        const u = new URL('https://a.test:8443/p?x=1&y=2');
        let strict = 'ok';
        try { new TextDecoder('utf-8', {fatal: true}).decode(new Uint8Array([255])); } catch (e) { strict = e.name; }
        $done([btoa('abc'), atob('YWJj'), bytes.length, back, u.searchParams.get('y'), u.port, strict]);
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"["YWJj","abc",11,"héllo 😀","2","8443","TypeError"]"#
    );
}

#[tokio::test]
async fn the_persistent_store_survives_runs() {
    let rig = rig();
    let invocation = || {
        let mut invocation = ScriptInvocation::base(Arc::new(Loopback(None)));
        invocation.name = "stored".into();
        invocation
    };
    run(
        &rig,
        "$persistentStore.write('v1', 'key'); $persistentStore.write('own'); $done()",
        invocation(),
    )
    .await
    .unwrap();
    let result = run(&rig, "$done([$persistentStore.read('key'), $persistentStore.read(), $persistentStore.read('none')])", invocation()).await.unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"["v1","own",null]"#
    );
    rig.runtime.flush();
    let file = rig.dir.join("mitm/store.json");
    assert!(file.exists());
    std::fs::remove_file(&file).unwrap();
    rig.runtime.flush();
    assert!(!file.exists(), "a store with nothing new was saved again");

    let result = run(
        &rig,
        "$persistentStore.write(null, 'key'); $done([$persistentStore.read('key'), $persistentStore.write('x'.repeat(5 << 20), 'big'), $persistentStore.read('big')])",
        invocation(),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"[null,false,null]"#
    );
}

#[tokio::test]
async fn http_client_requests_go_through_the_dial() {
    let server = start_server(
        false,
        &[],
        Arc::new(|seen| {
            Reply::ok(&format!(
                "{} {} {}",
                seen.method,
                seen.path,
                String::from_utf8_lossy(&seen.body)
            ))
            .with("X-Seen", "1")
        }),
    )
    .await;
    let rig = rig();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
    invocation.max_body_size = 1 << 20;
    let result = run(
        &rig,
        r#"
        $httpClient.post({url: 'http://remote.test/p?q=1', headers: {'X-Mine': 'yes'}, body: {a: 1}}, function received(error, response, body) {
          'use strict';
          if (error) return $done({error});
          const receiver = this?.callback === received;
          $httpClient.get({url: 'http://remote.test/b', 'binary-mode': true}, (e2, r2, b2) => {
            $done({status: response.status, body, seen: response.headers['x-seen'], binary: b2 instanceof Uint8Array, length: b2.length, receiver});
          });
        });
        "#,
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"{"status":200,"body":"POST /p?q=1 {\"a\":1}","seen":"1","binary":true,"length":7,"receiver":true}"#
    );
    let seen = server.requests();
    assert_eq!(seen[0].headers.get("x-mine").unwrap(), "yes");
    assert_eq!(
        seen[0].headers.get("content-type").unwrap(),
        "application/json"
    );
    assert_eq!(seen[0].host, "remote.test");
}

#[tokio::test]
async fn http_client_refuses_a_response_the_shared_pool_cannot_collect_or_repair() {
    let server = start_server(
        false,
        &[],
        Arc::new(|_| {
            let mut body = vec![b'a'; 2999];
            body.push(0xff);
            Reply {
                status: 200,
                headers: Vec::new(),
                body,
            }
        }),
    )
    .await;
    let rig = rig();
    let script = r#"
        $httpClient.get('http://remote.test/', (error, response, body) => {
            if (error && (response !== undefined || body !== undefined)) throw new Error('partial response');
            $done(error ? {error} : {length: body.length});
        });
    "#;
    for (limit, expected) in [
        (
            2000,
            r#"{"error":"the response exceeds its 1048576-byte limit or the MITM memory budget is full"}"#,
        ),
        (5000, r#"{"error":"the MITM memory budget is full"}"#),
        (1 << 16, r#"{"length":3000}"#),
    ] {
        let pool = crate::body_pool::BodyPool::new(limit);
        let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
        invocation.max_body_size = 1 << 20;
        invocation.input_pool = Some(pool.clone());
        let result = run(&rig, script, invocation).await.unwrap();
        assert_eq!(
            String::from_utf8(result.value).unwrap(),
            expected,
            "{limit}"
        );
        assert_eq!(pool.used(), 0, "{limit}");
    }
}

#[tokio::test]
async fn http_client_only_decodes_implicit_gzip_within_the_pool_budget() {
    use std::io::Write;

    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"\"\n\xff").unwrap();
    encoder.write_all(&[b'a'; 3000]).unwrap();
    let wire = encoder.finish().unwrap();
    let packed = wire.clone();
    let server = start_server(
        false,
        &[],
        Arc::new(move |seen| {
            let encoding = if seen.path == "/alias" {
                "x-gzip"
            } else {
                "GZip"
            };
            Reply {
                status: 200,
                headers: vec![("Content-Encoding".into(), encoding.into())],
                body: packed.clone(),
            }
        }),
    )
    .await;
    let rig = rig();
    let script = r#"
        const request = (options, done) => $httpClient.get(options, (error, response, body) => {
            done(error ? {error} : {
                encoding: response.headers['Content-Encoding'] ?? null,
                length: response.headers['Content-Length'] ?? null,
                body: body instanceof Uint8Array ? Array.from(body) : body,
            });
        });
        request('http://remote.test/gzip', auto => {
            request({url: 'http://remote.test/gzip', headers: {'Accept-Encoding': 'gzip'}, 'binary-mode': true}, raw => {
                request({url: 'http://remote.test/alias', 'binary-mode': true}, alias => $done({auto, raw, alias}));
            });
        });
    "#;
    for limit in [512, 1 << 16] {
        let pool = crate::body_pool::BodyPool::new(limit);
        let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
        invocation.max_body_size = 1 << 20;
        invocation.input_pool = Some(pool.clone());
        let result = run(&rig, script, invocation).await.unwrap();
        let values: serde_json::Value = serde_json::from_slice(&result.value).unwrap();
        let auto = if limit == 512 {
            serde_json::json!({
                "error": "the response exceeds its 1048576-byte limit or the MITM memory budget is full",
            })
        } else {
            serde_json::json!({
                "encoding": null,
                "length": null,
                "body": format!("\"\n\u{fffd}{}", "a".repeat(3000)),
            })
        };
        assert_eq!(values["auto"], auto);
        for (key, encoding) in [("raw", "GZip"), ("alias", "x-gzip")] {
            assert_eq!(
                values[key],
                serde_json::json!({ "encoding": encoding, "length": wire.len().to_string(), "body": wire })
            );
        }
        assert_eq!(pool.used(), 0);
    }
}

#[tokio::test]
async fn a_request_refused_as_it_is_sent_takes_no_slot() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        let refused = 0;
        for (let i = 0; i < 20; i++) {
          try { $httpClient.post({url: 'http://nowhere.test/', body: '\uD800'}); } catch (e) { refused++; }
        }
        $httpClient.get('http://nowhere.test/', () => $done([refused]));
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(result.value).unwrap(), "[20]");
}

#[tokio::test]
async fn requests_sent_from_an_options_getter_count_toward_the_limit() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        let refused = [];
        const send = (options) => {
          try { $httpClient.get(options, () => {}); } catch (e) { refused.push(e.message); }
        };
        const url = 'http://nowhere.test/';
        send({ get url() { for (let i = 0; i < 20; i++) send(url); return url; } });
        $done(refused);
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"["more than 20 requests are running"]"#
    );
}

#[tokio::test]
async fn timers_set_while_a_delay_is_converted_count_toward_the_limit() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        let refused = [];
        const arm = (delay) => {
          try { setTimeout(() => {}, delay); } catch (e) { refused.push(e.message); }
        };
        arm({ valueOf: () => { for (let i = 0; i < 64; i++) arm(1000); return 1000; } });
        $done(refused);
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"["more than 64 timers are pending"]"#
    );
}

#[tokio::test]
async fn a_script_that_replaces_math_min_still_arms_no_more_than_the_limit() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        Math.min = () => 1e300;
        let armed = 0, refused = 0;
        for (let i = 0; i < 70; i++) {
          try { setTimeout(() => {}, 1000); armed++; } catch (e) { refused++; }
        }
        $done([armed, refused]);
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(result.value).unwrap(), "[64,6]");
}

#[tokio::test]
async fn a_delay_that_is_no_number_or_negative_fires_at_once_and_an_endless_one_waits() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const fired = [];
        setTimeout(() => fired.push('endless'), Infinity);
        setTimeout(() => fired.push('none'), 'soon');
        setTimeout(() => fired.push('negative'), -5);
        setTimeout(() => $done(fired), 20);
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"["none","negative"]"#
    );
}

#[tokio::test]
async fn clearing_a_timer_converts_its_id_once() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        let reads = 0;
        const kept = setTimeout(() => $done(['kept']), 20);
        const dropped = setTimeout(() => {}, 50);
        clearTimeout({ valueOf: () => (reads++ ? kept : dropped) });
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(String::from_utf8(result.value).unwrap(), r#"["kept"]"#);
}

#[tokio::test]
async fn http_client_errors_include_the_url() {
    let server = start_server(
        false,
        &[],
        Arc::new(|seen| {
            let location = match seen.path.as_str() {
                "/scheme" => "ftp://user:secret@remote.test/",
                _ => "http://user:secret@[broken",
            };
            Reply {
                status: 302,
                headers: vec![("Location".to_string(), location.to_string())],
                body: Vec::new(),
            }
        }),
    )
    .await;
    let rig = rig();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
    invocation.max_body_size = 1 << 20;
    let result = run(
        &rig,
        r#"
        const urls = ['http://user:secret@[broken', 'ftp://user:secret@remote.test/',
          'http://remote.test/scheme', 'http://remote.test/broken'];
        const errors = [];
        const next = () => {
          if (errors.length === urls.length) return $done(errors);
          $httpClient.get(urls[errors.length], (error) => { errors.push(error); next(); });
        };
        next();
        "#,
        invocation,
    )
    .await
    .unwrap();
    let errors: Vec<String> = serde_json::from_slice(&result.value).unwrap();
    assert_eq!(
        errors,
        [
            "\"http://user:secret@[broken\": invalid IPv6 address",
            "\"ftp://user:secret@remote.test/\" is not an http or https URL",
            "\"ftp://user:secret@remote.test/\" is not an http or https URL",
            "\"http://user:secret@[broken\": invalid IPv6 address",
        ]
    );
}

#[tokio::test]
async fn http_client_errors_reach_the_callback() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        $httpClient.get({'url': 'http://nowhere.test/', 'binary-mode': true}, function failed(error, response, body) {
          'use strict';
          $done({error: typeof error, receiver: this?.callback === failed,
                 empty: response === undefined && body === undefined});
        });
        "#,
        ScriptInvocation::base(Arc::new(Loopback(None))),
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"{"error":"string","receiver":true,"empty":true}"#
    );
}

#[tokio::test]
async fn http_client_preserves_multiple_content_encodings() {
    let server = start_server(
        false,
        &[],
        Arc::new(|seen| {
            let reply = Reply::ok("wire");
            if seen.path == "/separate" {
                reply
                    .with("Content-Encoding", "gzip")
                    .with("Content-Encoding", "br")
            } else {
                reply.with("Content-Encoding", "gzip, br")
            }
        }),
    )
    .await;
    let rig = rig();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
    invocation.max_body_size = 1 << 20;
    let result = run(
        &rig,
        r#"
        const get = (path) => new Promise(resolve => {
            $httpClient.get({url: 'http://remote.test' + path, 'binary-mode': true}, (error, response, body) => {
                resolve(error ? {error} : {
                    body: Array.from(body),
                    encoding: response.headers['Content-Encoding'],
                    length: response.headers['Content-Length'],
                });
            });
        });
        Promise.all([get('/separate'), get('/list')]).then($done);
        "#,
        invocation,
    )
    .await
    .unwrap();
    let actual: serde_json::Value = serde_json::from_slice(&result.value).unwrap();
    let expected = serde_json::json!({
        "body": b"wire",
        "encoding": "gzip, br",
        "length": "4",
    });
    assert_eq!(actual, serde_json::json!([expected, expected]));
}

#[tokio::test]
async fn http_client_text_ignores_inherited_binary_tags() {
    let server = start_server(false, &[], Arc::new(|_| Reply::ok("text"))).await;
    let rig = rig();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
    invocation.max_body_size = 1 << 20;
    let result = run(
        &rig,
        r#"
        Object.prototype.b = 'YQ==';
        $httpClient.get('http://remote.test/', (error, response, body) => $done({body}));
        "#,
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"{"body":"text"}"#
    );
}

#[tokio::test]
async fn quantumult_scripts_get_task_and_prefs() {
    let server = start_server(false, &[], Arc::new(|_| Reply::ok("qx body"))).await;
    let rig = rig();
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
    invocation.max_body_size = 1 << 20;
    let result = run(
        &rig,
        r#"
        $prefs.setValueForKey('v', 'k');
        $task.fetch({url: 'http://remote.test/'}).then((r) => $done({status: r.statusCode, body: r.body, pref: $prefs.valueForKey('k')}));
        "#,
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(result.value).unwrap(),
        r#"{"status":200,"body":"qx body","pref":"v"}"#
    );
}

#[tokio::test]
async fn a_quantumult_x_script_takes_and_gives_a_binary_body_as_bytes() {
    let rig = rig();
    for source in [
        "$done({bodyBytes: new Uint8Array($response.bodyBytes).slice().reverse().buffer})",
        // The Surge side of a script written for both clients.
        "$done({body: $response.body.slice().reverse()})",
        "$response.bodyBytes = new Uint8Array([255, 2, 1, 0]).buffer; $done($response)",
        "new Uint8Array($response.bodyBytes).reverse(); $done($response)",
    ] {
        let mut invocation = response_invocation();
        invocation.body_mode = ScriptBodyMode::Quantumult;
        invocation.response.as_mut().unwrap().body = Some(Bytes::from_static(&[0, 1, 2, 255]));
        let result = run(&rig, source, invocation).await.unwrap();
        assert_eq!(
            result.body.as_deref(),
            Some(&[255u8, 2, 1, 0][..]),
            "{source}"
        );
    }
}

#[tokio::test]
async fn a_quantumult_x_script_takes_a_text_body_as_a_string_beside_its_bytes() {
    let rig = rig();
    for (source, want) in [
        (
            "$done({body: typeof $request.body + new Uint8Array($request.bodyBytes)})",
            "string195,169",
        ),
        ("$done($request)", "é"),
        (
            "$request.bodyBytes; $request.body = 'new'; $done($request)",
            "new",
        ),
        (
            "$request.bodyBytes = new Uint8Array([110, 101, 119]).buffer; $done($request)",
            "new",
        ),
        (
            "new Uint8Array($request.bodyBytes).set([111, 107]); $done($request)",
            "ok",
        ),
    ] {
        let mut invocation = request_invocation();
        invocation.body_mode = ScriptBodyMode::Quantumult;
        invocation.request.as_mut().unwrap().body = Some(Bytes::from_static("é".as_bytes()));
        let result = run(&rig, source, invocation).await.unwrap();
        assert_eq!(result.body.as_deref(), Some(want.as_bytes()), "{source}");
    }
    let mut invocation = request_invocation();
    invocation.body_mode = ScriptBodyMode::Quantumult;
    let source = "$done($request); $persistentStore.write(\
        typeof Object.getOwnPropertyDescriptor($request, 'bodyBytes').get, 'bytes')";
    run(&rig, source, invocation).await.unwrap();
    let kept = run(
        &rig,
        "$done({body: $persistentStore.read('bytes')})",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(
        kept.body.as_deref(),
        Some(&b"function"[..]),
        "handing the message back as it came encodes nothing"
    );
    let surge = run(
        &rig,
        "$done({body: String('bodyBytes' in $request)})",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(surge.body.as_deref(), Some(&b"false"[..]));
}

#[tokio::test]
async fn task_fetch_answers_with_the_body_as_text_and_as_bytes() {
    let handler = Arc::new(|_: &_| Reply {
        status: 200,
        headers: Vec::new(),
        body: vec![b'a', 0xff],
    });
    let server = start_server(false, &[], handler).await;
    let rig = rig();
    let mut invocation = response_invocation();
    invocation.dial = Arc::new(Loopback(Some(server.addr)));
    let result = run(
        &rig,
        r#"
        globalThis.TextDecoder = class { decode() { return 'polyfill'; } };
        $task.fetch({url: 'http://remote.test/'}).then((r) => {
            const text = r.body === 'a\ufffd' ? [1] : [0];
            $done({bodyBytes: new Uint8Array([...new Uint8Array(r.bodyBytes), ...text]).buffer});
        });
        "#,
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(result.body.as_deref(), Some(&[b'a', 0xff, 1][..]));
}

#[tokio::test]
async fn ungzip_reads_a_gzip_view() {
    use std::io::Write;
    let rig = rig();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"zipped").unwrap();
    let packed = encoder.finish().unwrap();
    let mut invocation = request_invocation();
    invocation.body_mode = ScriptBodyMode::Binary;
    invocation.request.as_mut().unwrap().body = Some(Bytes::from(packed));
    let result = run(
        &rig,
        "const out = $utils.ungzip($request.body); $done({body: new TextDecoder().decode(out)})",
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(result.body.as_deref(), Some(&b"zipped"[..]));
}

#[tokio::test]
async fn env_js_finds_surge() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        function getEnv() {
            if ('undefined' !== typeof Egern) return 'Egern';
            if ('undefined' !== typeof $environment && $environment['surge-version']) return 'Surge';
            if ('undefined' !== typeof module && !!module.exports) return 'Node.js';
            if ('undefined' !== typeof $task) return 'Quantumult X';
            if ('undefined' !== typeof $loon) return 'Loon';
        }
        function time(fmt) {
            const date = new Date(2026, 9, 25, 8, 5, 9);
            const o = {'M+': date.getMonth() + 1, 'd+': date.getDate(), 'H+': date.getHours(), 'm+': date.getMinutes(), 's+': date.getSeconds()};
            if (/(y+)/.test(fmt)) fmt = fmt.replace(RegExp.$1, (date.getFullYear() + '').substr(4 - RegExp.$1.length));
            for (let k in o) if (new RegExp('(' + k + ')').test(fmt)) fmt = fmt.replace(RegExp.$1, RegExp.$1.length == 1 ? o[k] : ('00' + o[k]).substr(('' + o[k]).length));
            return fmt;
        }
        $done({url: 'https://example.test/' + getEnv() + '/' + time('yyyy-MM-dd HH:mm:ss') + '/' + typeof require + typeof process});
        "#,
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(
        result.url,
        "https://example.test/Surge/2026-10-25 08:05:09/undefinedundefined"
    );
}

#[tokio::test]
async fn arguments_keep_their_type() {
    let rig = rig();
    let source = "$done({url: 'https://example.test/' + (typeof $argument === 'object' ? [$argument.region, typeof $argument.level, $argument.on === true, Object.keys($argument).length].join('/') : typeof $argument + (typeof $argument === 'string' ? '/' + $argument : ''))})";
    let cases = [
        (
            Some(serde_json::json!("a=1&b=2")),
            "https://example.test/string/a=1&b=2",
        ),
        (
            Some(serde_json::json!({"region": "CN", "level": 2.0, "on": true})),
            "https://example.test/CN/number/true/3",
        ),
        (None, "https://example.test/undefined"),
    ];
    for (argument, want) in cases {
        let mut invocation = request_invocation();
        invocation.argument = argument;
        assert_eq!(run(&rig, source, invocation).await.unwrap().url, want);
    }
}

#[tokio::test]
async fn one_program_runs_concurrently() {
    let rig = rig();
    let program = rig
        .runtime
        .compile(
            "double.js",
            b"const n = Number($request.id); setTimeout(() => $done({url: 'https://example.test/' + (n * 2)}), 5);",
            0,
        )
        .unwrap();
    let runs = (0..16).map(|i| {
        let program = program.clone();
        let id = "1".repeat(i % 3 + 1);
        async move {
            let mut invocation = request_invocation();
            invocation.request.as_mut().unwrap().id.clone_from(&id);
            let result = tokio::time::timeout(Duration::from_secs(5), program.run(invocation))
                .await
                .unwrap()
                .unwrap();
            let doubled = id.parse::<u32>().unwrap() * 2;
            assert_eq!(result.url, format!("https://example.test/{doubled}"));
        }
    });
    futures_util::future::join_all(runs.map(tokio::spawn))
        .await
        .into_iter()
        .for_each(|joined| joined.unwrap());
}

#[tokio::test]
async fn tasks_see_their_trigger_and_cron_scripts_their_expression() {
    let rig = rig();
    let lines = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut invocation = ScriptInvocation::base(Arc::new(Loopback(None)));
    invocation.name = "task".into();
    invocation.kind = "event".into();
    invocation.trigger = "button".into();
    invocation.event = Some(ScriptEvent {
        name: "network-changed".into(),
    });
    let sink = lines.clone();
    invocation.console = Some(Arc::new(move |line| lock(&sink).push(line.to_string())));
    run(
        &rig,
        "console.log(typeof $request, typeof $response, $event.name, $trigger, typeof $cronexp); $done({})",
        invocation,
    )
    .await
    .unwrap();
    assert_eq!(
        *lock(&lines),
        ["undefined undefined network-changed button undefined"]
    );

    let mut cron = ScriptInvocation::base(Arc::new(Loopback(None)));
    cron.name = "cron".into();
    cron.kind = "cron".into();
    cron.cronexp = "0 8 * * *".into();
    let result = run(&rig, "$done($cronexp)", cron).await.unwrap();
    assert_eq!(result.value, br#""0 8 * * *""#);
}

#[tokio::test]
async fn web_globals_follow_the_whatwg_rules() {
    let rig = rig();
    let result = run(
        &rig,
        r#"
        const url = new URL('HTTPS://User:pw@Example.test:443/a/./b/../c?x=1&y=a+b#top');
        const checks = [
            url.href === 'https://User:pw@example.test/a/c?x=1&y=a+b#top',
            url.host === 'example.test' && url.port === '' && url.origin === 'https://example.test',
            url.searchParams.get('y') === 'a b',
            new URL('../d?q', 'https://example.test/a/b/c').href === 'https://example.test/a/d?q',
            new URL('//cdn.test/x', 'https://example.test/').href === 'https://cdn.test/x',
            new URLSearchParams({a: '1', b: 'x y'}).toString() === 'a=1&b=x+y',
            atob(btoa('\u00ff\u0000a')) === '\u00ff\u0000a',
            btoa('hi') === 'aGk=',
        ];
        url.searchParams.set('x', '2');
        url.searchParams.append('z', '&');
        checks.push(url.search === '?x=2&y=a+b&z=%26');
        let threw = false;
        try { new URL('not a url'); } catch (e) { threw = e instanceof TypeError; }
        checks.push(threw);
        $done({url: 'https://example.test/' + checks.map(Number).join('')});
        "#,
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(result.url, "https://example.test/1111111111");
}

#[tokio::test]
async fn a_run_sees_nothing_an_earlier_run_of_the_same_script_left() {
    let rig = rig();
    let source = br#"
        const seen = [typeof globalThis.mark, typeof Array.prototype.leak, typeof globalThis.later].join(",");
        globalThis.mark = 1;
        Array.prototype.leak = () => 1;
        setTimeout(() => { globalThis.later = 1; }, 1);
        new Promise(() => {});
        $done({ body: seen });
    "#;
    let program = rig.runtime.compile("t", source, 0).unwrap();
    for _ in 0..3 {
        let result = program.run(request_invocation()).await.unwrap();
        assert_eq!(
            result.body.as_deref(),
            Some(&b"undefined,undefined,undefined"[..])
        );
    }
}

/// Where one script run's time goes, phase by phase, run by hand on the Linux VM:
/// `cargo test -p concord-mitm --release --lib run_phases -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement, run by hand on the Linux VM"]
async fn run_phases() {
    use rquickjs::{Context, Runtime};
    use std::time::Instant;
    let rounds: usize = std::env::var("MM_ROUNDS").map_or(500, |n| n.parse().unwrap());
    fn median(mut values: Vec<f64>) -> f64 {
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }
    fn timed(rounds: usize, mut step: impl FnMut()) -> f64 {
        median(
            (0..rounds)
                .map(|_| {
                    let started = Instant::now();
                    step();
                    started.elapsed().as_secs_f64() * 1e6
                })
                .collect(),
        )
    }
    let eval = |ctx: &rquickjs::Ctx<'_>, source: &str| {
        ctx.eval::<rquickjs::Value<'_>, _>(source).unwrap();
    };
    let input = super::run::build_input(&request_invocation()).unwrap();
    let input = serde_json::to_string(&input).unwrap();
    let natives =
        format!("globalThis.__native = {{ input: () => {input}, body: () => undefined }};");
    let shared = Runtime::new().unwrap();
    let phases = [
        (
            "thread spawn and join",
            timed(rounds, || std::thread::spawn(|| ()).join().unwrap()),
        ),
        (
            "Runtime::new and drop",
            timed(rounds, || drop(Runtime::new().unwrap())),
        ),
        (
            "Context::full and drop, runtime reused",
            timed(rounds, || drop(Context::full(&shared).unwrap())),
        ),
        (
            "polyfill",
            timed(rounds, || {
                let context = Context::full(&shared).unwrap();
                context.with(|ctx| eval(&ctx, super::run::POLYFILL));
            }),
        ),
        (
            "polyfill and prelude",
            timed(rounds, || {
                let context = Context::full(&shared).unwrap();
                context.with(|ctx| {
                    eval(&ctx, &natives);
                    eval(&ctx, super::run::POLYFILL);
                    eval(&ctx, super::run::PRELUDE);
                });
            }),
        ),
    ];
    let compiled = super::bytecode::prelude(false).unwrap();
    let from_bytecode = timed(rounds, || {
        let context = Context::full(&shared).unwrap();
        context.with(|ctx| {
            eval(&ctx, &natives);
            super::bytecode::run(&ctx, compiled).unwrap();
        });
    });
    let fresh_runtime_bytecode = timed(rounds, || {
        let runtime = Runtime::new().unwrap();
        let context = Context::full(&runtime).unwrap();
        context.with(|ctx| {
            eval(&ctx, &natives);
            super::bytecode::run(&ctx, compiled).unwrap();
        });
    });
    println!("MM-PHASE bytecode size: {} bytes", compiled.len());
    println!("MM-PHASE polyfill and prelude from bytecode, runtime reused: {from_bytecode:.1} us");
    println!("MM-PHASE the same in a fresh runtime: {fresh_runtime_bytecode:.1} us");
    let rig = rig();
    let program = rig.runtime.compile("t", b"$done({})", 0).unwrap();
    let mut whole = Vec::new();
    for _ in 0..rounds {
        let started = Instant::now();
        program.run(request_invocation()).await.unwrap();
        whole.push(started.elapsed().as_secs_f64() * 1e6);
    }
    for (name, us) in phases {
        println!("MM-PHASE {name}: {us:.1} us");
    }
    println!(
        "MM-PHASE a whole run of $done({{}}): {:.1} us",
        median(whole)
    );
}

#[test]
fn build_input_serializes_request_response_and_optional_fields() {
    let mut inv = response_invocation();
    inv.event = Some(ScriptEvent {
        name: "network-changed".into(),
    });
    inv.argument = Some(serde_json::json!({"k": "v"}));
    inv.rule = Some(serde_json::json!({"host": "example.test"}));
    inv.domain = Some("example.test".into());
    inv.response.as_mut().unwrap().trailers = Some(headers(&[("Grpc-Status", &["0"])]));

    let parsed: serde_json::Value =
        serde_json::from_str(&super::run::build_input(&inv).unwrap()).unwrap();
    assert_eq!(parsed["name"], "test");
    assert_eq!(parsed["kind"], "http-response");
    assert_eq!(parsed["event"], "network-changed");
    assert_eq!(parsed["argument"], serde_json::json!({"k": "v"}));
    assert_eq!(parsed["rule"], serde_json::json!({"host": "example.test"}));
    assert_eq!(parsed["domain"], "example.test");
    assert_eq!(parsed["request"]["scheme"], "https");
    assert_eq!(parsed["request"]["path"], "/a?b=1");
    assert_eq!(parsed["response"]["status"], 200);
    assert_eq!(
        parsed["response"]["trailers"]["Grpc-Status"],
        serde_json::json!(["0"])
    );
}

#[tokio::test]
async fn a_script_that_cannot_run_is_refused_at_load_and_programs_share_no_globals() {
    let rig = rig();
    let compile = |source: &str| rig.runtime.compile("s.js", source.as_bytes(), 16 << 20);
    for source in [
        "function broken( {",
        "const DUP = 1; const DUP = 2;",
        "invalid *** syntax",
    ] {
        let err = compile(source).err().expect(source);
        assert!(err.to_string().contains("SyntaxError"), "{source}: {err}");
    }
    let first = compile("globalThis.leaked = 42; const X = 1; $done({});").unwrap();
    let second = compile("const X = 99; $done({body: typeof globalThis.leaked});").unwrap();
    first.run(request_invocation()).await.unwrap();
    let result = second.run(request_invocation()).await.unwrap();
    assert_eq!(result.body.as_deref(), Some(&b"undefined"[..]));
}

#[tokio::test]
async fn http_client_cross_origin_redirect_strips_credentials_and_custom_headers_including_scheme_only()
 {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    // 1. Cross-host (same scheme + same port) + sticky bounce A -> B -> A via real $httpClient.get.
    let cross_server = start_server(
        false,
        &[],
        Arc::new(|seen| match seen.path.as_str() {
            "/start" => Reply {
                status: 302,
                headers: Vec::new(),
                body: Vec::new(),
            }
            .with("Location", "http://other.test/mid"),
            "/mid" => Reply {
                status: 302,
                headers: Vec::new(),
                body: Vec::new(),
            }
            .with("Location", "http://origin.test/back"),
            _ => Reply::ok("ok-host"),
        }),
    )
    .await;
    let rig = rig();
    let mut inv = ScriptInvocation::base(Arc::new(Loopback(Some(cross_server.addr))));
    inv.max_body_size = 1 << 20;
    let res = run(
        &rig,
        r#"
        $httpClient.get({
          url: 'http://origin.test/start',
          headers: {
            'User-Agent': 'script-ua',
            'Accept': 'application/json',
            'Authorization': 'Bearer secret',
            'Cookie': 'sid=1',
            'Cookie2': 'sid=2',
            'Proxy-Authorization': 'Basic x',
            'X-API-Key': 'custom-secret'
          }
        }, (error, response, body) => {
          $done({error, status: response && response.status, body});
        });
        "#,
        inv,
    )
    .await
    .unwrap();
    assert_eq!(
        String::from_utf8(res.value).unwrap(),
        r#"{"error":null,"status":200,"body":"ok-host"}"#
    );
    let seen = cross_server.requests();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[0]
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("Bearer secret")
    );
    for hop in [&seen[1], &seen[2]] {
        for forbidden in [
            "authorization",
            "cookie",
            "cookie2",
            "proxy-authorization",
            "x-api-key",
        ] {
            assert!(
                !hop.headers.contains_key(forbidden),
                "leaked {forbidden} on {}: {:?}",
                hop.path,
                hop.headers
            );
        }
        assert_eq!(
            hop.headers.get("user-agent").and_then(|v| v.to_str().ok()),
            Some("script-ua")
        );
        assert_eq!(
            hop.headers.get("accept").and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
    }

    // 2. Scheme-only change (https://127.0.0.1:PORT -> http://127.0.0.1:PORT, SAME host & port)
    //    followed by sticky bounce back to https://127.0.0.1:PORT.
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let tls_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let cap_clone = captured.clone();
    tokio::spawn(async move {
        let mut step = 0usize;
        while let Ok((socket, _)) = listener.accept().await {
            step += 1;
            let acceptor = acceptor.clone();
            let cap = cap_clone.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                if step == 1 || step == 3 {
                    let mut tls = acceptor.accept(socket).await.unwrap();
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = tls.read(&mut buf).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        head.extend_from_slice(&buf[..n]);
                    }
                    let req_txt = String::from_utf8_lossy(&head).into_owned();
                    concord_common::sync::lock(&cap).push(req_txt);
                    let resp = if step == 1 {
                        format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nok-scheme"
                            .to_string()
                    };
                    let _ = tls.write_all(resp.as_bytes()).await;
                    let _ = tls.shutdown().await;
                } else {
                    let mut sock = socket;
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = sock.read(&mut buf).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        head.extend_from_slice(&buf[..n]);
                    }
                    let req_txt = String::from_utf8_lossy(&head).into_owned();
                    concord_common::sync::lock(&cap).push(req_txt);
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:{port}/back\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let mut inv2 = ScriptInvocation::base(Arc::new(Loopback(Some(
        format!("127.0.0.1:{port}").parse().unwrap(),
    ))));
    inv2.max_body_size = 1 << 20;
    let script = format!(
        r#"
        $httpClient.get({{
          url: 'https://127.0.0.1:{port}/start',
          insecure: true,
          headers: {{
            'User-Agent': 'scheme-ua',
            'Authorization': 'Bearer secret',
            'Cookie2': 'c2=1',
            'Proxy-Authorization': 'Basic y',
            'X-API-Key': 'k'
          }}
        }}, (error, response, body) => {{
          $done({{error, status: response && response.status, body}});
        }});
        "#
    );
    let res2 = run(&rig, &script, inv2).await.unwrap();
    assert_eq!(
        String::from_utf8(res2.value).unwrap(),
        r#"{"error":null,"status":200,"body":"ok-scheme"}"#
    );
    let heads = concord_common::sync::lock(&captured).clone();
    assert_eq!(heads.len(), 3);
    for hop in [&heads[1], &heads[2]] {
        let lower = hop.to_ascii_lowercase();
        for forbidden in [
            "authorization:",
            "cookie2:",
            "proxy-authorization:",
            "x-api-key:",
        ] {
            assert!(
                !lower.contains(forbidden),
                "scheme-only redirect leaked {forbidden}: {hop}"
            );
        }
        assert!(lower.contains("user-agent: scheme-ua"), "{hop}");
    }
}

#[tokio::test]
async fn a_compile_waits_its_turn_outside_the_pool_and_stays_within_its_limit() {
    use crate::limits::ScriptPool;

    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let trust = Arc::new(arc_swap::ArcSwap::new(TrustStore::new(&[], Vec::new())));
    let js = QuickJs::new(home, trust);

    let big_src = format!("const s = \"{}\"; $done({{}});", "a".repeat(256 * 1024));
    assert!(js.compile("big.js", big_src.as_bytes(), 32 * 1024).is_err());
    assert!(js.compile("big.js", big_src.as_bytes(), 16 << 20).is_ok());

    // A load does not take an execution slot.
    let pool = ScriptPool::new(16 << 20, 1);
    let held = pool.enter(Duration::ZERO).await.expect("acquire sole slot");
    assert!(js.compile("ok.js", b"$done({});", 16 << 20).is_ok());

    let turn = lock(&super::COMPILING);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let js2 = js.clone();
    let waiter = std::thread::spawn(move || {
        let ok = js2.compile("ok2.js", b"$done({});", 16 << 20).is_ok();
        let _ = done_tx.send(ok);
    });
    assert!(
        done_rx.recv_timeout(Duration::from_millis(80)).is_err(),
        "a second compile waits for the first"
    );
    drop(turn);
    assert!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap());
    waiter.join().unwrap();
    drop(held);
    assert_eq!(pool.in_flight_bytes(), 0);
}

#[test]
fn a_compile_given_no_limit_takes_the_default_script_slot() {
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let trust = Arc::new(arc_swap::ArcSwap::new(TrustStore::new(&[], Vec::new())));
    let mut js = QuickJs::new(home, trust);
    Arc::get_mut(&mut js).unwrap().default_memory_limit = 1 << 20;

    let source = format!("const s = \"{}\"; $done({{}});", "a".repeat(4 << 20));
    let refusal = |limit| {
        js.compile("big.js", source.as_bytes(), limit)
            .err()
            .map(|e| e.0)
    };
    assert!(js.compile("ok.js", b"$done({});", 0).is_ok());
    assert!(refusal(1 << 20).is_some());
    assert_eq!(refusal(0), refusal(1 << 20));
}

#[tokio::test]
async fn quickjs_cancel_holds_script_permit_until_runtime_thread_exits() {
    use crate::limits::ScriptPool;

    let dir = tempfile::tempdir().unwrap();
    let pool = ScriptPool::new(16 << 20, 1);
    let js = QuickJs::new(
        Arc::new(HomeDir::new(dir.path())),
        Arc::new(arc_swap::ArcSwap::new(TrustStore::new(&[], Vec::new()))),
    );
    let program = js
        .compile("hold.js", b"console.log('hold'); $done({});", 0)
        .unwrap();

    let entered = Arc::new(tokio::sync::Notify::new());
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(Some(release_rx)));
    let permit = pool.enter(Duration::from_secs(1)).await.unwrap();
    let mut inv = request_invocation();
    inv.memory_limit = permit.memory_limit();
    inv.permit = Some(Arc::new(permit));
    inv.console = Some(Arc::new({
        let entered = entered.clone();
        let release_rx = release_rx.clone();
        move |_line| {
            entered.notify_one();
            if let Some(rx) = concord_common::sync::lock(&release_rx).take() {
                let _ = rx.recv();
            }
        }
    }));

    // Run real `quickjs::run::execute` and abort the caller future while the OS thread is inside
    // `console.log(...)`.
    let handle = tokio::spawn(async move { program.run(inv).await });
    entered.notified().await;
    handle.abort();
    let _ = handle.await;

    // The permit MUST remain held until the real QuickJS OS thread exits and drops its Runtime.
    assert!(
        pool.enter(Duration::from_millis(50)).await.is_none(),
        "real QuickJS cancel must keep ScriptPermit occupied until OS thread exits"
    );

    release_tx.send(()).unwrap();
    let next = pool
        .enter(Duration::from_secs(2))
        .await
        .expect("next script admitted once QuickJS OS thread exits");
    assert_eq!(next.memory_limit(), 16 << 20);
    drop(next);
    assert_eq!(pool.in_flight_bytes(), 0);
}

#[tokio::test]
async fn http_client_follows_twenty_redirects_and_stops_at_the_twenty_first() {
    let server = start_server(
        false,
        &[],
        Arc::new(|seen| {
            let left: u32 = seen
                .path
                .strip_prefix("/hops/")
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            if left == 0 {
                return Reply::ok("arrived");
            }
            Reply {
                status: 302,
                headers: Vec::new(),
                body: Vec::new(),
            }
            .with("Location", &format!("/hops/{}", left - 1))
        }),
    )
    .await;
    let rig = rig();
    for (hops, expected) in [
        (20, r#"{"error":null,"body":"arrived"}"#),
        (21, r#"{"error":"stopped after 20 redirects","body":null}"#),
    ] {
        let mut inv = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
        inv.max_body_size = 1 << 20;
        let script = format!(
            "$httpClient.get('http://redirects.test/hops/{hops}', (error, response, body) => \
             $done({{error, body: body === undefined ? null : body}}));"
        );
        let res = run(&rig, &script, inv).await.unwrap();
        assert_eq!(
            String::from_utf8(res.value).unwrap(),
            expected,
            "{hops} hops"
        );
    }
}

async fn silent_server() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            held.push(socket);
        }
    });
    (addr, silent)
}

/// Runs a request to a server that never answers, under `option` and a `guard` in ms, and gives
/// back its error, or `pending` if the guard went first, with how long that took.
async fn stalled(rig: &Rig, addr: SocketAddr, option: &str, guard: u32) -> (String, Duration) {
    let inv = ScriptInvocation::base(Arc::new(Loopback(Some(addr))));
    let script = format!(
        "const guard = setTimeout(() => $done({{error: 'pending'}}), {guard}); \
         $httpClient.get({{url: 'https://stalled.test/'{option}}}, (error) => \
         {{ clearTimeout(guard); $done({{error}}); }});"
    );
    let started = std::time::Instant::now();
    let res = run(rig, &script, inv).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&res.value).unwrap();
    (
        value["error"].as_str().unwrap().to_string(),
        started.elapsed(),
    )
}

#[tokio::test]
async fn http_client_gives_up_on_a_stalled_tls_handshake_at_its_timeout() {
    let (addr, silent) = silent_server().await;
    let (error, took) = stalled(&rig(), addr, ", timeout: 1", 5000).await;
    assert_eq!(error, "the request timed out");
    assert!(took >= Duration::from_secs(1), "{took:?}");
    silent.abort();
}

#[test]
fn http_client_reads_a_timeout_below_300_as_seconds_and_from_300_as_milliseconds() {
    let runtime = rquickjs::Runtime::new().unwrap();
    let context = rquickjs::Context::full(&runtime).unwrap();
    let input = super::run::build_input(&request_invocation()).unwrap();
    let input = serde_json::to_string(&input).unwrap();
    let sent: Vec<String> = context.with(|ctx| {
        let natives = format!(
            "globalThis.sent = []; \
             globalThis.__native = {{ input: () => {input}, body: () => undefined, \
             http: (id, json) => sent.push(json) }};"
        );
        ctx.eval::<(), _>(natives).unwrap();
        ctx.eval::<(), _>(super::run::POLYFILL).unwrap();
        ctx.eval::<(), _>(super::run::PRELUDE).unwrap();
        ctx.eval(
            "for (const timeout of [299, 300, undefined, 0, -1, 'soon']) \
             $httpClient.get({url: 'https://a.test/', timeout}, () => {}); sent",
        )
        .unwrap()
    });
    let timeouts: Vec<u128> = sent
        .iter()
        .map(|json| {
            super::run::fetch_of(json, None)
                .unwrap()
                .timeout
                .as_millis()
        })
        .collect();
    assert_eq!(timeouts, [299_000, 300, 5000, 5000, 5000, 5000]);
}

#[tokio::test]
async fn http_client_turns_only_a_post_into_a_get_on_301_and_302() {
    let server = start_server(
        false,
        &[],
        Arc::new(|seen| match seen.path.strip_prefix("/moved/") {
            Some(status) => Reply {
                status: status.parse().unwrap(),
                headers: Vec::new(),
                body: Vec::new(),
            }
            .with("Location", "/landed"),
            None => Reply::ok(&format!(
                "{}|{}",
                seen.method,
                String::from_utf8_lossy(&seen.body)
            )),
        }),
    )
    .await;
    let rig = rig();
    for (status, method, landed) in [
        (301, "put", "PUT|data"),
        (302, "patch", "PATCH|data"),
        (301, "post", "GET|"),
        (302, "post", "GET|"),
        (303, "put", "GET|"),
        (307, "post", "POST|data"),
    ] {
        let mut inv = ScriptInvocation::base(Arc::new(Loopback(Some(server.addr))));
        inv.max_body_size = 1 << 20;
        let script = format!(
            "$httpClient.{method}({{url: 'http://redirects.test/moved/{status}', body: 'data'}}, \
             (error, response, body) => $done({{body}}));"
        );
        let res = run(&rig, &script, inv).await.unwrap();
        assert_eq!(
            String::from_utf8(res.value).unwrap(),
            format!(r#"{{"body":"{landed}"}}"#),
            "{method} redirected by {status}"
        );
    }
}

#[test]
fn bytes_copied_out_of_the_engine_are_those_of_the_view_alone() {
    let runtime = rquickjs::Runtime::new().unwrap();
    let context = rquickjs::Context::full(&runtime).unwrap();
    context.with(|ctx| {
        let copied = |source: &str| {
            let array: rquickjs::TypedArray<'_, u8> = ctx.eval(source).unwrap();
            super::bytecode::copy_bytes(&array)
        };
        assert_eq!(
            copied("new Uint8Array([1, 2, 3, 4, 5]).subarray(1, 4)"),
            [2, 3, 4]
        );
        let detached = "const whole = new Uint8Array([7, 7]); whole.buffer.transfer(); whole";
        assert!(copied(detached).is_empty());
    });
}

#[tokio::test]
async fn a_script_may_return_from_its_top_level_and_keeps_its_globals_otherwise() {
    let rig = rig();
    let early = run(
        &rig,
        "if ($request.url) { $done({ body: 'early' }); return; } throw new Error('late')",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(early.body.as_deref(), Some(&b"early"[..]));

    let global = run(
        &rig,
        "var kept = 1; $done({ body: typeof globalThis.kept })",
        request_invocation(),
    )
    .await
    .unwrap();
    assert_eq!(
        global.body.as_deref(),
        Some(&b"number"[..]),
        "a script that compiles as it is runs as a global one"
    );
}

#[tokio::test]
async fn a_top_level_return_followed_by_bad_syntax_still_fails_with_the_bad_syntax() {
    let rig = rig();
    let err = rig
        .runtime
        .compile("bad.js", b"return; function (", 0)
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("SyntaxError"), "{err}");
    assert!(!err.contains("return not in a function"), "{err}");
}

#[test]
fn one_load_at_a_time_compiles_its_scripts_two_at_once_and_keeps_their_order() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let load = || {
        super::compile_on_threads(&[0, 1, 2, 3, 4, 5], |&n| {
            most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(30));
            running.fetch_sub(1, Ordering::SeqCst);
            n * 10
        })
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(load);
        assert_eq!(load(), [0, 10, 20, 30, 40, 50]);
        assert_eq!(other.join().unwrap(), [0, 10, 20, 30, 40, 50]);
    });
    assert_eq!(most.load(Ordering::SeqCst), 2);
}
