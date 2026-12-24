#![allow(
    clippy::disallowed_methods,
    reason = "unit tests bind loopback TCP and UDP sockets directly"
)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use concord_common::addr::Address;
use concord_common::packet::{recv_packet, send_packet};
use concord_common::serve::{InboundCx, OnUdp, Peer, ReloadOutcome, UdpEndpointService};
use concord_common::{
    BoxStream, DialCx, FlowHandler, FlowMeta, InboundKind, Initiator, PacketBuf, Tasks, UdpFlow,
    UdpPayload, UdpReply,
};
use concord_config::listener::{MieruServer, MieruTransport};
use concord_config::{Capabilities, ProxyParse, parse_proxy};
use concord_tls::TrustStore;
use indexmap::IndexMap;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::auth::{ReplayCache, Replays, Users};
use super::stream::{drain_after_error_with, drain_params_with};
use super::*;
use crate::ctx::BuildCtx;
use crate::mieru::MTU;
use crate::mieru::cipher::{
    Opener, PacketCipher, Sealer, check_user_hint, derive_key, hash_password,
};
use crate::mieru::frame::{self, DataFrame};
use crate::mieru::meta::{self, META_LEN, Meta, NONCE_LEN, TAG_LEN};
use crate::mieru::packet::{Datagrams, parse_payload};
use crate::mieru::pattern::{NonceKind, NoncePattern, Pattern};
use crate::testing::test_env;
use crate::util::lock;

struct UdpSeen {
    kind: InboundKind,
    tcp_carried: bool,
    user: Option<Arc<str>>,
}

#[derive(Default)]
struct EchoHandler {
    tcp_meta: Mutex<Vec<FlowMeta>>,
    udp_meta: Mutex<Vec<UdpSeen>>,
}

impl FlowHandler for EchoHandler {
    fn handle_tcp(&self, meta: FlowMeta, mut stream: BoxStream) {
        lock(&self.tcp_meta).push(meta);
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if stream
                    .write_all(buf.get(..n).unwrap_or_default())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = stream.shutdown().await;
        });
    }

    fn handle_udp(&self, flow: UdpFlow<'_>, payload: UdpPayload<'_>, reply: &Arc<dyn UdpReply>) {
        lock(&self.udp_meta).push(UdpSeen {
            kind: flow.inbound.kind,
            tcp_carried: flow.inbound.tcp_carried,
            user: flow.inbound.user.clone(),
        });
        let from = match flow.dst {
            Address::Socket(addr) => Address::Socket(addr),
            Address::Domain(_, port) => Address::Socket(SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)),
                port,
            )),
        };
        let data = payload.as_slice().to_vec();
        let reply = reply.clone();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| reply.poll_write_back(cx, &data, &from)).await;
        });
    }
}

/// Lets go of every flow it is handed.
struct DropHandler;

impl FlowHandler for DropHandler {
    fn handle_tcp(&self, _: FlowMeta, _: BoxStream) {}

    fn handle_udp(&self, _: UdpFlow<'_>, _: UdpPayload<'_>, _: &Arc<dyn UdpReply>) {}
}

fn low_entropy_pattern_b64() -> String {
    // unlock_all = true (field 2 = 1), low_entropy = { mode: 1, rotation: 1 } (field 6).
    STANDARD.encode([0x10, 0x01, 0x32, 0x04, 0x08, 0x01, 0x10, 0x01])
}

fn build_client(
    port: u16,
    transport: &str,
    username: &str,
    password: &str,
    traffic_pattern: &str,
    handshake_mode: &str,
) -> Arc<dyn concord_common::Outbound> {
    let config = json!({
        "name": "mieru-out",
        "type": "mieru",
        "server": "127.0.0.1",
        "port": port,
        "transport": transport,
        "username": username,
        "password": password,
        "multiplexing": "MULTIPLEXING_HIGH",
        "handshake-mode": handshake_mode,
        "traffic-pattern": traffic_pattern,
        "udp": true,
    });
    let ProxyParse::Ok(def) =
        parse_proxy(config.as_object().unwrap(), &Capabilities::full()).unwrap()
    else {
        panic!("mieru outbound config quarantined");
    };
    let ctx = BuildCtx::new(
        TrustStore::new(b"", Vec::new()),
        crate::testing::test_tasks(),
    );
    crate::build_outbound(&def, &ctx).unwrap()
}

fn server_cfg(
    transport: MieruTransport,
    users: &[(&str, &str)],
    traffic_pattern: &str,
    user_hint_is_mandatory: bool,
    tcp_idle_timeout_secs: u64,
) -> MieruServer {
    MieruServer {
        transport,
        users: users
            .iter()
            .map(|(u, p)| ((*u).to_owned(), (*p).to_owned()))
            .collect::<IndexMap<_, _>>(),
        traffic_pattern: traffic_pattern.to_owned(),
        user_hint_is_mandatory,
        tcp_idle_timeout_secs,
    }
}

fn random_nonce_pattern() -> NoncePattern {
    NoncePattern {
        kind: NonceKind::Random,
        min_len: 0,
        max_len: 0,
        fixed: Vec::new(),
        every_udp_packet: false,
    }
}

#[test]
fn user_discovery_checks_hint_fallback_mandatory_and_time_window() {
    let users = Users::new(&IndexMap::from([
        ("alice".into(), "pw-a".into()),
        ("bob".into(), "pw-b".into()),
    ]));
    let now = 1_730_000_000i64;
    let meta = Meta::Session {
        kind: meta::OPEN_REQUEST,
        id: 7,
        seq: 0,
        status: 0,
        payload_len: 0,
        suffix_len: 0,
    };

    // Hinted packet from previous salt window (-120 s) still matches.
    let key_prev = derive_key(&hash_password("pw-b", "bob"), now - 120);
    let cipher_hinted = PacketCipher::new(&key_prev, "bob", random_nonce_pattern());
    let mut header = Vec::new();
    frame::write_session(
        &mut cipher_hinted.sealer(),
        meta::OPEN_REQUEST,
        7,
        0,
        &[],
        &[],
        &mut header,
    )
    .unwrap();
    let hit = users.discover(&header, true, now).expect("hinted match");
    assert_eq!(&*hit.user, "bob");
    assert_eq!(Meta::decode(&hit.meta_bytes).unwrap(), meta);

    // Unhinted packet (user = "") works when hint_mandatory == false, rejected when true.
    let key_now = derive_key(&hash_password("pw-a", "alice"), now);
    let cipher_no_hint = PacketCipher::new(&key_now, "", random_nonce_pattern());
    let mut no_hint = Vec::new();
    frame::write_session(
        &mut cipher_no_hint.sealer(),
        meta::OPEN_REQUEST,
        7,
        0,
        &[],
        &[],
        &mut no_hint,
    )
    .unwrap();
    let hit = users
        .discover(&no_hint, false, now)
        .expect("fallback match");
    assert_eq!(&*hit.user, "alice");
    assert!(users.discover(&no_hint, true, now).is_none());

    // Wrong password / far-off epoch fails.
    let key_far = derive_key(&hash_password("pw-a", "alice"), now - 600);
    let cipher_far = PacketCipher::new(&key_far, "alice", random_nonce_pattern());
    let mut far = Vec::new();
    frame::write_session(
        &mut cipher_far.sealer(),
        meta::OPEN_REQUEST,
        7,
        0,
        &[],
        &[],
        &mut far,
    )
    .unwrap();
    assert!(users.discover(&far, false, now).is_none());
}

#[test]
fn replay_cache_distinguishes_stream_and_udp_same_peer_retransmit() {
    let cache = ReplayCache::new(16, Duration::from_secs(60));
    let t0 = Instant::now();
    let sig = [0x42u8; TAG_LEN];
    let peer_a: SocketAddr = "127.0.0.1:10001".parse().unwrap();
    let peer_b: SocketAddr = "127.0.0.1:10002".parse().unwrap();

    // UDP: same peer retransmit allowed; different peer rejected.
    assert!(!cache.is_duplicate(&sig, Some(peer_a), t0));
    assert!(!cache.is_duplicate(&sig, Some(peer_a), t0));
    assert!(cache.is_duplicate(&sig, Some(peer_b), t0));

    // TCP (None peer): any repeat rejected.
    let tcp_sig = [0x99u8; TAG_LEN];
    assert!(!cache.is_duplicate(&tcp_sig, None, t0));
    assert!(cache.is_duplicate(&tcp_sig, None, t0));

    // After both generations expire (> 2 * expire_interval), signature is forgotten.
    let later = t0 + Duration::from_secs(125);
    assert!(!cache.is_duplicate(&tcp_sig, None, later));
}

#[test]
fn build_refuses_what_a_listener_config_refuses() {
    let kept = Arc::new(Replays::default());
    let long = "x".repeat(65);
    let longest = "x".repeat(64);
    for (users, idle, accepted) in [
        (vec![], 0, false),
        (vec![("", "b")], 0, false),
        (vec![("a", "")], 0, false),
        (vec![(long.as_str(), "b")], 0, false),
        (vec![("a", long.as_str())], 0, false),
        (vec![("a", "b")], 59, false),
        (vec![(longest.as_str(), longest.as_str())], 60, true),
    ] {
        let cfg = server_cfg(MieruTransport::Tcp, &users, "", false, idle);
        assert_eq!(build(&cfg, &kept).is_ok(), accepted, "{users:?} {idle}");
    }
}

#[test]
fn build_rejects_an_undecodable_traffic_pattern() {
    let kept = Arc::new(Replays::default());
    let cfg = server_cfg(
        MieruTransport::Tcp,
        &[("a", "b")],
        "not-base64!!!",
        false,
        0,
    );
    assert!(build(&cfg, &kept).is_err());
    assert!(Pattern::parse(&low_entropy_pattern_b64()).is_ok());
}

async fn start_tcp_server(
    cfg: MieruServer,
    kept: Arc<Replays>,
) -> (SocketAddr, Arc<EchoHandler>, Tasks) {
    let protocol = build(&cfg, &kept).unwrap();
    let service = protocol.stream.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-tcp".into(),
        special: None,
        handler: handler.clone(),
        tasks: tasks.clone(),
    });
    tasks.spawn(async move {
        while let Ok((stream, src)) = listener.accept().await {
            let peer = Peer { src, local };
            cx.tasks
                .spawn(service.clone().serve(stream, peer, cx.clone()));
        }
    });
    (local, handler, tasks)
}

/// A refused connection gives no byte: it drains for a while or closes at once.
async fn assert_unanswered(conn: &mut TcpStream, wait: Duration) {
    let mut out = [0u8; 8];
    let got = tokio::time::timeout(wait, conn.read(&mut out)).await;
    assert!(
        matches!(got, Err(_) | Ok(Ok(0) | Err(_))),
        "a refused connection got {got:?}"
    );
}

/// Sends a captured whole segment again: accepted, it would be answered; refused, the
/// connection drains in silence until its end.
async fn assert_replay_unanswered(addr: SocketAddr, segment: &[u8]) {
    let mut replay = TcpStream::connect(addr).await.unwrap();
    replay.write_all(segment).await.unwrap();
    let mut out = [0u8; 8];
    assert_unanswered(&mut replay, Duration::from_millis(300)).await;
    let _ = replay.write_all(&vec![0x33u8; 32 * 1024]).await;
    let _ = replay.shutdown().await;
    let end = tokio::time::timeout(Duration::from_secs(2), replay.read(&mut out))
        .await
        .expect("replayed connection should close once drain finishes");
    assert!(matches!(end, Ok(0) | Err(_)), "{end:?}");
}

/// Follows a replayed OPEN of session `id` with data for it from the same peer. The
/// server takes datagrams in order and answers data for a session it does not hold with a
/// close, so a refused replay makes that close the peer's first answer.
async fn assert_replay_opened_nothing(
    cipher: &PacketCipher,
    peer: &tokio::net::UdpSocket,
    local: SocketAddr,
    id: u32,
) {
    let mut data = Vec::new();
    frame::write_data(
        &mut cipher.sealer(),
        &DataFrame {
            kind: meta::DATA_C2S,
            id,
            seq: 1,
            unack: 0,
            window: 256,
            fragment: 0,
            prefix: &[],
            suffix: &[],
            payload: b"x",
            low: None,
        },
        &mut data,
    )
    .unwrap();
    peer.send_to(&data, local).await.unwrap();
    let mut buf = [0u8; 2048];
    let answer = loop {
        let (len, _) = tokio::time::timeout(Duration::from_secs(5), peer.recv_from(&mut buf))
            .await
            .expect("data for no session is answered")
            .unwrap();
        let (nonce, rest) = buf[..len].split_at(NONCE_LEN);
        let sealed = &rest[..META_LEN + TAG_LEN];
        let answer = Meta::decode(&cipher.open(nonce, sealed).unwrap()).unwrap();
        // The peer may hold other sessions, whose segments arrive too.
        let (Meta::Session { id: got, .. } | Meta::Data { id: got, .. }) = answer;
        if got == id {
            break answer;
        }
    };
    assert!(
        matches!(
            answer,
            Meta::Session {
                kind: meta::CLOSE_REQUEST,
                ..
            }
        ),
        "the replay opened a session: {answer:?}"
    );
}

#[tokio::test]
async fn tcp_server_serves_mux_tcp_udp_low_entropy_and_rejects_replay_and_probe() {
    let kept = Arc::new(Replays::default());
    let pattern = low_entropy_pattern_b64();
    let (addr, handler, _tasks) = start_tcp_server(
        server_cfg(
            MieruTransport::Tcp,
            &[("alice", "pw-alice"), ("bob", "pw-bob")],
            &pattern,
            true,
            0,
        ),
        kept.clone(),
    )
    .await;

    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let client = build_client(
        addr.port(),
        "TCP",
        "alice",
        "pw-alice",
        &pattern,
        "HANDSHAKE_STANDARD",
    );

    // Multiplexed TCP streams over the same underlay (with low-entropy enabled!).
    let target = Address::new("echo.test", 8080);
    let mut s1 = client.connect(&cx, &target).await.unwrap();
    let mut s2 = client.connect(&cx, &target).await.unwrap();
    s1.write_all(b"hello-mieru-tcp-1").await.unwrap();
    s2.write_all(b"hello-mieru-tcp-2").await.unwrap();
    let mut buf1 = [0u8; 17];
    let mut buf2 = [0u8; 17];
    s1.read_exact(&mut buf1).await.unwrap();
    s2.read_exact(&mut buf2).await.unwrap();
    assert_eq!(&buf1, b"hello-mieru-tcp-1");
    assert_eq!(&buf2, b"hello-mieru-tcp-2");

    // UDP-over-stream over TCP underlay.
    let udp_dst = Address::Socket("198.51.100.7:5353".parse().unwrap());
    let udp = client.associate(&cx, &udp_dst).await.unwrap();
    let mut pkt = PacketBuf::with_headroom(udp.headroom());
    pkt.extend_from_slice(b"udp-over-mieru-tcp");
    send_packet(&*udp, &mut pkt, &udp_dst).await.unwrap();
    let (reply, from) = recv_packet(&*udp).await.unwrap();
    assert_eq!(reply.as_slice(), b"udp-over-mieru-tcp");
    assert_eq!(from, udp_dst);

    {
        let tcp_seen = lock(&handler.tcp_meta);
        assert_eq!(tcp_seen.len(), 2);
        assert_eq!(tcp_seen[0].inbound.kind, InboundKind::Mieru);
        assert_eq!(tcp_seen[0].inbound.user.as_deref(), Some("alice"));
    }
    {
        let udp_seen = lock(&handler.udp_meta);
        assert_eq!(udp_seen.len(), 1);
        assert_eq!(udp_seen[0].kind, InboundKind::Mieru);
        assert!(
            udp_seen[0].tcp_carried,
            "TCP-carried UDP must set tcp_carried"
        );
        assert_eq!(udp_seen[0].user.as_deref(), Some("alice"));
    }

    // Random probe enters drainAfterError: send exact 72-byte header (0 leftover bytes),
    // no byte comes back while it drains, and it is closed once >= 32 KiB drain bytes are
    // supplied.
    let mut probe = TcpStream::connect(addr).await.unwrap();
    probe
        .write_all(&[0x55u8; NONCE_LEN + META_LEN + TAG_LEN])
        .await
        .unwrap();
    assert_unanswered(&mut probe, Duration::from_millis(150)).await;
    let mut probe_out = [0u8; 8];
    let _ = probe.write_all(&vec![0x55u8; 32 * 1024]).await;
    let _ = probe.shutdown().await;
    let res = tokio::time::timeout(Duration::from_secs(2), probe.read(&mut probe_out))
        .await
        .expect("probe should close once drain finishes");
    assert!(matches!(res, Ok(0) | Err(_)));

    // Exact replay of an authenticated TCP first frame is rejected and drains rather than opening a flow.
    let key = derive_key(
        &hash_password("pw-bob", "bob"),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64,
    );
    let mut sealer = Sealer::new(&key, "bob", random_nonce_pattern());
    let mut first = Vec::new();
    let mut socks_req = vec![5, 1, 0, 1, 127, 0, 0, 1, 0, 80];
    frame::write_session(
        &mut sealer,
        meta::OPEN_REQUEST,
        99,
        0,
        &socks_req,
        &[],
        &mut first,
    )
    .unwrap();
    socks_req.clear();

    let mut c1 = TcpStream::connect(addr).await.unwrap();
    c1.write_all(&first).await.unwrap();
    let mut head = [0u8; NONCE_LEN + META_LEN + TAG_LEN];
    tokio::time::timeout(Duration::from_secs(2), c1.read_exact(&mut head))
        .await
        .expect("first connection should get OPEN_RESPONSE")
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while lock(&handler.tcp_meta).len() < 3 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let before_replay = lock(&handler.tcp_meta).len();

    assert_replay_unanswered(addr, &first).await;
    assert_eq!(
        lock(&handler.tcp_meta).len(),
        before_replay,
        "replayed connection must not open a new flow"
    );
}

#[tokio::test]
async fn udp_server_serves_tcp_udp_low_entropy_and_hot_reloads_users() {
    let kept = Arc::new(Replays::default());
    let pattern = low_entropy_pattern_b64();
    let first_proto = build(
        &server_cfg(
            MieruTransport::Udp,
            &[("alice", "pw-alice")],
            &pattern,
            false,
            0,
        ),
        &kept,
    )
    .unwrap();
    let Some(OnUdp::Endpoint(endpoint)) = first_proto.udp else {
        panic!("expected OnUdp::Endpoint");
    };
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp".into(),
        special: None,
        handler: handler.clone(),
        tasks: tasks.clone(),
    });
    let (running, serve) = endpoint.start(std_sock, cx.clone()).unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);

    let env = test_env();
    let dcx = DialCx::new(&env, Initiator::Direct, None);
    let alice = build_client(
        local.port(),
        "UDP",
        "alice",
        "pw-alice",
        &pattern,
        "HANDSHAKE_NO_WAIT",
    );
    let mut tcp = alice
        .connect(&dcx, &Address::new("udp-echo.test", 443))
        .await
        .unwrap();
    tcp.write_all(b"hello-mieru-udp-tcp").await.unwrap();
    let mut got = [0u8; 19];
    tcp.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"hello-mieru-udp-tcp");

    let udp_dst = Address::Socket("198.51.100.9:53".parse().unwrap());
    let udp = alice.associate(&dcx, &udp_dst).await.unwrap();
    let mut pkt = PacketBuf::with_headroom(udp.headroom());
    pkt.extend_from_slice(b"udp-over-mieru-udp");
    send_packet(&*udp, &mut pkt, &udp_dst).await.unwrap();
    let (reply, from) = recv_packet(&*udp).await.unwrap();
    assert_eq!(reply.as_slice(), b"udp-over-mieru-udp");
    assert_eq!(from, udp_dst);

    {
        let udp_seen = lock(&handler.udp_meta);
        assert_eq!(udp_seen.len(), 1);
        assert_eq!(udp_seen[0].kind, InboundKind::Mieru);
        assert!(
            !udp_seen[0].tcp_carried,
            "UDP-carried UDP should not set tcp_carried"
        );
        assert_eq!(udp_seen[0].user.as_deref(), Some("alice"));
    }

    // Hot reload adds bob on the same bound UDP socket without rebinding.
    let second_proto = build(
        &server_cfg(MieruTransport::Udp, &[("bob", "pw-bob")], "", false, 0),
        &kept,
    )
    .unwrap();
    let Some(OnUdp::Endpoint(next_endpoint)) = second_proto.udp else {
        panic!("expected OnUdp::Endpoint");
    };
    assert_eq!(running.reload(&next_endpoint, cx), ReloadOutcome::Applied);
    tokio::task::yield_now().await;

    let bob = build_client(
        local.port(),
        "UDP",
        "bob",
        "pw-bob",
        "",
        "HANDSHAKE_STANDARD",
    );
    let mut bob_stream = bob
        .connect(&dcx, &Address::new("reloaded.test", 80))
        .await
        .unwrap();
    bob_stream.write_all(b"after-reload").await.unwrap();
    let mut got = [0u8; 12];
    bob_stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"after-reload");

    {
        let tcp_seen = lock(&handler.tcp_meta);
        assert_eq!(tcp_seen.len(), 2);
        assert_eq!(tcp_seen[0].inbound.user.as_deref(), Some("alice"));
        assert_eq!(tcp_seen[1].inbound.user.as_deref(), Some("bob"));
    }

    drop(running);
    tokio::time::timeout(Duration::from_secs(2), stopped)
        .await
        .expect("udp endpoint should stop promptly when watch closes");
    // Port must be released immediately after stop.
    let _rebound = std::net::UdpSocket::bind(local).unwrap();
}

struct ReadEnd(tokio::sync::mpsc::UnboundedSender<Option<std::io::ErrorKind>>);

impl FlowHandler for ReadEnd {
    fn handle_tcp(&self, _meta: FlowMeta, mut stream: BoxStream) {
        let end = self.0.clone();
        tokio::spawn(async move {
            let read = stream.read_to_end(&mut Vec::new()).await;
            let _ = end.send(read.err().map(|err| err.kind()));
        });
    }

    fn handle_udp(&self, _: UdpFlow<'_>, _: UdpPayload<'_>, _: &Arc<dyn UdpReply>) {}
}

#[tokio::test]
async fn a_connection_lost_without_a_close_fails_the_session_read() {
    let cfg = server_cfg(MieruTransport::Tcp, &[("alice", "pw-alice")], "", false, 0);
    let protocol = build(&cfg, &Arc::new(Replays::default())).unwrap();
    let service = protocol.stream.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let (end, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let cx = Arc::new(InboundCx {
        name: "mieru-tcp".into(),
        special: None,
        handler: Arc::new(ReadEnd(end)),
        tasks: crate::testing::test_tasks(),
    });
    cx.tasks.clone().spawn(async move {
        let (stream, src) = listener.accept().await.unwrap();
        let peer = Peer { src, local };
        service.serve(stream, peer, cx).await;
    });

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    let mut first = Vec::new();
    frame::write_session(
        &mut Sealer::new(&key, "alice", random_nonce_pattern()),
        meta::OPEN_REQUEST,
        5,
        0,
        &[5, 1, 0, 1, 127, 0, 0, 1, 0, 80],
        &[],
        &mut first,
    )
    .unwrap();
    let mut conn = TcpStream::connect(local).await.unwrap();
    conn.write_all(&first).await.unwrap();
    let mut head = [0u8; NONCE_LEN + META_LEN + TAG_LEN];
    conn.read_exact(&mut head).await.unwrap();
    drop(conn);

    let end = tokio::time::timeout(Duration::from_secs(5), ended.recv())
        .await
        .expect("the session read ends");
    assert_eq!(end, Some(Some(std::io::ErrorKind::ConnectionReset)));
}

#[tokio::test]
async fn tcp_idle_timeout_closes_idle_and_partial_frame_connections() {
    use concord_common::serve::StreamService;

    let shared = Arc::new(Shared {
        users: Arc::new(Users::new(&IndexMap::from([(
            "alice".into(),
            "pw-alice".into(),
        )]))),
        user_hint_is_mandatory: true,
        pattern: Arc::new(Pattern::parse("").unwrap()),
        tcp_idle_timeout: Some(Duration::from_millis(120)),
        replays: Arc::new(Replays::default()),
    });
    let service: Arc<dyn StreamService> = Arc::new(MieruTcp::new(shared));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = listener.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-idle".into(),
        special: None,
        handler,
        tasks: tasks.clone(),
    });
    tasks.spawn(async move {
        while let Ok((stream, src)) = listener.accept().await {
            let peer = Peer { src, local };
            cx.tasks
                .spawn(service.clone().serve(stream, peer, cx.clone()));
        }
    });

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);

    // Case 1: Authenticated connection goes completely idle -> closed by idle timeout.
    let mut sealer1 = Sealer::new(&key, "alice", random_nonce_pattern());
    let mut first1 = Vec::new();
    frame::write_session(
        &mut sealer1,
        meta::OPEN_REQUEST,
        1,
        0,
        &[],
        &[],
        &mut first1,
    )
    .unwrap();
    let mut c1 = TcpStream::connect(local).await.unwrap();
    c1.write_all(&first1).await.unwrap();
    let mut head = [0u8; NONCE_LEN + META_LEN + TAG_LEN];
    c1.read_exact(&mut head).await.unwrap();
    let mut drain = [0u8; 256];
    let eof = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = c1.read(&mut drain).await.unwrap();
            if n == 0 {
                break;
            }
        }
    })
    .await;
    assert!(eof.is_ok(), "idle TCP underlay should close promptly");

    // Case 2: Authenticated connection stalls mid-segment (10 partial bytes) -> still closed!
    let mut sealer2 = Sealer::new(&key, "alice", random_nonce_pattern());
    let mut first2 = Vec::new();
    frame::write_session(
        &mut sealer2,
        meta::OPEN_REQUEST,
        2,
        0,
        &[],
        &[],
        &mut first2,
    )
    .unwrap();
    let mut c2 = TcpStream::connect(local).await.unwrap();
    c2.write_all(&first2).await.unwrap();
    c2.read_exact(&mut head).await.unwrap();
    c2.write_all(&[0xab; 10]).await.unwrap();
    let eof = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let n = c2.read(&mut drain).await.unwrap();
            if n == 0 {
                break;
            }
        }
    })
    .await;
    assert!(
        eof.is_ok(),
        "mid-segment stalled TCP underlay should still close on idle timeout"
    );
}

#[tokio::test]
async fn udp_cross_peer_replay_rejected_even_with_active_session() {
    let kept = Arc::new(Replays::default());
    let proto = build(
        &server_cfg(MieruTransport::Udp, &[("alice", "pw-alice")], "", true, 0),
        &kept,
    )
    .unwrap();
    let Some(OnUdp::Endpoint(endpoint)) = proto.udp else {
        panic!("expected OnUdp::Endpoint");
    };
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-replay".into(),
        special: None,
        handler: handler.clone(),
        tasks: tasks.clone(),
    });
    let (running, serve) = endpoint.start(std_sock, cx).unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    let cipher = PacketCipher::new(&key, "alice", random_nonce_pattern());

    let peer_a = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer_b = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let socks_req = [5, 1, 0, 1, 127, 0, 0, 1, 0, 80];

    // Peer B establishes its own active session under "alice" first.
    let mut open_b = Vec::new();
    frame::write_session(
        &mut cipher.sealer(),
        meta::OPEN_REQUEST,
        10,
        0,
        &socks_req,
        &[],
        &mut open_b,
    )
    .unwrap();
    peer_b.send_to(&open_b, local).await.unwrap();
    let mut buf = [0u8; 2048];
    tokio::time::timeout(Duration::from_secs(2), peer_b.recv_from(&mut buf))
        .await
        .expect("peer B should receive OPEN_RESPONSE")
        .unwrap();

    // Peer A opens session 20 with a captured datagram.
    let mut open_a = Vec::new();
    frame::write_session(
        &mut cipher.sealer(),
        meta::OPEN_REQUEST,
        20,
        0,
        &socks_req,
        &[],
        &mut open_a,
    )
    .unwrap();
    peer_a.send_to(&open_a, local).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), peer_a.recv_from(&mut buf))
        .await
        .expect("peer A should receive OPEN_RESPONSE")
        .unwrap();

    // Wait until both real TCP flows (session 10 and 20) are recorded.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while lock(&handler.tcp_meta).len() < 2 {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Now Peer B (which already has an active session under the same user key!) replays Peer A's datagram.
    peer_b.send_to(&open_a, local).await.unwrap();
    assert_replay_opened_nothing(&cipher, &peer_b, local, 20).await;
    assert_eq!(
        lock(&handler.tcp_meta).len(),
        2,
        "replayed datagram from another peer must not open a third session"
    );

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[test]
fn replay_cache_previous_generation_cross_peer_replay_stays_rejected() {
    let cache = ReplayCache::new(2, Duration::from_secs(60));
    let t0 = Instant::now();
    let peer_a: SocketAddr = "127.0.0.1:10001".parse().unwrap();
    let peer_b: SocketAddr = "127.0.0.1:10002".parse().unwrap();
    let sig_a = [0x11u8; TAG_LEN];
    let sig_2 = [0x22u8; TAG_LEN];
    let sig_3 = [0x33u8; TAG_LEN];

    assert!(!cache.is_duplicate(&sig_a, Some(peer_a), t0));
    assert!(!cache.is_duplicate(&sig_2, Some(peer_a), t0));
    // Trigger generation rotation so sig_a moves into `previous`.
    assert!(!cache.is_duplicate(&sig_3, Some(peer_a), t0));

    // Cross-peer replay from peer_b against `previous` must be rejected AND must not poison `current`.
    assert!(cache.is_duplicate(&sig_a, Some(peer_b), t0));
    assert!(
        cache.is_duplicate(&sig_a, Some(peer_b), t0),
        "second cross-peer replay must still be rejected"
    );
    // Same-peer retransmit from peer_a is still allowed.
    assert!(!cache.is_duplicate(&sig_a, Some(peer_a), t0));
}

#[tokio::test]
async fn tcp_garbage_flood_does_not_evict_replay_nonce() {
    let kept = Arc::new(Replays::with_capacity(8));
    let (addr, handler, _tasks) = start_tcp_server(
        server_cfg(MieruTransport::Tcp, &[("alice", "pw-alice")], "", false, 0),
        kept,
    )
    .await;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    let mut sealer = Sealer::new(&key, "alice", random_nonce_pattern());
    let mut captured = Vec::new();
    let socks_req = [5, 1, 0, 1, 127, 0, 0, 1, 0, 80];
    frame::write_session(
        &mut sealer,
        meta::OPEN_REQUEST,
        42,
        0,
        &socks_req,
        &[],
        &mut captured,
    )
    .unwrap();

    // First connection succeeds and registers its nonce in the replay cache.
    let mut c1 = TcpStream::connect(addr).await.unwrap();
    c1.write_all(&captured).await.unwrap();
    let mut head = [0u8; NONCE_LEN + META_LEN + TAG_LEN];
    tokio::time::timeout(Duration::from_secs(2), c1.read_exact(&mut head))
        .await
        .expect("initial OPEN_REQUEST should succeed")
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while lock(&handler.tcp_meta).is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Flood 20 (> 2 * capacity = 16) garbage connections with distinct prefixes.
    for i in 0u8..20 {
        let mut garbage = TcpStream::connect(addr).await.unwrap();
        let mut payload = [0xA5u8; 80];
        payload[0] = i;
        garbage.write_all(&payload).await.unwrap();
        garbage.shutdown().await.unwrap();
        let mut out = [0u8; 8];
        let _ = tokio::time::timeout(Duration::from_secs(2), garbage.read(&mut out)).await;
    }

    // Replaying the captured OPEN_REQUEST must STILL be rejected!
    assert_replay_unanswered(addr, &captured).await;
    assert_eq!(
        lock(&handler.tcp_meta).len(),
        1,
        "garbage flood must not evict captured TCP OPEN_REQUEST from replay cache"
    );
}

#[tokio::test]
async fn udp_garbage_flood_does_not_evict_replay_nonce() {
    let kept = Arc::new(Replays::with_capacity(8));
    let proto = build(
        &server_cfg(MieruTransport::Udp, &[("alice", "pw-alice")], "", false, 0),
        &kept,
    )
    .unwrap();
    let Some(OnUdp::Endpoint(endpoint)) = proto.udp else {
        panic!("expected OnUdp::Endpoint");
    };
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-flood".into(),
        special: None,
        handler: handler.clone(),
        tasks: tasks.clone(),
    });
    let (running, serve) = endpoint.start(std_sock, cx).unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    let cipher = PacketCipher::new(&key, "alice", random_nonce_pattern());
    let peer_a = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer_b = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let socks_req = [5, 1, 0, 1, 127, 0, 0, 1, 0, 80];

    let mut open_a = Vec::new();
    frame::write_session(
        &mut cipher.sealer(),
        meta::OPEN_REQUEST,
        77,
        0,
        &socks_req,
        &[],
        &mut open_a,
    )
    .unwrap();
    peer_a.send_to(&open_a, local).await.unwrap();
    let mut buf = [0u8; 2048];
    tokio::time::timeout(Duration::from_secs(2), peer_a.recv_from(&mut buf))
        .await
        .expect("peer A should receive OPEN_RESPONSE")
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while lock(&handler.tcp_meta).is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Flood 24 (> 2 * capacity = 16) unauthenticated garbage UDP packets.
    for i in 0u8..24 {
        let mut junk = [0xC3u8; 96];
        junk[0] = i;
        junk[1] = i.wrapping_mul(7);
        peer_b.send_to(&junk, local).await.unwrap();
    }

    // Cross-peer replay of open_a from peer_b must STILL be rejected!
    peer_b.send_to(&open_a, local).await.unwrap();
    assert_replay_opened_nothing(&cipher, &peer_b, local, 77).await;
    assert_eq!(
        lock(&handler.tcp_meta).len(),
        1,
        "garbage flood must not evict captured UDP OPEN_REQUEST from replay cache"
    );

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test(start_paused = true)]
async fn tcp_drain_after_error_holds_until_deadline_or_drain_bytes() {
    use concord_common::BoxRead;
    use tokio_util::sync::CancellationToken;

    // Case 1: peer keeps connection open without sending min_read -> holds until deadline (15 s).
    let (mut client, server) = tokio::io::duplex(8192);
    let mut server_read: BoxRead = Box::new(server);
    let stop = CancellationToken::new();
    let stop_task = stop.clone();
    let drain = tokio::spawn(async move {
        drain_after_error_with(
            &mut server_read,
            Duration::from_secs(15),
            4096,
            2048,
            &stop_task,
        )
        .await;
    });
    client.write_all(&[0x11u8; 100]).await.unwrap();
    tokio::time::advance(Duration::from_secs(10)).await;
    tokio::task::yield_now().await;
    assert!(
        !drain.is_finished(),
        "drain must still hold connection before deadline when fewer than min_read bytes arrived"
    );
    tokio::time::advance(Duration::from_secs(6)).await;
    drain.await.unwrap();

    // Case 2: peer sends >= min_read bytes -> drain finishes immediately without waiting for deadline.
    let (mut client, server) = tokio::io::duplex(8192);
    let mut server_read: BoxRead = Box::new(server);
    let stop2 = CancellationToken::new();
    let drain2 = tokio::spawn(async move {
        drain_after_error_with(
            &mut server_read,
            Duration::from_secs(60),
            4096,
            2048,
            &stop2,
        )
        .await;
    });
    client.write_all(&[0x22u8; 2048]).await.unwrap();
    tokio::time::timeout(Duration::from_secs(1), drain2)
        .await
        .expect("drain should complete as soon as min_read bytes arrive")
        .unwrap();

    // Case 3: min_read == 0 returns immediately without reading (underlay_stream.go:862).
    let (_client, server) = tokio::io::duplex(8192);
    let mut server_read: BoxRead = Box::new(server);
    let stop3 = CancellationToken::new();
    tokio::time::timeout(
        Duration::from_millis(10),
        drain_after_error_with(&mut server_read, Duration::from_secs(60), 4096, 0, &stop3),
    )
    .await
    .expect("min_read == 0 must return immediately without waiting");
}

#[test]
fn drain_params_matches_mieru_intn_distribution_and_allows_zero_min_read() {
    // Lower boundary: host_seed = 0, uniform = 0 -> 1 s deadline, 4 KiB buffer, min_read = 0.
    let (timeout, buf_size, min_read) = drain_params_with(0, &mut |_| 0, &mut || 0.0);
    assert_eq!(timeout, Duration::from_secs(1));
    assert_eq!(buf_size, 4096);
    assert_eq!(min_read, 0);

    // Mid-point with fixed draws verifies uniform-int * u^1.5 product (pkg/rng/rng.go:34-36):
    // timeout: 1000 + int(4500 * 0.25^1.5 = 4500 * 0.125 = 562) + (100001 % 50000 = 1) = 1563 ms
    // buf_size: 4096 << (100001 % 4 = 1) = 8192
    // min_read: int(((8192 - 254)/2) * 0.125 = 3969 * 0.125 = 496) + (100001 % 256 = 161) = 657
    let (timeout, buf_size, min_read) =
        drain_params_with(100_001, &mut |bound| (bound - 1) / 2, &mut || 0.25);
    assert_eq!(timeout, Duration::from_millis(1563));
    assert_eq!(buf_size, 8192);
    assert_eq!(min_read, 657);

    // Upper boundary stays within 60 s and buf_size = 32 KiB.
    let (timeout, buf_size, min_read) =
        drain_params_with(0x7fff_ffff, &mut |bound| bound - 1, &mut || 0.999_999_999);
    assert!(timeout <= Duration::from_secs(60));
    assert_eq!(buf_size, 32_768);
    assert!(min_read <= buf_size);
}

#[tokio::test]
async fn tcp_read_loop_aead_failure_drains_before_closing() {
    let kept = Arc::new(Replays::default());
    let (addr, _handler, _tasks) = start_tcp_server(
        server_cfg(MieruTransport::Tcp, &[("alice", "pw-alice")], "", false, 0),
        kept,
    )
    .await;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    // A drain may rightly draw no bytes to wait for and close at once, which is rare.
    for _ in 0..3 {
        if closes_only_after_draining(addr, &key).await {
            return;
        }
    }
    panic!("answered or closed before draining");
}

async fn closes_only_after_draining(addr: SocketAddr, key: &[u8; 32]) -> bool {
    let mut sealer = Sealer::new(key, "alice", random_nonce_pattern());
    let mut open = Vec::new();
    frame::write_session(&mut sealer, meta::OPEN_REQUEST, 5, 0, &[], &[], &mut open).unwrap();

    let mut conn = TcpStream::connect(addr).await.unwrap();
    conn.write_all(&open).await.unwrap();
    // Consume the entire OPEN_RESPONSE, by the lengths it declares.
    let mut head = [0u8; NONCE_LEN + META_LEN + TAG_LEN];
    tokio::time::timeout(Duration::from_secs(2), conn.read_exact(&mut head))
        .await
        .expect("should receive OPEN_RESPONSE")
        .unwrap();
    let (nonce, sealed) = head.split_at(NONCE_LEN);
    let mut opener = Opener::new(key);
    opener.start(nonce).unwrap();
    let Meta::Session {
        kind: meta::OPEN_RESPONSE,
        payload_len: 0,
        suffix_len,
        ..
    } = Meta::decode(&opener.open(sealed).unwrap()).unwrap()
    else {
        panic!("expected an empty OPEN_RESPONSE");
    };
    let mut suffix = vec![0u8; usize::from(suffix_len)];
    conn.read_exact(&mut suffix).await.unwrap();

    // Send a corrupted second segment header (48 garbage bytes) -> read_loop hits AEAD failure
    // and must drain rather than close immediately.
    conn.write_all(&[0xEEu8; META_LEN + TAG_LEN]).await.unwrap();
    let mut out = [0u8; 16];
    // A drain with bytes to wait for lasts at least a second.
    if tokio::time::timeout(Duration::from_millis(150), conn.read(&mut out))
        .await
        .is_ok()
    {
        return false;
    }
    let _ = conn.write_all(&vec![0xEEu8; 32 * 1024]).await;
    let _ = conn.shutdown().await;
    let res = tokio::time::timeout(Duration::from_secs(2), conn.read(&mut out))
        .await
        .expect("connection should close once drain completes");
    assert!(matches!(res, Ok(0) | Err(_)));
    true
}

#[tokio::test]
async fn udp_reload_dispatches_ready_packet_to_updated_handler() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let key = derive_key(&hash_password("pw-alice", "alice"), now);
    let socks_req = [5, 1, 0, 1, 127, 0, 0, 1, 0, 80];

    for round in 0u32..20 {
        let kept = Arc::new(Replays::default());
        let cfg = server_cfg(MieruTransport::Udp, &[("alice", "pw-alice")], "", false, 0);
        let Some(OnUdp::Endpoint(ep1)) = build(&cfg, &kept).unwrap().udp else {
            panic!("expected OnUdp::Endpoint");
        };
        let Some(OnUdp::Endpoint(ep2)) = build(&cfg, &kept).unwrap().udp else {
            panic!("expected OnUdp::Endpoint");
        };

        let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let local = std_sock.local_addr().unwrap();
        let h1 = Arc::new(EchoHandler::default());
        let h2 = Arc::new(EchoHandler::default());
        let tasks = crate::testing::test_tasks();
        let cx1 = Arc::new(InboundCx {
            name: "mieru-udp-cx1".into(),
            special: None,
            handler: h1.clone(),
            tasks: tasks.clone(),
        });
        let cx2 = Arc::new(InboundCx {
            name: "mieru-udp-cx2".into(),
            special: None,
            handler: h2.clone(),
            tasks: tasks.clone(),
        });

        let (running, serve) = ep1.start(std_sock, cx1).unwrap();
        let stopped = crate::server::spawn_udp(serve, &tasks);
        tokio::task::yield_now().await;

        let cipher = PacketCipher::new(&key, "alice", random_nonce_pattern());
        let mut open = Vec::new();
        frame::write_session(
            &mut cipher.sealer(),
            meta::OPEN_REQUEST,
            100 + round,
            0,
            &socks_req,
            &[],
            &mut open,
        )
        .unwrap();
        let sender = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sender.send_to(&open, local).unwrap();
        assert_eq!(running.reload(&ep2, cx2), ReloadOutcome::Applied);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while lock(&h1.tcp_meta).is_empty() && lock(&h2.tcp_meta).is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "round {round}: timed out waiting for Mieru UDP dispatch"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            lock(&h1.tcp_meta).len(),
            0,
            "round {round}: ready packet after reload must not dispatch to stale handler"
        );
        assert_eq!(
            lock(&h2.tcp_meta).len(),
            1,
            "round {round}: ready packet after reload must dispatch to updated handler"
        );

        drop(running);
        let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
    }
}

const ECHO_REQUEST: [u8; 10] = [5, 1, 0, 1, 127, 0, 0, 1, 0, 80];

fn user_cipher(name: &str, password: &str) -> PacketCipher {
    let key = derive_key(&hash_password(password, name), meta::unix_now());
    PacketCipher::new(&key, name, random_nonce_pattern())
}

async fn send_open(from: &tokio::net::UdpSocket, to: SocketAddr, cipher: &PacketCipher, id: u32) {
    let mut open = Vec::new();
    frame::write_session(
        &mut cipher.sealer(),
        meta::OPEN_REQUEST,
        id,
        0,
        &ECHO_REQUEST,
        &[],
        &mut open,
    )
    .unwrap();
    from.send_to(&open, to).await.unwrap();
}

async fn send_data(
    from: &tokio::net::UdpSocket,
    to: SocketAddr,
    cipher: &PacketCipher,
    id: u32,
    payload: &[u8],
) {
    let mut data = Vec::new();
    let frame = DataFrame {
        kind: meta::DATA_C2S,
        id,
        seq: 1,
        unack: 0,
        window: 256,
        fragment: 0,
        prefix: &[],
        suffix: &[],
        payload,
        low: None,
    };
    frame::write_data(&mut cipher.sealer(), &frame, &mut data).unwrap();
    from.send_to(&data, to).await.unwrap();
}

/// The next segment `cipher` opens for session `id`: its nonce, header and payload.
async fn next_segment(
    peer: &tokio::net::UdpSocket,
    cipher: &PacketCipher,
    id: u32,
) -> (Vec<u8>, Meta, Vec<u8>) {
    let mut buf = [0u8; 2048];
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (len, _) = peer.recv_from(&mut buf).await.unwrap();
            let (nonce, rest) = buf[..len].split_at(NONCE_LEN);
            let (sealed, rest) = rest.split_at(META_LEN + TAG_LEN);
            let Ok(header) = cipher.open(nonce, sealed) else {
                continue;
            };
            let header = Meta::decode(&header).unwrap();
            let (Meta::Session { id: got, .. } | Meta::Data { id: got, .. }) = header;
            if got == id {
                let payload = parse_payload(cipher, nonce, header, rest).unwrap();
                return (nonce.to_vec(), header, payload);
            }
        }
    })
    .await
    .expect("a segment for the session")
}

async fn assert_echoed(peer: &tokio::net::UdpSocket, cipher: &PacketCipher, id: u32, want: &[u8]) {
    loop {
        let (_, header, payload) = next_segment(peer, cipher, id).await;
        assert!(
            !matches!(header, Meta::Session { kind, .. } if kind != meta::OPEN_RESPONSE),
            "session {id} was closed: {header:?}"
        );
        // The SOCKS reply comes first.
        if matches!(
            header,
            Meta::Data {
                kind: meta::DATA_S2C,
                ..
            }
        ) && payload.ends_with(want)
        {
            return;
        }
    }
}

fn udp_endpoint(
    users: &[(&str, &str)],
    traffic_pattern: &str,
    kept: &Arc<Replays>,
) -> UdpEndpointService {
    let cfg = server_cfg(MieruTransport::Udp, users, traffic_pattern, false, 0);
    let Some(OnUdp::Endpoint(endpoint)) = build(&cfg, kept).unwrap().udp else {
        panic!("expected OnUdp::Endpoint");
    };
    endpoint
}

#[tokio::test]
async fn a_new_udp_session_is_admitted_by_the_current_configuration() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let handler = Arc::new(EchoHandler::default());
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-admit".into(),
        special: None,
        handler: handler.clone(),
        tasks: tasks.clone(),
    });
    let alice = [("alice", "pw-alice")];
    let (running, serve) = udp_endpoint(&alice, "", &kept)
        .start(std_sock, cx.clone())
        .unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cipher = user_cipher("alice", "pw-alice");
    send_open(&peer, local, &cipher, 1).await;
    next_segment(&peer, &cipher, 1).await;

    // seed = 1; nonce = { type: fixed, every udp packet, custom "aabbccdd" }.
    let fixed = STANDARD.encode(b"\x08\x01\x22\x0e\x08\x03\x10\x01\x2a\x08aabbccdd");
    let next = udp_endpoint(&alice, &fixed, &kept);
    assert_eq!(running.reload(&next, cx.clone()), ReloadOutcome::Applied);
    send_open(&peer, local, &cipher, 2).await;
    let (nonce, ..) = next_segment(&peer, &cipher, 2).await;
    assert_eq!(
        nonce[..4],
        [0xaa, 0xbb, 0xcc, 0xdd],
        "the old traffic pattern"
    );

    let next = udp_endpoint(&[("bob", "pw-bob")], "", &kept);
    assert_eq!(running.reload(&next, cx), ReloadOutcome::Applied);
    send_open(&peer, local, &cipher, 3).await;
    send_data(&peer, local, &cipher, 1, b"still-served").await;
    assert_echoed(&peer, &cipher, 1, b"still-served").await;
    assert_eq!(
        lock(&handler.tcp_meta).len(),
        2,
        "a removed user opened a session"
    );

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test]
async fn a_udp_session_takes_only_what_its_own_key_opens() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-users".into(),
        special: None,
        handler: Arc::new(EchoHandler::default()),
        tasks: tasks.clone(),
    });
    let users = [("alice", "pw-alice"), ("bob", "pw-bob")];
    let (running, serve) = udp_endpoint(&users, "", &kept)
        .start(std_sock, cx.clone())
        .unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let alice = user_cipher("alice", "pw-alice");
    let bob = user_cipher("bob", "pw-bob");
    send_open(&peer, local, &alice, 7).await;
    next_segment(&peer, &alice, 7).await;

    // Alice's password rotates while session 7 stays, and the new one opens session 8.
    let users = [("alice", "pw-new"), ("bob", "pw-bob")];
    let next = udp_endpoint(&users, "", &kept);
    assert_eq!(running.reload(&next, cx), ReloadOutcome::Applied);
    let rotated = user_cipher("alice", "pw-new");
    send_open(&peer, local, &rotated, 8).await;
    next_segment(&peer, &rotated, 8).await;

    for other in [&bob, &rotated] {
        send_data(&peer, local, other, 7, b"intruder").await;
        let mut close = Vec::new();
        let sealer = &mut other.sealer();
        frame::write_session(sealer, meta::CLOSE_REQUEST, 7, 2, &[], &[], &mut close).unwrap();
        peer.send_to(&close, local).await.unwrap();
    }
    send_data(&peer, local, &alice, 7, b"from-alice").await;
    let mut buf = [0u8; 2048];
    loop {
        let (len, _) = tokio::time::timeout(Duration::from_secs(5), peer.recv_from(&mut buf))
            .await
            .expect("session 7 still echoes")
            .unwrap();
        let (nonce, rest) = buf[..len].split_at(NONCE_LEN);
        let (sealed, rest) = rest.split_at(META_LEN + TAG_LEN);
        for other in [&bob, &rotated] {
            if let Ok(header) = other.open(nonce, sealed) {
                let (Meta::Session { id, .. } | Meta::Data { id, .. }) =
                    Meta::decode(&header).unwrap();
                assert_ne!(id, 7, "another key was answered for session 7");
            }
        }
        let Ok(header) = alice.open(nonce, sealed) else {
            continue;
        };
        let header = Meta::decode(&header).unwrap();
        assert!(
            !matches!(header, Meta::Session { kind, .. } if kind != meta::OPEN_RESPONSE),
            "session 7 was closed: {header:?}"
        );
        if matches!(header, Meta::Data { id: 7, .. }) {
            let payload = parse_payload(&alice, nonce, header, rest).unwrap();
            assert!(
                !payload.ends_with(b"intruder"),
                "another key's data went in"
            );
            if payload.ends_with(b"from-alice") {
                break;
            }
        }
    }

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test]
async fn a_udp_session_is_answered_as_the_user_that_opened_it() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-same-key".into(),
        special: None,
        handler: Arc::new(EchoHandler::default()),
        tasks: tasks.clone(),
    });
    // The key hashes password, NUL, name, so these two users share one.
    let users = [("b\0c", "a"), ("c", "a\0b")];
    let (running, serve) = udp_endpoint(&users, "", &kept).start(std_sock, cx).unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let first = user_cipher("b\0c", "a");
    let second = user_cipher("c", "a\0b");

    send_open(&peer, local, &first, 1).await;
    let (nonce, ..) = next_segment(&peer, &first, 1).await;
    assert!(check_user_hint("b\0c", &nonce));
    send_open(&peer, local, &second, 2).await;
    let (nonce, ..) = next_segment(&peer, &second, 2).await;
    assert!(check_user_hint("c", &nonce), "answered as another user");
    send_data(&peer, local, &second, 9, b"nobody").await;
    let (nonce, ..) = next_segment(&peer, &second, 9).await;
    assert!(check_user_hint("c", &nonce), "no session, another user");

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test]
async fn a_dropped_udp_stream_closes_its_session() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-drop".into(),
        special: None,
        handler: Arc::new(DropHandler),
        tasks: tasks.clone(),
    });
    let (running, serve) = udp_endpoint(&[("alice", "pw-alice")], "", &kept)
        .start(std_sock, cx)
        .unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cipher = user_cipher("alice", "pw-alice");

    send_open(&peer, local, &cipher, 7).await;
    let told = async {
        while !matches!(
            next_segment(&peer, &cipher, 7).await.1,
            Meta::Session {
                kind: meta::CLOSE_REQUEST,
                ..
            }
        ) {}
    };
    tokio::time::timeout(Duration::from_secs(5), told)
        .await
        .expect("the peer is told");

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test]
async fn sessions_sharing_a_udp_key_share_its_first_packet_nonce_pattern() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-nonce".into(),
        special: None,
        handler: Arc::new(EchoHandler::default()),
        tasks: tasks.clone(),
    });
    // seed = 1; nonce = { type: fixed, first udp packet only, custom "aabbccdd" }.
    let pattern = STANDARD.encode(b"\x08\x01\x22\x0e\x08\x03\x10\x00\x2a\x08aabbccdd");
    let (running, serve) = udp_endpoint(&[("alice", "pw-alice")], &pattern, &kept)
        .start(std_sock, cx)
        .unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cipher = user_cipher("alice", "pw-alice");
    let fixed = [0xaa, 0xbb, 0xcc, 0xdd];

    send_open(&peer, local, &cipher, 1).await;
    let (nonce, ..) = next_segment(&peer, &cipher, 1).await;
    assert_eq!(nonce[..4], fixed);
    send_open(&peer, local, &cipher, 2).await;
    let (nonce, ..) = next_segment(&peer, &cipher, 2).await;
    assert_ne!(nonce[..4], fixed, "a second session applied it again");
    send_data(&peer, local, &cipher, 9, b"nobody").await;
    let (nonce, ..) = next_segment(&peer, &cipher, 9).await;
    assert_ne!(
        nonce[..4],
        fixed,
        "an answer for no session applied it again"
    );

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}

#[tokio::test]
async fn a_queued_udp_segment_keeps_its_encoding_when_the_peer_turns_to_low_entropy() {
    let kept = Arc::new(Replays::default());
    let std_sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = std_sock.local_addr().unwrap();
    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: "mieru-udp-low".into(),
        special: None,
        handler: Arc::new(EchoHandler::default()),
        tasks: tasks.clone(),
    });
    let pattern = low_entropy_pattern_b64();
    let (running, serve) = udp_endpoint(&[("alice", "pw-alice")], &pattern, &kept)
        .start(std_sock, cx)
        .unwrap();
    let stopped = crate::server::spawn_udp(serve, &tasks);
    let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let key = derive_key(&hash_password("pw-alice", "alice"), meta::unix_now());
    let cipher = PacketCipher::new(&key, "alice", random_nonce_pattern());
    send_open(&peer, local, &cipher, 7).await;
    next_segment(&peer, &cipher, 7).await;

    // Near the MTU, so only the plain encoding fits, and never acknowledged.
    let large = vec![5u8; 1200];
    send_data(&peer, local, &cipher, 7, &large).await;
    let is_large = |header: &Meta, payload: &[u8]| {
        matches!(
            header,
            Meta::Data {
                kind: meta::DATA_S2C,
                ..
            }
        ) && payload == large
    };
    loop {
        let (_, header, payload) = next_segment(&peer, &cipher, 7).await;
        if is_large(&header, &payload) {
            break;
        }
    }
    let low = Datagrams::new(
        &key,
        "alice",
        Arc::new(Pattern::parse(&pattern).unwrap()),
        MTU,
    );
    let turn = low
        .data(meta::DATA_C2S, 7, 2, (0, 256), 0, b"x", true)
        .unwrap();
    peer.send_to(&turn, local).await.unwrap();
    // What follows the low echo of "x" was sent after the turn.
    loop {
        let (_, header, payload) = next_segment(&peer, &cipher, 7).await;
        if matches!(
            header,
            Meta::Data {
                kind: meta::DATA_S2C_LOW,
                ..
            }
        ) && payload == b"x"
        {
            break;
        }
    }
    loop {
        let (_, header, payload) = next_segment(&peer, &cipher, 7).await;
        if is_large(&header, &payload) {
            break;
        }
    }

    drop(running);
    let _ = tokio::time::timeout(Duration::from_secs(2), stopped).await;
}
