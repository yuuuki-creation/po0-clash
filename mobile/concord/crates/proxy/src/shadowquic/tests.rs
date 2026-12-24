#![allow(
    clippy::disallowed_methods,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the tests run a loopback server on plain sockets"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use concord_common::sync::lock;
use concord_common::{Address, DialCx, Initiator, Outbound, PacketBuf, recv_packet, send_packet};
use concord_config::proxy::ProxyKind;
use concord_config::{Capabilities, ProxyParse, parse_proxy};
use concord_quic::{BbrProfile, DatagramHub, ObfsSpec};
use concord_test_support::udp_echo;
use concord_tls::{TlsOptions, TrustStore};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};

use super::wire::{control_entry, datagram, read_control_entry, split_datagram};
use super::{Settings, ShadowQuic, Shared, controller};
use crate::addr_codec::SOCKS;
use crate::ctx::BuildCtx;
use crate::node::Egress;
use crate::quic::{Crypto, LinkTransport, QuicLink};
use crate::testing::{HeldLookup, quic_server, quic_server_tuned, test_env};

struct RouteTable {
    map: Mutex<HashMap<u16, (Arc<UdpSocket>, SocketAddr)>>,
    changed: tokio::sync::watch::Sender<usize>,
}

impl Default for RouteTable {
    fn default() -> Self {
        let (changed, _) = tokio::sync::watch::channel(0);
        RouteTable {
            map: Mutex::new(HashMap::new()),
            changed,
        }
    }
}

impl RouteTable {
    fn insert(&self, id: u16, socket: Arc<UdpSocket>, to: SocketAddr) {
        lock(&self.map).insert(id, (socket, to));
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
    }

    async fn resolve(&self, id: u16) -> Option<(Arc<UdpSocket>, SocketAddr)> {
        let mut rx = self.changed.subscribe();
        loop {
            if let Some(route) = lock(&self.map).get(&id).cloned() {
                return Some(route);
            }
            rx.changed().await.ok()?;
        }
    }
}

type Routes = Arc<RouteTable>;

#[derive(Default)]
struct Seen {
    accepted: AtomicUsize,
    brutal_rx: Mutex<Option<u64>>,
    control_entries: Mutex<Vec<(Address, u16)>>,
}

#[derive(Clone, Copy, Default)]
struct Quirks {
    reply_before_introduction: bool,
    brutal_reply: Option<(u64, bool)>,
}

async fn serve(endpoint: quinn::Endpoint, seen: Arc<Seen>, quirks: Quirks) {
    while let Some(incoming) = endpoint.accept().await {
        seen.accepted.fetch_add(1, Ordering::SeqCst);
        let (seen, routes) = (seen.clone(), Routes::default());
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else {
                return;
            };
            tokio::spawn(relay_datagrams(conn.clone(), routes.clone()));
            tokio::spawn(relay_streams(conn.clone(), routes.clone()));
            while let Ok((send, recv)) = conn.accept_bi().await {
                tokio::spawn(command(
                    conn.clone(),
                    send,
                    recv,
                    routes.clone(),
                    seen.clone(),
                    quirks,
                ));
            }
        });
    }
}

async fn relay_datagrams(conn: quinn::Connection, routes: Routes) {
    while let Ok(message) = conn.read_datagram().await {
        let Some((id, payload)) = split_datagram(&message) else {
            continue;
        };
        if let Ok(Some((socket, to))) =
            tokio::time::timeout(Duration::from_secs(5), routes.resolve(id)).await
        {
            socket.send_to(payload, to).await.unwrap();
        }
    }
}

async fn relay_streams(conn: quinn::Connection, routes: Routes) {
    while let Ok(mut stream) = conn.accept_uni().await {
        let routes = routes.clone();
        tokio::spawn(async move {
            let id = stream.read_u16().await.unwrap();
            loop {
                let Ok(len) = stream.read_u16().await else {
                    return;
                };
                let mut payload = vec![0u8; usize::from(len)];
                stream.read_exact(&mut payload).await.unwrap();
                if let Ok(Some((socket, to))) =
                    tokio::time::timeout(Duration::from_secs(5), routes.resolve(id)).await
                {
                    socket.send_to(&payload, to).await.unwrap();
                }
            }
        });
    }
}

async fn command(
    conn: quinn::Connection,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    routes: Routes,
    seen: Arc<Seen>,
    quirks: Quirks,
) {
    match recv.read_u8().await.unwrap() {
        0x01 => {
            let target = SOCKS.read(&mut recv).await.unwrap();
            let socket = tokio::net::TcpStream::connect(target.to_string())
                .await
                .unwrap();
            let (mut read, mut write) = socket.into_split();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                while let Ok(Some(n)) = recv.read(&mut buf).await {
                    if write.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n) = read.read(&mut buf).await {
                if n == 0 || send.write_all(&buf[..n]).await.is_err() {
                    break;
                }
            }
            let _ = send.finish();
        }
        kind @ (0x03 | 0x04) => {
            associate(conn, send, recv, routes, seen, quirks, kind == 0x04).await
        }
        0xff => {
            let mut opcode = [0u8; 8];
            recv.read_exact(&mut opcode).await.unwrap();
            assert_eq!(u64::from_be_bytes(opcode), 0x6d69_686f_6d6f_0001);
            let mut frame = [0u8; 12];
            recv.read_exact(&mut frame).await.unwrap();
            *lock(&seen.brutal_rx) = Some(u64::from_be_bytes(frame[4..12].try_into().unwrap()));
            let (rx, auto) = quirks.brutal_reply.unwrap_or((0, true));
            let mut reply = vec![1u8, u8::from(auto), 0, 8];
            reply.extend_from_slice(&rx.to_be_bytes());
            send.write_all(&reply).await.unwrap();
            let _ = send.finish();
        }
        other => panic!("unexpected command {other}"),
    }
}

async fn associate(
    conn: quinn::Connection,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    routes: Routes,
    seen: Arc<Seen>,
    quirks: Quirks,
    over_stream: bool,
) {
    assert_eq!(
        SOCKS.read(&mut recv).await.unwrap(),
        Address::new("0.0.0.0", 0)
    );
    let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let announced = Arc::new(Mutex::new(HashMap::<SocketAddr, u16>::new()));
    let replies = {
        let (socket, conn, announced) = (socket.clone(), conn.clone(), announced.clone());
        let (announce_tx, mut announce_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(entry) = announce_rx.recv().await {
                if send.write_all(&entry).await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            let mut streams: HashMap<u16, quinn::SendStream> = HashMap::new();
            while let Ok((n, from)) = socket.recv_from(&mut buf).await {
                let fresh = !lock(&announced).contains_key(&from);
                let id = {
                    let mut announced = lock(&announced);
                    let next = 900 + announced.len() as u16;
                    *announced.entry(from).or_insert(next)
                };
                let entry = control_entry(&Address::Socket(from), id).unwrap();
                if fresh && !quirks.reply_before_introduction {
                    announce_tx.send(entry.clone()).unwrap();
                }
                if over_stream {
                    if let std::collections::hash_map::Entry::Vacant(slot) = streams.entry(id) {
                        let mut stream = conn.open_uni().await.unwrap();
                        stream.write_all(&id.to_be_bytes()).await.unwrap();
                        slot.insert(stream);
                    }
                    let stream = streams.get_mut(&id).unwrap();
                    stream.write_all(&(n as u16).to_be_bytes()).await.unwrap();
                    stream.write_all(&buf[..n]).await.unwrap();
                } else {
                    conn.send_datagram(Bytes::from(datagram(id, &buf[..n])))
                        .unwrap();
                }
                if fresh && quirks.reply_before_introduction {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    announce_tx.send(entry).unwrap();
                }
            }
        })
    };
    while let Ok((addr, id)) = read_control_entry(&mut recv).await {
        lock(&seen.control_entries).push((addr.clone(), id));
        let Address::Socket(to) = addr else {
            continue;
        };
        routes.insert(id, socket.clone(), to);
    }
    replies.abort();
}

fn client_link(
    port: u16,
    initial: Arc<dyn quinn::congestion::ControllerFactory + Send + Sync>,
) -> QuicLink {
    let options = TlsOptions {
        server_name: Some("localhost".to_string()),
        alpn: vec!["h3".to_string()],
        skip_cert_verify: true,
        ..TlsOptions::default()
    };
    let tls = concord_tls::quic_client_config(&options, TrustStore::new(b"", Vec::new()), &["h3"])
        .unwrap();
    QuicLink {
        tasks: crate::testing::test_tasks(),
        egress: Egress::new("sq", &Default::default()),
        server: Address::new("127.0.0.1", port),
        server_name: Some("localhost".to_string()),
        crypto: Crypto::Rustls(tls),
        transport: LinkTransport::Switchable {
            transport: super::transport(&Default::default(), None),
            initial,
        },
        obfs: ObfsSpec::None,
        hop: None,
    }
}

fn outbound_with_controller(
    port: u16,
    settings: Settings,
    initial: Arc<dyn quinn::congestion::ControllerFactory + Send + Sync>,
) -> ShadowQuic {
    ShadowQuic {
        info: crate::node::info(
            "sq",
            concord_common::OutboundKind::ShadowQuic,
            "127.0.0.1",
            port,
            true,
        ),
        link: client_link(port, initial),
        settings,
        current: crate::session_slot::SessionSlot::default(),
    }
}

fn outbound(port: u16, settings: Settings) -> ShadowQuic {
    outbound_with_controller(
        port,
        settings,
        controller("", concord_quic::bbr_window(0), BbrProfile::Standard),
    )
}

fn plain() -> Settings {
    Settings {
        over_stream: false,
        up: 0,
        down: 0,
        bbr_window: concord_quic::bbr_window(0),
        profile: BbrProfile::Standard,
    }
}

async fn running(quirks: Quirks) -> (u16, Arc<Seen>, quinn::Endpoint) {
    let (endpoint, port) = quic_server(b"h3", |socket| socket);
    let seen = Arc::new(Seen::default());
    tokio::spawn(serve(endpoint.clone(), seen.clone(), quirks));
    (port, seen, endpoint)
}

fn address(addr: SocketAddr) -> Address {
    Address::Socket(addr)
}

async fn exchange(session: &dyn concord_common::PacketSession, to: SocketAddr, size: usize) {
    let data: Vec<u8> = (0..size).map(|i| (i % 253) as u8).collect();
    let mut packet = PacketBuf::with_headroom(session.headroom());
    packet.extend_from_slice(&data);
    send_packet(session, &mut packet, &address(to))
        .await
        .unwrap();
    let (got, from) = tokio::time::timeout(Duration::from_secs(10), recv_packet(session))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.as_slice(), data);
    assert_eq!(from, address(to));
}

#[tokio::test]
async fn a_connect_stream_carries_bytes_to_the_target() {
    let (port, _seen, _server) = running(Quirks::default()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut conn, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 64];
        let n = conn.read(&mut buf).await.unwrap();
        conn.write_all(&buf[..n]).await.unwrap();
    });
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let mut stream = outbound(port, plain())
        .connect(&cx, &address(target))
        .await
        .unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut got = [0u8; 4];
    stream.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"ping");
}

#[tokio::test]
async fn a_connection_made_across_a_reset_is_not_kept() {
    let (port, seen, _server) = running(Quirks::default()).await;
    let target = concord_test_support::tcp_echo().await;
    let mut node = outbound(port, plain());
    node.link.server = Address::new("localhost", port);
    let node = Arc::new(node);
    let held = HeldLookup::new();
    let straddling = {
        let (node, env) = (node.clone(), held.env());
        tokio::spawn(async move {
            let cx = DialCx::new(&env, Initiator::Direct, None);
            node.connect(&cx, &address(target)).await.map(drop)
        })
    };
    held.entered().await;
    node.reset_sessions();
    held.release();
    let outcome = crate::testing::settled(straddling).await;
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    node.connect(&cx, &address(target)).await.unwrap();
    assert_eq!(
        seen.accepted.load(Ordering::SeqCst),
        2,
        "the next request went over the connection made before the reset"
    );
    assert!(outcome.is_err());
}

async fn udp_session(over_stream: bool, quirks: Quirks) -> Arc<Seen> {
    let (port, seen, _server) = running(quirks).await;
    let (first, second) = (udp_echo().await, udp_echo().await);
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let node = outbound(
        port,
        Settings {
            over_stream,
            ..plain()
        },
    );
    let session = node.associate(&cx, &address(first)).await.unwrap();
    for size in [10usize, 1000] {
        exchange(&*session, first, size).await;
        exchange(&*session, second, size).await;
    }
    drop(session);
    seen
}

#[tokio::test]
async fn datagram_mode_keeps_one_id_per_destination() {
    let seen = udp_session(false, Quirks::default()).await;
    assert_eq!(lock(&seen.control_entries).len(), 2);
}

#[tokio::test]
async fn stream_mode_carries_packets_both_ways() {
    udp_session(true, Quirks::default()).await;
}

#[tokio::test]
async fn peer_disconnect_wakes_udp_receivers() {
    for over_stream in [false, true] {
        let (port, _seen, server) = running(Quirks::default()).await;
        let target = udp_echo().await;
        let env = test_env();
        let cx = DialCx::new(&env, Initiator::Direct, None);
        let node = outbound(
            port,
            Settings {
                over_stream,
                ..plain()
            },
        );
        let active = node.associate(&cx, &address(target)).await.unwrap();
        let idle = node.associate(&cx, &address(target)).await.unwrap();
        exchange(&*active, target, 10).await;

        let receive = async { tokio::join!(recv_packet(&*active), recv_packet(&*idle)) };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(biased; receive, async {
                server.close(0u32.into(), b"peer disconnected");
            })
        })
        .await
        .expect("UDP receivers stayed pending after the QUIC peer closed");
        for result in [result.0, result.1] {
            assert_eq!(result.err().unwrap().kind(), std::io::ErrorKind::BrokenPipe);
        }
    }
}

#[tokio::test]
async fn control_eof_wakes_udp_receiver_with_an_open_uni_stream() {
    let (server, port) = quic_server(b"h3", |socket| socket);
    let node = outbound(
        port,
        Settings {
            over_stream: true,
            ..plain()
        },
    );
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let target = Address::new("127.0.0.1", 53);
    let (session, (peer, mut control, mut request)) =
        tokio::join!(node.associate(&cx, &target), async {
            let peer = server.accept().await.unwrap().await.unwrap();
            let (control, mut request) = peer.accept_bi().await.unwrap();
            assert_eq!(request.read_u8().await.unwrap(), super::ASSOCIATE_STREAM);
            assert_eq!(
                SOCKS.read(&mut request).await.unwrap(),
                super::unspecified()
            );
            (peer, control, request)
        });
    let session = session.unwrap();
    let id = 42;
    control
        .write_all(&control_entry(&target, id).unwrap())
        .await
        .unwrap();
    let mut reply = peer.open_uni().await.unwrap();
    reply.write_u16(id).await.unwrap();
    reply.write_u16(4).await.unwrap();
    reply.write_all(b"echo").await.unwrap();

    let limit = Duration::from_secs(2);
    let (data, from) = tokio::time::timeout(limit, recv_packet(&*session))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(data.as_slice(), b"echo");
    assert_eq!(from, target);

    let (result, ()) = tokio::time::timeout(limit, async {
        tokio::join!(biased; recv_packet(&*session), async {
            control.finish().unwrap();
        })
    })
    .await
    .expect("UDP receiver stayed pending after control EOF");
    assert_eq!(result.err().unwrap().kind(), std::io::ErrorKind::BrokenPipe);
    let request_end = tokio::time::timeout(limit, request.read(&mut [0]))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request_end, None);
    assert!(peer.close_reason().is_none());
    drop(reply);
}

#[tokio::test]
async fn connection_close_wakes_a_stream_waiting_for_its_udp_id() {
    let hub = Shared::default();
    let waiting = tokio::time::timeout(Duration::from_secs(2), hub.target(42));
    let (result, ()) = tokio::join!(biased; waiting, async { hub.close_all() });
    assert_eq!(
        result.unwrap().err().unwrap().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[tokio::test]
async fn a_reply_ahead_of_its_introduction_is_held() {
    udp_session(
        false,
        Quirks {
            reply_before_introduction: true,
            ..Quirks::default()
        },
    )
    .await;
}

#[tokio::test]
async fn the_bandwidth_exchange_tells_the_server_the_download_rate() {
    let (port, seen, _server) = running(Quirks::default()).await;
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let node = outbound(
        port,
        Settings {
            up: 1_000_000,
            down: 2_000_000,
            ..plain()
        },
    );
    let target = udp_echo().await;
    let session = node.associate(&cx, &address(target)).await.unwrap();
    exchange(&*session, target, 20).await;
    for _ in 0..50 {
        if lock(&seen.brutal_rx).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(*lock(&seen.brutal_rx), Some(2_000_000));
}

fn built(extra: Value) -> Result<(), crate::ctx::BuildError> {
    let mut proxy = json!({"name": "s", "type": "shadowquic", "server": "127.0.0.1", "port": 1});
    if let (Some(base), Some(more)) = (proxy.as_object_mut(), extra.as_object()) {
        base.extend(more.clone());
    }
    let ProxyParse::Ok(def) =
        parse_proxy(proxy.as_object().unwrap(), &Capabilities::full()).unwrap()
    else {
        panic!("quarantined");
    };
    let ProxyKind::ShadowQuic(opts) = &def.kind else {
        unreachable!()
    };
    super::build(
        &def,
        opts,
        &BuildCtx::new(
            TrustStore::new(b"", Vec::new()),
            crate::testing::test_tasks(),
        ),
    )
    .map(drop)
}

#[test]
fn build_options_follow_the_go_adapter() {
    assert!(built(json!({})).is_ok());
    assert!(built(json!({"quic-versions": ["V1", "rfc-9000", "v2"]})).is_ok());
    assert!(built(json!({"quic-versions": ["v3"]})).is_err());
    let v2 = built(json!({"quic-versions": ["v2"]})).err().unwrap();
    assert!(v2.is_unsupported());
    assert!(built(json!({"congestion-controller": "bbr", "up": "5 Mbps", "alpn": ["h3"]})).is_ok());
}

#[tokio::test]
async fn a_server_that_cannot_prove_itself_is_refused() {
    let (port, _seen, _server) = running(Quirks::default()).await;
    let proxy = json!({"name": "s", "type": "shadowquic", "server": "127.0.0.1", "port": port,
        "username": "u", "password": "p", "sni": "localhost"});
    let ProxyParse::Ok(def) =
        parse_proxy(proxy.as_object().unwrap(), &Capabilities::full()).unwrap()
    else {
        panic!("quarantined");
    };
    let ProxyKind::ShadowQuic(opts) = &def.kind else {
        unreachable!()
    };
    let node = super::build(
        &def,
        opts,
        &BuildCtx::new(
            TrustStore::new(b"", Vec::new()),
            crate::testing::test_tasks(),
        ),
    )
    .unwrap();
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let err = tokio::time::timeout(
        Duration::from_secs(10),
        node.connect(&cx, &Address::new("127.0.0.1", 9)),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert!(
        err.to_string().contains("jls authentication failed"),
        "{err}"
    );
}

#[tokio::test]
async fn stream_open_failure_does_not_retry_on_a_new_connection() {
    use std::future::Future;

    let (endpoint, port) = quic_server_tuned(
        b"h3",
        |socket| socket,
        |transport| {
            transport.max_concurrent_bidi_streams(1u32.into());
        },
    );
    let accepted = Arc::new(AtomicUsize::new(0));
    let (first_tx, first_rx) = tokio::sync::oneshot::channel::<quinn::Connection>();
    let server = {
        let endpoint = endpoint.clone();
        let accepted = accepted.clone();
        tokio::spawn(async move {
            let mut first_tx = Some(first_tx);
            while let Some(incoming) = endpoint.accept().await {
                let count = accepted.fetch_add(1, Ordering::SeqCst) + 1;
                let Ok(conn) = incoming.await else {
                    continue;
                };
                if count == 1 {
                    if let Some(tx) = first_tx.take() {
                        let _ = tx.send(conn.clone());
                    }
                    let _ = conn.accept_bi().await;
                } else {
                    tokio::spawn(async move {
                        while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                            let _ = recv.read_u8().await;
                            let _ = SOCKS.read(&mut recv).await;
                            let _ = send.write_all(b"ok").await;
                            let _ = send.finish();
                        }
                    });
                }
            }
        })
    };

    let node = outbound(port, plain());
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let target = Address::new("127.0.0.1", 80);
    let _held = node.connect(&cx, &target).await.unwrap();
    let first_conn = tokio::time::timeout(Duration::from_secs(5), first_rx)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(accepted.load(Ordering::SeqCst), 1);

    let mut second = std::pin::pin!(node.connect(&cx, &target));
    std::future::poll_fn(|poll_cx| {
        assert!(second.as_mut().poll(poll_cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    first_conn.close(0u32.into(), b"closed while opening stream");
    let err = tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::Other);
    assert!(matches!(
        err.get_ref()
            .and_then(|inner| inner.downcast_ref::<quinn::ConnectionError>()),
        Some(quinn::ConnectionError::ApplicationClosed(_))
    ));
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        1,
        "a failed open_bi must not silently dial a replacement connection"
    );

    let mut fresh = node.connect(&cx, &target).await.unwrap();
    let mut reply = [0u8; 2];
    fresh.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"ok");
    assert_eq!(accepted.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn brutal_negotiation_installs_shadowquic_pacer_and_auto_falls_back_to_bbr() {
    let (port, _seen, _server) = running(Quirks {
        brutal_reply: Some((500_000, false)),
        ..Quirks::default()
    })
    .await;
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let node = outbound(
        port,
        Settings {
            up: 1_000_000,
            down: 2_000_000,
            ..plain()
        },
    );
    let conn = node.offer(&cx).await.unwrap();
    wait_task_finished(&conn.tasks[1]).await;
    let metrics = conn.shared.quic.conn.congestion_state().metrics(None);
    assert_eq!(metrics.pacing_rate, Some(500_000 * 8));
    assert_eq!(metrics.min_pacing_delay, Some(Duration::from_millis(1)));
    assert!(metrics.send_quantum.is_some());

    struct SeedBrutalFactory;

    impl quinn::congestion::ControllerFactory for SeedBrutalFactory {
        fn build(
            self: Arc<Self>,
            now: std::time::Instant,
            _current_mtu: u16,
        ) -> Box<dyn quinn::congestion::Controller> {
            Box::new(concord_quic::Brutal::shadowquic(
                100_000,
                Duration::ZERO,
                now,
            ))
        }
    }

    let (auto_port, auto_seen, _auto_server) = running(Quirks {
        brutal_reply: Some((0, true)),
        ..Quirks::default()
    })
    .await;
    let auto_node = outbound_with_controller(
        auto_port,
        Settings {
            up: 1_000_000,
            down: 2_000_000,
            ..plain()
        },
        Arc::new(SeedBrutalFactory),
    );
    let auto_conn = auto_node.offer(&cx).await.unwrap();
    wait_task_finished(&auto_conn.tasks[1]).await;
    assert_eq!(*lock(&auto_seen.brutal_rx), Some(2_000_000));
    assert_bbr_pacing(&auto_conn.shared.quic.conn, 500_000);
}

/// BBR with its explicit pacing, not Brutal at `brutal_rate` bytes per second.
fn assert_bbr_pacing(conn: &quinn::Connection, brutal_rate: u64) {
    let metrics = conn.congestion_state().metrics(None);
    let rate = metrics.pacing_rate.expect("BBR paces explicitly") / 8;
    assert_ne!(rate, brutal_rate);
    assert!(metrics.congestion_window >= 20_000);
    let mtu = u64::from(conn.stats().path.current_mtu);
    assert_eq!(metrics.send_quantum, Some((rate * 4 / 1_000).max(10 * mtu)));
}

async fn wait_task_finished(task: &tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background negotiate task did not finish");
}

#[tokio::test]
async fn dual_stack_happy_eyeballs_applies_brutal_to_winning_connection() {
    use std::net::Ipv4Addr;

    let (v4_ep, v6_ep, port, env) = crate::testing::dual_stack_quic_servers(b"h3");
    let v6_started = Arc::new(tokio::sync::Notify::new());

    let v4_task = {
        let ep = v4_ep.clone();
        let v6_started = v6_started.clone();
        tokio::spawn(async move {
            let incoming = ep.accept().await.unwrap();
            v6_started.notified().await;
            let conn = incoming.await.unwrap();
            let (mut send, mut recv) = conn.accept_bi().await.unwrap();
            assert_eq!(recv.read_u8().await.unwrap(), 0xff);
            let mut rest = [0u8; 20];
            recv.read_exact(&mut rest).await.unwrap();
            let mut reply = vec![1u8, 0, 0, 8];
            reply.extend_from_slice(&10_000u64.to_be_bytes());
            send.write_all(&reply).await.unwrap();
            let _ = send.finish();
            conn.closed().await;
        })
    };

    let v6_task = {
        let ep = v6_ep.clone();
        let v6_started = v6_started.clone();
        tokio::spawn(async move {
            let _held = ep.accept().await.unwrap();
            v6_started.notify_one();
            std::future::pending::<()>().await;
        })
    };

    let mut node = outbound(
        port,
        Settings {
            up: 1_000_000,
            down: 1_000_000,
            ..plain()
        },
    );
    node.link.server = Address::new("sq.test", port);
    let cx = DialCx::new(&env, Initiator::Direct, None);
    let conn = tokio::time::timeout(Duration::from_secs(5), node.offer(&cx))
        .await
        .expect("dual-stack shadowquic offer timed out")
        .unwrap();
    assert_eq!(
        conn.shared.quic.conn.remote_address(),
        SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)
    );
    wait_task_finished(&conn.tasks[1]).await;
    let cwnd = conn.shared.quic.conn.stats().path.cwnd;
    assert!(
        cwnd < 20_000,
        "winning IPv4 shadowquic connection kept initial cwnd ({cwnd}) instead of Brutal"
    );
    let metrics = conn.shared.quic.conn.congestion_state().metrics(None);
    assert_eq!(metrics.pacing_rate, Some(10_000 * 8));
    assert!(metrics.send_quantum.is_some());

    drop(conn);
    v4_ep.close(0u32.into(), b"");
    v6_ep.close(0u32.into(), b"");
    v4_task.abort();
    v6_task.abort();
}

#[tokio::test]
async fn delayed_negotiate_on_replaced_connection_does_not_overwrite_newer_connection() {
    let (endpoint, port) = quic_server(b"h3", |socket| socket);
    let first_entered = Arc::new(tokio::sync::Notify::new());
    let release_first = Arc::new(tokio::sync::Notify::new());

    let server_task = {
        let endpoint = endpoint.clone();
        let first_entered = first_entered.clone();
        let release_first = release_first.clone();
        tokio::spawn(async move {
            let mut conn_num = 0usize;
            while let Some(incoming) = endpoint.accept().await {
                conn_num += 1;
                let first_entered = first_entered.clone();
                let release_first = release_first.clone();
                tokio::spawn(async move {
                    let Ok(conn) = incoming.await else {
                        return;
                    };
                    let Ok((mut send, mut recv)) = conn.accept_bi().await else {
                        return;
                    };
                    assert_eq!(recv.read_u8().await.unwrap(), 0xff);
                    let mut rest = [0u8; 20];
                    recv.read_exact(&mut rest).await.unwrap();
                    let reply = if conn_num == 1 {
                        first_entered.notify_one();
                        release_first.notified().await;
                        let mut bytes = vec![1u8, 0, 0, 8];
                        bytes.extend_from_slice(&10_000u64.to_be_bytes());
                        bytes
                    } else {
                        let mut bytes = vec![1u8, 1, 0, 8];
                        bytes.extend_from_slice(&0u64.to_be_bytes());
                        bytes
                    };
                    let _ = send.write_all(&reply).await;
                    let _ = send.finish();
                    conn.closed().await;
                });
            }
        })
    };

    let node = outbound(
        port,
        Settings {
            up: 1_000_000,
            down: 1_000_000,
            ..plain()
        },
    );
    let env = test_env();
    let cx = DialCx::new(&env, Initiator::Direct, None);

    let first = node.offer(&cx).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), first_entered.notified())
        .await
        .expect("first connection never started bandwidth negotiation");

    // Replace the cached session while the first connection (and its negotiate task) is still alive.
    node.forget(&first);
    let second = node.offer(&cx).await.unwrap();
    wait_task_finished(&second.tasks[1]).await;
    assert!(
        second.shared.quic.conn.stats().path.cwnd >= 40_960,
        "second connection should be on BBR"
    );

    release_first.notify_one();
    wait_task_finished(&first.tasks[1]).await;

    let first_cwnd = first.shared.quic.conn.stats().path.cwnd;
    let second_cwnd = second.shared.quic.conn.stats().path.cwnd;
    assert!(
        first_cwnd < 20_000,
        "first connection did not receive its own Brutal controller (cwnd={first_cwnd})"
    );
    assert!(
        second_cwnd >= 40_960,
        "first connection's delayed negotiate overwrote second connection's BBR (cwnd={second_cwnd})"
    );
    let first_metrics = first.shared.quic.conn.congestion_state().metrics(None);
    assert_eq!(first_metrics.pacing_rate, Some(10_000 * 8));
    assert!(first_metrics.send_quantum.is_some());
    assert_bbr_pacing(&second.shared.quic.conn, 10_000);

    drop(first);
    drop(second);
    endpoint.close(0u32.into(), b"");
    server_task.abort();
}
