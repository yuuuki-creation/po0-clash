use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use bytes::Bytes;
use concord_common::serve::HANDSHAKE_TIMEOUT;
use concord_common::{BoxStream, Tasks};
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::sync::mpsc;

use super::super::h1::{H1Body, MAX_TRAILER_BYTES, RequestFraming};
use super::super::padding;
use super::parse::{HeadError, equal_host, extract_header_cookie_payload, parse_h1_head};
use super::upload_queue::{PushError, UploadQueue};
use super::{ORPHAN_TIMEOUT, PRE_AUTH_SESSION_OVERHEAD, XhttpServer};
use crate::server::{
    AuthHandle, GOAWAY_GRACE, HttpCarriers, IDLE, MAX_REQUEST_HEAD, OnStream, accept,
};
use crate::{DialFn, XhttpClient, XhttpOptions};
use concord_common::xhttp::{Range, XhttpMode, XhttpServerOptions};

fn opts(mode: &str) -> XhttpServerOptions {
    XhttpServerOptions {
        path: "/xh".into(),
        mode: XhttpMode::parse(mode).unwrap(),
        x_padding_bytes: Range::new(10, 20),
        ..XhttpServerOptions::default()
    }
}

fn carriers(server: Arc<XhttpServer>) -> HttpCarriers {
    HttpCarriers {
        ws_path: None,
        grpc_service_name: None,
        xhttp: Some(server),
    }
}

fn first_read(request: &[u8]) -> super::h1::HeadRead {
    super::h1::HeadRead {
        head: request.to_vec(),
        rest: Vec::new(),
        deadline: tokio::time::Instant::now() + HANDSHAKE_TIMEOUT,
    }
}

async fn wait_for_pre_auth_bytes(server: &XhttpServer, ready: impl Fn(usize) -> bool) -> usize {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let bytes = server.pre_auth_snapshot().1;
            if ready(bytes) {
                return bytes;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pre-auth accounting did not reach the expected value")
}

async fn read_h1_response(stream: &mut (impl AsyncReadExt + Unpin)) -> (u16, String, Vec<u8>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        let n = stream.read(&mut buf).await.unwrap();
        assert!(
            n > 0,
            "eof before response head: {:?}",
            String::from_utf8_lossy(&raw)
        );
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut body = raw[head_end..].to_vec();
    if let Some(cl) = head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<usize>().ok())
            .flatten()
    }) {
        while body.len() < cl {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0);
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(cl);
    }
    (status, head, body)
}

async fn send_h1(
    server: &Arc<XhttpServer>,
    tasks: &Tasks,
    on_stream: &OnStream,
    raw: &[u8],
) -> (u16, String, Vec<u8>) {
    let (mut client, srv) = duplex(1 << 16);
    let payload = raw.to_vec();
    let c = tokio::spawn(async move {
        client.write_all(&payload).await.unwrap();
        read_h1_response(&mut client).await
    });
    accept(
        Box::new(srv),
        &carriers(server.clone()),
        tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    c.await.unwrap()
}

async fn assert_h1_budget_rejection_closes(
    server: &Arc<XhttpServer>,
    tasks: &Tasks,
    on_stream: &OnStream,
    raw: &[u8],
) {
    let (mut client, srv) = duplex(1 << 16);
    client.write_all(raw).await.unwrap();
    accept(
        Box::new(srv),
        &carriers(server.clone()),
        tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (status, head, body) = read_h1_response(&mut client).await;
    assert_eq!(status, 500);
    assert!(head.contains("Connection: close\r\n"));
    assert!(!head.to_ascii_lowercase().contains("x-padding"));
    assert_eq!(body, b"xhttp pre-auth buffer exceeded\n");
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), client.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0,
    );
}

#[tokio::test]
async fn upload_queue_reorders_and_errors_when_over_max_packets() {
    let q = UploadQueue::new(2);
    let push_q = q.clone();
    let pusher = tokio::spawn(async move {
        for (seq, byte) in [
            (0, b'0'),
            (1, b'1'),
            (2, b'2'),
            (4, b'4'),
            (5, b'5'),
            (6, b'6'),
        ] {
            assert_eq!(
                push_q.push_packet(seq, Bytes::from(vec![byte])).await,
                Ok(0)
            );
        }
        assert_eq!(
            push_q.push_packet(7, Bytes::from_static(b"7")).await,
            Err(PushError::Closed)
        );
    });

    let mut reader = q.reader();
    let mut buf = [0u8; 20];
    for expected in *b"012" {
        let n = reader.read(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], &[expected]);
    }
    let err = reader.read(&mut buf).await.unwrap_err();
    assert!(
        err.to_string().contains("packet queue is too large"),
        "{err}"
    );
    q.close_discard();
    pusher.await.unwrap();
}

#[tokio::test]
async fn upload_queue_drains_in_order_on_close_and_clears_on_discard() {
    let q = UploadQueue::new(4);
    q.push_packet(2, Bytes::from_static(b"cc")).await.unwrap();
    q.push_packet(0, Bytes::from_static(b"aa")).await.unwrap();
    q.push_packet(1, Bytes::from_static(b"bb")).await.unwrap();
    q.close();
    let mut reader = q.reader();
    let mut out = Vec::new();
    reader.read_to_end(&mut out).await.unwrap();
    assert_eq!(out, b"aabbcc");

    let q2 = UploadQueue::new(4);
    q2.push_packet(0, Bytes::from_static(b"aa")).await.unwrap();
    q2.close_discard();
    let mut reader2 = q2.reader();
    let mut out2 = Vec::new();
    reader2.read_to_end(&mut out2).await.unwrap();
    assert!(out2.is_empty());
}

#[tokio::test]
async fn mode_restrictions_match_mihomo_server_test() {
    let cases = [
        ("stream-one", "POST", "/xh/", 200),
        ("stream-one", "GET", "/xh/session", 404),
        ("stream-up", "POST", "/xh/", 200),
        ("stream-up", "GET", "/xh/session", 200),
        ("stream-up", "POST", "/xh/session/0", 404),
        ("packet-up", "GET", "/xh/session", 200),
        ("packet-up", "POST", "/xh/", 404),
        ("packet-up", "POST", "/xh/session", 404),
    ];
    for (mode, method, target, want) in cases {
        let server = XhttpServer::new(opts(mode));
        let tasks = Tasks::current(Default::default(), Default::default());
        let on_stream: OnStream = Arc::new(|_, _| {});
        let req = format!(
            "{method} {target} HTTP/1.1\r\nHost: example.com\r\nReferer: https://example.com/xh/?x_padding=XXXXXXXXXXXX\r\nConnection: close\r\n\r\n"
        );
        let (status, head, _) = send_h1(&server, &tasks, &on_stream, req.as_bytes()).await;
        assert_eq!(status, want, "mode={mode} {method} {target}");
        if want == 404 {
            assert!(!head.contains("X-Padding:"), "{head}");
        }
    }
}

#[tokio::test]
async fn h1_cors_options_host_padding_and_go_error_headers() {
    let mut o = opts("auto");
    o.host = "cdn.example.com".into();
    o.x_padding_obfs_mode = true;
    o.x_padding_placement = "cookie".into();
    o.x_padding_key = "pad".into();
    o.x_padding_method = "tokenish".into();
    o.x_padding_bytes = Range::new(20, 40);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    // Host mismatch -> 404 with Go-aligned Content-Type, X-Content-Type-Options, Date
    let (status, head, _) = send_h1(
        &server,
        &tasks,
        &on_stream,
        b"OPTIONS /xh/ HTTP/1.1\r\nHost: wrong.example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 404);
    assert!(
        head.contains("Content-Type: text/plain; charset=utf-8\r\n"),
        "{head}"
    );
    assert!(
        head.contains("X-Content-Type-Options: nosniff\r\n"),
        "{head}"
    );
    assert!(head.contains("Date: "), "{head}");

    // OPTIONS with Origin -> 200 + CORS + Set-Cookie padding, even without request padding
    let (status, head, _) = send_h1(
        &server,
        &tasks,
        &on_stream,
        b"OPTIONS /xh/ HTTP/1.1\r\nHost: CDN.EXAMPLE.COM:443\r\nOrigin: https://app.test\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: X-Test\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        head.contains("Access-Control-Allow-Origin: https://app.test\r\n"),
        "{head}"
    );
    assert!(
        head.contains("Access-Control-Allow-Credentials: true\r\n"),
        "{head}"
    );
    assert!(
        head.contains("Access-Control-Allow-Methods: POST\r\n"),
        "{head}"
    );
    assert!(
        head.contains("Access-Control-Allow-Headers: X-Test\r\n"),
        "{head}"
    );
    assert!(head.contains("Set-Cookie: pad="), "{head}");
    assert!(head.contains("Date: "), "{head}");

    // Bad padding on keep-alive empty-body request -> 400 and connection stays alive (Go http.Error)
    let (mut client, srv) = duplex(1 << 16);
    let c = tokio::spawn(async move {
        client
            .write_all(b"GET /xh/s1 HTTP/1.1\r\nHost: cdn.example.com\r\nCookie: pad=x\r\n\r\n")
            .await
            .unwrap();
        let (s1, h1, _) = read_h1_response(&mut client).await;
        assert!(!h1.contains("Set-Cookie: pad="), "{h1}");
        client
            .write_all(
                b"OPTIONS /xh/ HTTP/1.1\r\nHost: cdn.example.com\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let (s2, _, _) = read_h1_response(&mut client).await;
        (s1, h1, s2)
    });
    accept(Box::new(srv), &carriers(server), &tasks, on_stream)
        .await
        .unwrap();
    let (s1, h1, s2) = c.await.unwrap();
    assert_eq!(s1, 400);
    assert!(!h1.contains("Connection: close"), "{h1}");
    assert_eq!(s2, 200);
}

#[tokio::test]
async fn client_and_server_round_trip_all_modes_over_h2_and_h1() {
    for (http1, mode, data_place, obfs) in [
        (false, "stream-one", "body", false),
        (false, "stream-up", "body", false),
        (false, "packet-up", "body", false),
        (false, "packet-up", "header", true),
        (false, "packet-up", "cookie", true),
        (true, "stream-one", "body", false),
        (true, "stream-up", "body", false),
        (true, "packet-up", "body", false),
    ] {
        let mut s_opts = XhttpServerOptions {
            path: "/a b".into(),
            host: "x.example".into(),
            mode: XhttpMode::parse(mode).unwrap(),
            x_padding_bytes: Range::new(20, 40),
            uplink_data_placement: data_place.into(),
            uplink_data_key: "X-D".into(),
            sc_stream_up_server_secs: Range::fixed(1),
            ..XhttpServerOptions::default()
        };
        let mut c_opts = XhttpOptions {
            path: "/a b".into(),
            host: "x.example".into(),
            mode: mode.into(),
            x_padding_bytes: "20-40".into(),
            uplink_data_placement: data_place.into(),
            uplink_data_key: "X-D".into(),
            http1,
            ..XhttpOptions::default()
        };
        if obfs {
            s_opts.x_padding_obfs_mode = true;
            s_opts.x_padding_placement = "header".into();
            s_opts.x_padding_header = "X-Pad".into();
            s_opts.x_padding_method = "tokenish".into();
            s_opts.session_placement = "header".into();
            s_opts.seq_placement = "query".into();
            c_opts.x_padding_obfs_mode = true;
            c_opts.x_padding_placement = "header".into();
            c_opts.x_padding_header = "X-Pad".into();
            c_opts.x_padding_method = "tokenish".into();
            c_opts.session_placement = "header".into();
            c_opts.seq_placement = "query".into();
        }
        let server = XhttpServer::new(s_opts);
        let c = carriers(server);
        let tasks = Tasks::current(Default::default(), Default::default());
        let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
        let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

        let dial: DialFn = {
            let c = c.clone();
            let tasks = tasks.clone();
            let on_stream = on_stream.clone();
            Arc::new(move || {
                let c = c.clone();
                let tasks = tasks.clone();
                let on_stream = on_stream.clone();
                Box::pin(async move {
                    let (client_end, server_end) = duplex(1 << 18);
                    let srv_tasks = tasks.clone();
                    tasks.spawn(async move {
                        let _ = accept(Box::new(server_end), &c, &srv_tasks, on_stream).await;
                    });
                    Ok(Box::new(client_end) as BoxStream)
                })
            })
        };

        let client = XhttpClient::with_windows(c_opts, dial, None, tasks.clone(), None).unwrap();
        let mut client_stream = client.dial(&Default::default()).await.unwrap();
        let payload = vec![0x5a; 32 * 1024];
        let payload_copy = payload.clone();
        let echo = tokio::spawn(async move {
            let (mut srv_stream, auth) = rx.recv().await.unwrap();
            auth.mark_authenticated();
            let mut got = vec![0u8; payload_copy.len()];
            srv_stream.read_exact(&mut got).await.unwrap();
            assert_eq!(got, payload_copy);
            srv_stream.write_all(b"pong-reply").await.unwrap();
            srv_stream.flush().await.unwrap();
            srv_stream.shutdown().await.unwrap();
        });

        client_stream.write_all(&payload).await.unwrap();
        client_stream.flush().await.unwrap();
        let mut reply = [0u8; 10];
        client_stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"pong-reply");
        drop(client_stream);
        echo.await.unwrap();
    }
}

#[tokio::test]
async fn xhttp_coexists_with_ws_on_h1_and_grpc_on_h2() {
    let server = XhttpServer::new(opts("auto"));
    let both = HttpCarriers {
        ws_path: Some("/ws".into()),
        grpc_service_name: Some("svc".to_owned()),
        xhttp: Some(server),
    };
    assert_eq!(both.alpn(), vec![b"h2".to_vec(), b"http/1.1".to_vec()]);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<BoxStream>();
    let on_stream: OnStream = Arc::new(move |s, _| drop(tx.send(s)));

    // WS path on H1 falls through to websocket upgrade
    let (mut ws_client, ws_srv) = duplex(1 << 16);
    let c = tokio::spawn(async move {
        ws_client
            .write_all(b"GET /ws HTTP/1.1\r\nHost: x\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
            .await
            .unwrap();
        read_h1_response(&mut ws_client).await.0
    });
    accept(Box::new(ws_srv), &both, &tasks, on_stream.clone())
        .await
        .unwrap();
    assert_eq!(c.await.unwrap(), 101);
    let _ws_stream = rx.recv().await.unwrap();

    // gRPC path on H2 falls through to gun
    let (h2_client, h2_srv) = duplex(1 << 16);
    let (mut send_req, conn) = h2::client::handshake(h2_client).await.unwrap();
    let driver = tokio::spawn(conn);
    accept(Box::new(h2_srv), &both, &tasks, on_stream)
        .await
        .unwrap();
    let req = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/svc/Tun")
        .header(http::header::CONTENT_TYPE, "application/grpc")
        .body(())
        .unwrap();
    let (resp, up) = send_req.send_request(req, false).unwrap();
    assert_eq!(resp.await.unwrap().status(), 200);
    let gun_stream = rx.recv().await.unwrap();

    let req = http::Request::post("http://x/x%68/")
        .header("referer", "http://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (resp, xhttp_upload) = send_req.send_request(req, false).unwrap();
    assert_eq!(resp.await.unwrap().status(), 200);
    let xhttp_stream = rx.recv().await.unwrap();

    drop((up, gun_stream, xhttp_upload, xhttp_stream, send_req));
    let _ = driver.await;
}

#[tokio::test(start_paused = true)]
async fn orphan_sessions_reap_after_thirty_seconds() {
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    let req = b"POST /xh/orphan1/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd";
    assert_eq!(send_h1(&server, &tasks, &on_stream, req).await.0, 200);
    assert_eq!(server.session_count(), 1);
    assert_eq!(
        server.pre_auth_snapshot(),
        (1, PRE_AUTH_SESSION_OVERHEAD + "orphan1".len() + 4, 1)
    );

    tokio::time::advance(Duration::from_millis(29_999)).await;
    tokio::task::yield_now().await;
    assert_eq!(server.session_count(), 1);
    tokio::time::advance(Duration::from_millis(2)).await;
    tokio::task::yield_now().await;
    assert_eq!(server.session_count(), 0);
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
}

#[tokio::test(start_paused = true)]
async fn a_connected_and_authenticated_orphan_outlives_its_deadline() {
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let upload = |seq| {
        server
            .store
            .begin_packet_up(
                b"kept"[..].into(),
                PRE_AUTH_SESSION_OVERHEAD,
                [b"data".to_vec(), Vec::new()],
                0,
                &tasks,
            )
            .unwrap()
            .push(seq)
    };
    upload(0).await.unwrap();
    let session = server.store.connect(b"kept"[..].into()).unwrap();
    server.auth_handle(&session).mark_authenticated();
    tokio::time::advance(ORPHAN_TIMEOUT + Duration::from_millis(1)).await;
    tokio::task::yield_now().await;
    assert!(!session.queue.closed_token().is_cancelled());
    upload(1).await.unwrap();
    assert_eq!(server.session_count(), 1);
}

#[tokio::test(start_paused = true)]
async fn failed_h1_stream_up_head_releases_the_session_and_reader() {
    let server = XhttpServer::new(opts("stream-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let request = b"POST /xh/retry HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\n\r\n";
    let (mut client, srv) = duplex(1);
    let serving = tokio::spawn(super::h1::serve_h1(
        Box::new(srv),
        first_read(request),
        carriers(server.clone()),
        tasks.clone(),
        on_stream.clone(),
    ));
    assert_eq!(client.read_u8().await.unwrap(), b'H');
    assert_eq!(server.pre_auth_snapshot().0, 1);
    drop(client);
    let _ = serving.await.unwrap();
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
    assert_eq!(send_h1(&server, &tasks, &on_stream, request).await.0, 200);
}

#[tokio::test]
async fn failed_h2_stream_up_head_releases_the_session_and_reader() {
    use std::future::poll_fn;

    let server = XhttpServer::new(opts("stream-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let (client, srv) = duplex(4096);
    let (client, incoming) =
        tokio::join!(h2::client::handshake(client), h2::server::handshake(srv));
    let (mut requests, client) = client.unwrap();
    let mut incoming = incoming.unwrap();
    let driver = tokio::spawn(client);

    let request = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/retry")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (_response, mut upload) = requests.send_request(request, false).unwrap();
    let (request, mut respond) = incoming.accept().await.unwrap().unwrap();
    upload.send_reset(h2::Reason::CANCEL);
    let reset = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::select! {
            reset = poll_fn(|cx| respond.poll_reset(cx)) => reset.unwrap(),
            _ = incoming.accept() => panic!("connection ended before observing the reset"),
        }
    })
    .await
    .unwrap();
    assert_eq!(reset, h2::Reason::CANCEL);

    super::h2::handle_h2_request(
        super::h2::H2Request::new(request).ok().unwrap(),
        respond,
        (server.clone(), b"retry".to_vec()),
        tasks,
        Arc::new(|_, _| {}),
        Default::default(),
        crate::server::count_stream(&Arc::new(tokio::sync::watch::channel(0).0)),
    )
    .await;
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
    drop((requests, incoming));
    let _ = driver.await;
}

#[tokio::test]
async fn known_length_rejection_keeps_the_older_session() {
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), 12_000);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let older = server.store.connect(vec![b'o'; 6_000].into()).unwrap();
    let before = server.pre_auth_snapshot();
    let mut oversized = b"POST /xh/new/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 12000\r\nConnection: close\r\n\r\n".to_vec();
    oversized.extend(std::iter::repeat_n(b'x', 12_000));
    assert_h1_budget_rejection_closes(&server, &tasks, &on_stream, &oversized).await;
    assert_eq!(server.pre_auth_snapshot(), before);
    assert!(!older.queue.closed_token().is_cancelled());
}

#[tokio::test]
async fn pre_auth_fifo_eviction_never_returns_503_and_auth_releases_budget() {
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), 16_000);
    // Ids long enough that the budget holds two sessions and not a third.
    let long = "-".repeat(4_000);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

    // 1. Attacker floods 2 orphan sessions (s1, s2), filling the pre-auth budget.
    for sid in ["s1", "s2"] {
        let req = format!(
            "POST /xh/{sid}{long}/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd"
        );
        assert_eq!(
            send_h1(&server, &tasks, &on_stream, req.as_bytes()).await.0,
            200
        );
    }
    assert_eq!(server.pre_auth_snapshot().0, 2);
    assert_eq!(server.pre_auth_snapshot().2, 2);

    // 2. Legitimate client opens GET on a new session `legit`: must NOT get 503; evicts oldest (s1)!
    let (mut cg, sg) = duplex(1 << 16);
    let get_legit = format!(
        "GET /xh/legit{long} HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n"
    );
    let hg = tokio::spawn(async move {
        cg.write_all(get_legit.as_bytes()).await.unwrap();
        let (st, _, _) = read_h1_response(&mut cg).await;
        (st, cg)
    });
    accept(
        Box::new(sg),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st, _cg_legit) = hg.await.unwrap();
    assert_eq!(st, 200);
    let (mut legit_stream, legit_auth) = rx.recv().await.unwrap();
    // GET alone does NOT release pre-auth budget; s1 was evicted and its expiry removed synchronously.
    assert_eq!(server.pre_auth_snapshot().0, 2);
    assert_eq!(server.pre_auth_snapshot().2, 1);

    // 3. Before VLESS auth, an attacker's GET + skip-seq-0 POST is still charged to pre-auth budget!
    let (mut ca, sa) = duplex(1 << 16);
    let get_atk = format!(
        "GET /xh/atk{long} HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n"
    );
    let ha = tokio::spawn(async move {
        ca.write_all(get_atk.as_bytes()).await.unwrap();
        let (st, _, _) = read_h1_response(&mut ca).await;
        (st, ca)
    });
    accept(
        Box::new(sa),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (sta, _ca) = ha.await.unwrap();
    assert_eq!(sta, 200);
    let (mut atk_stream, _atk_auth) = rx.recv().await.unwrap();
    // s2 was evicted; legit & atk remain in pre-auth; no download is still awaited.
    assert_eq!(server.pre_auth_snapshot().0, 2);
    assert_eq!(server.pre_auth_snapshot().2, 0);

    // 4. VLESS header validation succeeds on `legit` -> releases its pre-auth budget immediately!
    legit_auth.mark_authenticated();
    assert_eq!(server.pre_auth_snapshot().0, 1);

    // 5. Attacker pushes a 60-byte packet to `atk` (skip seq 0) -> charged to pre-auth budget.
    let big_atk = format!(
        "POST /xh/atk{long}/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 60\r\nConnection: close\r\n\r\n{}",
        "z".repeat(60)
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, big_atk.as_bytes())
            .await
            .0,
        200
    );
    assert!(server.pre_auth_snapshot().1 >= PRE_AUTH_SESSION_OVERHEAD + 60);

    // 6. Flooding more pre-auth sessions evicts `atk` (its reader hits EOF) while NEVER evicting `legit`!
    for sid in ["f1", "f2"] {
        let req = format!(
            "POST /xh/{sid}{long}/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi"
        );
        assert_eq!(
            send_h1(&server, &tasks, &on_stream, req.as_bytes()).await.0,
            200
        );
    }
    let mut eof = [0u8; 8];
    assert_eq!(atk_stream.read(&mut eof).await.unwrap(), 0);
    // `legit` is still alive and receives packets!
    let legit_post = format!(
        "POST /xh/legit{long}/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 4\r\nConnection: close\r\n\r\nping"
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, legit_post.as_bytes())
            .await
            .0,
        200
    );
    let mut got = [0u8; 4];
    legit_stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"ping");

    // 7. Duplicate GET on `legit` -> 409 Conflict
    let dup_get = format!(
        "GET /xh/legit{long} HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, dup_get.as_bytes())
            .await
            .0,
        409
    );
}

#[tokio::test]
async fn removed_packet_upload_uses_the_original_sessions_authentication() {
    use super::dispatch::finish_packet_up;

    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    for authenticated in [false, true] {
        let session = server.store.connect(b"old"[..].into()).unwrap();
        if authenticated {
            server.auth_handle(&session).mark_authenticated();
        }
        let before = server.pre_auth_snapshot().1;
        let mut upload = server
            .store
            .begin_packet_up(
                b"old"[..].into(),
                PRE_AUTH_SESSION_OVERHEAD,
                Default::default(),
                4,
                &tasks,
            )
            .unwrap();
        upload.append(b"data");
        assert_eq!(
            server.pre_auth_snapshot().1,
            before
                + if authenticated {
                    0
                } else {
                    PRE_AUTH_SESSION_OVERHEAD + 4
                }
        );
        server.store.delete_if_same(&session);
        let response = finish_packet_up(upload, 0, Vec::new()).await;
        if authenticated {
            let response = response.expect("an authenticated upload gets a queue error response");
            assert_eq!(response.status, 500);
            assert_eq!(response.body, b"io: read/write on closed pipe\n");
        } else {
            assert!(response.is_none());
        }
    }
}

#[tokio::test]
async fn an_evicted_upload_and_auth_handle_cannot_touch_a_recreated_session() {
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), 5_000);
    let tasks = Tasks::current(Default::default(), Default::default());
    let sid = Arc::<[u8]>::from(&b"same"[..]);
    let old = server.store.connect(sid.clone()).unwrap();
    let auth = server.auth_handle(&old);
    let stale = server
        .store
        .begin_packet_up(
            sid.clone(),
            PRE_AUTH_SESSION_OVERHEAD,
            Default::default(),
            0,
            &tasks,
        )
        .unwrap();

    server.store.connect(b"other"[..].into()).unwrap();
    let replacement = server.store.connect(sid).unwrap();
    let before = server.pre_auth_snapshot();
    auth.mark_authenticated();
    assert_eq!(stale.push(0).await, Err(super::PacketPushError::Evicted));
    server.store.delete_if_same(&old);

    assert_eq!(server.pre_auth_snapshot(), before);
    assert!(!replacement.is_authenticated());
    assert!(!replacement.queue.closed_token().is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn failed_uploads_refund_their_bytes_and_leave_the_orphan_to_expire() {
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let sid = Arc::<[u8]>::from(&b"pending"[..]);
    let upload = server
        .store
        .begin_packet_up(
            sid.clone(),
            PRE_AUTH_SESSION_OVERHEAD,
            Default::default(),
            0,
            &tasks,
        )
        .unwrap();
    let second = server
        .store
        .begin_packet_up(
            sid.clone(),
            PRE_AUTH_SESSION_OVERHEAD,
            Default::default(),
            0,
            &tasks,
        )
        .unwrap();
    let shared = server.pre_auth_snapshot();
    assert_eq!(shared.0, 1);
    assert!(shared.1 >= 2 * PRE_AUTH_SESSION_OVERHEAD);
    drop(upload);
    assert_eq!(
        server.pre_auth_snapshot(),
        (1, shared.1 - PRE_AUTH_SESSION_OVERHEAD, 1)
    );
    drop(second);
    assert_eq!(
        server.pre_auth_snapshot(),
        (1, PRE_AUTH_SESSION_OVERHEAD + sid.len(), 1)
    );
    tokio::time::sleep(Duration::from_secs(31)).await;
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));

    let upload = server
        .store
        .begin_packet_up(
            sid.clone(),
            PRE_AUTH_SESSION_OVERHEAD,
            Default::default(),
            0,
            &tasks,
        )
        .unwrap();
    let connected = server.store.connect(sid.clone()).unwrap();
    drop(upload);
    assert_eq!(server.pre_auth_snapshot().0, 1);
    assert_eq!(server.pre_auth_snapshot().2, 0);
    assert_eq!(
        server.store.connect(sid).err(),
        Some(super::ConnectError::AlreadyConnected)
    );
    assert!(!connected.queue.closed_token().is_cancelled());
}

#[tokio::test]
async fn a_header_payload_past_the_post_limit_returns_413_without_a_session() {
    let mut o = opts("packet-up");
    o.uplink_data_placement = "header".into();
    o.uplink_data_key = "X-Data".into();
    o.sc_max_each_post_bytes = post_limit(8);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    // Nine bytes, in an encoding short enough to be decoded.
    let req = b"POST /xh/shdr/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nX-Data-0: MDEyMzQ1Njc4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    assert_eq!(send_h1(&server, &tasks, &on_stream, req).await.0, 413);
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
}

#[tokio::test]
async fn oversized_post_returns_413_and_duplicate_stream_up_returns_409() {
    let mut o = opts("auto");
    o.sc_max_each_post_bytes = post_limit(8);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let on_stream: OnStream = Arc::new(move |stream, auth| drop(tx.send((stream, auth))));

    // Oversized Content-Length -> 413
    let req1 = b"POST /xh/sbig/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 16\r\nConnection: close\r\n\r\n0123456789abcdef";
    let (status, head, _) = send_h1(&server, &tasks, &on_stream, req1).await;
    assert_eq!(status, 413);
    assert!(!head.contains("X-Padding:"), "{head}");

    // Oversized chunked body -> 413
    let req2 = b"POST /xh/schk/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n9\r\n012345678\r\n0\r\n\r\n";
    assert_eq!(send_h1(&server, &tasks, &on_stream, req2).await.0, 413);

    let invalid_seq = b"POST /xh/invalid/nan HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let (status, head, _) = send_h1(&server, &tasks, &on_stream, invalid_seq).await;
    assert_eq!(status, 400);
    assert!(!head.contains("X-Padding:"), "{head}");
    let oversized_invalid_seq = b"POST /xh/invalid/nan HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 16\r\nConnection: close\r\n\r\n";
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, oversized_invalid_seq)
            .await
            .0,
        413
    );
    // Only the chunked overflow got as far as a session, which waits out its deadline.
    let overflowed = PRE_AUTH_SESSION_OVERHEAD + "schk".len();
    assert_eq!(server.pre_auth_snapshot(), (1, overflowed, 1));

    // Duplicate stream-up upload -> 409
    let (mut cu1, su1) = duplex(1 << 16);
    let hu1 = tokio::spawn(async move {
        cu1.write_all(b"POST /xh/dupup HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n").await.unwrap();
        let (st, head, _) = read_h1_response(&mut cu1).await;
        (st, head, cu1)
    });
    accept(
        Box::new(su1),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st1, _, _cu1) = hu1.await.unwrap();
    assert_eq!(st1, 200);
    let base = overflowed + PRE_AUTH_SESSION_OVERHEAD + "dupup".len();
    assert_eq!(server.pre_auth_snapshot(), (2, base, 2));

    let (mut getter, get_stream) = duplex(4096);
    getter.write_all(b"GET /xh/dupup HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n").await.unwrap();
    accept(
        Box::new(get_stream),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (status, _, _) = read_h1_response(&mut getter).await;
    assert_eq!(status, 200);
    let (mut download, _) = rx.recv().await.unwrap();
    assert_eq!(download.read_u8().await.unwrap(), b'x');
    let expected = (2, base, 1);
    assert_eq!(server.pre_auth_snapshot(), expected);

    let req3 = b"POST /xh/dupup HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    let (status, head, _) = send_h1(&server, &tasks, &on_stream, req3).await;
    assert_eq!(status, 409);
    assert!(!head.to_ascii_lowercase().contains("x-padding:"));
    assert_eq!(server.pre_auth_snapshot(), expected);
}

#[tokio::test]
async fn h2_limits_413_409_max_header_list_and_rst_stream_cleanup() {
    let mut o = opts("auto");
    o.sc_max_each_post_bytes = post_limit(8);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

    let (client, srv) = duplex(1 << 18);
    let (mut send_req, conn) = h2::client::handshake(client).await.unwrap();
    let driver = tokio::spawn(conn);
    accept(Box::new(srv), &carriers(server.clone()), &tasks, on_stream)
        .await
        .unwrap();
    let referer = "https://x/xh/?x_padding=XXXXXXXXXXXX";

    // 1. H2 Content-Length pre-check > max -> 413
    let req = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/xh/h2cl/0")
        .header("referer", referer)
        .header("content-length", "16")
        .body(())
        .unwrap();
    let (resp, _up) = send_req.send_request(req, false).unwrap();
    let resp = resp.await.unwrap();
    assert_eq!(resp.status(), 413);
    assert!(!resp.headers().contains_key("x-padding"));

    // 2. H2 streaming body overflow (no Content-Length) -> 413
    let req = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/xh/h2body/0")
        .header("referer", referer)
        .body(())
        .unwrap();
    let (resp, mut up) = send_req.send_request(req, false).unwrap();
    up.send_data(Bytes::from_static(b"0123456789"), true)
        .unwrap();
    assert_eq!(resp.await.unwrap().status(), 413);

    // 3. H2 duplicate GET -> 409, and client RST_STREAM cleans up session promptly!
    let req = http::Request::builder()
        .method(http::Method::GET)
        .uri("http://x/xh/h2dl")
        .header("referer", referer)
        .body(())
        .unwrap();
    let (resp_dl, mut dl_up) = send_req.send_request(req, true).unwrap();
    let dl_resp = resp_dl.await.unwrap();
    assert_eq!(dl_resp.status(), 200);
    let (mut dl_stream, _auth) = rx.recv().await.unwrap();

    let req_dup = http::Request::builder()
        .method(http::Method::GET)
        .uri("http://x/xh/h2dl")
        .header("referer", referer)
        .body(())
        .unwrap();
    let (resp_dup, _) = send_req.send_request(req_dup, true).unwrap();
    assert_eq!(resp_dup.await.unwrap().status(), 409);

    // Client resets the H2 download stream -> server cleans up session & closes queue!
    dl_up.send_reset(h2::Reason::CANCEL);
    drop(dl_resp);
    let mut eof = [0u8; 8];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), dl_stream.read(&mut eof))
            .await
            .expect("H2 RST_STREAM did not close download reader")
            .unwrap(),
        0
    );
    // The overflowed upload's session waits out its deadline.
    assert_eq!(server.session_count(), 1);
    let overflowed = (1, PRE_AUTH_SESSION_OVERHEAD + "h2body".len(), 1);
    assert_eq!(server.pre_auth_snapshot(), overflowed);
    drop(dl_stream);

    // 4. H2 duplicate stream-up -> 409
    let req_su1 = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/xh/h2su")
        .header("referer", referer)
        .body(())
        .unwrap();
    let (resp_su1, _su1_up) = send_req.send_request(req_su1, false).unwrap();
    assert_eq!(resp_su1.await.unwrap().status(), 200);

    let req_su2 = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/xh/h2su")
        .header("referer", referer)
        .body(())
        .unwrap();
    let (resp_su2, _su2_up) = send_req.send_request(req_su2, false).unwrap();
    assert_eq!(resp_su2.await.unwrap().status(), 409);

    // 5. H2 max_header_list_size enforced by server_builder (MAX_REQUEST_HEAD):
    //    >16 KiB (h2 default) succeeds, while >MAX_REQUEST_HEAD gets HTTP 431.
    let mut medium_req = http::Request::builder()
        .method(http::Method::OPTIONS)
        .uri("http://x/xh/");
    let big_val = "a".repeat(8000);
    for idx in 0..8 {
        medium_req = medium_req.header(format!("x-m-{idx}"), big_val.as_str());
    }
    let (resp_med, _) = send_req
        .send_request(medium_req.body(()).unwrap(), true)
        .unwrap();
    assert_eq!(resp_med.await.unwrap().status(), 200);

    let mut big_req = http::Request::builder()
        .method(http::Method::GET)
        .uri("http://x/xh/h2big")
        .header("referer", referer);
    for idx in 0..(MAX_REQUEST_HEAD / 8000 + 8) {
        big_req = big_req.header(format!("x-h-{idx}"), big_val.as_str());
    }
    let big_req = big_req.body(()).unwrap();
    let (resp_big, _) = send_req.send_request(big_req, true).unwrap();
    assert_eq!(resp_big.await.unwrap().status(), 431);

    drop((_su1_up, _su2_up, send_req, tasks));
    let _ = driver.await;
}

#[tokio::test(start_paused = true)]
async fn h2_slowloris_packet_up_body_times_out_after_handshake_timeout() {
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let (client, srv) = duplex(1 << 16);
    let (mut send_req, conn) = h2::client::handshake(client).await.unwrap();
    let _driver = tokio::spawn(conn);
    accept(Box::new(srv), &carriers(server), &tasks, on_stream)
        .await
        .unwrap();
    let req = http::Request::builder()
        .method(http::Method::POST)
        .uri("http://x/xh/h2slow/0")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (resp, _up) = send_req.send_request(req, false).unwrap();
    let t0 = tokio::time::Instant::now();
    let response = resp.await.unwrap();
    assert_eq!(response.status(), 400);
    assert!(t0.elapsed() >= HANDSHAKE_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn pre_auth_timeouts_and_oversized_head_close_connection() {
    let server = XhttpServer::new(opts("auto"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    // 1. Silent client closes after HANDSHAKE_TIMEOUT (15s)
    let (_c1, s1) = duplex(1 << 16);
    let err = accept(
        Box::new(s1),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);

    // 2. Partial H1 head closes after HANDSHAKE_TIMEOUT (15s)
    let (mut c2, s2) = duplex(1 << 16);
    c2.write_all(b"GET /xh/abc HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    let err = accept(
        Box::new(s2),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);

    // 3. Keep-alive idle closes after IDLE (30s)
    let (mut c3, s3) = duplex(1 << 16);
    c3.write_all(b"OPTIONS /xh/ HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    accept(
        Box::new(s3),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    assert_eq!(read_h1_response(&mut c3).await.0, 200);
    let mut eof = [0u8; 8];
    let t0 = tokio::time::Instant::now();
    assert_eq!(c3.read(&mut eof).await.unwrap(), 0);
    assert!(t0.elapsed() >= IDLE);

    // 4. Slowloris POST body times out after HANDSHAKE_TIMEOUT (15s) -> 400 + close
    let (mut c4, s4) = duplex(1 << 16);
    c4.write_all(b"POST /xh/slow/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 100\r\n\r\npart").await.unwrap();
    accept(
        Box::new(s4),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let t1 = tokio::time::Instant::now();
    assert_eq!(read_h1_response(&mut c4).await.0, 400);
    assert!(t1.elapsed() >= HANDSHAKE_TIMEOUT);

    // 5. Oversized request head (> MAX_REQUEST_HEAD) refused
    let (mut c5, s5) = duplex(1 << 16);
    let filler = format!("X-Pad: {}\r\n", "a".repeat(1000));
    let writer = tokio::spawn(async move {
        let _ = c5.write_all(b"GET /xh/ HTTP/1.1\r\nHost: x\r\n").await;
        for _ in 0..MAX_REQUEST_HEAD / filler.len() + 2 {
            if c5.write_all(filler.as_bytes()).await.is_err() {
                break;
            }
        }
        c5
    });
    let err = accept(Box::new(s5), &carriers(server), &tasks, on_stream)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    drop(writer.await.unwrap());
}

#[tokio::test]
async fn h1_parser_rejects_smuggling_missing_host_bad_te_and_supports_absolute_form() {
    // Smuggling / malformed Content-Length / missing Host / non-chunked TE
    assert_eq!(
        parse_h1_head(
            b"POST /xh/ HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\nContent-Length: 5\r\n\r\n"
        )
        .unwrap_err(),
        HeadError::BadRequest
    );
    assert_eq!(
        parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: x\r\nContent-Length: 5, 5\r\n\r\n")
            .unwrap_err(),
        HeadError::BadRequest
    );
    assert_eq!(
        parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: x\r\nContent-Length: +5\r\n\r\n").unwrap_err(),
        HeadError::BadRequest
    );
    assert_eq!(
        parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n").unwrap_err(),
        HeadError::BadRequest
    );
    assert_eq!(
        parse_h1_head(b"GET /xh/ HTTP/1.1\r\n\r\n").unwrap_err(),
        HeadError::MissingHost
    );
    assert_eq!(
        parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip\r\n\r\n")
            .unwrap_err(),
        HeadError::UnsupportedTransferEncoding
    );
    assert_eq!(
        parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip, chunked\r\n\r\n")
            .unwrap_err(),
        HeadError::UnsupportedTransferEncoding
    );

    // HTTP/1.1 always requires Host header (Go net/http server.go:1071), while absolute-form
    // uses URL host when Host header is present (even if Host header differs).
    assert_eq!(
        parse_h1_head(b"GET http://url.example:443/xh/s1 HTTP/1.1\r\n\r\n").unwrap_err(),
        HeadError::MissingHost
    );
    let abs1 = parse_h1_head(b"GET http://url.example:443/xh/s1 HTTP/1.0\r\n\r\n").unwrap();
    assert_eq!(abs1.host, b"url.example:443");
    assert_eq!(abs1.path.decoded(), b"/xh/s1");
    let abs2 =
        parse_h1_head(b"GET https://url.example/xh/s1 HTTP/1.1\r\nHost: other.example\r\n\r\n")
            .unwrap();
    assert_eq!(abs2.host, b"url.example");

    // Wire-level verification: missing Host -> 400, TE: gzip -> 501, Expect: 100-continue skipped on 404
    let mut o = opts("auto");
    o.host = "url.example".into();
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, b"GET /xh/ HTTP/1.1\r\n\r\n")
            .await
            .0,
        400
    );
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            b"POST /xh/ HTTP/1.1\r\nHost: url.example\r\nTransfer-Encoding: gzip\r\n\r\n"
        )
        .await
        .0,
        501
    );
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            b"OPTIONS http://url.example/xh/ HTTP/1.1\r\nHost: other.example\r\nConnection: close\r\n\r\n"
        )
        .await
        .0,
        200
    );
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            b"POST /other HTTP/1.1\r\nHost: url.example\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n"
        )
        .await
        .0,
        404
    );

    // Leading '+' in xhttp seq is rejected (matches Go strconv.ParseUint) and error ends with '\n'
    let (st_plus, _, body_plus) = send_h1(
        &server,
        &tasks,
        &on_stream,
        b"POST /xh/s1/+0 HTTP/1.1\r\nHost: url.example\r\nReferer: https://url.example/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi",
    )
    .await;
    assert_eq!(st_plus, 400);
    assert!(body_plus.ends_with(b"\n"));

    // Chunk-size with leading '+' is rejected by H1Body
    let (_w, r) = duplex(1024);
    let mut body = H1Body::for_request(
        r,
        b"+4\r\nabcd\r\n0\r\n\r\n".to_vec(),
        RequestFraming::Chunked,
    );
    let mut sink = [0u8; 8];
    assert_eq!(
        body.read(&mut sink).await.unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );

    let ok = parse_h1_head(b"POST /xh/ HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\n").unwrap();
    assert_eq!(ok.framing, RequestFraming::Length(4));
    assert!(equal_host(b"Example.COM:443", "example.com"));
    assert!(equal_host(b"[::1]:8443", "::1"));
    assert!(!equal_host(b"a.example", "b.example"));
    assert!(!padding::is_valid(b"", 0, 10, "repeat-x"));
    assert!(padding::is_valid(b"XXXXX", 5, 10, "repeat-x"));
    let tok = padding::generate("tokenish", 50);
    assert!(padding::is_valid(tok.as_bytes(), 50, 50, "tokenish"));
}

#[test]
fn one_mib_header_and_cookie_chunk_extraction_is_linear_time() {
    let mut o = opts("packet-up");
    o.uplink_data_placement = "auto".into();
    o.uplink_data_key = "X-Data".into();
    o.sc_max_each_post_bytes = post_limit(1000000);
    let server = XhttpServer::new(o);

    // ~50k X-Data-{i}: AAAA headers (~1 MiB head) must parse and extract in O(n).
    let count = 50_000usize;
    let mut raw = String::with_capacity(1 << 20);
    raw.push_str("POST /xh/s1/0 HTTP/1.1\r\nHost: x\r\n");
    for idx in 0..count {
        use std::fmt::Write;
        let _ = write!(raw, "X-Data-{idx}: AAAA\r\n");
    }
    raw.push_str("\r\n");
    assert!(raw.len() > 900_000 && raw.len() <= MAX_REQUEST_HEAD);

    let start = StdInstant::now();
    let head = parse_h1_head(raw.as_bytes()).unwrap();
    let (hp, cp) = extract_header_cookie_payload(&head.view(b""), &server.config).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(hp.len(), count * 3);
    assert!(cp.is_empty());
    assert!(
        elapsed < Duration::from_secs(2),
        "1 MiB header chunk extraction took {elapsed:?} (expected O(n))"
    );

    // Same linear check for ~50k cookie chunks.
    let mut raw_cookie = String::with_capacity(1 << 20);
    raw_cookie.push_str("POST /xh/s1/0 HTTP/1.1\r\nHost: x\r\nCookie: ");
    for idx in 0..45_000usize {
        use std::fmt::Write;
        if idx > 0 {
            raw_cookie.push_str("; ");
        }
        let _ = write!(raw_cookie, "X-Data_{idx}=AAAA");
    }
    raw_cookie.push_str("\r\n\r\n");
    let start_c = StdInstant::now();
    let head_c = parse_h1_head(raw_cookie.as_bytes()).unwrap();
    let (hp_c, cp_c) = extract_header_cookie_payload(&head_c.view(b""), &server.config).unwrap();
    let elapsed_c = start_c.elapsed();
    assert!(hp_c.is_empty());
    assert_eq!(cp_c.len(), 45_000 * 3);
    assert!(
        elapsed_c < Duration::from_secs(2),
        "cookie chunk extraction took {elapsed_c:?} (expected O(n))"
    );
}

#[tokio::test]
async fn h1_body_compacts_consumed_prefix_and_caps_chunked_trailers() {
    // 1. Land every 4096 B poll_fill boundary inside a chunk-size header line (without '\n'):
    //    7 B first chunk + 511 × 8 B chunks = 4095 B, so byte 4095 is '1' of "1;a\r\n" ->
    //    poll_fill is entered with 0 < self.pos (4095) < self.inbuf.len() (4096) on every boundary.
    let (mut w, r) = duplex(1 << 20);
    let writer = tokio::spawn(async move {
        w.write_all(b"2\r\nab\r\n").await.unwrap();
        let chunk = b"1;a\r\na\r\n";
        let batch: Vec<u8> = chunk
            .iter()
            .copied()
            .cycle()
            .take(chunk.len() * 4000)
            .collect();
        w.write_all(&batch).await.unwrap();
        w.write_all(b"0\r\n\r\n").await.unwrap();
        w.shutdown().await.unwrap();
    });
    let mut body = H1Body::for_request(r, Vec::new(), RequestFraming::Chunked);
    let mut got = Vec::new();
    body.read_to_end(&mut got).await.unwrap();
    writer.await.unwrap();
    assert_eq!(got.len(), 2 + 4000);
    assert!(
        body.inbuf_capacity() <= 16_384,
        "H1Body inbuf grew unboundedly without prefix compaction: {}",
        body.inbuf_capacity()
    );

    // 2. Small chunked trailer (<= 4096 B) succeeds; > MAX_TRAILER_BYTES (4096 B) fails InvalidData.
    let (_w_ok, r_ok) = duplex(1024);
    let mut body_ok = H1Body::for_request(
        r_ok,
        b"0\r\nX-T: a\r\n\r\n".to_vec(),
        RequestFraming::Chunked,
    );
    let mut sink = [0u8; 8];
    assert_eq!(body_ok.read(&mut sink).await.unwrap(), 0);

    let mut too_many_bytes = Vec::from(&b"0\r\n"[..]);
    let line = b"X-T: 1234567890\r\n"; // 17 B per line -> 250 lines = 4250 B > 4096 B
    for _ in 0..=(MAX_TRAILER_BYTES / line.len()) {
        too_many_bytes.extend_from_slice(line);
    }
    too_many_bytes.extend_from_slice(b"\r\n");
    let (_w2, r2) = duplex(1024);
    let mut body2 = H1Body::for_request(r2, too_many_bytes, RequestFraming::Chunked);
    assert_eq!(
        body2.read(&mut sink).await.unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );

    // 3. Over HTTP/1.1 packet-up route, chunked trailer > 4096 B returns 400 (with trailing '\n').
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let mut req = Vec::from(
        &b"POST /xh/s1/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n"[..],
    );
    for _ in 0..=(MAX_TRAILER_BYTES / line.len()) {
        req.extend_from_slice(line);
    }
    req.extend_from_slice(b"\r\n");
    let (status, _, err_body) = send_h1(&server, &tasks, &on_stream, &req).await;
    assert_eq!(status, 400);
    assert!(err_body.ends_with(b"\n"));
}

#[tokio::test]
async fn pure_byte_budget_fifo_eviction_on_new_and_existing_sessions() {
    let limit = 7_800;
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

    // Open pre-auth GET on s1 (so we can verify its eviction via EOF) + 500 B packet.
    let (mut cg1, sg1) = duplex(1 << 16);
    let hg1 = tokio::spawn(async move {
        cg1.write_all(b"GET /xh/s1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n").await.unwrap();
        let (st, _, _) = read_h1_response(&mut cg1).await;
        (st, cg1)
    });
    accept(
        Box::new(sg1),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st1, _cg1) = hg1.await.unwrap();
    assert_eq!(st1, 200);
    let (mut s1_stream, _s1_auth) = rx.recv().await.unwrap();

    let post_500 = |sid: &str, seq: u64, ch: char| {
        format!(
            "POST /xh/{sid}/{seq} HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{}",
            std::iter::repeat_n(ch, 500).collect::<String>()
        )
    };
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            post_500("s1", 1, 'a').as_bytes()
        )
        .await
        .0,
        200
    );
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            post_500("s2", 0, 'b').as_bytes()
        )
        .await
        .0,
        200
    );
    assert_eq!(server.pre_auth_snapshot().0, 2);
    assert!(server.pre_auth_snapshot().1 <= limit);

    // New session s3 triggers byte-budget FIFO eviction of s1.
    assert_eq!(
        send_h1(
            &server,
            &tasks,
            &on_stream,
            post_500("s3", 0, 'c').as_bytes()
        )
        .await
        .0,
        200
    );
    let mut eof = [0u8; 8];
    assert_eq!(s1_stream.read(&mut eof).await.unwrap(), 0);
    assert_eq!(server.pre_auth_snapshot().0, 2);
    assert!(server.pre_auth_snapshot().1 <= limit);

    // s3 still fits on its own; the new packet displaces s2.
    let post_s3_seq1 = format!(
        "POST /xh/s3/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{}",
        "d".repeat(1000)
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, post_s3_seq1.as_bytes())
            .await
            .0,
        200
    );
    assert_eq!(server.pre_auth_snapshot().0, 1);
    assert!(server.pre_auth_snapshot().1 <= limit);

    let (mut cg3, sg3) = duplex(1 << 16);
    let hg3 = tokio::spawn(async move {
        cg3.write_all(b"GET /xh/s3 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n").await.unwrap();
        let (st, _, _) = read_h1_response(&mut cg3).await;
        (st, cg3)
    });
    accept(
        Box::new(sg3),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st3, _cg3) = hg3.await.unwrap();
    assert_eq!(st3, 200);
    let (mut s3_stream, _s3_auth) = rx.recv().await.unwrap();
    let mut got = vec![0u8; 1500];
    s3_stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got[..500], vec![b'c'; 500].as_slice());
    assert_eq!(&got[500..], vec![b'd'; 1000].as_slice());
}

#[tokio::test]
async fn h2_in_flight_packet_up_streams_respect_pre_auth_byte_budget() {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let mut o = opts("auto");
    o.uplink_data_placement = "auto".into();
    o.uplink_data_key = "X-Data".into();
    o.sc_max_each_post_bytes = post_limit(100000);
    let limit = 22_000;
    let server = XhttpServer::with_pre_auth_limit(o, limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));
    let (c, s) = duplex(1 << 20);
    let server_c = server.clone();
    let tasks_c = tasks.clone();
    let on_stream_c = on_stream.clone();
    let srv = tokio::spawn(async move {
        let _ = accept(Box::new(s), &carriers(server_c), &tasks_c, on_stream_c).await;
    });
    let (mut send_req, conn) = h2::client::handshake(c).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    let over_budget = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/refused/0")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("content-length", limit)
        .body(())
        .unwrap();
    let (response, upload) = send_req.send_request(over_budget, false).unwrap();
    let response = response.await.expect("budget refusal is an HTTP response");
    assert_eq!(response.status(), 500);
    assert!(!response.headers().contains_key("x-padding"));
    let mut response_body = response.into_body();
    assert_eq!(
        response_body.data().await.unwrap().unwrap(),
        &b"xhttp pre-auth buffer exceeded\n"[..]
    );
    assert!(
        response_body.data().await.is_none(),
        "budget refusal ends the stream"
    );
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
    drop((upload, response_body));

    let known_length = 3000;
    let known = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/known/0")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("content-length", known_length)
        .body(())
        .unwrap();
    let (known_response, mut known_body) = send_req.send_request(known, false).unwrap();
    let min_known = PRE_AUTH_SESSION_OVERHEAD * 2 + known_length;
    assert!(wait_for_pre_auth_bytes(&server, |bytes| bytes >= min_known).await <= limit);
    let get = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/known")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (get_response, _) = send_req.send_request(get, true).unwrap();
    let get_response = get_response.await.unwrap();
    assert_eq!(get_response.status(), 200);
    let (mut known_stream, known_auth) = rx.recv().await.unwrap();
    known_auth.mark_authenticated();
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
    known_body
        .send_data(Bytes::from(vec![b'k'; known_length]), true)
        .unwrap();
    assert_eq!(known_response.await.unwrap().status(), 200);
    let mut known_payload = vec![0; known_length];
    known_stream.read_exact(&mut known_payload).await.unwrap();
    assert_eq!(known_payload, vec![b'k'; known_length]);
    assert_eq!(server.pre_auth_snapshot(), (0, 0, 0));
    drop((known_stream, get_response));

    // Both declared lengths stay charged while neither POST completes.
    let open_post = |send_req: &mut h2::client::SendRequest<Bytes>, uri: &str, length: usize| {
        let req = http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
            .header("content-length", length)
            .body(())
            .unwrap();
        send_req.send_request(req, false).unwrap()
    };
    let (resp1, mut send1) = open_post(&mut send_req, "https://x/xh/u1/0", 6000);
    let (resp2, mut send2) = open_post(&mut send_req, "https://x/xh/u2/0", 6000);
    send1
        .send_data(Bytes::from(vec![b'1'; 6000]), false)
        .unwrap();
    send2
        .send_data(Bytes::from(vec![b'2'; 6000]), false)
        .unwrap();
    let min_two = (PRE_AUTH_SESSION_OVERHEAD * 2 + 6000) * 2;
    assert!(wait_for_pre_auth_bytes(&server, |bytes| bytes >= min_two).await <= limit);
    assert_eq!(server.pre_auth_snapshot().0, 2);

    // While in-flight POSTs saturate the budget, a legitimate new GET MUST NOT get 500:
    // it evicts the oldest in-flight POST (u1) FIFO (cancelling u1 immediately) and returns 200!
    let get_auth = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/auth1")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (resp_auth, _) = send_req.send_request(get_auth, true).unwrap();
    let _resp_auth = resp_auth.await.unwrap();
    assert_eq!(_resp_auth.status(), 200);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), resp1)
            .await
            .unwrap()
            .is_err(),
        "evicted oldest in-flight POST must be cancelled without returning 500"
    );
    assert!(server.pre_auth_snapshot().1 <= limit);
    let (mut auth_stream, auth_handle) = rx.recv().await.unwrap();

    // A legitimate new POST with `auto` header payload also evicts oldest in-flight (u2) FIFO -> 200!
    let hdr_b64 = URL_SAFE_NO_PAD.encode(vec![b'h'; 6500]);
    let req4 = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/u4/0")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("x-data-0", hdr_b64)
        .body(())
        .unwrap();
    let (resp4, _) = send_req.send_request(req4, true).unwrap();
    assert_eq!(resp4.await.unwrap().status(), 200);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), resp2)
            .await
            .unwrap()
            .is_err(),
        "second evicted in-flight POST must be cancelled immediately"
    );
    assert!(server.pre_auth_snapshot().1 <= limit);

    // Already-authenticated session bypasses the in-flight pre-auth byte cap (> limit).
    auth_handle.mark_authenticated();
    let (resp_ap, mut send_ap) = open_post(&mut send_req, "https://x/xh/auth1/0", 20_000);
    send_ap
        .send_data(Bytes::from(vec![b'k'; 20_000]), true)
        .unwrap();
    assert_eq!(resp_ap.await.unwrap().status(), 200);
    let mut auth_got = vec![0u8; 20_000];
    auth_stream.read_exact(&mut auth_got).await.unwrap();
    assert!(auth_got.iter().all(|&b| b == b'k'));

    // Cleanup: connect and drop u4 so pre-auth bytes return to 0.
    let get_u4 = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/u4")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (resp_u4, _) = send_req.send_request(get_u4, true).unwrap();
    let _resp_u4 = resp_u4.await.unwrap();
    assert_eq!(_resp_u4.status(), 200);
    let (u4_stream, _) = rx.recv().await.unwrap();
    drop((u4_stream, _resp_u4, auth_stream, _resp_auth, send1, send2));
    wait_for_pre_auth_bytes(&server, |bytes| bytes == 0).await;
    drop(send_req);
    drop(tasks);
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;
}

#[tokio::test]
async fn h1_multi_conn_slow_packet_up_posts_respect_pre_auth_byte_budget() {
    let limit = 17_000;
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    let (mut c1, s1) = duplex(1 << 16);
    let srv1 = {
        let server = server.clone();
        let tasks = tasks.clone();
        let on_stream = on_stream.clone();
        tokio::spawn(async move {
            let _ = accept(Box::new(s1), &carriers(server), &tasks, on_stream).await;
        })
    };
    c1.write_all(
        b"POST /xh/h1a/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 7000\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    c1.write_all(&vec![b'a'; 6000]).await.unwrap();
    let min_first = PRE_AUTH_SESSION_OVERHEAD * 2 + 7000;
    assert!(wait_for_pre_auth_bytes(&server, |bytes| bytes >= min_first).await <= limit);

    // Second slow H1 POST pushes 8000 B -> evicts oldest (h1a) FIFO, closes h1a without 500,
    // and commits h1b with 200 OK while keeping pre_auth_bytes <= limit!
    let (mut c2, s2) = duplex(1 << 16);
    let srv2 = {
        let server = server.clone();
        let tasks = tasks.clone();
        let on_stream = on_stream.clone();
        tokio::spawn(async move {
            let _ = accept(Box::new(s2), &carriers(server), &tasks, on_stream).await;
        })
    };
    c2.write_all(
        b"POST /xh/h1b/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 8000\r\nConnection: close\r\n\r\n",
    )
    .await
    .unwrap();
    c2.write_all(&vec![b'b'; 8000]).await.unwrap();
    let (st2, _, _) = read_h1_response(&mut c2).await;
    assert_eq!(st2, 200);
    assert!(server.pre_auth_snapshot().1 <= limit);
    // Evicted h1a connection is closed immediately (EOF, no 500 response).
    let mut eof = [0u8; 64];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), c1.read(&mut eof))
            .await
            .unwrap()
            .unwrap(),
        0
    );

    drop((c1, c2));
    srv1.await.unwrap();
    srv2.await.unwrap();
}

#[tokio::test]
async fn large_origin_and_large_sid_zero_byte_streams_accounted_in_budget() {
    let limit = 14_000;
    let server = XhttpServer::with_pre_auth_limit(opts("auto"), limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));
    let (c, s) = duplex(1 << 20);
    let server_c = server.clone();
    let tasks_c = tasks.clone();
    let on_stream_c = on_stream.clone();
    let srv = tokio::spawn(async move {
        let _ = accept(Box::new(s), &carriers(server_c), &tasks_c, on_stream_c).await;
    });
    let (mut send_req, conn) = h2::client::handshake(c).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    // 1. 0-byte unfinished packet-up with 6000 B session_id + 500 B valid Origin charges both!
    let big_sid_1 = "a".repeat(6000);
    let valid_origin = format!("https://{}.example", "o".repeat(484));
    let req1 = http::Request::builder()
        .method("POST")
        .uri(format!("https://x/xh/{big_sid_1}/0"))
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("origin", &valid_origin)
        .header("content-length", 1)
        .body(())
        .unwrap();
    let (resp1, _send1) = send_req.send_request(req1, false).unwrap();
    let min_expected = PRE_AUTH_SESSION_OVERHEAD
        + big_sid_1.len()
        + PRE_AUTH_SESSION_OVERHEAD
        + valid_origin.len();
    assert!(wait_for_pre_auth_bytes(&server, |bytes| bytes >= min_expected).await <= limit);

    // 2. Second 0-byte unfinished packet-up with 6000 B sid evicts the first FIFO!
    let big_sid_2 = "b".repeat(6000);
    let req2 = http::Request::builder()
        .method("POST")
        .uri(format!("https://x/xh/{big_sid_2}/0"))
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("origin", &valid_origin)
        .header("content-length", 1)
        .body(())
        .unwrap();
    let (resp2, mut send2) = send_req.send_request(req2, false).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(1), resp1)
            .await
            .unwrap()
            .is_err(),
        "first 0-byte large-Origin/large-sid in-flight POST must be evicted FIFO"
    );
    assert!(server.pre_auth_snapshot().1 <= limit);

    // 3. 0-byte GET with 6000 B sid + 6000 B oversized Origin (> MAX_CORS_ECHO = 512):
    //    Origin falls back to '*', response headers are dropped, and sid is accounted in SessionStore.
    let big_sid_3 = "c".repeat(6000);
    let huge_origin = format!("https://{}.example", "x".repeat(6000));
    let req3 = http::Request::builder()
        .method("GET")
        .uri(format!("https://x/xh/{big_sid_3}"))
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .header("origin", &huge_origin)
        .body(())
        .unwrap();
    let (resp3, _) = send_req.send_request(req3, true).unwrap();
    let resp3 = resp3.await.unwrap();
    assert_eq!(resp3.status(), 200);
    assert_eq!(
        resp3
            .headers()
            .get("access-control-allow-origin")
            .unwrap()
            .to_str()
            .unwrap(),
        "*"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(1), resp2)
            .await
            .unwrap()
            .is_err()
    );
    let (s3_stream, _) = rx.recv().await.unwrap();
    assert_eq!(
        server.pre_auth_snapshot().1,
        PRE_AUTH_SESSION_OVERHEAD + big_sid_3.len()
    );

    send2.send_reset(h2::Reason::CANCEL);
    drop((s3_stream, resp3, _send1, send2, send_req, tasks));
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;
}

#[tokio::test]
async fn old_session_cannot_evict_newer_legitimate_get_on_same_sid_probe() {
    // Reproduces the FIFO inversion attack:
    // Old attacker session `old_s` (seq_id = 1) fills ~80% of the budget, then a newer
    // legitimate GET `legit` (seq_id = 2) arrives. Probing/pushing on `old_s` must NEVER
    // evict the newer `legit` session; instead `old_s` itself is evicted.
    let limit = 16_500;
    let server = XhttpServer::with_pre_auth_limit(opts("packet-up"), limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

    // 1. Old attacker session `old_s` buffers 11,000 B (2053 + 11,000 = 13,053 B <= 16,384 B).
    let fill_old = format!(
        "POST /xh/old_s/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 11000\r\nConnection: close\r\n\r\n{}",
        "a".repeat(11_000)
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, fill_old.as_bytes())
            .await
            .0,
        200
    );

    // A newer download gets the remaining quota.
    let (mut cg, sg) = duplex(1 << 16);
    let hg = tokio::spawn(async move {
        cg.write_all(b"GET /xh/legit HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n")
            .await
            .unwrap();
        let (st, _, _) = read_h1_response(&mut cg).await;
        (st, cg)
    });
    accept(
        Box::new(sg),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st, _cg) = hg.await.unwrap();
    assert_eq!(st, 200);
    let (mut legit_stream, _legit_auth) = rx.recv().await.unwrap();
    assert_eq!(server.pre_auth_snapshot().0, 2);

    // A further request on the old session cannot displace the newer download.
    let probe_old = b"POST /xh/old_s/99 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    assert_h1_budget_rejection_closes(&server, &tasks, &on_stream, probe_old).await;
    // `legit` MUST still be alive and receive its packet!
    assert_eq!(server.pre_auth_snapshot().0, 1);
    let legit_post = b"POST /xh/legit/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngood";
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, legit_post).await.0,
        200
    );
    let mut got = [0u8; 4];
    legit_stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"good");

    // 4. Self-exceeding session check: even if `old_s2` is newer than `legit`, a single
    //    packet making `old_s2` itself exceed `limit` evicts ONLY `old_s2`, never `legit`!
    let fill_old2 = format!(
        "POST /xh/old2/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 9000\r\nConnection: close\r\n\r\n{}",
        "b".repeat(9000)
    );
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, fill_old2.as_bytes())
            .await
            .0,
        200
    );
    let boom_old2 = format!(
        "POST /xh/old2/2 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n1f40\r\n{}\r\n0\r\n\r\n",
        "c".repeat(8000)
    );
    assert_h1_budget_rejection_closes(&server, &tasks, &on_stream, boom_old2.as_bytes()).await;
    // `legit` survived untouched and still receives seq 1!
    let legit_post2 = b"POST /xh/legit/1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
    assert_eq!(
        send_h1(&server, &tasks, &on_stream, legit_post2).await.0,
        200
    );
    let mut got2 = [0u8; 2];
    legit_stream.read_exact(&mut got2).await.unwrap();
    assert_eq!(&got2, b"ok");
}

#[tokio::test(start_paused = true)]
async fn h2_stalled_peer_large_origin_not_echoed_and_write_timeout_closes_conn() {
    // 1. Oversized Origin / Access-Control-Request-Headers (> MAX_CORS_ECHO = 512) fall back
    //    to '*' instead of echoing ~1 MiB into H2 send_buffer; normal Origin is echoed.
    let server = XhttpServer::new(opts("auto"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let (c, s) = duplex(1 << 16);
    let srv = {
        let server = server.clone();
        let tasks = tasks.clone();
        let on_stream = on_stream.clone();
        tokio::spawn(async move {
            let _ = accept(Box::new(s), &carriers(server), &tasks, on_stream).await;
        })
    };
    let (mut send_req, conn) = h2::client::handshake(c).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let huge = "a".repeat(8192);
    let req_huge = http::Request::builder()
        .method("OPTIONS")
        .uri("https://x/xh/")
        .header("origin", format!("https://{huge}.example"))
        .header("access-control-request-headers", &huge)
        .body(())
        .unwrap();
    let (r_huge, _) = send_req.send_request(req_huge, true).unwrap();
    let r_huge = r_huge.await.unwrap();
    assert_eq!(r_huge.status(), 200);
    assert_eq!(
        r_huge.headers().get("access-control-allow-origin").unwrap(),
        "*"
    );
    assert_eq!(
        r_huge
            .headers()
            .get("access-control-allow-headers")
            .unwrap(),
        "*"
    );

    let req_ok = http::Request::builder()
        .method("OPTIONS")
        .uri("https://x/xh/")
        .header("origin", "https://app.example:8443")
        .body(())
        .unwrap();
    let (r_ok, _) = send_req.send_request(req_ok, true).unwrap();
    let r_ok = r_ok.await.unwrap();
    assert_eq!(
        r_ok.headers().get("access-control-allow-origin").unwrap(),
        "https://app.example:8443"
    );
    drop((send_req, r_huge, r_ok));
    let _ = tokio::time::timeout(Duration::from_secs(1), driver).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), srv).await;

    // 2. Stalled H2 peer that stops reading from TCP after SETTINGS handshake while flooding
    //    responses: WriteTimeoutStream fails poll_write after HANDSHAKE_TIMEOUT and closes serve_h2.
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    struct DropFlagStream {
        inner: tokio::io::DuplexStream,
        dropped: Arc<AtomicBool>,
    }
    impl Drop for DropFlagStream {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }
    impl AsyncRead for DropFlagStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
        }
    }
    impl AsyncWrite for DropFlagStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
    }
    impl concord_common::Stream for DropFlagStream {
        concord_common::stream_policy!(default: read_requirements, write_requirements, poll_read_buffer, poll_write_buffer, tcp, peer_addr, needs_handshake, direct, into_tcp, into_split);
    }

    struct MuteReadStream {
        inner: tokio::io::DuplexStream,
        muted: Arc<AtomicBool>,
    }
    impl AsyncRead for MuteReadStream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if self.muted.load(Ordering::Acquire) {
                return Poll::Pending;
            }
            Pin::new(&mut self.get_mut().inner).poll_read(cx, buf)
        }
    }
    impl AsyncWrite for MuteReadStream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
        }
        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_flush(cx)
        }
        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
        }
    }

    let (c2, s2) = duplex(512);
    let dropped = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let srv_s2 = Box::new(DropFlagStream {
        inner: s2,
        dropped: Arc::clone(&dropped),
    });
    let cli_c2 = MuteReadStream {
        inner: c2,
        muted: Arc::clone(&muted),
    };
    let srv2 = {
        let server = server.clone();
        let tasks = tasks.clone();
        let on_stream = on_stream.clone();
        tokio::spawn(async move {
            let _ = accept(srv_s2, &carriers(server), &tasks, on_stream).await;
        })
    };
    let (mut send2, conn2) = h2::client::handshake(cli_c2).await.unwrap();
    let driver2 = tokio::spawn(async move {
        let _ = conn2.await;
    });
    srv2.await.unwrap();
    // Stop reading on client socket so server's 512 B duplex send buffer fills and stalls!
    muted.store(true, Ordering::Release);
    let mut pending_resps = Vec::new();
    for _ in 0..32 {
        let req = http::Request::builder()
            .method("OPTIONS")
            .uri("https://x/xh/")
            .header("origin", "https://app.example")
            .body(())
            .unwrap();
        let (rf, _) = send2.send_request(req, true).unwrap();
        pending_resps.push(rf);
    }
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert!(!dropped.load(Ordering::Acquire));

    // Advance past HANDSHAKE_TIMEOUT: WriteTimeoutStream must fail poll_write and drop serve_h2.
    tokio::time::advance(HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..30 {
        tokio::task::yield_now().await;
    }
    assert!(
        dropped.load(Ordering::Acquire),
        "stalled H2 server connection must close and drop send_buffer after HANDSHAKE_TIMEOUT"
    );
    drop((pending_resps, send2));
    driver2.abort();
}

#[tokio::test]
async fn h1_stream_one_dates_the_final_head_after_continue() {
    const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
    let server = XhttpServer::new(opts("stream-one"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let (mut peer, stream) = duplex(CONTINUE.len() - 1);
    let request = b"POST /xh/ HTTP/1.1\r\nHost: x\r\nReferer: http://x/xh/?x_padding=XXXXXXXXXXXX\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\n";
    let mut serve = std::pin::pin!(super::h1::serve_h1(
        Box::new(stream),
        first_read(request),
        carriers(server),
        tasks,
        Arc::new(|_, _| {}),
    ));
    // The interim response fills the duplex buffer before its last byte.
    assert!(futures_util::poll!(serve.as_mut()).is_pending());
    tokio::time::sleep(Duration::from_secs(1)).await;

    let mut interim = [0; CONTINUE.len()];
    let (prefix, last) = interim.split_at_mut(CONTINUE.len() - 1);
    peer.read_exact(prefix).await.unwrap();
    let date_now = || {
        let mut headers = Vec::new();
        super::dispatch::push_date_if_absent(&mut headers);
        String::from_utf8(headers.pop().unwrap().1).unwrap()
    };
    let before = date_now();
    // This poll finishes the interim write and starts the final response.
    assert!(futures_util::poll!(serve.as_mut()).is_pending());
    let after = date_now();
    peer.read_exact(last).await.unwrap();
    assert_eq!(interim, CONTINUE);
    let (_, (status, head, _)) = tokio::join!(serve, read_h1_response(&mut peer));
    assert_eq!(status, 200);
    let date = head
        .lines()
        .find_map(|line| line.strip_prefix("Date: "))
        .unwrap();
    assert!(
        date == before || date == after,
        "unexpected final Date: {date}"
    );
}

const EXPECTING_UPLOADS: [&[u8]; 2] = [
    b"POST /xh/held/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nExpect: 100-continue\r\nContent-Length: 8\r\n\r\n",
    b"POST /xh/held HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nExpect: 100-continue\r\nTransfer-Encoding: chunked\r\n\r\n",
];

#[tokio::test]
async fn an_upload_is_charged_while_its_100_continue_is_blocked() {
    for request in EXPECTING_UPLOADS {
        let server = XhttpServer::with_pre_auth_limit(opts("auto"), 6_000);
        let tasks = Tasks::current(Default::default(), Default::default());
        // The peer never reads, so the interim reply stops after eight bytes.
        let (mut peer, stream) = duplex(8);
        let writing = tokio::spawn(async move {
            peer.write_all(request).await.unwrap();
            peer
        });
        accept(
            Box::new(stream),
            &carriers(server.clone()),
            &tasks,
            Arc::new(|_, _| {}),
        )
        .await
        .unwrap();
        let mut peer = writing.await.unwrap();
        wait_for_pre_auth_bytes(&server, |bytes| bytes >= PRE_AUTH_SESSION_OVERHEAD).await;

        server.store.connect(vec![b'n'; 3_900].into()).unwrap();
        // The evicted upload gives up the blocked write and the connection with it.
        let sent = tokio::time::timeout(Duration::from_secs(2), peer.write_all(&[0; 64])).await;
        assert!(matches!(sent, Ok(Err(_))), "{sent:?}");
    }
}

#[tokio::test]
async fn a_refused_upload_is_not_told_to_continue() {
    for request in EXPECTING_UPLOADS {
        let server = XhttpServer::with_pre_auth_limit(opts("auto"), 100);
        let tasks = Tasks::current(Default::default(), Default::default());
        let on_stream: OnStream = Arc::new(|_, _| {});
        assert_eq!(send_h1(&server, &tasks, &on_stream, request).await.0, 500);
    }
}

#[tokio::test(start_paused = true)]
async fn h1_stalled_peer_error_and_continue_writes_time_out_cleanly() {
    let server = XhttpServer::new(opts("packet-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    // 1. Stalled H1 peer hitting HeadDecision::Error (bad request line) on tiny buffer times out.
    let (c1, s1) = duplex(64);
    let srv1 = tokio::spawn(super::h1::serve_h1(
        Box::new(s1),
        first_read(b"BAD\r\n\r\n"),
        carriers(server.clone()),
        tasks.clone(),
        on_stream.clone(),
    ));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!srv1.is_finished());
    tokio::time::advance(HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), srv1)
        .await
        .expect("stalled H1 HeadDecision::Error write must time out cleanly")
        .unwrap();
    drop(c1);

    // 2. Stalled H1 peer hitting Expect: 100-continue on full tiny buffer times out.
    let (c2, s2) = duplex(16);
    let head_100 = b"POST /xh/s1/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nExpect: 100-continue\r\nContent-Length: 4\r\n\r\n";
    let srv2 = tokio::spawn(super::h1::serve_h1(
        Box::new(s2),
        first_read(head_100),
        carriers(server),
        tasks,
        on_stream,
    ));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!srv2.is_finished());
    tokio::time::advance(HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), srv2)
        .await
        .expect("stalled H1 100-continue write must time out cleanly")
        .unwrap();
    drop(c2);
}

#[tokio::test]
async fn h1_pipelined_keepalive_twenty_thousand_requests_constant_stack() {
    // 20,000 pipelined keep-alive requests on one H1 connection must not nest PeekedStream
    // or overflow the worker stack (old code crashed well before 20,000).
    let server = XhttpServer::new(opts("auto"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let (c, s) = duplex(1 << 16);
    let srv = {
        let tasks = tasks.clone();
        tokio::spawn(async move {
            accept(Box::new(s), &carriers(server), &tasks, on_stream)
                .await
                .unwrap();
        })
    };

    const TOTAL: usize = 20_000;
    const BATCH: usize = 100;
    let req = b"GET / HTTP/1.1\r\nHost: x\r\n\r\n";
    let close_req = b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";

    let mut reader_task_count = 0usize;
    let (mut cr, mut cw) = tokio::io::split(c);
    let writer = tokio::spawn(async move {
        let mut batch_buf = Vec::with_capacity(req.len() * BATCH);
        let mut sent = 0usize;
        while sent < TOTAL - 1 {
            let take = (TOTAL - 1 - sent).min(BATCH);
            batch_buf.clear();
            for _ in 0..take {
                batch_buf.extend_from_slice(req);
            }
            cw.write_all(&batch_buf).await.unwrap();
            sent += take;
        }
        cw.write_all(close_req).await.unwrap();
        cw.flush().await.unwrap();
    });

    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = cr.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        while let Some(pos) = raw.windows(16).position(|w| w == b"HTTP/1.1 404 Not") {
            reader_task_count += 1;
            raw.drain(..pos + 16);
        }
        if raw.len() > 32 {
            let keep = raw.len() - 16;
            raw.drain(..keep);
        }
    }
    writer.await.unwrap();
    srv.await.unwrap();
    assert_eq!(reader_task_count, TOTAL);
}

#[tokio::test(start_paused = true)]
async fn stream_up_keepalive_exits_on_orphan_reap_when_peer_blocks_writes() {
    // Part A: H2 client sets SETTINGS_INITIAL_WINDOW_SIZE = 0 and sends POST /xh/stalled_h2
    // with Referer (keepalive = true). Orphan reap must cancel keepalive write and release H2 conn.
    let server = XhttpServer::new(opts("stream-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let (c, s) = duplex(1 << 16);
    let srv_h2 = {
        let server = server.clone();
        let tasks = tasks.clone();
        let on_stream = on_stream.clone();
        tokio::spawn(async move {
            let _ = accept(Box::new(s), &carriers(server), &tasks, on_stream).await;
        })
    };
    let (mut send_req, conn) = h2::client::Builder::new()
        .initial_window_size(0)
        .handshake::<_, Bytes>(c)
        .await
        .unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });
    let req = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/stalled_h2")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (resp_fut, _send_up) = send_req.send_request(req, false).unwrap();
    let resp = resp_fut.await.unwrap();
    assert_eq!(resp.status(), 200);
    let mut resp_body = resp.into_body();
    assert_eq!(server.session_count(), 1);

    // Advance past ORPHAN_TIMEOUT: reaper closes session -> write_keepalive cancels -> END_STREAM.
    tokio::time::advance(ORPHAN_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(server.session_count(), 0);
    // With initial_window_size = 0, pre-auth orphan reap sends explicit RST_STREAM(CANCEL)
    // to clear pending_send in h2 without sending any keepalive DATA.
    let tail = tokio::time::timeout(Duration::from_secs(1), resp_body.data())
        .await
        .unwrap();
    assert!(
        matches!(tail, Some(Err(ref e)) if e.reason() == Some(h2::Reason::CANCEL)),
        "expected explicit RST_STREAM(CANCEL) on pre-auth orphan reap, got {tail:?}"
    );

    // Active stream count dropped to 0, so serve_h2 idle timer closes the H2 connection cleanly.
    tokio::time::advance(IDLE + GOAWAY_GRACE + Duration::from_secs(2)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::timeout(Duration::from_secs(1), srv_h2)
        .await
        .expect("H2 server task must exit after orphan reap and idle timeout")
        .unwrap();
    drop((send_req, _send_up));
    let _ = tokio::time::timeout(Duration::from_secs(1), driver).await;

    // Part B: H1 stalled peer that stops reading after 200 head fills tiny duplex buffer during
    // keepalive write; orphan reap + GOAWAY_GRACE shutdown timeout must exit serve_h1 cleanly.
    let mut o_h1 = opts("stream-up");
    o_h1.x_padding_bytes = Range::fixed(1024);
    let server_h1 = XhttpServer::new(o_h1);
    let (mut c_h1, s_h1) = duplex(512);
    let head_req = format!(
        "POST /xh/stalled_h1 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding={}\r\nTransfer-Encoding: chunked\r\n\r\n",
        "X".repeat(1024)
    );
    let srv_h1 = tokio::spawn(super::h1::serve_h1(
        Box::new(s_h1),
        first_read(head_req.as_bytes()),
        carriers(server_h1.clone()),
        tasks.clone(),
        on_stream.clone(),
    ));
    // Read just the 200 response head so write_keepalive enters and blocks on its 1024 B chunk.
    let mut head_buf = Vec::new();
    let mut tmp = [0u8; 64];
    while !head_buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = c_h1.read(&mut tmp).await.unwrap();
        assert!(n > 0);
        head_buf.extend_from_slice(&tmp[..n]);
    }
    assert!(String::from_utf8_lossy(&head_buf).starts_with("HTTP/1.1 200 OK\r\n"));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert_eq!(server_h1.session_count(), 1);
    assert!(!srv_h1.is_finished());

    tokio::time::advance(ORPHAN_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(GOAWAY_GRACE + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), srv_h1)
        .await
        .expect("H1 stream-up task must exit after orphan reap even when peer stops reading")
        .unwrap();
    drop(c_h1);
    assert_eq!(server_h1.session_count(), 0);
}

#[tokio::test]
async fn h2_download_rst_stream_wakes_half_open_stream_up_reader() {
    let server = XhttpServer::new(opts("stream-up"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));
    let (c, s) = duplex(1 << 20);
    let server_c = server.clone();
    let tasks_c = tasks.clone();
    let on_stream_c = on_stream.clone();
    let srv = tokio::spawn(async move {
        let _ = accept(Box::new(s), &carriers(server_c), &tasks_c, on_stream_c).await;
    });
    let (mut send_req, conn) = h2::client::handshake(c).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    // Open GET download + POST stream-up on the same session.
    let get_req = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/su_rst")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (get_fut, _) = send_req.send_request(get_req, true).unwrap();
    let get_resp = get_fut.await.unwrap();
    assert_eq!(get_resp.status(), 200);
    let (mut dl_stream, _auth) = rx.recv().await.unwrap();

    let post_req = http::Request::builder()
        .method("POST")
        .uri("https://x/xh/su_rst")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (post_fut, mut post_send) = send_req.send_request(post_req, false).unwrap();
    let post_resp = post_fut.await.unwrap();
    assert_eq!(post_resp.status(), 200);

    // Push 4 bytes and read them so UploadQueueReader transitions into owned `stream_reader`.
    post_send
        .send_data(Bytes::from_static(b"init"), false)
        .unwrap();
    let mut got = [0u8; 4];
    dl_stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"init");

    // Park a read on the half-open stream_reader, then RST_STREAM the GET download stream.
    let read_task = tokio::spawn(async move {
        let mut buf = [0u8; 8];
        dl_stream.read(&mut buf).await
    });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    drop(get_resp);

    let eof_n = tokio::time::timeout(Duration::from_secs(2), read_task)
        .await
        .expect(
            "UploadQueueReader must wake on download RST_STREAM even after taking stream_reader",
        )
        .unwrap()
        .unwrap();
    assert_eq!(eof_n, 0);
    assert_eq!(server.session_count(), 0);

    drop((post_resp, post_send, send_req, tasks));
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;
}

#[tokio::test(start_paused = true)]
async fn pre_auth_push_packet_times_out_after_handshake_timeout_and_refunds_bytes() {
    let mut o = opts("packet-up");
    o.sc_max_buffered_posts = post_limit(2);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));

    // Open pre-auth GET /xh/qto (keep unconnected to VLESS auth so charged == true).
    let (mut cg, sg) = duplex(1 << 16);
    let hg = tokio::spawn(async move {
        cg.write_all(b"GET /xh/qto HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\n\r\n")
            .await
            .unwrap();
        let (st, _, _) = read_h1_response(&mut cg).await;
        (st, cg)
    });
    accept(
        Box::new(sg),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let (st, _cg) = hg.await.unwrap();
    assert_eq!(st, 200);
    let (_qto_stream, _qto_auth) = rx.recv().await.unwrap();

    // Skip seq 0 and push seq 1, 2, 3 (filling max_packets + 1 = 3 packets).
    for seq in 1..=3u64 {
        let req = format!(
            "POST /xh/qto/{seq} HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 4\r\nConnection: close\r\n\r\nabcd"
        );
        assert_eq!(
            send_h1(&server, &tasks, &on_stream, req.as_bytes()).await.0,
            200
        );
    }
    let bytes_before = server.pre_auth_snapshot().1;

    // 4th out-of-order packet (1000 B) blocks in UploadQueue::push_packet; after HANDSHAKE_TIMEOUT
    // it must return 500 ("xhttp upload queue timed out\n") and refund its 1000 B via guard!
    let server_c = server.clone();
    let tasks_c = tasks.clone();
    let on_stream_c = on_stream.clone();
    let blocked_post = tokio::spawn(async move {
        let req = format!(
            "POST /xh/qto/4 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nContent-Length: 1000\r\nConnection: close\r\n\r\n{}",
            "z".repeat(1000)
        );
        send_h1(&server_c, &tasks_c, &on_stream_c, req.as_bytes()).await
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(!blocked_post.is_finished());
    assert!(server.pre_auth_snapshot().1 >= bytes_before + 1000);

    tokio::time::advance(HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    let (status, _, body) = tokio::time::timeout(Duration::from_secs(1), blocked_post)
        .await
        .expect("pre-auth push_packet must time out after HANDSHAKE_TIMEOUT")
        .unwrap();
    assert_eq!(status, 500);
    assert_eq!(body, b"xhttp upload queue timed out\n");
    assert_eq!(server.pre_auth_snapshot().1, bytes_before);
}

#[tokio::test]
async fn h2_evicted_pre_auth_download_sends_rst_stream_cancel() {
    let limit = PRE_AUTH_SESSION_OVERHEAD + 16;
    let server = XhttpServer::with_pre_auth_limit(opts("auto"), limit);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (tx, mut rx) = mpsc::unbounded_channel::<(BoxStream, AuthHandle)>();
    let on_stream: OnStream = Arc::new(move |s, auth| drop(tx.send((s, auth))));
    let (c, s) = duplex(1 << 16);
    let server_c = server.clone();
    let tasks_c = tasks.clone();
    let on_stream_c = on_stream.clone();
    let srv = tokio::spawn(async move {
        let _ = accept(Box::new(s), &carriers(server_c), &tasks_c, on_stream_c).await;
    });
    let (mut send_req, conn) = h2::client::handshake(c).await.unwrap();
    let driver = tokio::spawn(async move {
        let _ = conn.await;
    });

    // Open pre-auth GET /xh/dl_evict, which takes the whole budget.
    let get1 = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/dl_evict")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (rf1, _) = send_req.send_request(get1, true).unwrap();
    let resp1 = rf1.await.unwrap();
    assert_eq!(resp1.status(), 200);
    let mut body1 = resp1.into_body();
    let (_dl_stream, _dl_auth) = rx.recv().await.unwrap();

    // New pre-auth GET /xh/dl_newer evicts dl_evict FIFO -> handle_h2_download must send RST_STREAM(CANCEL)!
    let get2 = http::Request::builder()
        .method("GET")
        .uri("https://x/xh/dl_newer")
        .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
        .body(())
        .unwrap();
    let (rf2, _) = send_req.send_request(get2, true).unwrap();
    let resp2 = rf2.await.unwrap();
    assert_eq!(resp2.status(), 200);
    let (_dl2_stream, _dl2_auth) = rx.recv().await.unwrap();

    let tail = tokio::time::timeout(Duration::from_secs(2), body1.data())
        .await
        .expect("evicted H2 pre-auth GET must terminate promptly")
        .expect("expected RST_STREAM error rather than clean EOF");
    let err = tail.expect_err("expected explicit RST_STREAM(CANCEL)");
    assert_eq!(err.reason(), Some(h2::Reason::CANCEL));

    drop((resp2, _dl_stream, _dl2_stream, send_req, tasks));
    let _ = tokio::time::timeout(Duration::from_secs(2), driver).await;
    let _ = tokio::time::timeout(Duration::from_secs(2), srv).await;
}

#[tokio::test(start_paused = true)]
async fn h1_ws_path_stalled_upgrade_write_times_out_cleanly() {
    let server = XhttpServer::new(opts("auto"));
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    // Tiny 32 B duplex buffer stalls upgrade_parsed's 101 Switching Protocols response write.
    let (c, s) = duplex(32);
    let ws_head = b"GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
    let srv = tokio::spawn(super::h1::serve_h1(
        Box::new(s),
        first_read(ws_head),
        HttpCarriers {
            ws_path: Some("/ws".to_string()),
            ..carriers(server)
        },
        tasks,
        on_stream,
    ));
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!srv.is_finished());

    tokio::time::advance(HANDSHAKE_TIMEOUT + Duration::from_secs(1)).await;
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), srv)
        .await
        .expect("stalled ws_path upgrade_parsed write must time out cleanly")
        .unwrap();
    drop(c);
}

#[test]
fn header_bytes_are_echoed_and_compared_as_sent() {
    use super::parse::{base_response_headers, extract_meta, parse_h1_head};

    let mut config = opts("auto");
    config.session_placement = "header".into();
    config.session_key = "X-Session".into();
    let session = |byte: u8| {
        let mut raw = b"GET /xh/ HTTP/1.1\r\nHost: x\r\nOrigin: o".to_vec();
        raw.push(byte);
        raw.extend_from_slice(b"\r\nX-Session: s");
        raw.push(byte);
        raw.extend_from_slice(b"\r\n\r\n");
        let head = parse_h1_head(&raw).unwrap();
        let echoed = base_response_headers(&head.view(b""), &config);
        assert_eq!(
            echoed.first().map(|(_, value)| value.as_slice()),
            Some(&[b'o', byte][..])
        );
        let mut referer = b"GET /xh/ HTTP/1.1\r\nHost: x\r\nReferer: http://x/?x_padding=".to_vec();
        referer.extend_from_slice(&[byte, b'\r', b'\n', b'\r', b'\n']);
        let padding = parse_h1_head(&referer).unwrap();
        assert_eq!(
            super::parse::extract_x_padding(&padding.view(b""), &config),
            [byte]
        );
        extract_meta(&head.view(b""), &config).0
    };
    assert_eq!(session(0xfe), [b's', 0xfe]);
    assert_eq!(session(0xff), [b's', 0xff]);
}

fn post_limit(bytes: usize) -> concord_common::xhttp::NonZeroRange {
    concord_common::xhttp::NonZeroRange::new(Range::fixed(bytes)).unwrap()
}

/// Over a real HTTP/2 connection: the received header bytes name the session and come
/// back in the reply.
#[tokio::test]
async fn h2_header_bytes_name_the_session_and_are_echoed() {
    let mut config = opts("auto");
    config.session_placement = "header".into();
    config.session_key = "x-session".into();
    let server = XhttpServer::new(config);
    let tasks = Tasks::current(Default::default(), Default::default());
    let (streams, mut opened) = tokio::sync::mpsc::unbounded_channel();
    let on_stream: OnStream = Arc::new(move |stream, _| drop(streams.send(stream)));
    let (client, served) = tokio::io::duplex(1 << 16);
    let (mut requests, connection) = h2::client::handshake(client).await.unwrap();
    tokio::spawn(connection);
    accept(Box::new(served), &carriers(server), &tasks, on_stream)
        .await
        .unwrap();
    let mut held = Vec::new();
    for byte in [0xfe, 0xff] {
        let value = http::HeaderValue::from_bytes(&[b's', byte]).unwrap();
        let request = http::Request::get("https://x/xh/")
            .header("referer", "https://x/xh/?x_padding=XXXXXXXXXXXX")
            .header("origin", value.clone())
            .header("x-session", value.clone())
            .body(())
            .unwrap();
        let (response, _) = requests.send_request(request, true).unwrap();
        let response = response.await.unwrap();
        assert_eq!(response.status(), 200, "{byte:#x}");
        assert_eq!(response.headers()["access-control-allow-origin"], value);
        held.push((response, opened.recv().await.unwrap()));
    }
}

#[tokio::test]
async fn h1_targets_are_read_as_gos_request_reader_reads_them() {
    let head = |line: &str| parse_h1_head(format!("{line}\r\nHost: h\r\n\r\n").as_bytes());
    for (line, host, path, query) in [
        ("CONNECT a:443 HTTP/1.1", "a:443", "", ""),
        ("CONNECT /p HTTP/1.1", "h", "/p", ""),
        ("GET http://a?x=/b/c HTTP/1.1", "a", "", "x=/b/c"),
        ("GET http://a HTTP/1.1", "a", "", ""),
        ("GET http://u:p@a/p HTTP/1.1", "a", "/p", ""),
        ("GET http:///p HTTP/1.1", "h", "/p", ""),
        ("GET ftp://a/p HTTP/1.1", "a", "/p", ""),
        // A scheme with no slash after it is opaque to Go and has no path.
        ("GET a:443 HTTP/1.1", "h", "", ""),
        ("GET http://[::1]:80/p HTTP/1.1", "[::1]:80", "/p", ""),
        ("GET http://a:1:2/p HTTP/1.1", "a:1:2", "/p", ""),
        (
            "GET http://[fe80::1%25en0]/p HTTP/1.1",
            "[fe80::1%en0]",
            "/p",
            "",
        ),
        ("GET /p#f?q#g HTTP/1.1", "h", "/p#f", "q#g"),
    ] {
        let head = head(line).unwrap();
        assert_eq!(head.host, host.as_bytes(), "{line}");
        assert_eq!(head.path.decoded(), path.as_bytes(), "{line}");
        assert_eq!(head.raw_query, query.as_bytes(), "{line}");
    }
    for target in [
        "http://a:x/p",
        "http://[::1/p",
        "http://[fe80::1%25]/p",
        "http://[fe80::1%25%41%zz]/p",
        "http://[fe80::1%25%2f]/p",
        "http://[fe80::1%25a[b]/p",
        "http://a[b/p",
        "*?q",
        "http://a#f/p",
        "http://[1.2.3.4]/p",
        "http://a b/p",
        "http://a%41/p",
        "a/p",
    ] {
        let line = format!("GET {target} HTTP/1.1");
        assert_eq!(head(&line).unwrap_err(), HeadError::BadRequest, "{line}");
    }
}

#[test]
fn h1_paths_are_taken_as_bytes() {
    let head = parse_h1_head(b"GET /p\xff?q\xfe HTTP/1.1\r\nHost: h\r\n\r\n").unwrap();
    assert_eq!(head.path.decoded(), b"/p\xff");
    assert_eq!(head.raw_query, b"q\xfe");
}

#[test]
fn h1_protocol_fields_are_consumed_in_gos_order() {
    let head = |fields: &str| parse_h1_head(format!("POST / HTTP/1.1\r\n{fields}\r\n").as_bytes());
    let chunked = head("Host: h\r\nContent-Length: x\r\nTransfer-Encoding: chunked\r\n");
    assert_eq!(chunked.unwrap_err(), HeadError::BadRequest);
    let folded = head("Host: h\r\nX: 1\r\n 2\r\n");
    assert_eq!(folded.unwrap_err(), HeadError::BadRequest);
    assert!(head("Host: h\r\nExpect: something\r\n").is_ok());
    for (version, refused) in [
        ("HTTP/1.2", None),
        ("HTTP/2.0", Some(HeadError::UnsupportedVersion)),
        ("HTTP/0.9", Some(HeadError::UnsupportedVersion)),
        ("HTTP/1.10", Some(HeadError::BadRequest)),
        ("HTTP/x.1", Some(HeadError::BadRequest)),
    ] {
        let raw = format!("GET / {version}\r\nHost: h\r\n\r\n");
        assert_eq!(parse_h1_head(raw.as_bytes()).err(), refused, "{version}");
    }
    let unsupported = head("Host: h\r\nContent-Length: x\r\nTransfer-Encoding: gzip\r\n");
    assert_eq!(
        unsupported.unwrap_err(),
        HeadError::UnsupportedTransferEncoding
    );
    for lengths in ["5\r\nContent-Length: 05", "9223372036854775808"] {
        let refused = head(&format!("Host: h\r\nContent-Length: {lengths}\r\n"));
        assert_eq!(refused.unwrap_err(), HeadError::BadRequest, "{lengths}");
    }
    let names = |fields: &str| -> Vec<String> {
        let head = head(fields).unwrap();
        head.headers.into_iter().map(|(name, _)| name).collect()
    };
    assert_eq!(
        names("Host: h\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\nX: 1\r\n"),
        ["X"]
    );
    assert_eq!(
        names("Host: h\r\nContent-Length: 5\r\nContent-Length: 5\r\n"),
        ["Content-Length"]
    );
    // Left as they came, where net/http takes them out or adds to them.
    assert_eq!(
        names("Host: h\r\nTrailer: X\r\nPragma: no-cache\r\n"),
        ["Trailer", "Pragma"]
    );
}

/// A reply the xhttp carrier itself gives to `HEAD` states its length and sends no body.
#[tokio::test]
async fn the_carriers_own_refusal_of_a_head_request_sends_no_body() {
    let mut config = opts("auto");
    config.host = "other".into();
    let server = XhttpServer::new(config);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});

    let (client, served) = tokio::io::duplex(1 << 16);
    let (mut requests, connection) = h2::client::handshake(client).await.unwrap();
    tokio::spawn(connection);
    accept(
        Box::new(served),
        &carriers(server.clone()),
        &tasks,
        on_stream.clone(),
    )
    .await
    .unwrap();
    let request = http::Request::head("https://x/xh/").body(()).unwrap();
    let (response, _) = requests.send_request(request, true).unwrap();
    let response = response.await.unwrap();
    assert_eq!(response.status(), 404);
    assert_eq!(response.headers()["content-length"], "19");
    assert!(response.body().is_end_stream());

    let (mut client, served) = tokio::io::duplex(1 << 16);
    client
        .write_all(b"HEAD /xh/ HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let _ = accept(
        Box::new(served),
        &carriers(server),
        &tasks,
        on_stream.clone(),
    )
    .await;
    let mut reply = String::new();
    client.read_to_string(&mut reply).await.unwrap();
    assert!(reply.contains("\r\nContent-Length: 19\r\n"), "{reply}");
    assert_eq!(reply.find("\r\n\r\n"), Some(reply.len() - 4), "{reply}");

    // And a refusal of the request itself, past the host check.
    let (mut client, served) = tokio::io::duplex(1 << 16);
    client
        .write_all(b"HEAD /xh/ HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let server = XhttpServer::new(opts("auto"));
    let _ = accept(Box::new(served), &carriers(server), &tasks, on_stream).await;
    let mut reply = String::new();
    client.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 400 "), "{reply}");
    assert!(reply.contains("\r\nContent-Length: 17\r\n"), "{reply}");
    assert_eq!(reply.find("\r\n\r\n"), Some(reply.len() - 4), "{reply}");
}

/// A refusal from past the admission of an upload sends no body to `HEAD` either.
#[tokio::test]
async fn a_refused_upload_sends_head_no_body() {
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let padding = "https://x/xh/?x_padding=XXXXXXXXXXXX";
    let payload = vec![b'x'; 12_000];
    let carriers = carriers(XhttpServer::with_pre_auth_limit(
        opts("packet-up"),
        payload.len(),
    ));

    let (client, served) = tokio::io::duplex(1 << 16);
    let (mut requests, connection) = h2::client::handshake(client).await.unwrap();
    tokio::spawn(connection);
    accept(Box::new(served), &carriers, &tasks, on_stream.clone())
        .await
        .unwrap();
    let request = http::Request::head("https://x/xh/s/0")
        .header("referer", padding)
        .header("content-length", payload.len())
        .body(())
        .unwrap();
    let (response, _upload) = requests.send_request(request, false).unwrap();
    let response = response.await.unwrap();
    assert_eq!(response.status(), 500);
    assert!(response.body().is_end_stream());

    let (mut client, served) = tokio::io::duplex(1 << 16);
    let request = format!(
        "HEAD /xh/s/0 HTTP/1.1\r\nHost: x\r\nReferer: {padding}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    client.write_all(request.as_bytes()).await.unwrap();
    client.write_all(&payload).await.unwrap();
    let _ = accept(Box::new(served), &carriers, &tasks, on_stream.clone()).await;
    let mut reply = String::new();
    client.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 500 "), "{reply}");
    assert_eq!(reply.find("\r\n\r\n"), Some(reply.len() - 4), "{reply}");
}

#[tokio::test]
async fn an_upload_of_unknown_length_reserves_the_whole_post_before_its_body() {
    let mut o = opts("packet-up");
    o.sc_max_each_post_bytes = post_limit(5_000);
    let server = XhttpServer::new(o);
    let tasks = Tasks::current(Default::default(), Default::default());
    let on_stream: OnStream = Arc::new(|_, _| {});
    let (mut client, srv) = duplex(1 << 16);
    client
        .write_all(b"POST /xh/chunked/0 HTTP/1.1\r\nHost: x\r\nReferer: https://x/xh/?x_padding=XXXXXXXXXXXX\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    accept(Box::new(srv), &carriers(server.clone()), &tasks, on_stream)
        .await
        .unwrap();
    let reserved = wait_for_pre_auth_bytes(&server, |bytes| bytes >= 5_000).await;

    client.write_all(b"2\r\nhi\r\n0\r\n\r\n").await.unwrap();
    assert_eq!(read_h1_response(&mut client).await.0, 200);
    let stored = PRE_AUTH_SESSION_OVERHEAD + "chunked".len() + 2;
    assert_eq!(server.pre_auth_snapshot().1, stored);
    assert!(reserved >= stored - 2 + 5_000);
}
