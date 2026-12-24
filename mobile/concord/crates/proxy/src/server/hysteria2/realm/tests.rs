#![allow(
    clippy::disallowed_methods,
    reason = "unit tests bind loopback TCP and UDP sockets directly"
)]

use std::collections::VecDeque;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use concord_common::serve::InboundCx;
use concord_common::{Address, BoxStream, FlowHandler, FlowMeta, UdpFlow, UdpPayload, UdpReply};
use concord_config::listener::Hysteria2ServerRealm;
use concord_config::proxy::Hysteria2Realm;
use concord_platform::HomeDir;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use quinn::udp::{RecvMeta, Transmit};
use quinn::{AsyncUdpSocket, UdpPoller};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use super::control::ControlClient;
use super::lifecycle::StunState;
use super::punch::handle_punch;
use super::punch_socket::{AttemptGuard, PunchShared, PunchSocket};
use super::sse::{PunchEvent, SseOverflow, SseParser, parse_punch_event};
use super::*;
use crate::hysteria2::realm::{punch, stun};
use crate::server::{Carried, Keep, ServerEnv};
use crate::util::lock;

struct DirectTcpHandler;

impl FlowHandler for DirectTcpHandler {
    fn handle_tcp(&self, meta: FlowMeta, mut stream: BoxStream) {
        tokio::spawn(async move {
            let Address::Socket(addr) = meta.dst else {
                return;
            };
            let Ok(mut remote) = TcpStream::connect(addr).await else {
                return;
            };
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut remote).await;
        });
    }

    fn handle_udp(&self, _flow: UdpFlow<'_>, _payload: UdpPayload<'_>, _reply: &Arc<dyn UdpReply>) {
    }
}

struct MockPoller;

impl fmt::Debug for MockPoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MockPoller")
    }
}

impl UdpPoller for MockPoller {
    fn poll_writable(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

use std::fmt;

struct MockSocket {
    local: SocketAddr,
    incoming: Mutex<VecDeque<(Vec<u8>, SocketAddr)>>,
    sent: Mutex<Vec<(Vec<u8>, SocketAddr)>>,
}

impl fmt::Debug for MockSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockSocket").finish_non_exhaustive()
    }
}

impl MockSocket {
    fn new(packets: Vec<(Vec<u8>, SocketAddr)>) -> Arc<Self> {
        Arc::new(MockSocket {
            local: "127.0.0.1:9000".parse().unwrap(),
            incoming: Mutex::new(packets.into()),
            sent: Mutex::new(Vec::new()),
        })
    }
}

impl AsyncUdpSocket for MockSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(MockPoller)
    }

    fn try_send(&self, transmit: &Transmit<'_>) -> io::Result<()> {
        lock(&self.sent).push((transmit.contents.to_vec(), transmit.destination));
        Ok(())
    }

    fn poll_recv(
        &self,
        _cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut queue = lock(&self.incoming);
        if queue.is_empty() {
            return Poll::Pending;
        }
        let mut count = 0;
        while count < bufs.len() && count < meta.len() {
            let Some((pkt, from)) = queue.pop_front() else {
                break;
            };
            bufs[count][..pkt.len()].copy_from_slice(&pkt);
            meta[count] = RecvMeta {
                addr: from,
                len: pkt.len(),
                stride: pkt.len(),
                ecn: None,
                dst_ip: None,
            };
            count += 1;
        }
        Poll::Ready(Ok(count))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }
}

#[tokio::test]
async fn punch_socket_filters_stun_and_punch_compacts_rest_and_holds_weak_raw() {
    let peer: SocketAddr = "198.51.100.5:4444".parse().unwrap();
    let stun_server: SocketAddr = "198.51.100.1:3478".parse().unwrap();
    let probe = stun::probe(stun_server);
    let punch_meta = punch::Metadata {
        nonce: [0x11; 16],
        key: [0x22; 32],
    };
    let punch_pkt = punch::encode(punch::Kind::Hello, &punch_meta);
    let quic_a = b"quic-packet-alpha".to_vec();
    let quic_b = b"quic-packet-beta".to_vec();

    let mock = MockSocket::new(vec![
        (probe.raw.to_vec(), stun_server),
        (quic_a.clone(), peer),
        (punch_pkt, peer),
        (quic_b.clone(), peer),
    ]);
    let raw: Arc<dyn AsyncUdpSocket> = mock.clone();
    let (stun_tx, mut stun_rx) = mpsc::channel(EVENT_BUFFER);
    let shared = Arc::new(PunchShared::new(&raw, stun_tx));
    let (_id, mut punch_rx) = shared.add_attempt(punch_meta).unwrap();
    let socket = PunchSocket::new(raw, shared.clone());

    let mut b0 = [0u8; 2048];
    let mut b1 = [0u8; 2048];
    let mut b2 = [0u8; 2048];
    let mut b3 = [0u8; 2048];
    let mut meta = [RecvMeta::default(); 4];
    let mut bufs = [
        IoSliceMut::new(&mut b0),
        IoSliceMut::new(&mut b1),
        IoSliceMut::new(&mut b2),
        IoSliceMut::new(&mut b3),
    ];
    let waker = std::task::Waker::noop();
    let mut cx = Context::from_waker(waker);
    let Poll::Ready(Ok(kept)) = socket.poll_recv(&mut cx, &mut bufs, &mut meta) else {
        panic!("expected Ready(Ok(_))");
    };
    assert_eq!(kept, 2, "STUN and punch packets must be filtered out");
    assert_eq!(&bufs[0][..meta[0].len], quic_a.as_slice());
    assert_eq!(&bufs[1][..meta[1].len], quic_b.as_slice());
    assert_eq!(stun_rx.try_recv().unwrap(), probe.raw);
    assert_eq!(punch_rx.try_recv().unwrap(), (peer, punch::Kind::Hello));

    // Dropping PunchSocket must release the raw socket even while PunchShared is still alive.
    let weak_mock = Arc::downgrade(&mock);
    drop(mock);
    assert_eq!(weak_mock.strong_count(), 1);
    drop(socket);
    assert_eq!(
        weak_mock.strong_count(),
        0,
        "PunchShared must hold Weak<AsyncUdpSocket> so dropping PunchSocket frees the port"
    );
    let err = shared.send_raw(peer, b"after-drop").await.unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[test]
fn punch_attempt_cap_is_enforced_and_guard_releases_slot() {
    let raw: Arc<dyn AsyncUdpSocket> = MockSocket::new(Vec::new());
    let (stun_tx, _stun_rx) = mpsc::channel(EVENT_BUFFER);
    let shared = Arc::new(PunchShared::new(&raw, stun_tx));
    let mut guards = Vec::new();
    for i in 0..MAX_PUNCH_ATTEMPTS {
        let meta = punch::Metadata {
            nonce: [i as u8; 16],
            key: [0xaa; 32],
        };
        let (id, _rx) = shared.add_attempt(meta).expect("under cap");
        guards.push(AttemptGuard {
            shared: &shared,
            id,
        });
    }
    let extra = punch::Metadata {
        nonce: [0xff; 16],
        key: [0xbb; 32],
    };
    assert!(shared.add_attempt(extra).is_none());
    guards.pop();
    assert!(shared.add_attempt(extra).is_some());
}

#[test]
fn sse_parser_allows_large_multi_event_chunks_caps_addresses_and_rejects_huge_half_line() {
    let mut parser = SseParser::default();
    let nonce = "0123456789abcdef0123456789abcdef";
    let obfs = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let one_event = format!(
        "event: punch\ndata: {{\"addresses\":[\"198.51.100.1:1000\"],\"nonce\":\"{nonce}\",\"obfs\":\"{obfs}\"}}\n\n"
    );
    // Repeat complete events well past 64 KiB in a single chunk: must parse all without error.
    let repeats = (MAX_SSE_BUFFER / one_event.len()) + 5;
    let big_chunk = one_event.repeat(repeats);
    assert!(big_chunk.len() > MAX_SSE_BUFFER);
    let parsed = parser
        .push(big_chunk.as_bytes())
        .expect("complete events over 64 KiB in one frame must succeed");
    assert_eq!(parsed.len(), repeats);

    // Punch event with 12 addresses must be truncated to MAX_PUNCH_ADDRESSES (8).
    let addrs: Vec<String> = (1..=12)
        .map(|p| format!("198.51.100.1:{}", 2000 + p))
        .collect();
    let many = json!({
        "addresses": addrs,
        "nonce": nonce,
        "obfs": obfs,
    })
    .to_string();
    let event = parse_punch_event(&many).unwrap();
    assert_eq!(event.addresses.len(), MAX_PUNCH_ADDRESSES);

    // Unterminated half-line over 64 KiB must return SseOverflow.
    let oversized = vec![b'a'; MAX_SSE_BUFFER + 1];
    assert!(matches!(parser.push(&oversized), Err(SseOverflow)));
}

async fn start_stun_responder() -> (SocketAddr, tokio::task::JoinHandle<()>) {
    const COOKIE: u32 = 0x2112_A442;
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = sock.recv_from(&mut buf).await {
            if n < 20 || buf.get(0..2) != Some(&[0x00, 0x01]) {
                continue;
            }
            let SocketAddr::V4(v4) = from else {
                continue;
            };
            let mut reply = Vec::with_capacity(32);
            reply.extend_from_slice(&[0x01, 0x01]);
            reply.extend_from_slice(&12u16.to_be_bytes());
            reply.extend_from_slice(&COOKIE.to_be_bytes());
            reply.extend_from_slice(&buf[8..20]);
            reply.extend_from_slice(&0x0020u16.to_be_bytes());
            reply.extend_from_slice(&8u16.to_be_bytes());
            reply.extend_from_slice(&[0x00, 0x01]);
            let xport = v4.port() ^ (COOKIE >> 16) as u16;
            reply.extend_from_slice(&xport.to_be_bytes());
            let xip = u32::from_be_bytes(v4.ip().octets()) ^ COOKIE;
            reply.extend_from_slice(&xip.to_be_bytes());
            let _ = sock.send_to(&reply, from).await;
        }
    });
    (addr, task)
}

fn make_realm_config(realm_addr: SocketAddr, stun_addr: SocketAddr) -> Arc<RealmConfig> {
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path().to_path_buf()));
    let tasks = crate::testing::test_tasks();
    let keep = Keep::Named(Arc::from("test"));
    let mut carried = Carried::default();
    let clock = Arc::new(concord_common::ClockOffset::default());
    let env = ServerEnv {
        home: &home,
        tasks: &tasks,
        keep: &keep,
        installed: &Carried::default(),
        carried: &mut carried,
        clock: &clock,
        trust: None,
        resolver: None,
    };
    let cfg = Hysteria2ServerRealm {
        realm: Hysteria2Realm {
            enable: true,
            server_url: format!("http://{realm_addr}"),
            token: "tok".into(),
            realm_id: "r1".into(),
            stun_servers: vec![stun_addr.to_string()],
            sni: String::new(),
            alpn: Vec::new(),
            skip_cert_verify: false,
            fingerprint: String::new(),
            certificate: String::new(),
            private_key: String::new(),
            name_cert_verify: String::new(),
        },
        proxy: String::new(),
    };
    RealmConfig::new(&cfg, &env).unwrap()
}

struct MockRealmState {
    registers: AtomicUsize,
    heartbeats: AtomicUsize,
    hb_statuses: Mutex<VecDeque<StatusCode>>,
    connects_auth: Mutex<Vec<String>>,
    deregisters_auth: Mutex<Vec<String>>,
    notify: Notify,
}

async fn start_mock_realm(state: Arc<MockRealmState>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = state.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let st = st.clone();
                    async move {
                        let path = req.uri().path().to_owned();
                        let method = req.method().clone();
                        let auth = req
                            .headers()
                            .get(http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        let _ = req.into_body().collect().await;
                        let resp = match (method, path.as_str()) {
                            (Method::POST, "/v1/r1") => {
                                let n = st.registers.fetch_add(1, Ordering::SeqCst) + 1;
                                st.notify.notify_waiters();
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(Bytes::from(
                                        json!({ "session_id": format!("sid-{n}"), "ttl": 2 })
                                            .to_string(),
                                    )))
                                    .unwrap()
                            }
                            (Method::POST, "/v1/r1/heartbeat") => {
                                st.heartbeats.fetch_add(1, Ordering::SeqCst);
                                let status =
                                    lock(&st.hb_statuses).pop_front().unwrap_or(StatusCode::OK);
                                st.notify.notify_waiters();
                                if status.is_success() {
                                    Response::builder()
                                        .status(status)
                                        .body(Full::new(Bytes::from(
                                            json!({ "ttl": 2 }).to_string(),
                                        )))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(status)
                                        .body(Full::new(Bytes::from(
                                            json!({ "error": "err", "message": "hb" }).to_string(),
                                        )))
                                        .unwrap()
                                }
                            }
                            (Method::POST, p) if p.starts_with("/v1/r1/connects/") => {
                                lock(&st.connects_auth).push(auth);
                                st.notify.notify_waiters();
                                Response::builder()
                                    .status(StatusCode::NO_CONTENT)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap()
                            }
                            (Method::DELETE, "/v1/r1") => {
                                lock(&st.deregisters_auth).push(auth);
                                st.notify.notify_waiters();
                                Response::builder()
                                    .status(StatusCode::NO_CONTENT)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap()
                            }
                            _ => Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                        };
                        Ok::<_, hyper::Error>(resp)
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    (addr, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heartbeat_keeps_session_on_500_and_reregisters_on_401_and_404() {
    let (stun_addr, stun_task) = start_stun_responder().await;
    let state = Arc::new(MockRealmState {
        registers: AtomicUsize::new(0),
        heartbeats: AtomicUsize::new(0),
        hb_statuses: Mutex::new(VecDeque::from([
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::UNAUTHORIZED,
            StatusCode::NOT_FOUND,
        ])),
        connects_auth: Mutex::new(Vec::new()),
        deregisters_auth: Mutex::new(Vec::new()),
        notify: Notify::new(),
    });
    let (realm_addr, realm_task) = start_mock_realm(state.clone()).await;

    let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let runtime_quinn = quinn::default_runtime().unwrap();
    let raw: Arc<dyn AsyncUdpSocket> = runtime_quinn.wrap_udp_socket(udp).unwrap();
    let (stun_tx, stun_rx) = mpsc::channel(EVENT_BUFFER);
    let shared = Arc::new(PunchShared::new(&raw, stun_tx));
    let _keep_socket = PunchSocket::new(raw.clone(), shared.clone());

    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: Arc::from("hy2-test"),
        special: None,
        handler: Arc::new(DirectTcpHandler),
        tasks: tasks.clone(),
    });
    let cfg = make_realm_config(realm_addr, stun_addr);
    let (session_tx, mut session_rx) = watch::channel(String::new());
    let runtime = Arc::new(RealmRuntime {
        cfg: cfg.clone(),
        control: ControlClient::new(cfg, cx.clone()),
        shared,
        cx,
        last_published: Mutex::default(),
        session_tx,
        stun: AsyncMutex::new(StunState {
            rx: stun_rx,
            servers: None,
            addresses: Vec::new(),
            fetched_at: None,
        }),
    });

    // Pump STUN replies from the real loopback socket into PunchSocket::poll_recv.
    let stop = CancellationToken::new();
    let stop_recv = stop.clone();
    let recv_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        let mut meta = [RecvMeta::default(); 1];
        let mut poller = raw.clone().create_io_poller();
        loop {
            tokio::select! {
                () = stop_recv.cancelled() => return,
                res = std::future::poll_fn(|cx| {
                    let mut slices = [IoSliceMut::new(&mut buf)];
                    _keep_socket.poll_recv(cx, &mut slices, &mut meta)
                }) => {
                    if res.is_err() {
                        return;
                    }
                }
            }
            let _ = &mut poller;
        }
    });

    let lifecycle = tokio::spawn(runtime.clone().run_lifecycle(stop.clone()));

    // Wait for initial registration (sid-1) and first heartbeat (HTTP 500).
    tokio::time::timeout(Duration::from_secs(5), async {
        while state.heartbeats.load(Ordering::SeqCst) < 1 {
            state.notify.notified().await;
        }
    })
    .await
    .expect("first heartbeat (500) did not run");
    // Give the lifecycle task a moment to process the 500 response.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        state.registers.load(Ordering::SeqCst),
        1,
        "HTTP 500 on heartbeat must NOT trigger re-registration"
    );
    assert_eq!(*runtime.session_tx.borrow(), "sid-1");

    // Verify handle_punch still posts connects with sid-1 after the transient 500!
    let punch_stop = CancellationToken::new();
    let punch_event = PunchEvent {
        addresses: vec!["127.0.0.1:9".parse().unwrap()],
        metadata: punch::Metadata {
            nonce: [0x33; 16],
            key: [0x44; 32],
        },
        nonce_hex: "33333333333333333333333333333333".into(),
    };
    let punch_task = tokio::spawn({
        let rt = runtime.clone();
        let ps = punch_stop.clone();
        async move { handle_punch(&rt, punch_event, ps).await }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while lock(&state.connects_auth).is_empty() {
            state.notify.notified().await;
        }
    })
    .await
    .expect("handle_punch should still POST connects after transient 500");
    assert_eq!(lock(&state.connects_auth)[0], "Bearer sid-1");
    punch_stop.cancel();
    let _ = punch_task.await;

    // Wait for HTTP 401 -> re-register (sid-2) and HTTP 404 -> re-register (sid-3).
    tokio::time::timeout(Duration::from_secs(6), async {
        while *session_rx.borrow_and_update() != "sid-3" {
            session_rx.changed().await.unwrap();
        }
    })
    .await
    .expect("401 and 404 heartbeats must trigger re-registration");
    assert_eq!(state.registers.load(Ordering::SeqCst), 3);
    assert_eq!(*runtime.session_tx.borrow(), "sid-3");

    // Cancelling stop sends DELETE with sid-3.
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(3), lifecycle)
        .await
        .expect("lifecycle should exit on stop")
        .unwrap();
    assert_eq!(lock(&state.deregisters_auth).as_slice(), ["Bearer sid-3"]);

    recv_task.abort();
    realm_task.abort();
    stun_task.abort();
}

#[tokio::test]
async fn handle_punch_aborts_immediately_on_stop_during_unresponsive_stun() {
    // Unresponsive UDP blackhole socket for STUN (drops all packets).
    let blackhole = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let blackhole_addr = blackhole.local_addr().unwrap();
    let raw: Arc<dyn AsyncUdpSocket> = MockSocket::new(Vec::new());
    let (stun_tx, stun_rx) = mpsc::channel(EVENT_BUFFER);
    let shared = Arc::new(PunchShared::new(&raw, stun_tx));
    let _keep = PunchSocket::new(raw, shared.clone());

    let tasks = crate::testing::test_tasks();
    let cx = Arc::new(InboundCx {
        name: Arc::from("hy2-cancel"),
        special: None,
        handler: Arc::new(DirectTcpHandler),
        tasks,
    });
    let cfg = make_realm_config("127.0.0.1:1".parse().unwrap(), blackhole_addr);
    let (session_tx, _session_rx) = watch::channel("sid-live".into());
    let runtime = Arc::new(RealmRuntime {
        cfg: cfg.clone(),
        control: ControlClient::new(cfg, cx.clone()),
        shared,
        cx,
        last_published: Mutex::default(),
        session_tx,
        stun: AsyncMutex::new(StunState {
            rx: stun_rx,
            servers: None,
            addresses: Vec::new(),
            fetched_at: None,
        }),
    });

    let stop = CancellationToken::new();
    let started = Instant::now();
    let event = PunchEvent {
        addresses: vec!["127.0.0.1:9".parse().unwrap()],
        metadata: punch::Metadata {
            nonce: [0x55; 16],
            key: [0x66; 32],
        },
        nonce_hex: "55555555555555555555555555555555".into(),
    };
    let task = tokio::spawn({
        let stop = stop.clone();
        async move { handle_punch(&runtime, event, stop).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    stop.cancel();
    tokio::time::timeout(Duration::from_millis(500), task)
        .await
        .expect("handle_punch must cancel immediately during STUN")
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "cancellation took {:?}",
        started.elapsed()
    );
    drop(blackhole);
}
