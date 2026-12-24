#![allow(
    clippy::disallowed_methods,
    reason = "tests connect to local loopback realm server directly"
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use concord_common::serve::{InboundCx, Peer, StreamService};
use concord_common::{
    BoxStream, ClockOffset, FlowHandler, FlowMeta, Tasks, UdpFlow, UdpPayload, UdpReply,
};
use concord_config::listener::{Hysteria2RealmServer, ListenerKind, TcpSecurity, VmessServer};
use concord_platform::HomeDir;
use futures_util::{FutureExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot::error::TryRecvError;

use super::state::{
    EVENTS_BUFFER, MAX_PENDING, PendingConnect, RealmState, SESSION_TTL, Subscription,
    extract_client_ip,
};
use super::*;
use crate::server::{Carried, Keep, ServerEnv};

struct NoopHandler;

impl FlowHandler for NoopHandler {
    fn handle_tcp(&self, _meta: FlowMeta, _stream: BoxStream) {}
    fn handle_udp(&self, _flow: UdpFlow<'_>, _payload: UdpPayload<'_>, _reply: &Arc<dyn UdpReply>) {
    }
}

async fn start_realm(
    cfg: Hysteria2RealmServer,
) -> (SocketAddr, Arc<Realm>, CancellationToken, Tasks) {
    let tmp = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(tmp.path().to_path_buf()));
    let stop = CancellationToken::new();
    let tasks = crate::testing::test_tasks().with_stop(stop.clone());
    let mut carried = Carried::default();
    let clock = Arc::new(ClockOffset::default());
    let keep = Keep::Named("realm-test".into());
    let env = ServerEnv {
        home: &home,
        tasks: &tasks,
        keep: &keep,
        installed: &Carried::default(),
        carried: &mut carried,
        clock: &clock,
        resolver: None,
        trust: None,
    };
    let mut kept = Kept::default();
    let realm = Realm::new(&cfg, &mut kept, &env).unwrap();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let cx = Arc::new(InboundCx {
        name: "realm-test".into(),
        special: None,
        handler: Arc::new(NoopHandler),
        tasks: tasks.clone(),
    });
    let svc = realm.clone();
    let accept_tasks = tasks.clone();
    tasks.spawn(async move {
        while let Ok((stream, src)) = listener.accept().await {
            let peer = Peer { src, local: addr };
            let svc = svc.clone();
            let cx = cx.clone();
            accept_tasks.spawn(async move {
                svc.serve(stream, peer, cx).await;
            });
        }
    });
    (addr, realm, stop, tasks)
}

async fn http_req(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut raw = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    stream.write_all(raw.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    stream.flush().await.unwrap();
    let mut resp = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => resp.extend_from_slice(&chunk[..n]),
            Err(err)
                if !resp.is_empty()
                    && matches!(
                        err.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ) =>
            {
                break;
            }
            Err(err) => panic!("http_req read failed: {err}"),
        }
    }
    let text = String::from_utf8_lossy(&resp).into_owned();
    let (head, body_part) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, body_part.to_owned())
}

fn base_cfg(token: &str) -> Hysteria2RealmServer {
    Hysteria2RealmServer {
        token: token.into(),
        max_realms: 65_536,
        max_realms_per_ip: 4,
        trusted_proxy_header: String::new(),
        realm_name_pattern: "^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$".into(),
        tls: None,
    }
}

#[tokio::test]
async fn full_rendezvous_lifecycle_sse_connect_and_deregister() {
    let (addr, realm, stop, _tasks) = start_realm(base_cfg("secret-token")).await;
    let auth = [("Authorization", "Bearer secret-token")];

    // Register
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/my-realm",
        &auth,
        br#"{"addresses":["203.0.113.10:4000"]}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let reg: Value = serde_json::from_str(&body).unwrap();
    let session_id = reg["session_id"].as_str().unwrap().to_owned();
    assert_eq!(reg["ttl"].as_u64(), Some(60));
    let sess_auth_val = format!("Bearer {session_id}");
    let sess_auth = [("Authorization", sess_auth_val.as_str())];

    // Open SSE stream
    let mut sse = TcpStream::connect(addr).await.unwrap();
    let sse_req = format!(
        "GET /v1/my-realm/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {session_id}\r\n\r\n"
    );
    sse.write_all(sse_req.as_bytes()).await.unwrap();
    let mut buf = [0u8; 4096];
    let n = tokio::time::timeout(Duration::from_secs(5), sse.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let head = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
    assert!(head.contains("200 OK"), "{head}");
    assert!(head.contains("text/event-stream"), "{head}");

    // Heartbeat pushes heartbeat_ack over SSE
    let (status, body) = http_req(addr, "POST", "/v1/my-realm/heartbeat", &sess_auth, b"").await;
    assert_eq!(status, 200, "{body}");
    let n = tokio::time::timeout(Duration::from_secs(5), sse.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let ev = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
    assert!(ev.contains("event: heartbeat_ack"), "{ev}");

    // Client connect -> server receives punch SSE -> server responds with fresh address
    let nonce = "0123456789abcdef0123456789abcdef";
    let obfs = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    let connect_body = json!({
        "addresses": ["198.51.100.2:5000"],
        "nonce": nonce,
        "obfs": obfs,
    })
    .to_string();
    let connect_task = tokio::spawn(async move {
        http_req(
            addr,
            "POST",
            "/v1/my-realm/connect",
            &[("Authorization", "Bearer secret-token")],
            connect_body.as_bytes(),
        )
        .await
    });

    let n = tokio::time::timeout(Duration::from_secs(5), sse.read(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let punch = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
    assert!(punch.contains("event: punch"), "{punch}");
    assert!(punch.contains(nonce), "{punch}");

    let (status, body) = http_req(
        addr,
        "POST",
        &format!("/v1/my-realm/connects/{nonce}"),
        &sess_auth,
        br#"{"addresses":["203.0.113.10:4999"]}"#,
    )
    .await;
    assert_eq!(status, 204, "{body}");

    let (status, body) = connect_task.await.unwrap();
    assert_eq!(status, 200, "{body}");
    let resp: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp["addresses"], json!(["203.0.113.10:4999"]));
    assert_eq!(resp["nonce"], json!(nonce));
    assert_eq!(resp["obfs"], json!(obfs));

    // Deregister ends the active SSE stream immediately (chunked terminator 0\r\n\r\n).
    let (status, _) = http_req(addr, "DELETE", "/v1/my-realm", &sess_auth, b"").await;
    assert_eq!(status, 204);
    let n = tokio::time::timeout(Duration::from_secs(5), sse.read(&mut buf))
        .await
        .expect("SSE did not finish on deregister")
        .unwrap();
    let end = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
    assert!(n == 0 || end.contains("0\r\n\r\n"), "{end:?}");

    drop(realm);
    stop.cancel();
}

#[tokio::test]
async fn limits_auth_validation_and_oversized_body() {
    let mut cfg = base_cfg("tok");
    cfg.max_realms = 2;
    cfg.max_realms_per_ip = 1;
    cfg.trusted_proxy_header = "X-Forwarded-For".into();
    let (addr, realm, stop, _tasks) = start_realm(cfg).await;

    // Wrong token -> 401
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/r1",
        &[("Authorization", "Bearer wrong")],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 401);
    assert!(body.contains("invalid_token"), "{body}");

    // Oversized body (> 4 KiB) -> 400
    let huge = format!(
        r#"{{"addresses":["1.2.3.4:1000"],"pad":"{}"}}"#,
        "x".repeat(5000)
    );
    let (status, _) = http_req(
        addr,
        "POST",
        "/v1/r1",
        &[("Authorization", "Bearer tok")],
        huge.as_bytes(),
    )
    .await;
    assert_eq!(status, 400);

    // Invalid realm name -> 400; unknown path -> 404; wrong method -> 405
    let (status, _) = http_req(
        addr,
        "POST",
        "/v1/-bad",
        &[("Authorization", "Bearer tok")],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 400);
    let (status, body) = http_req(addr, "GET", "/v2/unknown", &[], b"").await;
    assert_eq!(status, 404);
    assert!(body.contains("not_found"), "{body}");
    let (status, _) = http_req(addr, "PUT", "/v1/r1", &[], b"").await;
    assert_eq!(status, 405);

    // Register r1 from IP A -> 200; duplicate realm -> 409; second realm from IP A -> 429 ip_limit
    let (status, _) = http_req(
        addr,
        "POST",
        "/v1/r1",
        &[
            ("Authorization", "Bearer tok"),
            ("X-Forwarded-For", "10.0.0.1, 10.0.0.9"),
        ],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 200);
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/r1",
        &[
            ("Authorization", "Bearer tok"),
            ("X-Forwarded-For", "10.0.0.2"),
        ],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 409);
    assert!(body.contains("realm_taken"), "{body}");
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/r2",
        &[
            ("Authorization", "Bearer tok"),
            ("X-Forwarded-For", "10.0.0.1"),
        ],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 429);
    assert!(body.contains("ip_limit_reached"), "{body}");

    // Register r2 from IP B -> 200; r3 from IP C -> 429 global limit
    let (status, _) = http_req(
        addr,
        "POST",
        "/v1/r2",
        &[
            ("Authorization", "Bearer tok"),
            ("X-Forwarded-For", "10.0.0.2"),
        ],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 200);
    let (status, body) = http_req(
        addr,
        "POST",
        "/v1/r3",
        &[
            ("Authorization", "Bearer tok"),
            ("X-Forwarded-For", "10.0.0.3"),
        ],
        br#"{"addresses":["1.2.3.4:1000"]}"#,
    )
    .await;
    assert_eq!(status, 429);
    assert!(body.contains("realm_limit_reached"), "{body}");

    drop(realm);
    stop.cancel();
}

fn settings(max_realms_per_ip: usize) -> Hysteria2RealmServer {
    Hysteria2RealmServer {
        max_realms: 10,
        max_realms_per_ip,
        realm_name_pattern: "^[a-z0-9]+$".into(),
        ..base_cfg("tok")
    }
}

fn state_with(max_realms_per_ip: usize) -> Arc<RealmState> {
    Arc::new(RealmState::new(settings(max_realms_per_ip)).unwrap())
}

fn addrs(addr: &str) -> Vec<String> {
    vec![addr.to_owned()]
}

fn register(state: &RealmState, realm: &str, now: Instant) -> String {
    state
        .register(realm.into(), addrs("1.2.3.4:1000"), "10.0.0.1".into(), now)
        .unwrap()
}

fn nonce(i: usize) -> String {
    format!("{i:032x}")
}

fn connect(
    state: &Arc<RealmState>,
    realm: &str,
    nonce: &str,
    now: Instant,
) -> Result<PendingConnect, RealmError> {
    state.start_connect(realm, addrs("1.2.3.5:2000"), nonce, &"a".repeat(64), now)
}

/// `None` while the stream has nothing to give, `Some(None)` once it has ended.
fn poll_kind(events: &mut Subscription) -> Option<Option<&'static str>> {
    events
        .next()
        .now_or_never()
        .map(|event| event.map(|event| event.kind))
}

const TOO_MANY: RealmError = RealmError::RateLimited("too many in-flight connect attempts");

#[test]
fn state_bounds_pending_events_and_reaps_expired_sessions() {
    let state = state_with(1);
    let now = Instant::now();
    let sid = register(&state, "r1", now);

    let mut events = state.subscribe("r1", &sid, now).unwrap();
    let mut attempts = Vec::new();
    for i in 0..MAX_PENDING {
        attempts.push(connect(&state, "r1", &nonce(i), now).unwrap());
        assert_eq!(poll_kind(&mut events), Some(Some("punch")));
    }
    assert_eq!(connect(&state, "r1", &nonce(99), now).err(), Some(TOO_MANY));

    // A heartbeat moves the deadline, so the first one passing removes nothing.
    let renewed = now + Duration::from_secs(30);
    state.heartbeat("r1", &sid, None, renewed).unwrap();
    let past_first = now + SESSION_TTL + Duration::from_secs(1);
    state.reap_expired(past_first);
    assert_eq!(state.authorize("r1", &sid, past_first), Ok(()));

    // Reaping past SESSION_TTL frees both realm and IP quota.
    let past_renewed = renewed + SESSION_TTL + Duration::from_secs(1);
    state.reap_expired(past_renewed);
    register(&state, "r1", past_renewed);
}

#[test]
fn an_empty_configured_token_admits_nobody() {
    let state = RealmState::new(Hysteria2RealmServer {
        token: String::new(),
        ..settings(1)
    })
    .unwrap();
    assert!(!state.check_realm_token(""));
}

#[test]
fn a_session_token_only_acts_on_its_own_unexpired_realm() {
    let state = state_with(4);
    let now = Instant::now();
    let first = register(&state, "r1", now);
    register(&state, "r2", now);
    let refused = Err(RealmError::InvalidSessionToken);
    assert_eq!(state.authorize("r2", &first, now), refused);
    assert_eq!(state.authorize("r1", "", now), refused);

    let deadline = now + SESSION_TTL;
    assert_eq!(state.authorize("r1", &first, deadline), Ok(()));
    let late = deadline + Duration::from_nanos(1);
    assert_eq!(state.authorize("r1", &first, late), refused);
    assert_eq!(state.deregister("r1", &first, late), refused);
    assert_eq!(
        state.subscribe("r1", &first, late).err(),
        Some(RealmError::InvalidSessionToken)
    );
    assert_eq!(
        connect(&state, "r1", &nonce(0), late).err(),
        Some(RealmError::RealmNotFound)
    );
    // A request admitted before the deadline still renews a session not yet reaped.
    assert_eq!(state.heartbeat("r1", &first, None, late), Ok(()));
}

#[test]
fn deregistering_returns_the_name_and_ip_quota_once() {
    let state = state_with(1);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    assert_eq!(
        state.register("r2".into(), addrs("1.2.3.4:1"), "10.0.0.1".into(), now),
        Err(RealmError::IpLimit)
    );
    assert_eq!(state.deregister("r1", &sid, now), Ok(()));
    assert_eq!(
        state.deregister("r1", &sid, now),
        Err(RealmError::InvalidSessionToken)
    );
    register(&state, "r1", now);
}

#[test]
fn a_full_event_buffer_rejects_connect_without_keeping_the_nonce() {
    let state = state_with(4);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    for _ in 0..EVENTS_BUFFER {
        state.heartbeat("r1", &sid, None, now).unwrap();
    }
    assert_eq!(
        connect(&state, "r1", &nonce(0), now).err(),
        Some(RealmError::RateLimited("server event buffer full"))
    );
    let mut events = state.subscribe("r1", &sid, now).unwrap();
    assert_eq!(poll_kind(&mut events), Some(Some("heartbeat_ack")));
    assert!(connect(&state, "r1", &nonce(0), now).is_ok());
}

#[test]
fn dropping_a_connect_frees_its_nonce() {
    let state = state_with(4);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    let mut first = connect(&state, "r1", &nonce(0), now).unwrap();
    assert_eq!(connect(&state, "r1", &nonce(0), now).err(), Some(TOO_MANY));
    state
        .deliver_pending("r1", &sid, &nonce(0), addrs("9.9.9.9:9"))
        .unwrap();
    assert_eq!(first.reply.try_recv(), Ok(addrs("9.9.9.9:9")));
    drop(first);

    drop(connect(&state, "r1", &nonce(0), now).unwrap());
    assert_eq!(
        state.deliver_pending("r1", &sid, &nonce(0), addrs("9.9.9.9:9")),
        Err(RealmError::AttemptNotFound)
    );
    drop(connect(&state, "r1", &nonce(0), now).unwrap());
    assert!(connect(&state, "r1", &nonce(0), now).is_ok());
}

#[test]
fn an_answered_connect_leaves_the_next_attempt_on_its_nonce_waiting() {
    let state = state_with(4);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    let answer = || state.deliver_pending("r1", &sid, &nonce(0), addrs("9.9.9.9:9"));
    let first = connect(&state, "r1", &nonce(0), now).unwrap();
    answer().unwrap();
    let mut second = connect(&state, "r1", &nonce(0), now).unwrap();
    drop(first);
    answer().unwrap();
    assert_eq!(second.reply.try_recv(), Ok(addrs("9.9.9.9:9")));
}

#[test]
fn removing_a_session_ends_its_stream_and_waiting_connect() {
    type Remove = fn(&RealmState, &str, Instant);
    let removals: [Remove; 3] = [
        |state, sid, now| state.deregister("r1", sid, now).unwrap(),
        |state, _, now| state.reap_expired(now + SESSION_TTL + Duration::from_secs(1)),
        |state, _, _| state.close_all(),
    ];
    for remove in removals {
        let state = state_with(4);
        let now = Instant::now();
        let sid = register(&state, "r1", now);
        let mut events = state.subscribe("r1", &sid, now).unwrap();
        let mut attempt = connect(&state, "r1", &nonce(0), now).unwrap();
        remove(&state, &sid, now);
        // The punch still buffered is not delivered.
        assert_eq!(poll_kind(&mut events), Some(None));
        assert_eq!(attempt.reply.try_recv(), Err(TryRecvError::Closed));
        assert_eq!(
            state.authorize("r1", &sid, now),
            Err(RealmError::InvalidSessionToken)
        );
    }
}

#[test]
fn a_delivered_answer_survives_the_removal_of_its_session() {
    let state = state_with(4);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    let mut attempt = connect(&state, "r1", &nonce(0), now).unwrap();
    state
        .deliver_pending("r1", &sid, &nonce(0), addrs("9.9.9.9:9"))
        .unwrap();
    state.deregister("r1", &sid, now).unwrap();
    assert_eq!(attempt.reply.try_recv(), Ok(addrs("9.9.9.9:9")));
}

#[test]
fn stale_handles_leave_a_successor_session_alone() {
    let state = state_with(4);
    let now = Instant::now();
    let old = register(&state, "r1", now);
    let old_events = state.subscribe("r1", &old, now).unwrap();
    let old_attempt = connect(&state, "r1", &nonce(0), now).unwrap();
    state.deregister("r1", &old, now).unwrap();

    let new = register(&state, "r1", now);
    let mut events = state.subscribe("r1", &new, now).unwrap();
    let mut attempt = connect(&state, "r1", &nonce(0), now).unwrap();
    assert_eq!(
        state.heartbeat("r1", &old, None, now),
        Err(RealmError::InvalidSessionToken)
    );
    assert_eq!(
        state.deliver_pending("r1", &old, &nonce(0), addrs("6.6.6.6:6")),
        Err(RealmError::AttemptNotFound)
    );
    assert_eq!(
        state.deregister("r1", &old, now),
        Err(RealmError::InvalidSessionToken)
    );
    drop(old_attempt);
    drop(old_events);

    state
        .deliver_pending("r1", &new, &nonce(0), addrs("9.9.9.9:9"))
        .unwrap();
    assert_eq!(attempt.reply.try_recv(), Ok(addrs("9.9.9.9:9")));
    assert_eq!(poll_kind(&mut events), Some(Some("punch")));
    assert_eq!(poll_kind(&mut events), None);
}

fn serve_duplex(state: &Arc<RealmState>) -> DuplexStream {
    let (client, server) = tokio::io::duplex(16 << 10);
    let remote = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9));
    tokio::spawn(serve_conn(
        server,
        remote,
        state.clone(),
        CancellationToken::new(),
    ));
    client
}

async fn send_post(
    state: &Arc<RealmState>,
    path: &str,
    headers: &str,
    content_length: usize,
    body: &str,
) -> DuplexStream {
    let mut conn = serve_duplex(state);
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: realm\r\nConnection: close\r\n{headers}Content-Length: {content_length}\r\n\r\n{body}"
    );
    conn.write_all(request.as_bytes()).await.unwrap();
    conn
}

async fn read_response(mut conn: DuplexStream) -> String {
    let mut response = String::new();
    conn.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test(start_paused = true)]
async fn every_endpoint_with_a_body_authenticates_before_reading_it() {
    let state = state_with(4);
    register(&state, "r1", Instant::now());
    for path in [
        "/v1/r1".to_owned(),
        "/v1/r1/connect".to_owned(),
        "/v1/r1/heartbeat".to_owned(),
        format!("/v1/r1/connects/{}", nonce(0)),
    ] {
        let mut conn = send_post(&state, &path, "Authorization: Bearer wrong\r\n", 100, "").await;
        let mut head = [0u8; 12];
        tokio::time::timeout(Duration::from_secs(5), conn.read_exact(&mut head))
            .await
            .unwrap_or_else(|_| panic!("{path} waited for the body"))
            .unwrap();
        assert_eq!(&head, b"HTTP/1.1 401", "{path}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_body_is_decoded_by_type_as_mihomo_decodes_it() {
    let state = state_with(4);
    for (body, said) in [
        (r#"{"addresses":"1.2.3.4:1"}"#, "invalid json"),
        ("null", "at least one address required"),
        (r#"{"nonce":5}"#, "at least one address required"),
        (r#"[["203.0.113.1:443"]]"#, "invalid json"),
        (
            r#"{"addresses":[],"addresses":["203.0.113.1:443"]}"#,
            "session_id",
        ),
    ] {
        let auth = "Authorization: Bearer tok\r\n";
        let conn = send_post(&state, "/v1/r1", auth, body.len(), body).await;
        let response = read_response(conn).await;
        assert!(response.contains(said), "{body}: {response}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_retired_core_ends_a_request_still_sending_its_body() {
    let core = RealmCore {
        state: state_with(4),
        stop: CancellationToken::new(),
    };
    let (mut conn, server) = tokio::io::duplex(16 << 10);
    let remote = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 9));
    tokio::spawn(serve_conn(
        server,
        remote,
        core.state.clone(),
        core.stop.clone(),
    ));
    let body = r#"{"addresses":["203.0.113.1:443"]}"#;
    let head = format!(
        "POST /v1/r1 HTTP/1.1\r\nHost: realm\r\nConnection: close\r\nAuthorization: Bearer tok\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    conn.write_all(head.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(1)).await;
    drop(core);
    let _ = conn.write_all(body.as_bytes()).await;
    assert_eq!(read_response(conn).await, "");
}

#[tokio::test(start_paused = true)]
async fn deregister_and_events_refuse_a_wrong_token() {
    let state = state_with(4);
    let sid = register(&state, "r1", Instant::now());
    for line in ["DELETE /v1/r1", "GET /v1/r1/events"] {
        let mut conn = serve_duplex(&state);
        let request = format!(
            "{line} HTTP/1.1\r\nHost: realm\r\nConnection: close\r\nAuthorization: Bearer wrong\r\n\r\n"
        );
        conn.write_all(request.as_bytes()).await.unwrap();
        let mut head = [0u8; 12];
        conn.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 401", "{line}");
    }
    assert_eq!(state.authorize("r1", &sid, Instant::now()), Ok(()));
}

#[tokio::test(start_paused = true)]
async fn a_request_head_that_stays_unfinished_closes_the_connection() {
    let state = state_with(4);
    let mut conn = serve_duplex(&state);
    conn.write_all(b"POST /v1/r1 HTTP/1.1\r\nHost: realm\r\n")
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    let mut response = Vec::new();
    tokio::time::timeout(READ_HEADER_TIMEOUT * 2, conn.read_to_end(&mut response))
        .await
        .expect("the head was awaited past its bound")
        .unwrap();
    assert_eq!(started.elapsed(), READ_HEADER_TIMEOUT);
}

#[tokio::test(start_paused = true)]
async fn the_ip_quota_ignores_a_header_that_is_not_configured_or_not_an_address() {
    let state = state_with(1);
    let body = r#"{"addresses":["1.2.3.4:1000"]}"#;
    let mut responses = Vec::new();
    for (path, forwarded) in [("/v1/r1", "10.0.0.1"), ("/v1/r2", "10.0.0.2")] {
        let headers = format!("Authorization: Bearer tok\r\nX-Forwarded-For: {forwarded}\r\n");
        let conn = send_post(&state, path, &headers, body.len(), body).await;
        responses.push(read_response(conn).await);
    }
    assert!(responses[0].starts_with("HTTP/1.1 200"), "{responses:?}");
    assert!(responses[1].contains("ip_limit_reached"), "{responses:?}");

    let remote: SocketAddr = "[::ffff:192.0.2.7]:5".parse().unwrap();
    assert_eq!(extract_client_ip(Some("unknown"), remote), "192.0.2.7");
}

/// Registers `r1`, sends a connect for it and returns once the punch has gone out.
async fn waiting_connect(state: &Arc<RealmState>) -> (String, DuplexStream) {
    let now = Instant::now();
    let sid = register(state, "r1", now);
    let mut events = state.subscribe("r1", &sid, now).unwrap();
    let body = json!({
        "addresses": ["198.51.100.2:5000"],
        "nonce": nonce(7),
        "obfs": "b".repeat(64),
    })
    .to_string();
    let conn = send_post(
        state,
        "/v1/r1/connect",
        "Authorization: Bearer tok\r\n",
        body.len(),
        &body,
    )
    .await;
    assert_eq!(events.next().await.map(|event| event.kind), Some("punch"));
    (sid, conn)
}

#[tokio::test(start_paused = true)]
async fn connect_timeout_returns_the_starting_addresses() {
    let state = state_with(4);
    let (sid, conn) = waiting_connect(&state).await;
    let started = tokio::time::Instant::now();
    state
        .heartbeat("r1", &sid, Some(addrs("5.6.7.8:9")), Instant::now())
        .unwrap();
    let response = read_response(conn).await;
    assert_eq!(started.elapsed(), CONNECT_TIMEOUT);
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        body,
        json!({ "addresses": ["1.2.3.4:1000"], "nonce": nonce(7), "obfs": "b".repeat(64) })
    );
}

#[tokio::test(start_paused = true)]
async fn a_waiting_connect_answers_404_once_the_session_is_removed() {
    let state = state_with(4);
    let (sid, conn) = waiting_connect(&state).await;
    let started = tokio::time::Instant::now();
    state.deregister("r1", &sid, Instant::now()).unwrap();
    let response = read_response(conn).await;
    assert_eq!(started.elapsed(), Duration::ZERO);
    assert!(response.starts_with("HTTP/1.1 404"), "{response}");
    assert!(response.contains("realm_not_found"), "{response}");
}

#[tokio::test]
async fn tls_http1_serves_register_without_alpn() {
    use concord_config::listener::{ClientAuth, ServerTls, TcpTls};

    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let mut cfg = base_cfg("tls-tok");
    cfg.tls = Some(TcpTls {
        tls: ServerTls {
            certificate: made.cert.pem(),
            private_key: made.signing_key.serialize_pem(),
            client_auth: ClientAuth::None,
            client_auth_cert: String::new(),
        },
        ech_key: String::new(),
    });
    let (addr, realm, stop, _tasks) = start_realm(cfg).await;

    let mut roots = rustls::RootCertStore::empty();
    roots.add(made.cert.der().clone()).unwrap();
    let mut client_cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let connector = tokio_rustls::TlsConnector::from(Arc::new(client_cfg));
    let tcp = TcpStream::connect(addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls = connector.connect(name, tcp).await.unwrap();
    assert_eq!(tls.get_ref().1.alpn_protocol(), None);

    let payload = br#"{"addresses":["203.0.113.9:443"]}"#;
    let raw_req = format!(
        "POST /v1/h1realm HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer tls-tok\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    tls.write_all(raw_req.as_bytes()).await.unwrap();
    tls.write_all(payload).await.unwrap();
    tls.flush().await.unwrap();
    let mut raw_resp = Vec::new();
    tls.read_to_end(&mut raw_resp).await.unwrap();
    let text = String::from_utf8(raw_resp).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head: {head}");
    assert!(
        head.contains("\r\nContent-Type: application/json\r\n"),
        "expected title-cased Content-Type header, got:\n{head}"
    );
    assert!(
        body.ends_with('\n'),
        "expected trailing newline matching Go json.Encoder, got: {body:?}"
    );
    let reg: Value = serde_json::from_str(body).unwrap();
    let sid = reg.get("session_id").and_then(Value::as_str).unwrap();

    let tcp = TcpStream::connect(addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls = connector.connect(name, tcp).await.unwrap();
    let del_req = format!(
        "DELETE /v1/h1realm HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {sid}\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(del_req.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    let mut del_resp = Vec::new();
    tls.read_to_end(&mut del_resp).await.unwrap();
    assert!(String::from_utf8_lossy(&del_resp).starts_with("HTTP/1.1 204 No Content\r\n"));

    drop(realm);
    stop.cancel();
}

#[tokio::test]
async fn tls_ech_serves_register_without_alpn() {
    use base64::Engine as _;
    use concord_config::listener::{ClientAuth, ServerTls, TcpTls};

    let made = rcgen::generate_simple_self_signed(vec![
        "localhost".to_owned(),
        "public.ech.test".to_owned(),
    ])
    .unwrap();
    let (ech_cfg, ech_pem) = concord_test_support::ech::FIRST;
    let ech_list = base64::engine::general_purpose::STANDARD
        .decode(ech_cfg)
        .unwrap();
    let mut cfg = base_cfg("tls-ech-tok");
    cfg.tls = Some(TcpTls {
        tls: ServerTls {
            certificate: made.cert.pem(),
            private_key: made.signing_key.serialize_pem(),
            client_auth: ClientAuth::None,
            client_auth_cert: String::new(),
        },
        ech_key: ech_pem.into(),
    });
    let (addr, realm, stop, _tasks) = start_realm(cfg).await;

    let tls_opts = concord_tls::TlsOptions {
        server_name: Some("localhost".into()),
        skip_cert_verify: true,
        alpn: vec!["h2".into(), "http/1.1".into()],
        ech_config_list: Some(ech_list),
        ..Default::default()
    };
    let trust = concord_tls::TrustStore::from_parts(vec![], b"", vec![]);
    let connector = concord_tls::TlsConnector::new(tls_opts, trust).unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let mut tls = connector.connect(Box::new(tcp), "localhost").await.unwrap();
    assert_eq!(tls.negotiated_alpn(), None);

    let payload = br#"{"addresses":["203.0.113.9:443"]}"#;
    let raw_req = format!(
        "POST /v1/echrealm HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer tls-ech-tok\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    tls.write_all(raw_req.as_bytes()).await.unwrap();
    tls.write_all(payload).await.unwrap();
    tls.flush().await.unwrap();
    let mut raw_resp = Vec::new();
    tls.read_to_end(&mut raw_resp).await.unwrap();
    let text = String::from_utf8(raw_resp).unwrap();
    let (head, _) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "head: {head}");

    drop(realm);
    stop.cancel();
}

#[tokio::test]
async fn kept_carries_state_when_unchanged_and_rebuilds_on_change() {
    let tmp = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(tmp.path().to_path_buf()));
    let stop = CancellationToken::new();
    let tasks = crate::testing::test_tasks().with_stop(stop.clone());
    let mut carried = Carried::default();
    let clock = Arc::new(ClockOffset::default());
    let keep = Keep::Named("realm-kept".into());
    let env = ServerEnv {
        home: &home,
        tasks: &tasks,
        keep: &keep,
        installed: &Carried::default(),
        carried: &mut carried,
        clock: &clock,
        resolver: None,
        trust: None,
    };
    let mut kept = Kept::default();
    let cfg = base_cfg("tok-1");
    let first = Realm::new(&cfg, &mut kept, &env).unwrap();
    let sid = first
        .core
        .state
        .register(
            "kept-realm".into(),
            vec!["203.0.113.1:443".into()],
            "10.0.0.1".into(),
            Instant::now(),
        )
        .unwrap();

    let second = Realm::new(&cfg, &mut kept, &env).unwrap();
    assert!(Arc::ptr_eq(&first.core, &second.core));
    drop(first);
    let old_state = second.core.state.clone();
    let old_stop = second.core.stop.clone();
    assert!(!old_stop.is_cancelled());
    let mut events = old_state
        .subscribe("kept-realm", &sid, Instant::now())
        .unwrap();

    let changed = base_cfg("tok-2");
    let third = Realm::new(&changed, &mut kept, &env).unwrap();
    assert!(!Arc::ptr_eq(&second.core, &third.core));
    assert_eq!(poll_kind(&mut events), None);
    drop(second);
    assert!(old_stop.is_cancelled());
    assert_eq!(poll_kind(&mut events), Some(None));
    assert_eq!(
        third
            .core
            .state
            .authorize("kept-realm", &sid, Instant::now()),
        Err(RealmError::InvalidSessionToken)
    );

    let capped = Hysteria2RealmServer {
        max_realms: 1,
        ..changed.clone()
    };
    let fourth = Realm::new(&capped, &mut kept, &env).unwrap();
    assert!(!Arc::ptr_eq(&third.core, &fourth.core));

    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let secured = Hysteria2RealmServer {
        tls: Some(concord_config::listener::TcpTls {
            tls: concord_config::listener::ServerTls {
                certificate: made.cert.pem(),
                private_key: made.signing_key.serialize_pem(),
                client_auth: concord_config::listener::ClientAuth::None,
                client_auth_cert: String::new(),
            },
            ech_key: String::new(),
        }),
        ..capped.clone()
    };
    let fifth = Realm::new(&secured, &mut kept, &env).unwrap();
    assert!(Arc::ptr_eq(&fourth.core, &fifth.core));
    assert!(fifth.tls.is_some());

    drop((third, fourth, fifth));
    stop.cancel();
}

#[test]
fn stale_sse_drop_does_not_overwrite_replacement_channel() {
    let state = state_with(4);
    let now = Instant::now();
    let sid = register(&state, "r1", now);
    let subscribe = || state.subscribe("r1", &sid, now).unwrap();
    let heartbeat = || state.heartbeat("r1", &sid, None, now).unwrap();

    // What arrives while nothing is subscribed waits for the next stream.
    drop(subscribe());
    heartbeat();
    let mut first = subscribe();
    assert_eq!(poll_kind(&mut first), Some(Some("heartbeat_ack")));

    // A replacement takes a new channel; the old stream drains its own and ends.
    heartbeat();
    let mut second = subscribe();
    assert_eq!(poll_kind(&mut second), None);
    assert_eq!(poll_kind(&mut first), Some(Some("heartbeat_ack")));
    assert_eq!(poll_kind(&mut first), Some(None));
    heartbeat();
    assert_eq!(poll_kind(&mut second), Some(Some("heartbeat_ack")));

    drop(second);
    drop(first);
    heartbeat();
    assert_eq!(poll_kind(&mut subscribe()), Some(Some("heartbeat_ack")));
}

#[tokio::test]
async fn only_an_installed_realm_config_hands_its_sessions_on() {
    let tmp = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(tmp.path().to_path_buf()));
    let stop = CancellationToken::new();
    let tasks = crate::testing::test_tasks().with_stop(stop.clone());
    let clock = Arc::new(ClockOffset::default());
    let keep = Keep::Named("realm-installed".into());
    let build = |installed: &Carried, kind: &ListenerKind| {
        let mut next = Carried::default();
        next.declare(installed, &keep);
        let service = crate::server::build(
            kind,
            &mut ServerEnv {
                home: &home,
                tasks: &tasks,
                keep: &keep,
                installed,
                carried: &mut next,
                clock: &clock,
                resolver: None,
                trust: None,
            },
        );
        (next, service)
    };
    let install = |installed: &mut Carried, kind: &ListenerKind| {
        let (next, service) = build(installed, kind);
        installed.retire_untaken(&next);
        *installed = next;
        service
    };
    let realm = |token: &str| ListenerKind::Hysteria2Realm(base_cfg(token));
    let core = |installed: &Carried| installed.realm(&keep).0.upgrade().unwrap();
    let mut installed = Carried::default();

    let _first = install(&mut installed, &realm("tok-1"));
    let first = core(&installed);
    drop(build(&installed, &realm("tok-2")));
    let _reloaded = install(&mut installed, &realm("tok-1"));
    assert!(Arc::ptr_eq(&core(&installed), &first));
    assert!(!first.stop.is_cancelled());

    let _changed = install(&mut installed, &realm("tok-2"));
    assert!(first.stop.is_cancelled());
    let _back = install(&mut installed, &realm("tok-1"));
    let back = core(&installed);
    assert!(!Arc::ptr_eq(&back, &first));

    // A kind that keeps nothing of the name is only declared.
    let mut plain = Carried::default();
    plain.declare(&installed, &keep);
    installed.retire_untaken(&plain);
    installed = plain;
    assert!(back.stop.is_cancelled());

    let _again = install(&mut installed, &realm("tok-1"));
    let failing = core(&installed);
    let unreadable = ListenerKind::Hysteria2Realm(Hysteria2RealmServer {
        tls: Some(concord_config::listener::TcpTls {
            tls: concord_config::listener::ServerTls {
                certificate: "missing.crt".into(),
                private_key: "missing.key".into(),
                client_auth: concord_config::listener::ClientAuth::None,
                client_auth_cert: String::new(),
            },
            ech_key: String::new(),
        }),
        ..base_cfg("tok-1")
    });
    assert!(install(&mut installed, &unreadable).is_err());
    assert!(failing.stop.is_cancelled());

    let _last = install(&mut installed, &realm("tok-1"));
    let last = core(&installed);
    let replays = installed.of(&keep);
    let vmess = ListenerKind::Vmess(VmessServer {
        users: Default::default(),
        security: TcpSecurity::Plain,
        carriers: Default::default(),
        mux: Default::default(),
    });
    assert!(install(&mut installed, &vmess).is_ok());
    assert!(last.stop.is_cancelled());
    assert!(Arc::ptr_eq(&installed.of(&keep), &replays));
    stop.cancel();
}
