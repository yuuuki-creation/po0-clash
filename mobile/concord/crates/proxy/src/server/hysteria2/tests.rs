use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use concord_common::serve::{ReloadOutcome, UdpEndpointService};
use concord_common::{ClockOffset, PacketSession, Tasks};
use concord_platform::HomeDir;
use indexmap::IndexMap;
use quinn::Runtime;

use super::super::packets::{IdleSession, UDP_IDLE};
use super::super::quic_testing::{
    Flows, Running, client_endpoint, close_and_drain, inbound_cx_on, tls_setup, unnamed_tls,
};
use super::*;
use crate::hysteria2::wire::{UdpHeader, put_udp_header, put_varint, read_varint, tcp_request};
use crate::server::{Carried, Keep};
use crate::util::lock;

mod masquerade;

/// A server without a masquerade directory reads nothing from its home.
fn home() -> Arc<HomeDir> {
    Arc::new(HomeDir::new(std::env::temp_dir()))
}

fn new_server(cfg: &Hysteria2Server, home: &Arc<HomeDir>) -> Hysteria2 {
    try_server(cfg, home).unwrap()
}

fn try_server(cfg: &Hysteria2Server, home: &Arc<HomeDir>) -> Result<Hysteria2, ServerError> {
    let tasks = crate::testing::test_tasks();
    let keep = Keep::Named("hy2-test".into());
    let mut carried = Carried::default();
    let clock = Arc::new(ClockOffset::default());
    let env = ServerEnv {
        home,
        tasks: &tasks,
        keep: &keep,
        installed: &Carried::default(),
        carried: &mut carried,
        clock: &clock,
        resolver: None,
        trust: None,
    };
    Hysteria2::new(cfg, tls_setup(), &env)
}

fn config(users: &[(&str, &str)]) -> Hysteria2Server {
    Hysteria2Server {
        users: users
            .iter()
            .map(|(name, password)| ((*name).to_owned(), (*password).to_owned()))
            .collect::<IndexMap<_, _>>(),
        obfs: Hysteria2Obfs::None,
        up: String::new(),
        down: String::new(),
        ignore_client_bandwidth: false,
        tls: unnamed_tls(),
        alpn: Vec::new(),
        udp_mtu: 0,
        cwnd: 0,
        bbr_profile: String::new(),
        initial_stream_window: 0,
        max_stream_window: 0,
        initial_conn_window: 0,
        max_conn_window: 0,
        mux: Default::default(),
        masquerade: None,
        realm: None,
    }
}

fn server(users: &[(&str, &str)]) -> UdpEndpointService {
    quic::endpoint(new_server(&config(users), &home()))
}

type Requests = h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>;

/// A connection takes one HTTP/3 client: a second would open a second control stream, which
/// the server refuses.
async fn h3(conn: &quinn::Connection) -> Requests {
    let (mut driver, requests) = h3::client::new(h3_quinn::Connection::new(conn.clone()))
        .await
        .unwrap();
    tokio::spawn(async move {
        let _ = driver.wait_idle().await;
    });
    requests
}

async fn authenticate(requests: &mut Requests, password: &str) -> u16 {
    authenticate_at(requests, password, "0").await
}

/// Authentication that declares `rx` as the rate the client receives at.
async fn authenticate_at(requests: &mut Requests, password: &str, rx: &str) -> u16 {
    let request = http::Request::builder()
        .method(http::Method::POST)
        .uri("https://hysteria/auth")
        .header("Hysteria-Auth", password)
        .header("Hysteria-CC-RX", rx)
        .body(())
        .unwrap();
    let mut exchange = requests.send_request(request).await.unwrap();
    exchange.finish().await.unwrap();
    exchange.recv_response().await.unwrap().status().as_u16()
}

/// A HEADERS frame asking to authenticate, its field section built from the QPACK static
/// table alone (RFC 9204 section 4.5): entries 20 `:method POST`, 23 `:scheme https`, and the
/// names of 0 `:authority` and 1 `:path`.
fn auth_headers(password: &str) -> Vec<u8> {
    let indexed = |entry: u8| 0xc0 | entry;
    let named = |entry: u8| 0x50 | entry;
    let mut block = vec![0, 0, indexed(20), indexed(23)];
    for (entry, value) in [(0, "hysteria"), (1, "/auth")] {
        block.extend([named(entry), value.len() as u8]);
        block.extend(value.as_bytes());
    }
    for (name, value) in [("hysteria-auth", password), ("hysteria-cc-rx", "0")] {
        block.extend([0x27, (name.len() - 7) as u8]);
        block.extend(name.as_bytes());
        block.push(value.len() as u8);
        block.extend(value.as_bytes());
    }
    let mut frame = Vec::new();
    put_varint(&mut frame, 0x01);
    put_varint(&mut frame, block.len() as u64);
    frame.extend(block);
    frame
}

async fn requests_tcp(conn: &quinn::Connection) -> bool {
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    send.write_all(&tcp_request("1.2.3.4:80")).await.unwrap();
    let mut first = [0u8; 1];
    matches!(recv.read(&mut first).await, Ok(Some(1)))
}

#[tokio::test]
async fn a_wrong_password_gets_the_404_and_no_tcp_is_served_before_authentication() {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    assert!(!requests_tcp(&conn).await);
    let mut requests = h3(&conn).await;
    assert_eq!(authenticate(&mut requests, "wrong").await, 404);
    assert!(!requests_tcp(&conn).await);
    assert_eq!(running.flows.opened(), []);

    assert_eq!(authenticate(&mut requests, "secret").await, AUTH_OK);
    requests_tcp(&conn).await;
    let opened = running.flows.wait_for(1).await;
    assert_eq!(
        opened,
        [(Address::new("1.2.3.4", 80), Some(Arc::from("alice")))]
    );
}

#[tokio::test]
async fn an_empty_username_authenticates_as_none_for_tcp_and_udp() {
    let running = Running::start(server(&[("", "secret")]));
    let conn = running.connect(b"h3").await;
    let mut requests = h3(&conn).await;
    assert_eq!(authenticate(&mut requests, "secret").await, AUTH_OK);
    requests_tcp(&conn).await;
    let opened = running.flows.wait_for(1).await;
    assert_eq!(opened, [(Address::new("1.2.3.4", 80), None)]);

    conn.send_datagram(datagram(9)).unwrap();
    let packets = running.flows.datagrams(1).await;
    assert_eq!(packets.len(), 1);
    assert_eq!(running.flows.udp_users(), [None]);
}

#[tokio::test]
async fn a_header_block_over_the_limit_is_refused_from_its_length_and_the_connection_stays() {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    let mut requests = h3(&conn).await;
    let (mut send, _recv) = conn.open_bi().await.unwrap();
    let mut head = Vec::new();
    put_varint(&mut head, 0x01);
    put_varint(&mut head, MAX_HEADER_BYTES + 1);
    send.write_all(&head).await.unwrap();
    let excessive_load = VarInt::from_u32(0x107);
    assert_eq!(send.stopped().await.unwrap(), Some(excessive_load));
    assert_eq!(authenticate(&mut requests, "secret").await, AUTH_OK);
}

#[tokio::test]
async fn an_answered_authentication_stops_its_request_with_h3_no_error() {
    let h3_no_error = VarInt::from_u32(0x100);
    assert_eq!(stop_code_of_auth("secret").await, Some(h3_no_error));
}

#[tokio::test]
async fn a_wrong_password_s_404_stops_its_request_with_h3_no_error() {
    let h3_no_error = VarInt::from_u32(0x100);
    assert_eq!(stop_code_of_auth("wrong").await, Some(h3_no_error));
}

/// The code the server stops an authentication request with once it has answered, the
/// request left open so that only the server's stop can end the wait.
async fn stop_code_of_auth(password: &str) -> Option<VarInt> {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    let _requests = h3(&conn).await;
    let (mut send, _recv) = conn.open_bi().await.unwrap();
    send.write_all(&auth_headers(password)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), send.stopped())
        .await
        .expect("the server kept reading the answered request")
        .unwrap()
}

#[tokio::test]
async fn a_kept_port_takes_new_users_for_new_connections_and_keeps_open_ones() {
    let running = Running::start(server(&[("alice", "one")]));
    let open = running.connect(b"h3").await;
    let mut open_requests = h3(&open).await;
    assert_eq!(authenticate(&mut open_requests, "one").await, AUTH_OK);

    assert_eq!(
        running.reload(&server(&[("bob", "two")])),
        ReloadOutcome::Applied,
    );
    let mut obfs_cfg = config(&[("bob", "two")]);
    obfs_cfg.obfs = Hysteria2Obfs::Salamander("obfs-pw".into());
    assert_eq!(
        running.reload(&quic::endpoint(new_server(&obfs_cfg, &home()))),
        ReloadOutcome::Rebind,
    );
    requests_tcp(&open).await;
    let opened = running.flows.wait_for(1).await;
    assert_eq!(opened.first().unwrap().1.as_deref(), Some("alice"));

    let stale = running.connect(b"h3").await;
    assert_eq!(authenticate(&mut h3(&stale).await, "one").await, 404);
    let fresh = running.connect(b"h3").await;
    assert_eq!(authenticate(&mut h3(&fresh).await, "two").await, AUTH_OK);
}

fn datagram(session: u32) -> Bytes {
    let mut out = Vec::new();
    put_udp_header(
        &mut out,
        &UdpHeader {
            session,
            packet: 0,
            fragment: 0,
            fragments: 1,
            addr: "1.2.3.4:53",
        },
    );
    out.extend_from_slice(b"query");
    Bytes::from(out)
}

#[tokio::test]
async fn an_idle_udp_session_ends_and_frees_its_id() {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    let sessions = Sessions::<String>::default();
    let (_, inbox) = sessions.register(|_| Some(7)).unwrap();
    tokio::time::pause();
    let session = IdleSession::new(inbox, |idle| {
        TimedSender(Sender::new(7, conn, DEFAULT_UDP_MTU), idle)
    });
    let start = tokio::time::Instant::now();
    let mut buf = PacketBuf::take();
    let ended = std::future::poll_fn(|cx| session.poll_recv(cx, &mut buf)).await;
    assert_eq!(ended.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(start.elapsed(), UDP_IDLE);
    assert!(
        sessions
            .register(|taken| (!taken(7)).then_some(7))
            .is_some(),
        "the idle session kept its id"
    );
}

#[tokio::test]
async fn an_empty_reply_is_sent_when_its_header_alone_exceeds_the_udp_mtu() {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    let before = conn.datagram_send_buffer_space();
    let mut empty = PacketBuf::take();
    empty.clear();
    Sender::new(7, conn.clone(), 8)
        .send(&mut empty, &Address::new("1.2.3.4", 53))
        .unwrap();
    assert!(
        conn.datagram_send_buffer_space() < before,
        "the send reported success and queued nothing"
    );
}

#[tokio::test]
async fn a_stopped_listener_frees_its_port_while_a_udp_reply_is_kept() {
    let running = Running::start(server(&[("alice", "secret")]));
    let conn = running.connect(b"h3").await;
    let mut requests = h3(&conn).await;
    assert_eq!(authenticate(&mut requests, "secret").await, AUTH_OK);
    conn.send_datagram(datagram(7)).unwrap();
    running.flows.datagrams(1).await;
    drop(requests);
    close_and_drain(&conn).await;
    running.stop_and_rebind().await;
}

#[test]
fn the_client_rate_picks_brutal_or_bbr_as_sing_quic_does() {
    let mbps = 125_000;
    for (up, down, ignore, rx, pace) in [
        ("", "", false, 0, Some(Pace::Bbr)),
        ("", "", false, mbps, Some(Pace::Brutal(mbps))),
        ("1 Mbps", "", false, 9 * mbps, Some(Pace::Brutal(mbps))),
        ("", "", true, mbps, Some(Pace::Bbr)),
        ("", "1 Mbps", true, 0, None),
        ("", "1 Mbps", true, mbps, Some(Pace::Brutal(mbps))),
    ] {
        let mut config = config(&[]);
        config.up = up.into();
        config.down = down.into();
        config.ignore_client_bandwidth = ignore;
        let server = new_server(&config, &home());
        assert_eq!(
            server.pace(rx),
            pace,
            "up {up:?} down {down:?} ignore {ignore} rx {rx}"
        );
    }
}

/// What a test sees and rewrites of the datagrams on a server's socket.
trait Tap: std::fmt::Debug + Send + Sync + 'static {
    fn sending(&self, _transmit: &mut quinn::udp::Transmit<'_>) {}
    fn received(&self, info: &mut quinn::udp::RecvMeta);
}

#[derive(Debug)]
struct Tapped<T> {
    inner: Arc<dyn quinn::AsyncUdpSocket>,
    tap: T,
}

impl<T: Tap> quinn::AsyncUdpSocket for Tapped<T> {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        self.inner.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &quinn::udp::Transmit<'_>) -> io::Result<()> {
        let mut transmit = transmit.clone();
        self.tap.sending(&mut transmit);
        self.inner.try_send(&transmit)
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [io::IoSliceMut<'_>],
        meta: &mut [quinn::udp::RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let count = ready!(self.inner.poll_recv(cx, bufs, meta))?;
        for info in meta.iter_mut().take(count) {
            self.tap.received(info);
        }
        Poll::Ready(Ok(count))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

/// Each source port the server received from, where it differs from the one before.
#[derive(Debug)]
struct SeenPorts(Arc<Mutex<Vec<u16>>>);

impl Tap for SeenPorts {
    fn received(&self, info: &mut quinn::udp::RecvMeta) {
        let mut seen = lock(&self.0);
        let port = info.addr.port();
        if seen.last().copied() != Some(port) {
            seen.push(port);
        }
    }
}

/// Shows the server the IPv4 client at this address, once set, as a NAT that moved it would.
#[derive(Debug)]
struct NatIp(Arc<Mutex<Option<Ipv4Addr>>>);

impl Tap for NatIp {
    fn sending(&self, transmit: &mut quinn::udp::Transmit<'_>) {
        if let Some(ip) = *lock(&self.0)
            && transmit.destination.ip() == IpAddr::V4(ip)
        {
            transmit.destination.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
    }

    fn received(&self, info: &mut quinn::udp::RecvMeta) {
        if let Some(ip) = *lock(&self.0) {
            info.addr.set_ip(IpAddr::V4(ip));
        }
    }
}

fn wrap(socket: std::net::UdpSocket) -> Arc<dyn quinn::AsyncUdpSocket> {
    quinn::TokioRuntime.wrap_udp_socket(socket).unwrap()
}

/// A QUIC endpoint of `service` on `socket`; the caller accepts from it.
fn endpoint_on(
    service: &Hysteria2,
    socket: Arc<dyn quinn::AsyncUdpSocket>,
    tasks: &Tasks,
) -> quinn::Endpoint {
    quinn::Endpoint::new_with_abstract_socket(
        quinn::EndpointConfig::default(),
        Some(service.server_config(&())),
        socket,
        Arc::new(concord_quic::TrackedRuntime(tasks.clone())),
    )
    .unwrap()
}

#[allow(
    clippy::disallowed_methods,
    reason = "loopback echo server and QUIC endpoint for port-hopping test"
)]
#[tokio::test]
async fn client_port_hopping_rotates_source_port_across_two_hops() {
    use concord_common::{DialCx, Initiator};
    use concord_config::{Capabilities, ProxyParse, parse_proxy};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::ctx::BuildCtx;

    let echo_addr = concord_test_support::tcp_echo().await;
    let service = Arc::new(new_server(&config(&[("alice", "secret")]), &home()));
    let raw_udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let server_addr = raw_udp.local_addr().unwrap();
    let seen_ports = Arc::new(Mutex::new(Vec::new()));
    let wrapped = Arc::new(Tapped {
        inner: wrap(raw_udp),
        tap: SeenPorts(seen_ports.clone()),
    });
    let tasks = crate::testing::test_tasks();
    let endpoint = endpoint_on(&service, wrapped, &tasks);
    let flows = Arc::new(Flows::default());
    flows.forward();
    let inbound_cx = inbound_cx_on(flows.clone(), tasks.clone());
    let accept_task = tasks.spawn({
        let endpoint = endpoint.clone();
        let service = service.clone();
        let inbound_cx = inbound_cx.clone();
        async move {
            if let Some(incoming) = endpoint.accept().await {
                let peer = Peer {
                    src: incoming.remote_address(),
                    local: server_addr,
                };
                service.connection(incoming, peer, inbound_cx, ()).await;
            }
        }
    });

    let node = serde_json::json!({
        "name": "hy2-hop",
        "type": "hysteria2",
        "server": "127.0.0.1",
        "port": server_addr.port(),
        "ports": server_addr.port().to_string(),
        "hop-interval": "5",
        "password": "secret",
        "sni": "localhost",
        "skip-cert-verify": true,
    });
    let Ok(ProxyParse::Ok(def)) = parse_proxy(node.as_object().unwrap(), &Capabilities::full())
    else {
        panic!("hysteria2 node should parse");
    };
    let outbound = crate::build_outbound(
        &def,
        &BuildCtx::new(
            concord_tls::TrustStore::new(b"", Vec::new()),
            crate::testing::test_tasks(),
        ),
    )
    .unwrap();

    let env = crate::testing::test_env();
    let cx = DialCx::new(&env, Initiator::Other, None);
    let mut stream = outbound
        .connect(&cx, &Address::Socket(echo_addr))
        .await
        .unwrap();

    async fn roundtrip(stream: &mut concord_common::BoxStream, payload: &[u8]) {
        stream.write_all(payload).await.unwrap();
        stream.flush().await.unwrap();
        let mut got = vec![0u8; payload.len()];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut got))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, payload);
    }

    roundtrip(&mut stream, b"before-hop").await;
    let port0 = *lock(&seen_ports).last().unwrap();

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();

    roundtrip(&mut stream, b"after-hop-1").await;
    let port1 = *lock(&seen_ports).last().unwrap();
    assert_ne!(port1, port0, "first hop must rotate client source port");

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    tokio::time::resume();

    roundtrip(&mut stream, b"after-hop-2").await;
    let port2 = *lock(&seen_ports).last().unwrap();
    assert_ne!(port2, port1, "second hop must rotate client source port");
    assert_eq!(
        flows.opened().len(),
        1,
        "a hop must not reopen the TCP flow"
    );

    drop(stream);
    drop(outbound);
    endpoint.close(VarInt::from_u32(0), b"");
    accept_task.abort();
}

/// A client authenticated at a server whose connection state the test holds.
struct Migrating {
    server_conn: Arc<Conn>,
    client_ep: quinn::Endpoint,
    client_conn: quinn::Connection,
    requests: Requests,
    endpoint: quinn::Endpoint,
    accept_task: tokio::task::JoinHandle<()>,
}

impl Migrating {
    async fn start(
        socket: Arc<dyn quinn::AsyncUdpSocket>,
        flows: Arc<Flows>,
        rx: &str,
    ) -> Migrating {
        let server_addr = socket.local_addr().unwrap();
        let service = Arc::new(new_server(&config(&[("alice", "secret")]), &home()));
        let tasks = crate::testing::test_tasks();
        let endpoint = endpoint_on(&service, socket, &tasks);
        let inbound_cx = inbound_cx_on(flows, tasks.clone());

        let (conn_tx, conn_rx) = tokio::sync::oneshot::channel::<Arc<Conn>>();
        let accept_task = tasks.spawn({
            let endpoint = endpoint.clone();
            async move {
                let incoming = endpoint.accept().await.unwrap();
                let peer = Peer {
                    src: incoming.remote_address(),
                    local: server_addr,
                };
                let controllers = SwitchFactory::new(Arc::new(concord_quic::cubic()));
                let config = Arc::new(service.connection_config(Some(controllers.clone())));
                let conn = incoming.accept_with(config).unwrap().await.unwrap();
                let (routed, for_h3) = mpsc::channel(1);
                let server_conn = Arc::new(Conn {
                    server: service,
                    conn,
                    peer,
                    cx: inbound_cx,
                    controllers,
                    auth: watch::channel(Auth::Pending).0,
                    sessions: Sessions::default(),
                });
                let _ = conn_tx.send(server_conn.clone());
                tokio::join!(
                    server_conn.http(for_h3),
                    server_conn.streams(routed),
                    server_conn.datagrams()
                );
            }
        });

        let client_ep = client_endpoint(SocketAddr::new(server_addr.ip(), 0), b"h3");
        let client_conn = client_ep
            .connect(server_addr, "localhost")
            .unwrap()
            .await
            .unwrap();
        let server_conn = tokio::time::timeout(Duration::from_secs(5), conn_rx)
            .await
            .unwrap()
            .unwrap();
        let mut requests = h3(&client_conn).await;
        assert_eq!(authenticate_at(&mut requests, "secret", rx).await, AUTH_OK);
        Migrating {
            server_conn,
            client_ep,
            client_conn,
            requests,
            endpoint,
            accept_task,
        }
    }

    /// The pacing negotiated at authentication: Brutal at the declared rate, else BBR.
    fn assert_pacing(&self, brutal: bool, when: &str) {
        let conn = &self.server_conn.conn;
        let metrics = conn.congestion_state().metrics(None);
        if brutal {
            assert_eq!(
                metrics.pacing_rate,
                Some(10_000 * 8),
                "{when}: lost Brutal pacing rate"
            );
            assert!(
                metrics.send_quantum.is_some(),
                "{when}: lost Brutal send_quantum"
            );
            let cwnd = conn.stats().path.cwnd;
            assert!(cwnd < 20_000, "{when}: server cwnd reverted to {cwnd}");
        } else {
            let rate = metrics
                .pacing_rate
                .unwrap_or_else(|| panic!("{when}: BBR reverted to cubic (pacing_rate=None)"))
                / 8;
            assert_ne!(rate, 10_000, "{when}");
            assert!(metrics.congestion_window >= 20_000, "{when}");
            let mtu = u64::from(conn.stats().path.current_mtu);
            let quantum = (rate * 4 / 1_000).max(10 * mtu);
            assert_eq!(metrics.send_quantum, Some(quantum), "{when}");
        }
    }

    fn close(self) {
        drop(self.requests);
        self.client_conn.close(VarInt::from_u32(0), b"");
        self.endpoint.close(VarInt::from_u32(0), b"");
        self.accept_task.abort();
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "IPv6 loopback client rebind test for server path migration"
)]
#[tokio::test]
async fn ipv6_client_port_migration_keeps_negotiated_brutal_and_bbr() {
    for (rx_header, expect_brutal) in [("10000", true), ("0", false)] {
        let raw_udp = std::net::UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let flows = Arc::new(Flows::default());
        let run = Migrating::start(wrap(raw_udp), flows.clone(), rx_header).await;
        run.assert_pacing(expect_brutal, "before IPv6 migration");

        let old_port = run.server_conn.conn.remote_address().port();
        let next_udp = std::net::UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let new_port = next_udp.local_addr().unwrap().port();
        assert_ne!(new_port, old_port);
        run.client_ep.rebind(next_udp).unwrap();

        requests_tcp(&run.client_conn).await;
        flows.wait_for(1).await;
        assert_eq!(
            run.server_conn.conn.remote_address().port(),
            new_port,
            "server must have migrated to the new IPv6 client port"
        );

        run.assert_pacing(expect_brutal, "after IPv6 migration");
        run.close();
    }
}

#[allow(
    clippy::disallowed_methods,
    reason = "loopback IPv4 IP-change migration test via a NAT tap"
)]
#[tokio::test]
async fn ipv4_client_ip_change_keeps_negotiated_brutal_and_bbr() {
    let migrated_ip = Ipv4Addr::new(198, 51, 100, 2);

    for (rx_header, expect_brutal) in [("10000", true), ("0", false)] {
        let echo_addr = concord_test_support::tcp_echo().await;
        let raw_udp = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let peer_ip = Arc::new(Mutex::new(None));
        let wrapped = Arc::new(Tapped {
            inner: wrap(raw_udp),
            tap: NatIp(peer_ip.clone()),
        });
        let flows = Arc::new(Flows::default());
        flows.forward();
        let run = Migrating::start(wrapped, flows, rx_header).await;

        // Exercise a TCP stream before migrating IPv4 address.
        let (mut send, mut recv) = run.client_conn.open_bi().await.unwrap();
        let mut req = tcp_request(&echo_addr.to_string());
        let payload = b"before-ip-change";
        req.extend_from_slice(payload);
        send.write_all(&req).await.unwrap();
        // Skip the Hysteria2 TCP response header ([status=0, msg_len=0, pad_len(varint), pad...]).
        let mut status = [0u8; 1];
        recv.read_exact(&mut status).await.unwrap();
        assert_eq!(status[0], 0);
        let (msg_len, _) = read_varint(&mut recv).await.unwrap().unwrap();
        assert_eq!(msg_len, 0);
        let (pad_len, _) = read_varint(&mut recv).await.unwrap().unwrap();
        let mut pad = vec![0u8; usize::try_from(pad_len).unwrap()];
        recv.read_exact(&mut pad).await.unwrap();
        let mut echoed = [0u8; 16];
        tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut echoed))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&echoed, payload);

        run.assert_pacing(expect_brutal, "before IPv4 IP change");

        // Flip perceived client IPv4 address to trigger Quinn PathData::new migration.
        *lock(&peer_ip) = Some(migrated_ip);
        send.write_all(b"after-ip-change").await.unwrap();
        let mut tail = [0u8; 15];
        tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut tail))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&tail, b"after-ip-change");
        assert_eq!(
            run.server_conn.conn.remote_address().ip(),
            IpAddr::V4(migrated_ip),
            "server must have migrated to the new IPv4 address"
        );

        run.assert_pacing(expect_brutal, "after IPv4 IP change");
        drop(send);
        drop(recv);
        run.close();
    }
}

#[test]
fn socket_key_changes_with_gecko_and_realm_opts() {
    let base = new_server(&config(&[("alice", "secret")]), &home());

    let mut gecko_cfg = config(&[("alice", "secret")]);
    gecko_cfg.obfs = Hysteria2Obfs::Gecko {
        password: "gpw".into(),
        min_packet_size: 600,
        max_packet_size: 1100,
    };
    let gecko = new_server(&gecko_cfg, &home());
    assert!(base.same_socket(&new_server(&config(&[("bob", "other")]), &home())));
    assert!(!base.same_socket(&gecko));

    let mut realm_cfg = gecko_cfg.clone();
    realm_cfg.realm = Some(Box::new(concord_config::listener::Hysteria2ServerRealm {
        realm: concord_config::proxy::Hysteria2Realm {
            enable: true,
            server_url: "https://127.0.0.1:8443".into(),
            token: "tok".into(),
            realm_id: "edge1".into(),
            stun_servers: vec!["127.0.0.1:3478".into()],
            skip_cert_verify: true,
            ..Default::default()
        },
        proxy: String::new(),
    }));
    let with_realm = new_server(&realm_cfg, &home());
    assert!(!gecko.same_socket(&with_realm));
}

#[test]
fn gecko_rejects_invalid_packet_size_range() {
    for (min, max) in [(1400, 1000), (0, 4096)] {
        let mut cfg = config(&[("alice", "secret")]);
        cfg.obfs = Hysteria2Obfs::Gecko {
            password: "gpw".into(),
            min_packet_size: min,
            max_packet_size: max,
        };
        let err = try_server(&cfg, &home())
            .err()
            .expect("invalid gecko range must fail");
        assert!(err.to_string().contains("gecko"), "{err}");
    }
}

#[tokio::test]
async fn hysteria2_rejects_sing_mux_and_uot_over_real_endpoint() {
    let running = Running::start(server(&[("alice", "pw")]));
    let conn = running.connect(b"h3").await;
    let mut reqs = h3(&conn).await;
    assert_eq!(authenticate(&mut reqs, "pw").await, AUTH_OK);

    let udp_dst = Address::Socket("1.1.1.1:53".parse().unwrap());
    let mut uot_v2 = vec![1u8];
    crate::addr_codec::SOCKS
        .write(&udp_dst, &mut uot_v2)
        .unwrap();
    uot_v2.extend_from_slice(&[0, 2, b'v', b'2']);
    let mut uot_legacy = Vec::new();
    crate::addr_codec::UOT
        .write(&udp_dst, &mut uot_legacy)
        .unwrap();
    uot_legacy.extend_from_slice(&[0, 2, b'v', b'1']);

    for (target, probe) in [
        ("sp.mux.sing-box.arpa:444", &[0u8, 0][..]),
        ("v1.mux.cool:0", b"no"),
        ("sp.v2.udp-over-tcp.arpa:0", &uot_v2),
        ("sp.udp-over-tcp.arpa:0", &uot_legacy),
    ] {
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let mut wire = tcp_request(target);
        wire.extend_from_slice(probe);
        send.write_all(&wire).await.unwrap();
        let res = tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(128))
            .await
            .expect("rejected stream did not close");
        if let Ok(bytes) = res {
            assert!(bytes.is_empty(), "rejected {target} sent {bytes:?}");
        }
    }
    // Normal TCP dispatches; zero reserved TCP or UoT datagrams leaked.
    let _ = requests_tcp(&conn).await;
    let opened = running.flows.wait_for(1).await;
    assert_eq!(
        opened,
        [(Address::new("1.2.3.4", 80), Some(Arc::from("alice")))]
    );
    assert!(running.flows.udp_users().is_empty());
}
