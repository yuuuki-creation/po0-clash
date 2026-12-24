//! What a download sends and how it reads the answer: the headers Go's `Transport` and curl add
//! when a request names none, a gzip body unpacked only when the download asked for it, and
//! redirects followed to the answer that is not one.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::sync::lock;
use concord_download::{
    FetchError, FetchErrorKind, FetchHead, FetchRequest, Fetcher, download_spilled,
};
use flate2::Compression;
use flate2::write::GzEncoder;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::tests::running;
use super::tests::running_as;
use crate::{Engine, EngineConfig};

const PROFILE: &str = "global-ua: ua-of-the-profile\nrules:\n  - MATCH,DIRECT\n";

fn gzip(text: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(text.as_bytes()).unwrap();
    encoder.finish().unwrap()
}

/// An HTTP/1.1 server that answers each path with its canned reply and keeps every request head.
async fn server(replies: BTreeMap<&'static str, Vec<u8>>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let seen = heads.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            let mut buf = [0; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let read = socket.read(&mut buf).await.unwrap();
                head.extend_from_slice(&buf[..read]);
            }
            let head = String::from_utf8(head).unwrap();
            let path = head.split(' ').nth(1).unwrap().to_string();
            lock(&seen).push(head);
            socket.write_all(&replies[path.as_str()]).await.unwrap();
        }
    });
    (port, heads)
}

fn reply(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn request(port: u16, path: &str, headers: &[(&str, &str)]) -> FetchRequest {
    FetchRequest {
        url: format!("http://127.0.0.1:{port}{path}"),
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        via_proxy: None,
        limit: concord_common::budget::DEFAULT_RESOURCE_LIMIT,
        timeout: Duration::from_secs(10),
    }
}

/// Test-only helper that streams `Fetcher::get_into` into a `Vec<u8>`.
async fn fetch_collect(
    fetcher: &dyn Fetcher,
    request: FetchRequest,
) -> Result<(FetchHead, Vec<u8>), FetchError> {
    let mut body = Vec::new();
    let head = fetcher.get_into(request, &mut body).await?;
    Ok((head, body))
}

/// The head's header lines, names lowercased, without the request line.
fn lines(head: &str) -> Vec<(String, String)> {
    head.split("\r\n")
        .skip(1)
        .filter_map(|line| line.split_once(": "))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_string()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_download_asks_for_any_type_and_gzip_and_unpacks_the_gzip_it_asked_for() {
    let (port, heads) = server(BTreeMap::from([(
        "/sub",
        reply(
            "200 OK",
            "Content-Encoding: gzip\r\n",
            &gzip("proxies: []\n"),
        ),
    )]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let (head, body) = fetch_collect(&*engine.shared.fetcher, request(port, "/sub", &[]))
        .await
        .unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(body, b"proxies: []\n");
    assert_eq!(head.header("content-encoding"), None);
    assert_eq!(head.header("content-length"), None);
    let sent = lines(&lock(&heads)[0]);
    for wanted in [
        ("user-agent", "ua-of-the-profile"),
        ("accept", "*/*"),
        ("accept-encoding", "gzip"),
    ] {
        assert!(
            sent.iter()
                .any(|(name, value)| (name.as_str(), value.as_str()) == wanted),
            "{wanted:?} in {sent:?}"
        );
    }
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn headers_a_download_names_itself_win_and_its_gzip_stays_packed() {
    let packed = gzip("rules: []\n");
    let (port, heads) = server(BTreeMap::from([(
        "/rules",
        reply("200 OK", "Content-Encoding: gzip\r\n", &packed),
    )]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let own = [
        ("user-agent", "own-ua"),
        ("ACCEPT", "text/yaml"),
        ("Accept-Encoding", "gzip"),
    ];
    let (head, body) = fetch_collect(&*engine.shared.fetcher, request(port, "/rules", &own))
        .await
        .unwrap();
    assert_eq!(body, packed);
    assert_eq!(head.header("content-encoding"), Some("gzip"));
    let sent = lines(&lock(&heads)[0]);
    for (name, value) in own {
        let name = name.to_ascii_lowercase();
        let named: Vec<_> = sent.iter().filter(|(key, _)| *key == name).collect();
        assert_eq!(named, [&(name.clone(), value.to_string())], "{sent:?}");
    }
    engine.shutdown().await;
}

#[derive(Clone, Default)]
struct Logged(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        concord_common::sync::lock(&self.0).extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_body_and_a_refusal_after_a_redirect_read_as_sent() {
    let (port, _) = server(BTreeMap::from([
        ("/plain", reply("200 OK", "", b"payload: 1\n")),
        ("/moved", reply("302 Found", "Location: /refused\r\n", b"")),
        (
            "/refused",
            reply(
                "403 Forbidden",
                "Content-Encoding: gzip\r\n",
                &gzip("<html>blocked</html>"),
            ),
        ),
    ]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let logged = Logged::default();
    let writer = logged.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .finish();
    // With one subscriber alive, a callsite another thread reaches first is cached as unwanted.
    let _other = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _logging = tracing::subscriber::set_default(subscriber);
    let (plain_head, plain_body) =
        fetch_collect(&*engine.shared.fetcher, request(port, "/plain", &[]))
            .await
            .unwrap();
    assert_eq!(plain_body, b"payload: 1\n");
    assert_eq!(plain_head.header("content-length"), Some("11"));
    let (refused_head, refused_body) =
        fetch_collect(&*engine.shared.fetcher, request(port, "/moved", &[]))
            .await
            .unwrap();
    assert_eq!(refused_head.status, 403);
    assert_eq!(refused_body, b"<html>blocked</html>");
    let logged = String::from_utf8(concord_common::sync::lock(&logged.0).clone()).unwrap();
    assert!(
        logged.contains("302 127.0.0.1 -> 403 127.0.0.1"),
        "{logged}"
    );
    assert!(!logged.contains("blocked"), "{logged}");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_that_cannot_be_followed_reports_no_password_of_its_location() {
    refused_redirect(
        "ftp://user:hunter2@files.test/s.js",
        "ftp scheme not Support",
    )
    .await;
    refused_redirect("//user:hunter2@[files/s.js", "invalid IPv6 address").await;
}

async fn refused_redirect(location: &str, reason: &str) {
    use concord_common::{CoreEvent, EventSink, ResourcePhase};

    #[derive(Default)]
    struct Events(Mutex<Vec<String>>);
    impl EventSink for Events {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: CoreEvent) {
            if let CoreEvent::Resource(update) = event
                && matches!(update.phase, ResourcePhase::Failed(_))
            {
                lock(&self.0).push(format!("{update:?}"));
            }
        }
    }

    let (port, _) = server(BTreeMap::from([(
        "/s.js",
        reply("302 Found", &format!("Location: {location}\r\n"), b""),
    )]))
    .await;
    let events = Arc::new(Events::default());
    let engine = Engine::new(EngineConfig {
        platform: Arc::new(concord_platform::NativePlatform::new()),
        sink: events.clone(),
        host: crate::HostProfile::native(),
    });
    let config = format!(
        "mitm:\n  enable: true\n  modules:\n    - name: m\n      text: \"[Script]\\nS = type=generic, script-path=http://127.0.0.1:{port}/s.js\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    let (engine, _, _home) = running_as(engine, &config).await;
    let failed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(failed) = lock(&events.0).first().cloned() {
                break failed;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("the refresh failed");
    let status = engine.mitm().module_status().unwrap();
    let error = status[0].resources[0].error.clone().unwrap();
    for text in [failed, error.to_string(), format!("{error:?}")] {
        assert!(text.contains(reason), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
    }
    engine.shutdown().await;
}

fn find_budget_exceeded(
    err: &(dyn std::error::Error + 'static),
) -> Option<concord_common::budget::BudgetExceeded> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(exceeded) = e.downcast_ref::<concord_common::budget::BudgetExceeded>() {
            return Some(*exceeded);
        }
        cur = e.source();
    }
    None
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_size_limit_holds_the_unpacked_body() {
    let (port, _) = server(BTreeMap::from([(
        "/big",
        reply(
            "200 OK",
            "Content-Encoding: gzip\r\n",
            &gzip(&"x".repeat(4096)),
        ),
    )]))
    .await;
    let (engine, _, home) = running(PROFILE).await;
    let mut limited = request(port, "/big", &[]);
    limited.limit = 1024;
    let home = concord_platform::HomeDir::new(home.path());
    let err = download_spilled(&*engine.shared.fetcher, limited, &home, home.root())
        .await
        .err()
        .unwrap();
    assert_eq!(err.to_string(), "length limit exceeded (limit 1024 bytes)");
    assert_eq!(find_budget_exceeded(&err).map(|b| b.limit), Some(1024));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gzip_delivers_fixed_size_chunks_within_single_http_frame() {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    struct ChunkRecorder {
        total: usize,
        writes: Vec<usize>,
    }

    impl tokio::io::AsyncWrite for ChunkRecorder {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            let this = self.get_mut();
            this.total += buf.len();
            this.writes.push(buf.len());
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    let raw_len = 256 * 1024;
    let packed = gzip(&"g".repeat(raw_len));
    assert!(packed.len() < 2048, "single small HTTP frame");
    let (port, _) = server(BTreeMap::from([(
        "/stream-gz",
        reply("200 OK", "Content-Encoding: gzip\r\n", &packed),
    )]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let mut sink = ChunkRecorder {
        total: 0,
        writes: Vec::new(),
    };
    let head = engine
        .shared
        .fetcher
        .get_into(request(port, "/stream-gz", &[]), &mut sink)
        .await
        .unwrap();
    assert_eq!(head.status, 200);
    assert_eq!(sink.total, raw_len);
    assert!(
        sink.writes.len() >= raw_len / concord_common::stream_buffer::COPY_BUFFER_SIZE,
        "expected fixed-chunk streaming delivery, got {:?}",
        sink.writes
    );
    assert!(
        sink.writes
            .iter()
            .all(|&n| n <= concord_common::stream_buffer::COPY_BUFFER_SIZE),
        "single write exceeded COPY_BUFFER_SIZE: {:?}",
        sink.writes
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn high_ratio_gzip_bomb_stops_at_the_limit() {
    let bomb = gzip(&"\0".repeat(256 * 1024));
    assert!(bomb.len() < 2048, "single small HTTP frame");
    let (port, _) = server(BTreeMap::from([(
        "/bomb",
        reply("200 OK", "Content-Encoding: gzip\r\n", &bomb),
    )]))
    .await;
    let (engine, _, home) = running(PROFILE).await;
    let mut req = request(port, "/bomb", &[]);
    req.limit = concord_common::stream_buffer::COPY_BUFFER_SIZE as u64 + 1024;
    let limit = req.limit;
    let home = concord_platform::HomeDir::new(home.path());
    let err = download_spilled(&*engine.shared.fetcher, req, &home, home.root())
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind, FetchErrorKind::Other);
    assert_eq!(find_budget_exceeded(&err).map(|b| b.limit), Some(limit));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_truncated_gzip_body_is_an_error() {
    let mut packed = gzip(&"t".repeat(4096));
    packed.truncate(packed.len() - 4);
    let (port, _) = server(BTreeMap::from([(
        "/cut",
        reply("200 OK", "Content-Encoding: gzip\r\n", &packed),
    )]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let outcome = fetch_collect(&*engine.shared.fetcher, request(port, "/cut", &[])).await;
    assert!(outcome.is_err());
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wire_budget_refuses_an_oversized_body() {
    let payload = "0123456789abcdef".repeat(128);
    let (port, _) = server(BTreeMap::from([(
        "/wire",
        reply("200 OK", "", payload.as_bytes()),
    )]))
    .await;
    let (engine, _, _home) = running(PROFILE).await;
    let mut req = request(port, "/wire", &[]);
    req.limit = 512;
    let err = fetch_collect(&*engine.shared.fetcher, req)
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind, FetchErrorKind::Other);
    let msg = err.to_string();
    assert!(
        msg.contains("length limit exceeded") && msg.contains("512"),
        "{err}"
    );
    assert_eq!(find_budget_exceeded(&err).map(|b| b.limit), Some(512));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_origin_redirect_strips_credentials_and_custom_headers_stickily() {
    let (port_b, heads_b) = server(BTreeMap::from([
        ("/final", reply("200 OK", "", b"ok")),
        ("/bounce", reply("200 OK", "", b"placeholder")),
    ]))
    .await;
    let (port_a, heads_a) = server(BTreeMap::from([
        ("/same", reply("302 Found", "Location: /same-dest\r\n", b"")),
        ("/same-dest", reply("200 OK", "", b"same-ok")),
        (
            "/cross",
            reply(
                "302 Found",
                &format!("Location: http://127.0.0.1:{port_b}/final\r\n"),
                b"",
            ),
        ),
        (
            "/not-modified",
            reply("304 Not Modified", "Location: /same-dest\r\n", b""),
        ),
        (
            "/not-modified-gzip",
            reply(
                "304 Not Modified",
                "ETag: \"v1\"\r\nContent-Encoding: gzip\r\n",
                b"",
            ),
        ),
    ]))
    .await;
    let bounce_start_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bounce_start_port = bounce_start_listener.local_addr().unwrap().port();
    let bounce_heads = Arc::new(Mutex::new(Vec::new()));
    let bounce_seen = bounce_heads.clone();
    let (port_mid, heads_mid) = server(BTreeMap::from([(
        "/return",
        reply(
            "302 Found",
            &format!("Location: http://127.0.0.1:{bounce_start_port}/landed\r\n"),
            b"",
        ),
    )]))
    .await;
    tokio::spawn(async move {
        let out_reply = reply(
            "302 Found",
            &format!("Location: http://127.0.0.1:{port_mid}/return\r\n"),
            b"",
        );
        let landed_reply = reply("200 OK", "", b"bounced-home");
        loop {
            let Ok((mut socket, _)) = bounce_start_listener.accept().await else {
                break;
            };
            let mut head = Vec::new();
            let mut buf = [0; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let Ok(read) = socket.read(&mut buf).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..read]);
            }
            let head = String::from_utf8(head).unwrap();
            let path = head.split(' ').nth(1).unwrap().to_string();
            lock(&bounce_seen).push(head);
            let body = if path == "/out" {
                &out_reply
            } else {
                &landed_reply
            };
            let _ = socket.write_all(body).await;
        }
    });

    let (engine, _, _home) = running(PROFILE).await;
    let auth_headers = [
        ("User-Agent", "custom-ua"),
        ("Accept", "text/yaml"),
        ("Authorization", "Bearer top-secret"),
        ("Cookie", "sid=abc"),
        ("Proxy-Authorization", "Basic c2VjcmV0"),
        ("X-API-Key", "custom-secret"),
    ];

    // 1. Same-origin redirect keeps all headers.
    let (_, same_body) = fetch_collect(
        &*engine.shared.fetcher,
        request(port_a, "/same", &auth_headers),
    )
    .await
    .unwrap();
    assert_eq!(same_body, b"same-ok");
    let same_dest_headers = lines(&lock(&heads_a)[1]);
    for expected in [
        ("authorization", "Bearer top-secret"),
        ("cookie", "sid=abc"),
        ("proxy-authorization", "Basic c2VjcmV0"),
        ("x-api-key", "custom-secret"),
        ("user-agent", "custom-ua"),
    ] {
        assert!(
            same_dest_headers
                .iter()
                .any(|(k, v)| (k.as_str(), v.as_str()) == expected),
            "same-origin lost {expected:?}: {same_dest_headers:?}"
        );
    }

    // 2. Cross-origin redirect (different port) strips credentials and custom auth headers.
    let (_, cross_body) = fetch_collect(
        &*engine.shared.fetcher,
        request(port_a, "/cross", &auth_headers),
    )
    .await
    .unwrap();
    assert_eq!(cross_body, b"ok");
    let cross_headers = lines(&lock(&heads_b)[0]);
    for forbidden in [
        "authorization",
        "cookie",
        "proxy-authorization",
        "x-api-key",
    ] {
        assert!(
            !cross_headers.iter().any(|(k, _)| k == forbidden),
            "cross-origin leaked {forbidden}: {cross_headers:?}"
        );
    }
    assert!(
        cross_headers
            .iter()
            .any(|(k, v)| k == "user-agent" && v == "custom-ua")
    );
    assert!(
        cross_headers
            .iter()
            .any(|(k, v)| k == "accept" && v == "text/yaml")
    );

    // 3. Sticky stripping across A -> B -> A bounce: returning to the initial origin does not restore creds.
    let (_, bounce_body) = fetch_collect(
        &*engine.shared.fetcher,
        request(bounce_start_port, "/out", &auth_headers),
    )
    .await
    .unwrap();
    assert_eq!(bounce_body, b"bounced-home");
    let mid_headers = lines(&lock(&heads_mid)[0]);
    assert!(!mid_headers.iter().any(|(k, _)| k == "authorization"));
    let back_on_origin = lines(lock(&bounce_heads).last().unwrap());
    for forbidden in [
        "authorization",
        "cookie",
        "proxy-authorization",
        "x-api-key",
    ] {
        assert!(
            !back_on_origin.iter().any(|(k, _)| k == forbidden),
            "bounce restored {forbidden}: {back_on_origin:?}"
        );
    }

    // 4. 304 Not Modified with Location must not follow redirect, and one that names gzip
    //    arrives with its headers and no content.
    let (not_mod_head, _) = fetch_collect(
        &*engine.shared.fetcher,
        request(port_a, "/not-modified", &[]),
    )
    .await
    .unwrap();
    assert_eq!(not_mod_head.status, 304);
    let (not_mod_gz_head, not_mod_gz_body) = fetch_collect(
        &*engine.shared.fetcher,
        request(port_a, "/not-modified-gzip", &[]),
    )
    .await
    .unwrap();
    assert_eq!(not_mod_gz_head.status, 304);
    assert_eq!(not_mod_gz_head.header("etag"), Some("\"v1\""));
    assert!(not_mod_gz_body.is_empty());

    // 5. Cross-host redirect on the SAME scheme and SAME effective port
    //    (http://127.0.0.1:{port} -> http://localhost:{port} -> http://127.0.0.1:{port}).
    let same_port_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let same_port = same_port_listener.local_addr().unwrap().port();
    let same_port_heads = Arc::new(Mutex::new(Vec::<String>::new()));
    let sp_bg = same_port_heads.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = same_port_listener.accept().await {
            let sp = sp_bg.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    head.extend_from_slice(&buf[..n]);
                }
                let text = String::from_utf8_lossy(&head).into_owned();
                let target = text
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_string();
                lock(&sp).push(text);
                let resp = match target.as_str() {
                    "/host-start" => reply(
                        "302 Found",
                        &format!("Location: http://localhost:{same_port}/host-mid\r\n"),
                        b"",
                    ),
                    "/host-mid" => reply(
                        "302 Found",
                        &format!("Location: http://127.0.0.1:{same_port}/host-end\r\n"),
                        b"",
                    ),
                    _ => reply("200 OK", "", b"host-ok"),
                };
                let _ = stream.write_all(&resp).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    let (_, cross_host_body) = fetch_collect(
        &*engine.shared.fetcher,
        request(same_port, "/host-start", &auth_headers),
    )
    .await
    .unwrap();
    assert_eq!(cross_host_body, b"host-ok");
    let captured_same_port = lock(&same_port_heads).clone();
    assert_eq!(captured_same_port.len(), 3);
    for hop in [&captured_same_port[1], &captured_same_port[2]] {
        let landed_host = lines(hop);
        for forbidden in [
            "authorization",
            "cookie",
            "proxy-authorization",
            "x-api-key",
        ] {
            assert!(
                !landed_host.iter().any(|(k, _)| k == forbidden),
                "same-port cross-host leaked {forbidden}: {landed_host:?}"
            );
        }
    }

    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scheme_only_redirect_on_same_host_and_port_strips_credentials() {
    use tokio_rustls::TlsAcceptor;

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
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_bg = seen.clone();
    tokio::spawn(async move {
        let mut step = 0usize;
        while let Ok((socket, _)) = listener.accept().await {
            step += 1;
            let acceptor = acceptor.clone();
            let seen = seen_bg.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 1024];
                if step == 1 {
                    let mut tls = acceptor.accept(socket).await.unwrap();
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        let n = tls.read(&mut buf).await.unwrap();
                        if n == 0 {
                            break;
                        }
                        head.extend_from_slice(&buf[..n]);
                    }
                    lock(&seen).push(String::from_utf8_lossy(&head).into_owned());
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/plain\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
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
                    lock(&seen).push(String::from_utf8_lossy(&head).into_owned());
                    let resp =
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let (engine, _, _home) = running("global-ua: ua\nrules:\n  - MATCH,DIRECT\n").await;
    engine
        .shared
        .fetcher
        .options
        .store(Arc::new(concord_common::CoreOptions {
            skip_cert_verify: true,
            ..Default::default()
        }));
    let req = FetchRequest {
        url: format!("https://127.0.0.1:{port}/tls"),
        headers: vec![
            ("User-Agent".into(), "scheme-ua".into()),
            ("Authorization".into(), "Bearer secret".into()),
            ("Cookie".into(), "sid=1".into()),
            ("Cookie2".into(), "sid=2".into()),
            ("Proxy-Authorization".into(), "Basic z".into()),
            ("X-API-Key".into(), "k".into()),
        ],
        via_proxy: None,
        limit: concord_common::budget::DEFAULT_RESOURCE_LIMIT,
        timeout: Duration::from_secs(10),
    };
    let (_, body) = fetch_collect(&*engine.shared.fetcher, req).await.unwrap();
    assert_eq!(body, b"ok");
    let captured = lock(&seen).clone();
    assert_eq!(captured.len(), 2);
    let plain_headers = lines(&captured[1]);
    for forbidden in [
        "authorization",
        "cookie",
        "cookie2",
        "proxy-authorization",
        "x-api-key",
    ] {
        assert!(
            !plain_headers.iter().any(|(k, _)| k == forbidden),
            "scheme-only redirect leaked {forbidden}: {plain_headers:?}"
        );
    }
    assert!(
        plain_headers
            .iter()
            .any(|(k, v)| k == "user-agent" && v == "scheme-ua")
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_rule_provider_update_fails_with_limit_and_keeps_old_rules() {
    let small_rules = "payload:\n  - kept.example\n";
    let huge_rules = format!("payload:\n{}", "  - too-big.example\n".repeat(120));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let small_reply = reply("200 OK", "", small_rules.as_bytes());
    let big_reply = reply("200 OK", "", huge_rules.as_bytes());
    let serve_big = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let serve_big_flag = serve_big.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut head = Vec::new();
            let mut buf = [0; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                let Ok(read) = socket.read(&mut buf).await else {
                    break;
                };
                if read == 0 {
                    break;
                }
                head.extend_from_slice(&buf[..read]);
            }
            let payload = if serve_big_flag.load(std::sync::atomic::Ordering::Acquire) {
                &big_reply
            } else {
                &small_reply
            };
            let _ = socket.write_all(payload).await;
        }
    });
    let profile = format!(
        "rule-providers:\n\
         \x20 rp:\n\
         \x20   type: http\n\
         \x20   behavior: domain\n\
         \x20   format: yaml\n\
         \x20   url: http://127.0.0.1:{port}/r.yaml\n\
         \x20   size-limit: 128\n\
         rules:\n\
         \x20 - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve\n\
         \x20 - RULE-SET,rp,DIRECT\n\
         \x20 - MATCH,REJECT\n"
    );
    let (engine, _, _home) = running(&profile).await;
    engine.providers().update("rp").await.unwrap();
    assert_eq!(engine.providers().get("rp").unwrap().count, 1);

    serve_big.store(true, std::sync::atomic::Ordering::Release);
    let http_err = engine.providers().update("rp").await.unwrap_err();
    assert!(
        http_err.to_string().contains("length limit exceeded")
            && http_err.to_string().contains("128"),
        "{http_err}"
    );
    assert_eq!(find_budget_exceeded(&http_err).map(|b| b.limit), Some(128));
    assert_eq!(engine.providers().get("rp").unwrap().count, 1);

    let side_err = engine
        .providers()
        .side_load("rp", huge_rules)
        .await
        .unwrap_err();
    assert!(
        side_err.to_string().contains("length limit exceeded")
            && side_err.to_string().contains("128"),
        "{side_err}"
    );
    assert_eq!(find_budget_exceeded(&side_err).map(|b| b.limit), Some(128));
    assert_eq!(engine.providers().get("rp").unwrap().count, 1);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unconfigured_rule_provider_over_64_mib_keeps_old_disk_emits_failed_and_cleans_temps() {
    concord_test_support::in_test_process(
        "engine::fetch_tests::unconfigured_rule_provider_over_64_mib_keeps_old_disk_emits_failed_and_cleans_temps",
        exercise_oversized_rule_cache_warning(),
    )
    .await;
}

async fn exercise_oversized_rule_cache_warning() {
    use concord_common::budget::DEFAULT_RESOURCE_LIMIT;
    use concord_common::{CoreEvent, EventSink, ResourcePhase};
    use concord_config::{LoadOptions, load_str};
    use concord_platform::HomeDir;
    use concord_rules::{RuleSetStore, geo::GeoStore};

    struct StreamAfterFirst(std::sync::atomic::AtomicBool);

    #[async_trait::async_trait]
    impl Fetcher for StreamAfterFirst {
        async fn get_into(
            &self,
            _request: FetchRequest,
            sink: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
        ) -> Result<FetchHead, FetchError> {
            if !self.0.load(std::sync::atomic::Ordering::SeqCst) {
                sink.write_all(b"payload:\n  - kept.example\n")
                    .await
                    .map_err(FetchError::from_io)?;
            } else {
                let chunk = vec![b'r'; 64 * 1024];
                let mut left = DEFAULT_RESOURCE_LIMIT + 1;
                while left > 0 {
                    let take = usize::try_from(left.min(chunk.len() as u64)).unwrap();
                    sink.write_all(&chunk[..take])
                        .await
                        .map_err(FetchError::from_io)?;
                    left -= take as u64;
                }
            }
            Ok(FetchHead {
                status: 200,
                headers: Vec::new(),
            })
        }
    }

    struct Events(Mutex<Vec<ResourcePhase>>);
    impl EventSink for Events {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: CoreEvent) {
            if let CoreEvent::Resource(update) = event {
                lock(&self.0).push(update.phase);
            }
        }
    }

    let profile = load_str(
        "rule-providers:\n\
         \x20 rp:\n\
         \x20   type: http\n\
         \x20   behavior: domain\n\
         \x20   format: yaml\n\
         \x20   url: http://rules.test/list.yaml\n\
         \x20   path: rules/rp.yaml\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        &LoadOptions::default(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let events = Arc::new(Events(Mutex::new(Vec::new())));
    let sink: Arc<dyn EventSink> = events.clone();
    let route = Arc::new(crate::route::RouteCounters::new(sink.clone()));
    let geo_store = Arc::new(GeoStore::new(dir.path()));
    let geo = crate::resources::GeoUpdater::new(
        geo_store,
        sink.clone(),
        route.clone(),
        tokio_util::task::TaskTracker::new(),
    );
    geo.set_home(home.clone());
    let fetcher = Arc::new(StreamAfterFirst(std::sync::atomic::AtomicBool::new(false)));
    let store = Arc::new(RuleSetStore::new());
    let providers = crate::resources::RuleProviders::new(
        profile.rule_providers,
        &store,
        &geo,
        home.clone(),
        fetcher.clone(),
        sink,
        route,
    )
    .unwrap();

    #[derive(Clone, Default)]
    struct WarnCapture(Arc<Mutex<Vec<String>>>);
    impl tracing::Subscriber for WarnCapture {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() <= tracing::Level::WARN
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Msg(String);
            impl tracing::field::Visit for Msg {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut msg = Msg(String::new());
            event.record(&mut msg);
            if !msg.0.is_empty() {
                lock(&self.0).push(msg.0);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    let rp = providers.get("rp").unwrap().clone();
    // Initial load with oversized disk cache warns and falls back to network fetch.
    let disk_path = dir.path().join("rules/rp.yaml");
    std::fs::create_dir_all(disk_path.parent().unwrap()).unwrap();
    let big_cache = std::fs::File::create(&disk_path).unwrap();
    big_cache.set_len(DEFAULT_RESOURCE_LIMIT + 1).unwrap();
    drop(big_cache);
    let warns = WarnCapture::default();
    tracing::subscriber::set_global_default(warns.clone()).unwrap();
    providers.initial(&rp).await.unwrap();
    assert!(
        lock(&warns.0).iter().any(|m| {
            m.contains("local cache unusable") && m.contains(&DEFAULT_RESOURCE_LIMIT.to_string())
        }),
        "expected oversized rule cache warning, got {:?}",
        lock(&warns.0)
    );
    let disk_before = std::fs::read(&disk_path).unwrap();
    assert_eq!(rp.handle.count(), 1);

    fetcher.0.store(true, std::sync::atomic::Ordering::SeqCst);
    let err = providers
        .reported(&rp, providers.pull(&rp))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("length limit exceeded")
            && err
                .to_string()
                .contains(&DEFAULT_RESOURCE_LIMIT.to_string()),
        "{err}"
    );
    assert_eq!(
        find_budget_exceeded(&err).map(|b| b.limit),
        Some(DEFAULT_RESOURCE_LIMIT)
    );
    assert_eq!(rp.handle.count(), 1);
    assert_eq!(std::fs::read(&disk_path).unwrap(), disk_before);
    let seen = lock(&events.0).clone();
    assert!(
        seen.iter().any(|p| matches!(p, ResourcePhase::Failed(msg) if msg.contains(&DEFAULT_RESOURCE_LIMIT.to_string()))),
        "expected Failed event with 64 MiB limit, got {seen:?}"
    );
    let temps: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(temps.is_empty(), "leftover temps: {temps:?}");

    // side_load over limit also routes through reported() and emits ResourcePhase::Failed.
    let before_events = lock(&events.0).len();
    let side_err = providers
        .side_load(&rp, vec![b's'; (DEFAULT_RESOURCE_LIMIT + 1) as usize])
        .await
        .unwrap_err();
    assert!(
        side_err
            .to_string()
            .contains(&DEFAULT_RESOURCE_LIMIT.to_string()),
        "{side_err}"
    );
    assert_eq!(
        find_budget_exceeded(&side_err).map(|b| b.limit),
        Some(DEFAULT_RESOURCE_LIMIT)
    );
    let side_events = lock(&events.0)[before_events..].to_vec();
    assert!(
        side_events.iter().any(|p| matches!(p, ResourcePhase::Failed(msg) if msg.contains(&DEFAULT_RESOURCE_LIMIT.to_string()))),
        "expected Failed event for oversized rule side_load, got {side_events:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compile_rule_set_remote_oversized_mrs_returns_limit_error_and_preserves_existing_file() {
    use concord_common::budget::{BudgetExceeded, DEFAULT_MRS_INFLATE_LIMIT};
    use concord_rules::CompileSetError;

    // Valid zstd frame header with 1 KiB window (fits easily) and declared content_size = 128 MiB + 1.
    let mut oversized_mrs = vec![0x28, 0xB5, 0x2F, 0xFD, 0x80, 0x00];
    oversized_mrs.extend_from_slice(&((DEFAULT_MRS_INFLATE_LIMIT + 1) as u32).to_le_bytes());
    let (port, _) = server(BTreeMap::from([(
        "/big.mrs",
        reply("200 OK", "", &oversized_mrs),
    )]))
    .await;
    let (engine, _, home) = running(PROFILE).await;
    let dest = home.path().join("providers").join("rules").join("bigset");
    std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
    std::fs::write(&dest, b"kept-existing-rules").unwrap();

    let url = format!("http://127.0.0.1:{port}/big.mrs");
    let err = engine.compile_rule_set("bigset", &url).await.unwrap_err();
    assert!(
        matches!(
            err,
            crate::Failure::RuleSet(CompileSetError::Budget(BudgetExceeded {
                limit: DEFAULT_MRS_INFLATE_LIMIT,
                ..
            }))
        ),
        "expected CompileSetError::Budget with 128 MiB limit, got {err:?}"
    );
    assert!(
        err.to_string()
            .contains(&DEFAULT_MRS_INFLATE_LIMIT.to_string()),
        "{err}"
    );
    let compile_src = std::error::Error::source(&err).expect("CompileSetError source");
    assert!(
        std::error::Error::source(compile_src)
            .and_then(|s| s.downcast_ref::<BudgetExceeded>())
            .is_some(),
        "expected BudgetExceeded in Error::source() chain"
    );
    assert_eq!(std::fs::read(&dest).unwrap(), b"kept-existing-rules");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rule_provider_mrs_and_file_budget_errors_preserve_error_source_chain() {
    use concord_common::budget::{BudgetExceeded, DEFAULT_RESOURCE_LIMIT};

    // Valid zstd header with 1 KiB window (<= size-limit 2048!) and declared content_size = 2049,
    // so the frame passes the window cap and specifically hits the declared content_size check.
    let mut oversized_mrs = vec![0x28, 0xB5, 0x2F, 0xFD, 0x80, 0x00];
    oversized_mrs.extend_from_slice(&2049u32.to_le_bytes());
    let (port, _) = server(BTreeMap::from([(
        "/list.mrs",
        reply("200 OK", "", &oversized_mrs),
    )]))
    .await;

    let profile = format!(
        "proxy-providers:\n\
         \x20 pp:\n\
         \x20   type: http\n\
         \x20   url: http://127.0.0.1:{port}/list.mrs\n\
         \x20   size-limit: 2048\n\
         rule-providers:\n\
         \x20 mrs_rp:\n\
         \x20   type: http\n\
         \x20   behavior: domain\n\
         \x20   format: mrs\n\
         \x20   url: http://127.0.0.1:{port}/list.mrs\n\
         \x20   size-limit: 2048\n\
         \x20 file_rp:\n\
         \x20   type: file\n\
         \x20   behavior: domain\n\
         \x20   format: text\n\
         \x20   path: rules/huge.txt\n\
         rules:\n\
         \x20 - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve\n\
         \x20 - MATCH,DIRECT\n"
    );
    let (engine, _, home) = running(&profile).await;

    // 1. Host Failure from .mrs rule provider update preserves BudgetExceeded with attempted=2049.
    let mrs_err = engine.providers().update("mrs_rp").await.unwrap_err();
    assert_eq!(
        find_budget_exceeded(&mrs_err),
        Some(BudgetExceeded {
            limit: 2048,
            attempted: 2049,
        }),
        "{mrs_err}"
    );

    // 2. Host Failure from file rule provider update preserves DEFAULT_RESOURCE_LIMIT source.
    let huge = home.path().join("rules/huge.txt");
    std::fs::create_dir_all(huge.parent().unwrap()).unwrap();
    std::fs::File::create(&huge)
        .unwrap()
        .set_len(DEFAULT_RESOURCE_LIMIT + 1)
        .unwrap();
    let file_err = engine.providers().update("file_rp").await.unwrap_err();
    assert_eq!(
        find_budget_exceeded(&file_err).map(|b| b.limit),
        Some(DEFAULT_RESOURCE_LIMIT),
        "{file_err}"
    );

    // 3. Host Failure from both rule and proxy side_load preserves BudgetExceeded source.
    let rule_side_err = engine
        .providers()
        .side_load("mrs_rp", "x".repeat(2049))
        .await
        .unwrap_err();
    assert_eq!(
        find_budget_exceeded(&rule_side_err),
        Some(BudgetExceeded {
            limit: 2048,
            attempted: 2049,
        }),
        "{rule_side_err}"
    );

    let proxy_side_err = engine
        .providers()
        .side_load("pp", "x".repeat(2049))
        .await
        .unwrap_err();
    assert_eq!(
        find_budget_exceeded(&proxy_side_err),
        Some(BudgetExceeded {
            limit: 2048,
            attempted: 2049,
        }),
        "{proxy_side_err}"
    );

    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_apply_rejection_preserves_budget_exceeded_source() {
    use concord_common::budget::{BudgetExceeded, DEFAULT_GEO_LIMIT};

    let (engine, _, home) = running(PROFILE).await;

    // 1. Direct ConfigRejected preserves a top-level BudgetExceeded source without skipping it.
    let direct = crate::Failure::config_rejected(BudgetExceeded {
        limit: 7,
        attempted: 8,
    });
    assert_eq!(
        find_budget_exceeded(&direct),
        Some(BudgetExceeded {
            limit: 7,
            attempted: 8,
        })
    );

    // 2. Host apply rejection on over-budget GeoSite.dat (CompileError::Geo -> GeoError -> DatError -> BudgetExceeded).
    let config_path = home.path().join("config.yaml");
    std::fs::write(
        &config_path,
        "rules:\n  - GEOSITE,cn,DIRECT\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    std::fs::File::create(home.path().join("GeoSite.dat"))
        .unwrap()
        .set_len(DEFAULT_GEO_LIMIT + 1)
        .unwrap();
    let geo_err = engine
        .setup(crate::SetupRequest {
            source: crate::ProfileSource::Working,
            selected: Default::default(),
            options: Default::default(),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(geo_err, crate::Failure::ConfigRejected { .. }),
        "expected ConfigRejected, got {geo_err:?}"
    );
    assert!(
        geo_err.to_string().contains("length limit exceeded"),
        "{geo_err}"
    );
    assert_eq!(
        find_budget_exceeded(&geo_err),
        Some(BudgetExceeded {
            limit: DEFAULT_GEO_LIMIT,
            attempted: DEFAULT_GEO_LIMIT + 1,
        }),
        "{geo_err}"
    );

    engine.shutdown().await;
}
