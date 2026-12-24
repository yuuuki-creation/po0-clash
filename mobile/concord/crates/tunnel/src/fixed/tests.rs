#![allow(clippy::unwrap_used, reason = "tests assert on loopback sockets")]
#![allow(
    clippy::disallowed_methods,
    reason = "loopback services the flows are dialed to"
)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::mesh::MeshClaims;
use concord_common::{FlowHandler, InboundInfo, InboundKind, Network, SocketFactory, TunnelMode};
use concord_net::LoopbackGuard;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

use super::*;
use crate::runtime::{LiveOptions, Tunnel, TunnelStatus};
use crate::table::ConnTable;
use crate::udp::tests::lifecycle::{GateOutbound, test_runtime_over};

struct Rig {
    tunnel: Tunnel,
    gate: Arc<GateOutbound>,
    runtime: Arc<Runtime>,
}

fn rig_over(sockets: Option<Arc<dyn SocketFactory>>, mesh: Option<Arc<dyn MeshClaims>>) -> Rig {
    let table = ConnTable::new(
        Arc::new(concord_common::event::NullSink),
        crate::test_tasks(),
    );
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let gate = GateOutbound::arc(false, []);
    let runtime = test_runtime_over(&tunnel, gate.clone(), sockets, mesh);
    tunnel.set_status(TunnelStatus::Running);
    Rig {
        tunnel,
        gate,
        runtime,
    }
}

fn rig() -> Rig {
    rig_over(None, None)
}

fn meta(network: Network, src: SocketAddr, dst: SocketAddr) -> FlowMeta {
    FlowMeta {
        network,
        inbound: InboundInfo::new(InboundKind::Tailscale),
        src,
        dst: Address::Socket(dst),
        dscp: 0,
    }
}

fn peer(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2)), port)
}

impl Rig {
    fn inner(&self) -> &Arc<Inner> {
        self.tunnel.inner()
    }

    fn open_tcp(&self, dst: SocketAddr, scope: &CancellationToken) -> DuplexStream {
        let (ours, theirs) = tokio::io::duplex(4096);
        self.tunnel.handle_tcp_fixed(
            meta(Network::Tcp, peer(40000), dst),
            Box::new(theirs),
            scope.clone(),
        );
        ours
    }
}

async fn service(ip: IpAddr) -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind((ip, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

async fn accept(listener: &TcpListener) -> TcpStream {
    let accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
    accepted.expect("the service is dialed").unwrap().0
}

async fn ended(stream: &mut DuplexStream) {
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut [0; 8])).await;
    assert!(matches!(read.expect("the flow ends"), Ok(0) | Err(_)));
}

async fn answers(rig: &Rig, ip: IpAddr) {
    let (listener, addr) = service(ip).await;
    let scope = CancellationToken::new();
    let mut client = rig.open_tcp(addr, &scope);
    let mut backend = accept(&listener).await;
    client.write_all(b"ping").await.unwrap();
    let mut got = [0; 4];
    backend.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"ping");
    backend.write_all(b"pong").await.unwrap();
    client.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"pong");
    assert_eq!(
        rig.gate.dials.load(Ordering::SeqCst),
        0,
        "no outbound was asked"
    );
    scope.cancel();
}

#[tokio::test]
async fn a_connection_is_dialed_at_loopback_from_a_device_socket() {
    answers(&rig(), Ipv4Addr::LOCALHOST.into()).await;
}

#[tokio::test]
async fn global_mode_does_not_carry_the_connection_away() {
    let rig = rig();
    rig.tunnel.set_live(LiveOptions {
        mode: TunnelMode::Global,
        ..LiveOptions::default()
    });
    answers(&rig, Ipv4Addr::LOCALHOST.into()).await;
}

#[tokio::test]
async fn rules_do_not_carry_the_connection_away() {
    let rig = rig();
    rig.tunnel.set_live(LiveOptions {
        mode: TunnelMode::Rule,
        ..LiveOptions::default()
    });
    answers(&rig, Ipv4Addr::LOCALHOST.into()).await;
}

#[tokio::test]
async fn ipv6_off_does_not_refuse_the_v6_loopback() {
    let rig = rig();
    rig.runtime.outbounds.set_dial_flags(false, false);
    answers(&rig, Ipv6Addr::LOCALHOST.into()).await;
}

struct ClaimsEverything;

#[async_trait]
impl MeshClaims for ClaimsEverything {
    fn name(&self, _host: &str) -> concord_common::mesh::NameClaim {
        concord_common::mesh::NameClaim::Yes
    }

    fn addr(&self, _ip: IpAddr) -> Option<Arc<str>> {
        Some(Arc::from("peer"))
    }

    fn subnet(&self, _ip: IpAddr) -> Option<Arc<str>> {
        Some(Arc::from("peer"))
    }

    fn has_subnets(&self) -> bool {
        true
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

#[tokio::test]
async fn a_joined_network_claiming_loopback_does_not_take_the_connection() {
    let rig = rig_over(None, Some(Arc::new(ClaimsEverything)));
    answers(&rig, Ipv4Addr::LOCALHOST.into()).await;
}

#[tokio::test]
async fn a_scope_cancelled_before_the_flow_runs_dials_nothing() {
    let rig = rig();
    let (listener, addr) = service(Ipv4Addr::LOCALHOST.into()).await;
    let scope = CancellationToken::new();
    scope.cancel();
    let mut client = rig.open_tcp(addr, &scope);
    ended(&mut client).await;
    let dialed = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
    assert!(dialed.is_err());
}

#[derive(Default)]
struct HangingSockets {
    dialing: Notify,
}

#[async_trait]
impl SocketFactory for HangingSockets {
    async fn connect_tcp(&self, _target: SocketAddr, _opts: &SockOpts) -> io::Result<TcpStream> {
        self.dialing.notify_one();
        std::future::pending().await
    }

    fn bind_udp(&self, _peer: IpAddr, _opts: &SockOpts) -> io::Result<UdpSocket> {
        Err(io::ErrorKind::Unsupported.into())
    }

    fn ip4p(&self, addr: SocketAddr) -> SocketAddr {
        addr
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_the_scope_ends_a_dial_that_is_still_waiting() {
    let sockets = Arc::new(HangingSockets::default());
    let rig = rig_over(Some(sockets.clone()), None);
    let scope = CancellationToken::new();
    let started = Instant::now();
    let mut client = rig.open_tcp((Ipv4Addr::LOCALHOST, 22).into(), &scope);
    sockets.dialing.notified().await;
    scope.cancel();
    let _ = client.read(&mut [0; 8]).await;
    assert!(
        started.elapsed() < DIAL_TIMEOUT,
        "it did not wait for the dial's own timeout"
    );
}

#[tokio::test]
async fn cancelling_the_scope_ends_a_relay_to_a_silent_service() {
    let rig = rig();
    let (listener, addr) = service(Ipv4Addr::LOCALHOST.into()).await;
    let scope = CancellationToken::new();
    let mut client = rig.open_tcp(addr, &scope);
    let mut backend = accept(&listener).await;
    client.write_all(b"x").await.unwrap();
    backend.read_exact(&mut [0; 1]).await.unwrap();
    scope.cancel();
    ended(&mut client).await;
}

#[tokio::test]
async fn cancelling_the_scope_ends_a_relay_the_peer_has_half_closed() {
    let rig = rig();
    let (listener, addr) = service(Ipv4Addr::LOCALHOST.into()).await;
    let scope = CancellationToken::new();
    let mut client = rig.open_tcp(addr, &scope);
    let mut backend = accept(&listener).await;
    client.shutdown().await.unwrap();
    assert_eq!(backend.read(&mut [0; 1]).await.unwrap(), 0);
    scope.cancel();
    ended(&mut client).await;
}

#[tokio::test]
async fn closing_every_connection_ends_an_admitted_one() {
    let rig = rig();
    let (listener, addr) = service(Ipv4Addr::LOCALHOST.into()).await;
    let scope = CancellationToken::new();
    let mut client = rig.open_tcp(addr, &scope);
    let mut backend = accept(&listener).await;
    client.write_all(b"x").await.unwrap();
    backend.read_exact(&mut [0; 1]).await.unwrap();
    rig.inner().table.close_all();
    ended(&mut client).await;
    assert!(!scope.is_cancelled());
}

type Sent = mpsc::UnboundedSender<Vec<u8>>;

struct Heard(Sent);

impl UdpReply for Heard {
    fn poll_write_back(
        &self,
        _cx: &mut Context<'_>,
        payload: &[u8],
        _from: &Address,
    ) -> Poll<io::Result<()>> {
        let _ = self.0.send(payload.to_vec());
        Poll::Ready(Ok(()))
    }
}

struct Peer {
    addr: SocketAddr,
    reply: Arc<dyn UdpReply>,
    heard: mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Peer {
    fn new(port: u16) -> Self {
        let (tx, heard) = mpsc::unbounded_channel();
        Peer {
            addr: peer(port),
            reply: Arc::new(Heard(tx)),
            heard,
        }
    }

    fn send(&self, assoc: &Arc<dyn UdpAssoc>, dst: SocketAddr, payload: &[u8]) {
        let flow = UdpFlow {
            inbound: &InboundInfo::new(InboundKind::Tailscale),
            src: self.addr,
            conn: 0,
            dst: Address::Socket(dst),
            dscp: 0,
        };
        assoc.handle(flow, UdpPayload::Borrowed(payload), &self.reply);
    }

    async fn hears(&mut self, payload: &[u8]) {
        let got = tokio::time::timeout(Duration::from_secs(5), self.heard.recv()).await;
        assert_eq!(got.expect("a reply").unwrap(), payload);
    }

    async fn hears_nothing(&mut self) {
        let got = tokio::time::timeout(Duration::from_millis(300), self.heard.recv()).await;
        assert!(!matches!(got, Ok(Some(_))), "{got:?}");
    }
}

async fn udp_service(ip: IpAddr) -> (UdpSocket, SocketAddr) {
    let socket = UdpSocket::bind((ip, 0)).await.unwrap();
    // Some tests answer a flow that has closed, which Windows reports on the next receive.
    concord_platform::prepare_udp_socket(&socket2::SockRef::from(&socket)).unwrap();
    let addr = socket.local_addr().unwrap();
    (socket, addr)
}

async fn received(socket: &UdpSocket) -> (Vec<u8>, SocketAddr) {
    let mut buf = [0; 256];
    let got = tokio::time::timeout(Duration::from_secs(5), socket.recv_from(&mut buf)).await;
    let (len, from) = got.expect("the service is sent a datagram").unwrap();
    (buf[..len].to_vec(), from)
}

#[tokio::test]
async fn datagrams_go_to_loopback_and_its_answers_come_back() {
    for ip in [
        IpAddr::from(Ipv4Addr::LOCALHOST),
        IpAddr::from(Ipv6Addr::LOCALHOST),
    ] {
        let rig = rig();
        rig.runtime.outbounds.set_dial_flags(false, false);
        let assoc = rig.tunnel.open_udp_assoc_fixed().unwrap();
        let (service, addr) = udp_service(ip).await;
        let mut client = Peer::new(40000);
        client.send(&assoc, addr, b"ask");
        let (payload, from) = received(&service).await;
        assert_eq!(payload, b"ask");
        service.send_to(b"told", from).await.unwrap();
        client.hears(b"told").await;
        assert_eq!(rig.gate.dials.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn a_flow_whose_socket_stays_ready_gives_the_worker_back() {
    // More than tokio's budget for one poll, and within Linux's default receive buffer.
    const WAITING: usize = 200;
    let rig = rig();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let admitted = admit(rig.inner(), meta(Network::Udp, peer(40000), addr))
        .await
        .unwrap();
    let scope = CancellationToken::new();
    let closes = rig.inner().table.closes();
    let registration = register(rig.inner(), &admitted, &scope, closes).unwrap();
    let socket = connect_udp(&admitted).await.unwrap();
    let local = socket.local_addr().unwrap();
    for _ in 0..WAITING {
        service.send_to(b"x", local).await.unwrap();
    }
    socket.readable().await.unwrap();
    tokio::task::yield_now().await;

    let mut client = Peer::new(40000);
    let (_queue, mut queued) = mpsc::channel(1);
    let tracked = registration.tracked();
    let idle = Duration::from_secs(60);
    let reply = client.reply.clone();
    let mut exchange = std::pin::pin!(exchange(&socket, &mut queued, &*reply, tracked, addr, idle));
    std::future::poll_fn(|cx| {
        assert!(exchange.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    let mut taken = 0;
    while client.heard.try_recv().is_ok() {
        taken += 1;
    }
    assert!(taken > 0 && taken < WAITING, "one poll took {taken}");
}

#[tokio::test]
async fn a_flow_that_opens_with_a_dtls_record_ends_once_idle_as_dtls() {
    const DTLS_HELLO: [u8; 13] = [22, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let rig = rig();
    let assoc = rig.tunnel.open_udp_assoc_fixed().unwrap();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    Peer::new(40000).send(&assoc, addr, &DTLS_HELLO);
    received(&service).await;
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(29)).await;
    assert!(!rig.inner().table.is_empty());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(rig.inner().table.is_empty());
}

#[tokio::test]
async fn only_the_target_answers_a_flow() {
    let rig = rig();
    let assoc = rig.tunnel.open_udp_assoc_fixed().unwrap();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let (stranger, _) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let mut client = Peer::new(40000);
    client.send(&assoc, addr, b"ask");
    let (_, from) = received(&service).await;
    stranger.send_to(b"forged", from).await.unwrap();
    client.hears_nothing().await;
    service.send_to(b"told", from).await.unwrap();
    client.hears(b"told").await;
}

#[tokio::test]
async fn two_peers_of_one_port_each_hear_their_own_answers() {
    let rig = rig();
    let assoc = rig.tunnel.open_udp_assoc_fixed().unwrap();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let mut a = Peer::new(40000);
    let mut b = Peer::new(40001);
    a.send(&assoc, addr, b"a");
    let (_, from_a) = received(&service).await;
    b.send(&assoc, addr, b"b");
    let (_, from_b) = received(&service).await;
    assert_ne!(from_a, from_b);
    service.send_to(b"for b", from_b).await.unwrap();
    service.send_to(b"for a", from_a).await.unwrap();
    a.hears(b"for a").await;
    b.hears(b"for b").await;
    a.hears_nothing().await;
}

#[tokio::test]
async fn closing_the_association_ends_its_flows_and_refuses_new_ones() {
    let rig = rig();
    let assoc = rig.tunnel.open_udp_assoc_fixed().unwrap();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let mut client = Peer::new(40000);
    client.send(&assoc, addr, b"ask");
    let (_, from) = received(&service).await;
    service.send_to(b"told", from).await.unwrap();
    client.hears(b"told").await;

    assoc.close();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rig.inner().table.is_empty() {
        assert!(
            Instant::now() < deadline,
            "the flow leaves the connection table"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let _ = service.send_to(b"late", from).await;
    client.hears_nothing().await;
    client.send(&assoc, addr, b"again");
    let mut buf = [0; 16];
    let more = tokio::time::timeout(Duration::from_millis(300), service.recv_from(&mut buf)).await;
    assert!(more.is_err(), "{more:?}");
}

#[tokio::test]
async fn a_new_association_of_the_port_takes_nothing_over_from_a_closed_one() {
    let rig = rig();
    let (service, addr) = udp_service(Ipv4Addr::LOCALHOST.into()).await;
    let client = Peer::new(40000);
    let first = rig.tunnel.open_udp_assoc_fixed().unwrap();
    client.send(&first, addr, b"one");
    let (_, before) = received(&service).await;
    let second = rig.tunnel.open_udp_assoc_fixed().unwrap();
    client.send(&second, addr, b"two");
    let (payload, after) = received(&service).await;
    assert_eq!(payload, b"two");
    assert_ne!(before, after);
}
