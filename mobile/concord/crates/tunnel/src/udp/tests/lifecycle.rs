use std::future::Future;
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;

use async_trait::async_trait;
use concord_common::mesh::{MeshClaims, NameClaim, TAILSCALE};
use concord_common::scripts::ScriptSlot;
use concord_common::{
    BoxStream, DialCx, DialEnv, IpVersion, OutboundInfo, OutboundKind, SockOpts, Tasks, TunnelMode,
    Underlay,
};
use concord_download::{FetchError, FetchErrorKind, FetchHead, FetchRequest, Fetcher};
use concord_group::{
    BuildFailure, Built, Builtin, GroupDeps, NoDefaults, NodeFactory, Outbounds, RouteMoved,
    SelectionStore,
};
use concord_platform::{HomeDir, NativePlatform, Platform};
use concord_rules::geo::GeoStore;
use concord_rules::{CompileEnv, RouteProgram, RuleSetStore};
use tokio::io::AsyncWrite;

use super::nat::{
    BoundFlow, FlowInit, FlowSlot, bind_flow_to_session, establish, finish_sniffing, flush_bound,
};
use super::recv::answered_flow;
use super::session::{Keyed, SessionSpec};
use super::*;
use crate::dns_upstream::DnsUpstreams;
use crate::runtime::{LiveOptions, Parts, TunnelStatus};
use crate::sniff::testdata::QUIC_NGINX;
use crate::sniff::{Dispatcher, DispatcherConfig, DomainMatch, SnifferEntry, SnifferKind};
use crate::target::Via;

#[derive(Default)]
struct AdmissionWire {
    withdrawn: AtomicBool,
    pending: AtomicBool,
    retried: Notify,
    attempts: Mutex<Vec<(Vec<u8>, bool)>>,
}

impl PacketSession for AdmissionWire {
    fn admit_udp(&self, mut target: UdpTarget) -> io::Result<UdpTarget> {
        target.exit &= self.withdrawn.load(Ordering::Relaxed);
        Ok(target)
    }

    fn poll_target_with(
        &self,
        _cx: &mut Context<'_>,
        _ticket: Option<&mut concord_common::waiters::Ticket>,
        pkt: &mut PacketBuf,
        target: UdpTarget,
    ) -> Poll<io::Result<()>> {
        if self.pending.swap(false, Ordering::Relaxed) {
            self.withdrawn.store(true, Ordering::Relaxed);
            return Poll::Pending;
        }
        let allowed = target.exit || !self.withdrawn.load(Ordering::Relaxed);
        lock(&self.attempts).push((pkt.as_slice().into(), allowed));
        self.retried.notify_one();
        if allowed {
            Poll::Ready(Ok(()))
        } else {
            Poll::Ready(Err(io::ErrorKind::AddrNotAvailable.into()))
        }
    }

    fn poll_send_with(
        &self,
        cx: &mut Context<'_>,
        ticket: Option<&mut concord_common::waiters::Ticket>,
        pkt: &mut PacketBuf,
        dst: &Address,
    ) -> Poll<io::Result<()>> {
        self.poll_target_with(cx, ticket, pkt, socket_of(dst).into())
    }

    fn poll_recv(&self, _: &mut Context<'_>, _: &mut PacketBuf) -> Poll<io::Result<Address>> {
        Poll::Pending
    }
}

struct AdmissionNode {
    gate: Arc<GateOutbound>,
    wire: Arc<AdmissionWire>,
    restrict_socket: bool,
}

#[async_trait]
impl Outbound for AdmissionNode {
    fn info(&self) -> &OutboundInfo {
        self.gate.info()
    }
    fn dials_here(&self, network: Network) -> bool {
        self.gate.dials_here(network)
    }
    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        unreachable!()
    }
    async fn resolve_udp(
        &self,
        _: &DialCx<'_>,
        host: &str,
    ) -> Option<io::Result<concord_common::UdpIp>> {
        Some(Ok(UdpTarget {
            addr: held_ip(),
            exit: host == "other.test",
        }))
    }
    async fn associate(&self, _: &DialCx<'_>, _: &Address) -> io::Result<Arc<dyn PacketSession>> {
        unreachable!()
    }
    async fn associate_target<'a>(
        &self,
        _: &DialCx<'_>,
        mut target: UdpTarget<&'a Address>,
    ) -> io::Result<(Arc<dyn PacketSession>, UdpTarget<&'a Address>)> {
        self.gate.dials.fetch_add(1, Ordering::Relaxed);
        target.exit &= !self.restrict_socket;
        Ok((self.wire.clone(), target))
    }
}

#[derive(PartialEq)]
enum Withdrawal {
    Queue,
    Ready,
    Pending,
    Reuse,
}

async fn forwarded_udp_case(at: Withdrawal) {
    let (tunnel, inner) = inner();
    let wire = Arc::new(AdmissionWire::default());
    let node = Arc::new(AdmissionNode {
        gate: GateOutbound::arc(false, []),
        wire: wire.clone(),
        restrict_socket: at == Withdrawal::Ready,
    });
    let runtime = test_runtime(&tunnel, &inner, node.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let open = async |dst: Address, payload: &'static [u8]| {
        let id = FlowId {
            src: source(),
            conn: 0,
            dst: dst.clone(),
        };
        let state = udp_state(dst);
        let mut decision = direct_decision(node.clone());
        let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
            .await
            .unwrap();
        assert_eq!(target.addr, SocketAddr::new(held_ip(), 53));
        let spec = SessionSpec {
            state: &state,
            conn: 0,
            decision: &decision,
            live: &LiveOptions::default(),
            reply: &reply,
            scope: None,
            target,
            via,
            closes: inner.table.closes(),
            deadline: far_off(),
        };
        let flow = pending_flow();
        deliver(&inner, &flow, UdpPayload::Borrowed(payload), &reply);
        super::nat::connect_and_flush(&inner, &runtime, &flow, &id, &spec)
            .await
            .unwrap();
        flow
    };
    let socket = Address::Socket(SocketAddr::new(held_ip(), 53));
    let named = Address::new("first.test", 53);
    let other = Address::new("other.test", 53);
    let send =
        |flow: &Arc<Flow>, bytes: &[u8]| deliver(&inner, flow, UdpPayload::Borrowed(bytes), &reply);
    match at {
        Withdrawal::Queue => {
            let on_publish = wire.clone();
            *lock(&inner.nat.before_plain_publish) = Some(Arc::new(move || {
                on_publish.withdrawn.store(true, Ordering::Relaxed)
            }));
            let _flow = open(named, b"queued").await;
            assert_eq!(*lock(&wire.attempts), [(b"queued".to_vec(), false)]);
        }
        Withdrawal::Ready => {
            let flow = open(socket, b"first").await;
            wire.withdrawn.store(true, Ordering::Relaxed);
            send(&flow, b"ready");
            assert_eq!(
                *lock(&wire.attempts),
                [(b"first".to_vec(), true), (b"ready".to_vec(), false)]
            );
        }
        Withdrawal::Pending => {
            wire.pending.store(true, Ordering::Relaxed);
            let _flow = open(named, b"retry").await;
            timeout(Duration::from_secs(1), wire.retried.notified())
                .await
                .unwrap();
            assert_eq!(*lock(&wire.attempts), [(b"retry".to_vec(), false)]);
        }
        Withdrawal::Reuse => {
            let first = open(named, b"name").await;
            let reused = open(socket, b"raw").await;
            wire.withdrawn.store(true, Ordering::Relaxed);
            let allowed = open(other, b"other").await;
            send(&first, b"a");
            send(&reused, b"b");
            send(&allowed, b"c");
            assert_eq!(
                lock(&wire.attempts)
                    .iter()
                    .map(|(_, ok)| *ok)
                    .collect::<Vec<_>>(),
                [true, true, true, false, false, true]
            );
        }
    }
    assert_eq!(node.gate.dials.load(Ordering::Relaxed), 1);
}

async fn own_udp(dst: Address, restrict: bool, retry: bool) {
    let (tunnel, inner) = inner();
    let wire = Arc::new(AdmissionWire::default());
    let node = Arc::new(AdmissionNode {
        gate: GateOutbound::direct(true),
        wire: wire.clone(),
        restrict_socket: restrict,
    });
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        node,
        Dispatcher::new(DispatcherConfig::default()),
        profile_of("hosts: {sub.test: 100.64.0.9}"),
    );
    let own = crate::tcp::Own {
        target: &dst,
        proxy: Some("DIRECT"),
        mesh_use: crate::flow::MeshUse::Allowed,
        live: LiveOptions::default(),
        lookup: None,
    };
    let session = crate::tcp::associate_inner(&inner, &runtime, own)
        .await
        .unwrap();
    let mut pkt = PacketBuf::from_slice(b"dns");
    let mut send = |to: &Address| poll_inline(|cx| session.poll_send_with(cx, None, &mut pkt, to));
    assert!(matches!(send(&dst), Poll::Ready(Ok(()))));
    if retry {
        wire.pending.store(true, Ordering::Relaxed);
        assert!(send(&dst).is_pending());
    } else {
        wire.withdrawn.store(true, Ordering::Relaxed);
    }
    let other = Address::Socket(SocketAddr::new(held_ip(), 54));
    assert!(matches!(send(&other), Poll::Ready(Ok(()))));
    if restrict {
        assert!(
            matches!(send(&dst), Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::AddrNotAvailable)
        );
    } else {
        assert!(matches!(send(&dst), Poll::Ready(Ok(()))));
    }
}

#[tokio::test]
async fn own_udp_socket_keeps_its_admission_after_association() {
    let dst = Address::Socket(SocketAddr::new(held_ip(), 53));
    own_udp(dst.clone(), false, false).await;
    own_udp(dst, true, false).await;
}

#[tokio::test]
async fn own_udp_mapped_name_keeps_its_admission_on_retry() {
    own_udp(Address::new("sub.test", 53), true, true).await;
}

#[tokio::test(start_paused = true)]
async fn forwarded_udp_held_address_stays_restricted_while_waiting_for_a_session() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let mut state = udp_state(Address::Socket(SocketAddr::new(held_ip(), 53)));
    let live = LiveOptions::default();
    let mut decision = crate::route::route(&mut state, &runtime, &live, Touch::No)
        .await
        .unwrap();
    assert_eq!(decision.claimed_ip(), Some(held_ip()));
    let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(via, Via::Leaf);
    let wire = Arc::new(AdmissionWire::default());
    let gate = GateOutbound::arc(true, [wire.clone() as Arc<dyn PacketSession>]);
    decision.leaf = gate.clone();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let first = udp_state(Address::new("203.0.113.8", 53));
    let spec = SessionSpec {
        scope: None,
        state: &first,
        conn: 0,
        decision: &decision,
        live: &live,
        reply: &reply,
        target: socket_of(&first.meta.dst).into(),
        via,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let next = SessionSpec {
        state: &state,
        target,
        ..spec
    };
    let mut init = Box::pin(session_for(&inner, &runtime, &spec));
    let mut wait = Box::pin(session_for(&inner, &runtime, &next));
    assert!(poll_inline(|cx| init.as_mut().poll(cx)).is_pending());
    assert!(poll_inline(|cx| wait.as_mut().poll(cx)).is_pending());
    wire.withdrawn.store(true, Ordering::Relaxed);
    gate.paused.store(false, Ordering::Release);
    gate.release.notify_waiters();
    let (created, _) = init.await.unwrap();
    let (session, target) = wait.await.unwrap();
    assert!(Arc::ptr_eq(&session, &created));
    let mut pkt = PacketBuf::from_slice(b"held");
    let sent = poll_inline(|cx| session.inner.poll_target_with(cx, None, &mut pkt, target));
    assert!(matches!(sent, Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::AddrNotAvailable));
}

#[tokio::test]
async fn explicit_tailscale_can_still_use_an_exit_for_an_unclaimed_address() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let mut state = udp_state(Address::new("203.0.113.9", 53));
    state.special_proxy = Some(TAILSCALE.into());
    let mut decision =
        crate::route::route(&mut state, &runtime, &LiveOptions::default(), Touch::No)
            .await
            .unwrap();
    let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(via, Via::Leaf);
    assert!(target.exit);
}

#[tokio::test]
async fn forwarded_udp_carried_for_direct_stays_on_the_joined_network() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let dst = Address::Socket(SocketAddr::new(held_ip(), 53));
    let mut state = udp_state(dst);
    state.special_proxy = Some("DIRECT".into());
    let mut decision = direct_decision(GateOutbound::direct(true));
    let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(via, Via::Tailscale);
    assert!(!target.exit);
}

#[tokio::test]
async fn udp_carried_for_direct_is_recorded_as_the_node_that_carries_it() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let live = LiveOptions::default();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let mut state = udp_state(Address::Socket(SocketAddr::new(held_ip(), 53)));
    state.special_proxy = Some("DIRECT".into());
    let mut decision = direct_decision(GateOutbound::direct(true));
    assert!(decision.direct);
    let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(via, Via::Tailscale);
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 0,
        decision: &decision,
        live: &live,
        reply: &reply,
        target,
        via,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let recorded = || {
        let records = inner.table.snapshot();
        records
            .iter()
            .map(|record| record.direct)
            .collect::<Vec<_>>()
    };
    let (created, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    assert_eq!(recorded(), [false]);
    let (reused, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    assert!(Arc::ptr_eq(&reused, &created));
    assert_eq!(recorded(), [false]);
}

/// A [Holding] network that counts how often it is asked whether it holds an address.
#[derive(Default)]
struct Asked(AtomicUsize);

#[async_trait]
impl MeshClaims for Asked {
    fn name(&self, _host: &str) -> NameClaim {
        NameClaim::No
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Holding { subnet: false }.addr(ip)
    }

    fn subnet(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::NotConnected.into())
    }

    async fn settled(&self) {}
}

struct Node(OutboundInfo);

#[async_trait]
impl Outbound for Node {
    fn info(&self) -> &OutboundInfo {
        &self.0
    }

    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        Ok(Box::new(tokio::io::duplex(64).0))
    }

    async fn associate(&self, _: &DialCx<'_>, _: &Address) -> io::Result<Arc<dyn PacketSession>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn product_direct() -> Arc<dyn Outbound> {
    concord_proxy::builtin::direct(
        "DIRECT",
        Tasks::current(Default::default(), Default::default()),
    )
}

/// The product's DIRECT, joined to a network whose node answers every stream and counts as a proxy.
fn carrying_runtime(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    mesh: Arc<Asked>,
    yaml: &str,
) -> Arc<Runtime> {
    let direct = product_direct();
    test_runtime_built(
        tunnel,
        inner,
        direct,
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
        None,
        Some((
            mesh,
            Arc::new(Node(GateOutbound::node(TAILSCALE, false).info.clone())),
        )),
    )
}

fn held_stream(proxy: &str) -> FlowState {
    stream_to(Address::Socket(SocketAddr::new(held_ip(), 443)), proxy)
}

fn stream_to(dst: Address, proxy: &str) -> FlowState {
    let mut state = udp_state(dst);
    state.meta.network = Network::Tcp;
    state.special_proxy = Some(proxy.into());
    state
}

#[tokio::test]
async fn tcp_direct_hands_to_the_node_is_recorded_as_that_node() {
    let (tunnel, inner) = inner();
    let mesh = Arc::new(Asked::default());
    let runtime = carrying_runtime(&tunnel, &inner, mesh.clone(), "{}");
    let mut state = held_stream("DIRECT");
    let live = runtime.live();
    let (remote, decision, _) = crate::tcp::dial_traced(&inner, &runtime, &mut state, &live)
        .await
        .map_err(|failed| failed.error)
        .unwrap();
    assert_eq!(mesh.0.load(Ordering::SeqCst), 1);
    assert_eq!(&*decision.leaf.info().name, "DIRECT");
    assert!(!crate::tcp::record_of(&state, &decision, &remote).direct);
}

#[tokio::test]
async fn tcp_direct_asks_once_whether_the_network_holds_its_target() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dst = Address::Socket(listener.local_addr().unwrap());
    let (tunnel, inner) = inner();
    let mesh = Arc::new(Asked::default());
    let runtime = carrying_runtime(&tunnel, &inner, mesh.clone(), "{}");
    let mut state = stream_to(dst, "DIRECT");
    let live = runtime.live();
    let (remote, decision, _) = crate::tcp::dial_traced(&inner, &runtime, &mut state, &live)
        .await
        .map_err(|failed| failed.error)
        .unwrap();
    assert_eq!(mesh.0.load(Ordering::SeqCst), 1);
    assert!(crate::tcp::record_of(&state, &decision, &remote).direct);
}

#[tokio::test]
async fn tcp_retried_onto_direct_is_recorded_as_the_node_it_is_handed_to() {
    let (tunnel, inner) = inner();
    let yaml = "
proxies:
  - {name: 'carried:hop', type: socks5, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: s, type: smart, proxies: ['carried:hop', DIRECT], url: 'http://probe.test/'}
";
    let runtime = carrying_runtime(&tunnel, &inner, Arc::default(), yaml);
    let mut state = held_stream("s");
    let live = runtime.live();
    let first = crate::tcp::route_traced(&runtime, &mut state, &live)
        .await
        .unwrap();
    assert_eq!(&*first.leaf.info().name, "carried:hop");
    let (remote, decision, _) = crate::tcp::dial_traced(&inner, &runtime, &mut state, &live)
        .await
        .map_err(|failed| failed.error)
        .unwrap();
    assert_eq!(&*decision.chain[0], "DIRECT");
    assert!(!crate::tcp::record_of(&state, &decision, &remote).direct);
}

#[tokio::test]
async fn the_cores_own_metered_tcp_through_direct_is_recorded_as_the_node_it_is_handed_to() {
    let (tunnel, inner) = inner();
    let runtime = carrying_runtime(&tunnel, &inner, Arc::default(), "{}");
    let dst = Address::Socket(SocketAddr::new(held_ip(), 443));
    let own = crate::tcp::Own {
        target: &dst,
        proxy: Some("DIRECT"),
        mesh_use: crate::flow::MeshUse::Allowed,
        live: LiveOptions::default(),
        lookup: None,
    };
    let stream = crate::tcp::dial_inner(&inner, &runtime, own).await.unwrap();
    let records = inner.table.snapshot();
    assert_eq!(records.len(), 1);
    assert!(!records[0].direct);
    drop(stream);
}

#[tokio::test]
async fn an_unmetered_dial_through_direct_is_still_handed_to_the_node() {
    let (tunnel, inner) = inner();
    let mesh = Arc::new(Asked::default());
    let runtime = carrying_runtime(&tunnel, &inner, mesh, "{}");
    let env = runtime.env_for(&held_stream("DIRECT"));
    let dst = Address::Socket(SocketAddr::new(held_ip(), 443));
    let cx = DialCx::new(&env, concord_common::Initiator::Other, None);
    assert!(env.nodes.dial_via("DIRECT", &cx, &dst).await.is_ok());
    assert!(inner.table.snapshot().is_empty());
}

#[tokio::test]
async fn tcp_direct_handed_to_a_node_that_fails_is_recorded_as_that_node() {
    let (tunnel, inner) = inner();
    let direct = product_direct();
    let runtime = test_runtime_joined(
        &tunnel,
        &inner,
        direct,
        Dispatcher::new(DispatcherConfig::default()),
        profile_of("{}"),
        Some(Arc::new(Holding { subnet: false })),
    );
    let mut state = held_stream("DIRECT");
    let dst = state.meta.dst.clone();
    let mut decision = crate::tcp::route_traced(&runtime, &mut state, &runtime.live())
        .await
        .unwrap();
    assert!(decision.direct);
    let dialed = crate::tcp::dial_once(&runtime, &mut state, &mut decision, &dst, far_off()).await;
    let error = dialed.err().expect("the gate refuses every stream");
    assert_eq!(error.to_string(), "udp-only gate TAILSCALE");
    assert!(!crate::tcp::failed_record(&state, &decision, &error).direct);
}

#[tokio::test]
async fn the_cores_own_metered_udp_through_direct_is_recorded_as_the_node_it_is_handed_to() {
    let (tunnel, inner) = inner();
    let runtime = test_runtime_joined(
        &tunnel,
        &inner,
        GateOutbound::direct(true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of("{}"),
        Some(Arc::new(Holding { subnet: false })),
    );
    let dst = Address::Socket(SocketAddr::new(held_ip(), 53));
    let own = crate::tcp::Own {
        target: &dst,
        proxy: Some("DIRECT"),
        mesh_use: crate::flow::MeshUse::Allowed,
        live: LiveOptions::default(),
        lookup: None,
    };
    let session = crate::tcp::associate_inner(&inner, &runtime, own)
        .await
        .unwrap();
    let records = inner.table.snapshot();
    assert_eq!(records.len(), 1);
    assert!(!records[0].direct);
    drop(session);
}

#[tokio::test]
async fn tcp_retried_off_direct_forgets_the_node_the_first_try_was_handed_to() {
    let (tunnel, inner) = inner();
    let yaml = "
proxies:
  - {name: 'carried:', type: socks5, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: s, type: smart, proxies: [DIRECT, 'carried:'], url: 'http://probe.test/'}
";
    let refusing = Arc::new(Carried {
        info: GateOutbound::node(TAILSCALE, false).info.clone(),
        dialer_proxy: Some("hop".into()),
    });
    let runtime = test_runtime_built(
        &tunnel,
        &inner,
        product_direct(),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
        None,
        Some((Arc::new(Holding { subnet: false }), refusing)),
    );
    let mut state = held_stream("s");
    let live = runtime.live();
    let first = crate::tcp::route_traced(&runtime, &mut state, &live)
        .await
        .unwrap();
    assert_eq!(&*first.leaf.info().name, "DIRECT");
    let (remote, decision, _) = crate::tcp::dial_traced(&inner, &runtime, &mut state, &live)
        .await
        .map_err(|failed| failed.error)
        .unwrap();
    assert_eq!(&*decision.leaf.info().name, "carried:");
    assert!(crate::tcp::record_of(&state, &decision, &remote).direct);
}

/// The joined network's node with no dialer-proxy, whose stream waits to be let through.
struct OnDevice {
    info: OutboundInfo,
    entered: Notify,
    release: Notify,
}

#[async_trait]
impl Outbound for OnDevice {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    fn underlay(&self) -> Underlay<'_> {
        Underlay::Device
    }

    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(Box::new(tokio::io::duplex(64).0))
    }

    async fn associate(&self, _: &DialCx<'_>, _: &Address) -> io::Result<Arc<dyn PacketSession>> {
        Ok(Arc::new(Wire::default()))
    }
}

fn refreshed_runtime(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    direct: Arc<dyn Outbound>,
    file: &str,
) -> (Arc<Runtime>, Arc<OnDevice>) {
    let node = Arc::new(OnDevice {
        info: GateOutbound::node(TAILSCALE, false).info.clone(),
        entered: Notify::new(),
        release: Notify::new(),
    });
    let yaml = format!("proxy-providers:\n  sub: {{type: file, path: {file}}}\n");
    let runtime = test_runtime_built(
        tunnel,
        inner,
        direct,
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(&yaml),
        None,
        Some((Arc::new(Holding { subnet: false }), node.clone())),
    );
    (runtime, node)
}

async fn publish(runtime: &Runtime, name: &str) {
    let provider = runtime.outbounds.provider("sub").unwrap();
    let data =
        format!("proxies:\n  - {{name: {name}, type: socks5, server: 127.0.0.1, port: 1}}\n");
    provider.side_load(data.into_bytes()).await.unwrap();
}

#[tokio::test]
async fn tcp_counts_as_the_node_dialed_when_a_refresh_takes_its_name_meanwhile() {
    let file = format!("tsflow-refresh-tcp-{}.yaml", std::process::id());
    let (tunnel, inner) = inner();
    let (runtime, node) = refreshed_runtime(&tunnel, &inner, product_direct(), &file);
    let mut state = held_stream("DIRECT");
    let live = runtime.live();
    let dial = crate::tcp::dial_traced(&inner, &runtime, &mut state, &live);
    let (dialed, ()) = tokio::join!(dial, async {
        node.entered.notified().await;
        publish(&runtime, TAILSCALE).await;
        node.release.notify_one();
    });
    let _ = std::fs::remove_file(std::env::temp_dir().join(&file));
    let (remote, decision, _) = dialed.map_err(|failed| failed.error).unwrap();
    let shadow = runtime.outbounds.node(TAILSCALE).unwrap();
    assert!(matches!(&shadow, concord_group::Node::Leaf(leaf) if leaf.provider().is_some()));
    assert!(crate::tcp::record_of(&state, &decision, &remote).direct);
}

#[tokio::test]
async fn udp_counts_as_the_node_dialed_when_a_refresh_frees_its_name_first() {
    let file = format!("tsflow-refresh-udp-{}.yaml", std::process::id());
    let (tunnel, inner) = inner();
    let (runtime, _node) = refreshed_runtime(&tunnel, &inner, GateOutbound::direct(true), &file);
    publish(&runtime, TAILSCALE).await;
    let live = LiveOptions::default();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let mut state = udp_state(Address::Socket(SocketAddr::new(held_ip(), 53)));
    state.special_proxy = Some("DIRECT".into());
    let mut decision = direct_decision(GateOutbound::direct(true));
    let (target, via) = datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(via, Via::Tailscale);
    publish(&runtime, "elsewhere").await;
    let _ = std::fs::remove_file(std::env::temp_dir().join(&file));
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 0,
        decision: &decision,
        live: &live,
        reply: &reply,
        target,
        via,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    session_for(&inner, &runtime, &spec).await.unwrap();
    let records = inner.table.snapshot();
    assert_eq!(records.len(), 1);
    assert!(records[0].direct);
}

#[tokio::test(start_paused = true)]
async fn forwarded_udp_name_keeps_its_admission_in_the_initial_queue() {
    forwarded_udp_case(Withdrawal::Queue).await;
}

#[tokio::test(start_paused = true)]
async fn forwarded_udp_socket_keeps_its_admission_when_ready() {
    forwarded_udp_case(Withdrawal::Ready).await;
}

#[tokio::test(start_paused = true)]
async fn forwarded_udp_pending_rechecks_the_same_target_in_overflow() {
    forwarded_udp_case(Withdrawal::Pending).await;
}

#[tokio::test(start_paused = true)]
async fn forwarded_udp_reuse_admits_each_flow_even_at_the_same_ip() {
    forwarded_udp_case(Withdrawal::Reuse).await;
}

pub(super) fn quic_dispatcher() -> Dispatcher {
    Dispatcher::new(quic_config())
}

fn quic_config() -> DispatcherConfig {
    DispatcherConfig {
        enable: true,
        sniffers: vec![SnifferEntry {
            kind: SnifferKind::Quic,
            ports: vec![(443, 443)],
            override_dest: true,
        }],
        parse_pure_ip: true,
        ..DispatcherConfig::default()
    }
}

fn quic_state() -> FlowState {
    FlowState::new(FlowMeta {
        dscp: 0,
        network: Network::Udp,
        inbound: InboundInfo::new(InboundKind::Socks5),
        src: source(),
        dst: Address::Socket("192.0.2.1:443".parse().unwrap()),
    })
}

fn far_off() -> Instant {
    Instant::now() + Duration::from_secs(3600)
}

fn udp_state(dst: Address) -> FlowState {
    FlowState::new(FlowMeta {
        dscp: 0,
        network: Network::Udp,
        inbound: InboundInfo::new(InboundKind::Socks5),
        src: source(),
        dst,
    })
}

fn waiting_quic_flow(deadline: Instant) -> Arc<Flow> {
    let dispatcher = quic_dispatcher();
    let mut state = quic_state();
    let sniffer = dispatcher
        .plan_udp(&state.sniff_target())
        .expect("port 443 plans QUIC sniffer")
        .into_sniffer();
    Flow::new(0, SniffState::Waiting { sniffer, deadline }, UDP_IDLE)
}

pub(crate) struct GateOutbound {
    info: OutboundInfo,
    pub(crate) dials: AtomicUsize,
    pub(crate) targets: Mutex<Vec<Address>>,
    entered: Notify,
    pub(super) release: Notify,
    paused: AtomicBool,
    pub(super) wires: Mutex<VecDeque<Arc<dyn PacketSession>>>,
    local: bool,
    /// How long a name's lookup and a session each take, when not zero.
    delay: Duration,
}

impl GateOutbound {
    pub(crate) fn arc(
        paused: bool,
        wires: impl IntoIterator<Item = Arc<dyn PacketSession>>,
    ) -> Arc<Self> {
        Arc::new(GateOutbound {
            info: OutboundInfo {
                name: Arc::from("DIRECT"),
                kind: OutboundKind::Socks5,
                addr: Arc::from(""),
                udp: true,
                provider: None,
                ip_version: IpVersion::Dual,
            },
            dials: AtomicUsize::new(0),
            targets: Mutex::default(),
            entered: Notify::new(),
            release: Notify::new(),
            paused: AtomicBool::new(paused),
            wires: Mutex::new(wires.into_iter().collect()),
            local: false,
            delay: Duration::ZERO,
        })
    }

    /// A node under `name`, which dials from the device when `local`.
    pub(crate) fn node(name: &str, local: bool) -> Arc<Self> {
        let mut node = Arc::into_inner(Self::arc(false, [])).unwrap();
        node.info.name = Arc::from(name);
        node.local = local;
        Arc::new(node)
    }

    /// A DIRECT outbound, which dials from the device unless its datagrams leave by a mux.
    pub(crate) fn direct(local: bool) -> Arc<Self> {
        let mut node = Arc::into_inner(Self::node("DIRECT", local)).unwrap();
        node.info.kind = OutboundKind::Direct;
        Arc::new(node)
    }
}

#[async_trait]
impl Outbound for GateOutbound {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    fn multi_destination_udp(&self) -> bool {
        true
    }

    fn dials_here(&self, _network: Network) -> bool {
        self.local
    }

    async fn exchange_dns(&self, cx: &DialCx<'_>, _query: &[u8]) -> Option<io::Result<Vec<u8>>> {
        Some(Ok(cx.barred().unwrap_or_default().into()))
    }

    /// The network's node takes no name here, so a target left as one shows; a name the route
    /// claimed for the node is refused, as the node refuses one it no longer holds.
    async fn resolve_udp(
        &self,
        cx: &DialCx<'_>,
        host: &str,
    ) -> Option<io::Result<concord_common::UdpIp>> {
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
            return Some(Ok("192.0.2.1".parse::<IpAddr>().unwrap().into()));
        }
        let kind = match cx.mesh_name() == Some(host) {
            true => io::ErrorKind::AddrNotAvailable,
            false => io::ErrorKind::Unsupported,
        };
        (&*self.info.name == TAILSCALE).then(|| Err(kind.into()))
    }

    async fn connect(&self, cx: &DialCx<'_>, dst: &Address) -> io::Result<BoxStream> {
        lock(&self.targets).push(dst.clone());
        if cx.mesh_name().is_some() && cx.mesh_name() == dst.domain() {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("udp-only gate {}", self.info.name),
        ))
    }

    async fn associate(
        &self,
        _cx: &DialCx<'_>,
        _hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        // Registered before the dial is counted: a test releases it on seeing the count, and
        // `notify_waiters` keeps nothing for a later waiter.
        let released = self.release.notified();
        tokio::pin!(released);
        released.as_mut().enable();
        self.dials.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        if self.paused.load(Ordering::Acquire) {
            self.entered.notify_waiters();
            released.await;
        }
        Ok(lock(&self.wires)
            .pop_front()
            .unwrap_or_else(|| Arc::new(Wire::default())))
    }
}

struct NoFetcher;

#[async_trait]
impl Fetcher for NoFetcher {
    async fn get_into(
        &self,
        _request: FetchRequest,
        _sink: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<FetchHead, FetchError> {
        Err(FetchError::new(FetchErrorKind::Other, "unused in test"))
    }
}

struct NoMoved;

impl RouteMoved for NoMoved {
    fn moved(&self) {}
}

struct StaticFactory(Arc<dyn Outbound>);

impl NodeFactory for StaticFactory {
    fn builtin(&self, _which: Builtin) -> Arc<dyn Outbound> {
        self.0.clone()
    }

    fn build_def(
        &self,
        def: &concord_config::proxy::ProxyDef,
    ) -> Result<Arc<dyn Outbound>, BuildFailure> {
        let node = GateOutbound::node(&def.name, false);
        Ok(match def.name.strip_prefix("carried:") {
            Some(by) => Arc::new(Carried {
                info: OutboundInfo {
                    kind: OutboundKind::Tailscale,
                    ..node.info.clone()
                },
                dialer_proxy: (!by.is_empty()).then(|| by.into()),
            }),
            None => node,
        })
    }

    fn build_map(
        &self,
        _map: &serde_json::Map<String, serde_json::Value>,
        _parsed: &mut dyn FnMut(&mut concord_config::proxy::ProxyDef),
    ) -> Result<Built, String> {
        Ok(Built::Node(
            match _map.get("name").and_then(|n| n.as_str()) {
                Some(TAILSCALE) => GateOutbound::node(TAILSCALE, false),
                _ => self.0.clone(),
            },
        ))
    }
}

pub(crate) fn test_runtime(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    outbound: Arc<dyn Outbound>,
) -> Arc<Runtime> {
    test_runtime_with_sniffer(
        tunnel,
        inner,
        outbound,
        Dispatcher::new(DispatcherConfig::default()),
    )
}

fn test_runtime_with_sniffer(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    outbound: Arc<dyn Outbound>,
    sniffer: Dispatcher,
) -> Arc<Runtime> {
    test_runtime_with_profile(tunnel, inner, outbound, sniffer, profile_of("{}"))
}

pub(crate) fn test_runtime_with_profile(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    outbound: Arc<dyn Outbound>,
    sniffer: Dispatcher,
    profile: concord_config::Profile,
) -> Arc<Runtime> {
    test_runtime_joined(tunnel, inner, outbound, sniffer, profile, None)
}

pub(crate) fn test_runtime_over(
    tunnel: &Tunnel,
    outbound: Arc<dyn Outbound>,
    sockets: Option<Arc<dyn concord_common::SocketFactory>>,
    mesh: Option<Arc<dyn MeshClaims>>,
) -> Arc<Runtime> {
    test_runtime_built(
        tunnel,
        tunnel.inner(),
        outbound,
        Dispatcher::new(DispatcherConfig::default()),
        profile_of("{}"),
        sockets,
        mesh.map(with_gate_node),
    )
}

type Joined = (Arc<dyn MeshClaims>, Arc<dyn Outbound>);

fn with_gate_node(mesh: Arc<dyn MeshClaims>) -> Joined {
    (mesh, GateOutbound::node(TAILSCALE, false))
}

fn test_runtime_joined(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    outbound: Arc<dyn Outbound>,
    sniffer: Dispatcher,
    profile: concord_config::Profile,
    mesh: Option<Arc<dyn MeshClaims>>,
) -> Arc<Runtime> {
    let joined = mesh.map(with_gate_node);
    test_runtime_built(tunnel, inner, outbound, sniffer, profile, None, joined)
}

fn test_runtime_built(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    outbound: Arc<dyn Outbound>,
    sniffer: Dispatcher,
    mut profile: concord_config::Profile,
    sockets: Option<Arc<dyn concord_common::SocketFactory>>,
    joined: Option<Joined>,
) -> Arc<Runtime> {
    let (mesh, node) = joined.unzip();
    let extra_builtins: Vec<Arc<dyn Outbound>> = node.into_iter().collect();
    let platform: Arc<dyn Platform> = Arc::new(NativePlatform::new());
    let sockets = sockets.unwrap_or_else(|| Arc::new(concord_net::Sockets::new(platform.clone())));
    let trust = concord_tls::TrustStore::new(&[], Vec::new());
    let scripts: Arc<dyn concord_common::scripts::ScriptHooks> = Arc::new(ScriptSlot::default());
    let upstreams = DnsUpstreams::new(inner);
    let dns = concord_dns::Resolver::new(
        &profile.dns,
        &profile.hosts,
        concord_dns::ResolverDeps {
            sockets: sockets.clone(),
            trust: trust.clone(),
            events: Arc::new(NullSink),
            platform: platform.clone(),
            rules: Arc::new(concord_dns::NoRules),
            dialer: upstreams.general(),
            sock_opts: SockOpts::default(),
            ipv6: true,
            store_fake_ip: false,
            cache_entries: None,
            tasks: Tasks::current(Default::default(), Default::default()),
            scripts: scripts.clone(),
            mesh: None,
            own_dialer: upstreams.own(),
        },
    )
    .unwrap();
    let env_sockets = sockets.clone();
    let env_dns: Arc<dyn concord_common::HostResolver> = dns.clone();
    let outbounds = Outbounds::build(
        &mut profile,
        GroupDeps {
            selections: Arc::new(SelectionStore::new()),
            env: Arc::new(move |nodes| DialEnv {
                sockets: env_sockets.clone(),
                resolver: env_dns.clone(),
                nodes,
                events: Arc::new(NullSink),
                sock_opts: SockOpts::default(),
                tcp_concurrent: false,
                ipv6: true,
                mesh: mesh.clone(),
            }),
            fetcher: Arc::new(NoFetcher),
            events: Arc::new(NullSink),
            route: Arc::new(NoMoved),
            options: Arc::new(NoDefaults),
            default_url: Default::default(),
            home: Arc::new(HomeDir::new(std::env::temp_dir())),
            trust,
            factory: Arc::new(StaticFactory(outbound)),
            extra_builtins,
            tasks: Tasks::current(Default::default(), Default::default()),
            etag_support: true,
        },
    )
    .unwrap();
    let geo = Arc::new(GeoStore::new(std::env::temp_dir()));
    let program = RouteProgram::compile_lines(
        &profile.rules,
        &profile.sub_rules,
        &CompileEnv::new(geo.clone(), Arc::new(RuleSetStore::default())),
    )
    .unwrap();
    let runtime = Runtime::new(Parts {
        program,
        outbounds,
        dns,
        sniffer: Arc::new(sniffer),
        geo,
        platform,
        scripts,
        upstreams,
        live: LiveOptions {
            mode: TunnelMode::Direct,
            ..Default::default()
        },
        refuse_all: profile.refuse_all,
    });
    tunnel.install(runtime.clone());
    tunnel.set_status(TunnelStatus::Running);
    runtime
}

fn direct_decision(leaf: Arc<dyn Outbound>) -> Decision {
    Decision {
        target: "DIRECT".to_string(),
        direct: leaf.info().kind.is_direct(),
        carried: Default::default(),
        leaf,
        chain: Box::new([Arc::from("DIRECT")]),
        provider_chain: Box::new([Arc::from("")]),
        exit_group: None,
        rule: None,
        rematched: false,
        http_pending: false,
        smart: false,
        claim: None,
    }
}

#[tokio::test(start_paused = true)]
async fn finish_sniffing_discards_late_quic_domain_when_both_notify_and_timeout_ready_before_poll()
{
    let (_tunnel, inner) = inner();
    let deadline = Instant::now() + QUIC_WAIT;
    let flow = waiting_quic_flow(deadline);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let first = hex::decode(QUIC_NGINX[0]).unwrap();
    deliver(&inner, &flow, UdpPayload::Borrowed(&first), &reply);

    // Manually pin and poll `finish_sniffing` to Pending without handing it to the scheduler so
    // `advance().await` cannot run it before the late fragment arrives.
    let mut state = quic_state();
    let mut fut = Box::pin(finish_sniffing(&flow, &mut state));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert!(
        fut.as_mut().poll(&mut cx).is_pending(),
        "finish_sniffing must park on timeout_at(deadline, notified)"
    );

    // Advance past `deadline` and deliver the final fragment so both timer and Notify are ready
    // before the very next poll of `fut`.
    tokio::time::advance(QUIC_WAIT + Duration::from_millis(10)).await;
    let second = hex::decode(QUIC_NGINX[1]).unwrap();
    deliver(&inner, &flow, UdpPayload::Borrowed(&second), &reply);

    assert!(
        fut.as_mut().poll(&mut cx).is_ready(),
        "finish_sniffing must complete once both timer and notify are ready"
    );
    drop(fut);
    assert!(
        state.host.is_none(),
        "late QUIC fragment after deadline must not override destination host, got {:?}",
        state.host
    );
    assert!(
        state.sniff_host.is_none(),
        "late QUIC fragment after deadline must not set sniff_host, got {:?}",
        state.sniff_host
    );
    assert!(matches!(lock(&flow.pending).sniff, SniffState::Idle));
}

#[tokio::test(start_paused = true)]
async fn a_flow_sniffed_as_quic_idles_as_quic() {
    let (_tunnel, inner) = inner();
    let flow = waiting_quic_flow(Instant::now() + QUIC_WAIT);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    for fragment in QUIC_NGINX {
        let fragment = hex::decode(fragment).unwrap();
        deliver(&inner, &flow, UdpPayload::Borrowed(&fragment), &reply);
    }
    let mut state = quic_state();
    finish_sniffing(&flow, &mut state).await;
    assert_eq!(state.host.as_deref(), Some("quic.nginx.org"));
    assert_eq!(flow.idle.load(Ordering::Relaxed), 30);
}

#[tokio::test(start_paused = true)]
async fn finish_sniffing_discards_at_exact_deadline_and_adopts_strictly_before_deadline() {
    let (_tunnel, inner) = inner();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let first = hex::decode(QUIC_NGINX[0]).unwrap();
    let second = hex::decode(QUIC_NGINX[1]).unwrap();

    // Exact deadline (`now == deadline`) counts as late and must discard.
    let exact_deadline = Instant::now() + QUIC_WAIT;
    let exact_flow = waiting_quic_flow(exact_deadline);
    deliver(&inner, &exact_flow, UdpPayload::Borrowed(&first), &reply);
    tokio::time::advance(QUIC_WAIT).await;
    deliver(&inner, &exact_flow, UdpPayload::Borrowed(&second), &reply);
    let mut exact_state = quic_state();
    finish_sniffing(&exact_flow, &mut exact_state).await;
    assert!(exact_state.host.is_none());
    assert!(exact_state.sniff_host.is_none());

    // Strictly before deadline (`now < deadline`) adopts SNI.
    let early_deadline = Instant::now() + QUIC_WAIT;
    let early_flow = waiting_quic_flow(early_deadline);
    deliver(&inner, &early_flow, UdpPayload::Borrowed(&first), &reply);
    let mut early_state = quic_state();
    let early_clone = early_flow.clone();
    let early_task = tokio::spawn(async move {
        finish_sniffing(&early_clone, &mut early_state).await;
        early_state
    });
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    deliver(&inner, &early_flow, UdpPayload::Borrowed(&second), &reply);
    let early_state = early_task.await.unwrap();
    assert_eq!(early_state.host.as_deref(), Some("quic.nginx.org"));
    assert_eq!(early_state.sniff_host.as_deref(), Some("quic.nginx.org"));

    // Silent peer times out cleanly and drops reassembly state.
    let silent_deadline = Instant::now() + QUIC_WAIT;
    let silent_flow = waiting_quic_flow(silent_deadline);
    deliver(&inner, &silent_flow, UdpPayload::Borrowed(&first), &reply);
    let mut silent_state = quic_state();
    finish_sniffing(&silent_flow, &mut silent_state).await;
    assert!(silent_state.host.is_none());
    assert!(matches!(lock(&silent_flow.pending).sniff, SniffState::Idle));
}

#[tokio::test(start_paused = true)]
async fn finish_sniffing_releases_pending_lock_before_domain_matcher_runs() {
    struct LockProbingMatcher {
        flow: Mutex<Option<Arc<Flow>>>,
        called: AtomicBool,
    }

    impl DomainMatch for LockProbingMatcher {
        fn matches(&self, _domain: &str) -> bool {
            let flow = lock(&self.flow).clone().expect("flow installed");
            let _guard = flow
                .pending
                .try_lock()
                .expect("flow.pending lock must be released before DomainMatch::matches runs");
            self.called.store(true, Ordering::SeqCst);
            false
        }
    }

    let (_tunnel, inner) = inner();
    let matcher = Arc::new(LockProbingMatcher {
        flow: Mutex::new(None),
        called: AtomicBool::new(false),
    });
    let dispatcher = Dispatcher::new(DispatcherConfig {
        enable: true,
        sniffers: vec![SnifferEntry {
            kind: SnifferKind::Quic,
            ports: vec![(443, 443)],
            override_dest: true,
        }],
        skip_domain: vec![matcher.clone()],
        parse_pure_ip: true,
        ..DispatcherConfig::default()
    });
    let mut state = quic_state();
    let sniffer = dispatcher
        .plan_udp(&state.sniff_target())
        .expect("port 443 plans QUIC sniffer")
        .into_sniffer();
    let flow = Flow::new(
        0,
        SniffState::Waiting {
            sniffer,
            deadline: Instant::now() + QUIC_WAIT,
        },
        UDP_IDLE,
    );
    *lock(&matcher.flow) = Some(flow.clone());

    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let first = hex::decode(QUIC_NGINX[0]).unwrap();
    let second = hex::decode(QUIC_NGINX[1]).unwrap();
    let plain = flow.clone();
    deliver(&inner, &plain, UdpPayload::Borrowed(&first), &reply);
    deliver(&inner, &plain, UdpPayload::Borrowed(&second), &reply);

    finish_sniffing(&flow, &mut state).await;
    assert!(matcher.called.load(Ordering::SeqCst));
    assert_eq!(state.host.as_deref(), Some("quic.nginx.org"));
}

fn bind_default(flow: &Arc<Flow>, id: &FlowId, session: &Arc<Session>) -> Option<BoundFlow> {
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    bind_flow_to_session(
        flow.clone(),
        id,
        session.clone(),
        socket_of(&id.dst).into(),
        &reply,
    )
}

#[tokio::test]
async fn stale_flow_detach_leaves_replacement_flow_on_same_session() {
    let (_tunnel, inner) = inner();
    let shared = session(&inner, Arc::default(), Arc::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("9.9.9.9:53".parse().unwrap()),
    };
    let old_flow = pending_flow();
    let new_flow = pending_flow();
    assert!(bind_default(&old_flow, &id, &shared).is_some());
    inner.nat.retire_flow_instance(&id, &old_flow);
    assert!(bind_default(&new_flow, &id, &shared).is_some());
    // Re-retiring old_flow must not disturb new_flow.
    inner.nat.retire_flow_instance(&id, &old_flow);

    let guard = lock(&shared.flows);
    let bound = guard
        .as_ref()
        .unwrap()
        .get(&id)
        .and_then(Weak::upgrade)
        .expect("replacement flow must remain bound to shared session");
    assert!(Arc::ptr_eq(&bound, &new_flow));
}

/// Takes nothing until opened, and like a UDP socket remembers only the last task that asked.
#[derive(Default)]
struct LastWaker {
    open: AtomicBool,
    waker: Mutex<Option<Waker>>,
    sent: Mutex<Vec<Vec<u8>>>,
    /// Runs once, inside the next send.
    during: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl LastWaker {
    fn open(&self) {
        self.open.store(true, Ordering::Release);
        if let Some(waker) = lock(&self.waker).take() {
            waker.wake();
        }
    }
}

impl PacketSession for LastWaker {
    fn poll_send_with(
        &self,
        cx: &mut Context<'_>,
        _ticket: Option<&mut concord_common::waiters::Ticket>,
        pkt: &mut PacketBuf,
        _dst: &Address,
    ) -> Poll<io::Result<()>> {
        let during = lock(&self.during).take();
        if let Some(during) = during {
            during();
        }
        if !self.open.load(Ordering::Acquire) {
            *lock(&self.waker) = Some(cx.waker().clone());
            return Poll::Pending;
        }
        lock(&self.sent).push(pkt.as_slice().to_vec());
        Poll::Ready(Ok(()))
    }

    fn poll_send_batch(
        &self,
        cx: &mut Context<'_>,
        batch: &[Datagram<'_>],
    ) -> Poll<io::Result<usize>> {
        let Some(first) = batch.first() else {
            return Poll::Ready(Ok(0));
        };
        let mut packet = PacketBuf::from_slice(first.payload);
        let sent = self.poll_send_with(cx, None, &mut packet, &Address::Socket(first.dst));
        sent.map_ok(|()| 1)
    }

    fn poll_recv(&self, _cx: &mut Context<'_>, _buf: &mut PacketBuf) -> Poll<io::Result<Address>> {
        Poll::Pending
    }
}

async fn settle() {
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_datagram_arriving_while_another_is_tried_waits_behind_it() {
    use crate::udp::batch::send_batch;
    use crate::udp::session::{dispatch, send};

    for entry in ["single", "flush", "batch"] {
        let (_tunnel, inner) = inner();
        let wire = Arc::new(LastWaker::default());
        let session = session_with(&inner, wire.clone(), Arc::new(Client::default()));
        let to = socket_of(&target());
        let later = {
            let (inner, session) = (inner.clone(), session.clone());
            move || send(&inner, &session, UdpPayload::Borrowed(b"later"), to.into())
        };
        *lock(&wire.during) = Some(Box::new(later));
        let mut want = vec![b"first".to_vec()];
        match entry {
            "single" => send(&inner, &session, UdpPayload::Borrowed(b"first"), to.into()),
            "flush" => {
                let first = Queued::unsent(b"first");
                assert!(dispatch(&inner, &session, first, to.into()));
            }
            _ => {
                let one = |payload| Datagram { payload, dst: to };
                send_batch(&inner, &session, &[one(b"first"), one(b"second")]);
                want.push(b"second".to_vec());
            }
        }
        want.push(b"later".to_vec());
        settle().await;
        wire.open();
        settle().await;
        assert_eq!(*lock(&wire.sent), want, "{entry}");
        assert!(session.overflow.idle(), "{entry}");
        session.close();
    }
}

#[tokio::test]
async fn datagrams_waiting_on_a_wire_that_keeps_one_waker_all_leave() {
    let (_tunnel, inner) = inner();
    let wire = Arc::new(LastWaker::default());
    let session = session_with(&inner, wire.clone(), Arc::new(Client::default()));
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let mut flows = Vec::new();
    let mut flushes = Vec::new();
    for (port, payload) in [(53, b"first".as_slice()), (54, b"second".as_slice())] {
        let id = FlowId {
            src: source(),
            conn: 0,
            dst: Address::Socket(SocketAddr::from(([9, 9, 9, 9], port))),
        };
        let flow = pending_flow();
        assert!(flow.ready_or_queue(0, payload).is_none());
        let to = socket_of(&id.dst);
        let bound =
            bind_flow_to_session(flow.clone(), &id, session.clone(), to.into(), &reply).unwrap();
        let inner = inner.clone();
        flushes.push(tokio::spawn(
            async move { flush_bound(&inner, &bound).await },
        ));
        flows.push(flow);
        settle().await;
    }
    deliver(&inner, &flows[0], UdpPayload::Borrowed(b"third"), &reply);

    wire.open();

    for flush in flushes {
        assert!(
            timeout(Duration::from_secs(2), flush)
                .await
                .unwrap()
                .unwrap()
        );
    }
    settle().await;
    let want = [b"first".to_vec(), b"second".to_vec(), b"third".to_vec()];
    assert_eq!(*lock(&wire.sent), want);
    session.close();
}

#[tokio::test]
async fn closing_the_session_or_its_association_drops_a_waiting_first_datagram() {
    for by_association in [false, true] {
        let (tunnel, inner) = inner();
        let wire = Arc::new(LastWaker::default());
        let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
        let runtime = test_runtime(&tunnel, &inner, gate.clone());
        let decision = direct_decision(gate);
        let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
        let scope = CancellationToken::new();
        let state = udp_state(target());
        let spec = SessionSpec {
            scope: by_association.then_some(&scope),
            state: &state,
            conn: 0,
            decision: &decision,
            live: &LiveOptions::default(),
            reply: &reply,
            target: socket_of(&target()).into(),
            via: Via::Leaf,
            deadline: far_off(),
            closes: inner.table.closes(),
        };
        let (session, _) = session_for(&inner, &runtime, &spec).await.unwrap();
        let id = FlowId {
            src: source(),
            conn: 0,
            dst: target(),
        };
        let flow = pending_flow();
        assert!(flow.ready_or_queue(0, b"held").is_none());
        let to = socket_of(&target());
        let bound = bind_flow_to_session(flow, &id, session.clone(), to.into(), &reply).unwrap();
        assert!(flush_bound(&inner, &bound).await);
        settle().await;

        if by_association {
            scope.cancel();
        } else {
            session.close();
        }
        wire.open();
        settle().await;

        assert!(lock(&wire.sent).is_empty(), "association: {by_association}");
        assert!(session.overflow.idle());
    }
}

#[tokio::test]
async fn evicted_flow_with_a_waiting_datagram_detaches_and_lets_replacement_bind() {
    let (tunnel, inner) = inner();
    let wire = Arc::new(LastWaker::default());
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = Address::Socket("9.9.9.9:53".parse().unwrap());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };

    // Part 1: Real NAT eviction of flow A while its first datagram waits for the wire.
    let flow_a = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow A"),
    };
    deliver(&inner, &flow_a, UdpPayload::Borrowed(b"from-a"), &reply);
    let state_a = udp_state(dst.clone());
    let spec_a = SessionSpec {
        scope: None,
        state: &state_a,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let (session_a, _) = session_for(&inner, &runtime, &spec_a)
        .await
        .expect("real session_for for A");
    let bound_a = bind_flow_to_session(
        flow_a.clone(),
        &id,
        session_a.clone(),
        socket_of(&dst).into(),
        &reply,
    )
    .expect("A binds to S");
    assert!(flush_bound(&inner, &bound_a).await);

    // Evict A through the real NAT eviction path while its datagram waits.
    inner.nat.evict_oldest();
    assert!(inner.nat.flows.get(&id).is_none());

    // B immediately claims the same FlowId and reuses S via real session_for.
    let flow_b = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow B after eviction"),
    };
    let state_b = udp_state(dst.clone());
    let spec_b = SessionSpec {
        scope: None,
        state: &state_b,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let (session_b, _) = session_for(&inner, &runtime, &spec_b)
        .await
        .expect("real session_for for B");
    assert!(Arc::ptr_eq(&session_a, &session_b));
    let bound_b = bind_flow_to_session(
        flow_b.clone(),
        &id,
        session_b.clone(),
        socket_of(&dst).into(),
        &reply,
    )
    .expect("B must bind to shared S");
    deliver(&inner, &flow_b, UdpPayload::Borrowed(b"from-b"), &reply);
    assert!(flush_bound(&inner, &bound_b).await);

    wire.open();
    settle().await;
    assert!(matches!(*read(&flow_a.phase), FlowPhase::Retired));
    assert!(matches!(
        *read(&flow_b.phase),
        FlowPhase::Active(_, ActiveState::Ready(_))
    ));
    assert_eq!(*lock(&wire.sent), [b"from-a".to_vec(), b"from-b".to_vec()]);

    // Part 2: Deterministic mid-handoff window — A's phase was retired inside the NAT lock
    // but `finish_retire` has not detached Weak(A) from `session.flows` yet; B must still bind.
    let id2 = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("8.8.8.8:53".parse().unwrap()),
    };
    let flow_a2 = pending_flow();
    let flow_b2 = pending_flow();
    assert!(bind_default(&flow_a2, &id2, &session_b).is_some());
    let binding_a2 = flow_a2.take_for_retire();
    // Weak(flow_a2) is still present in session_b.flows and flow_a2 strong_count > 0.
    assert!(
        bind_default(&flow_b2, &id2, &session_b).is_some(),
        "B must take over once A's phase is Retired even before A's lock-free detach finishes"
    );
    flow_a2.finish_retire(binding_a2);
    let owner = lock(&session_b.flows)
        .as_ref()
        .unwrap()
        .get(&id2)
        .and_then(Weak::upgrade)
        .expect("A's late finish_retire must not detach B");
    assert!(Arc::ptr_eq(&owner, &flow_b2));
    session_b.close();
}

#[tokio::test]
async fn retired_flow_cannot_clobber_reply_after_replacement_binds() {
    let (tunnel, inner) = inner();
    let wire = Arc::new(LastWaker::default());
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply_a: Arc<dyn UdpReply> = Arc::new(Client::default());
    let reply_b: Arc<dyn UdpReply> = Arc::new(Client::default());
    let origin = Address::Socket("198.18.0.10:53".parse().unwrap());
    let target_a = Address::Socket("1.1.1.1:53".parse().unwrap());
    let target_b = Address::Socket("2.2.2.2:53".parse().unwrap());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: origin.clone(),
    };

    let flow_a = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow A"),
    };
    deliver(&inner, &flow_a, UdpPayload::Borrowed(b"from-a"), &reply_a);
    let state_a = udp_state(origin.clone());
    let spec_a = SessionSpec {
        scope: None,
        state: &state_a,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply_a,
        target: socket_of(&target_a).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let (shared, _) = session_for(&inner, &runtime, &spec_a)
        .await
        .expect("real session_for for A");
    let bound_a = bind_flow_to_session(
        flow_a.clone(),
        &id,
        shared.clone(),
        socket_of(&target_a).into(),
        &reply_a,
    )
    .expect("A binds");
    assert!(Arc::ptr_eq(&shared.reply.load(), &reply_a));

    assert!(flush_bound(&inner, &bound_a).await);

    // Remove A from the NAT table (`take_flow` calls `take_for_retire` under the shard lock),
    // pausing BEFORE `finish_retire` runs its lock-free detach.
    let (taken_a, binding_a) = inner
        .nat
        .take_flow_for_test(&id, Arc::as_ptr(&flow_a))
        .expect("A is in NAT table");
    assert!(Arc::ptr_eq(&taken_a, &flow_a));
    assert!(inner.nat.flows.get(&id).is_none());

    // B takes over the same FlowId and binds to S BEFORE A's `finish_retire` runs.
    let flow_b = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow B"),
    };
    let bound_b = bind_flow_to_session(
        flow_b.clone(),
        &id,
        shared.clone(),
        socket_of(&target_b).into(),
        &reply_b,
    )
    .expect("B must bind immediately after A's take_for_retire");
    deliver(&inner, &flow_b, UdpPayload::Borrowed(b"from-b"), &reply_b);
    assert!(flush_bound(&inner, &bound_b).await);

    // The datagram the wire had not taken yet still leaves, ahead of B's.
    wire.open();
    settle().await;
    assert_eq!(*lock(&wire.sent), [b"from-a".to_vec(), b"from-b".to_vec()]);
    assert!(Arc::ptr_eq(&shared.reply.load(), &reply_b));
    assert_eq!(shared.restored(&target_b), origin);

    // A late bind attempt on retired A must fail without clobbering B's reply or restore map.
    assert!(
        bind_flow_to_session(
            flow_a.clone(),
            &id,
            shared.clone(),
            socket_of(&target_a).into(),
            &reply_a,
        )
        .is_none()
    );
    assert!(Arc::ptr_eq(&shared.reply.load(), &reply_b));

    flow_a.finish_retire(binding_a);
    let bound = lock(&shared.flows)
        .as_ref()
        .unwrap()
        .get(&id)
        .and_then(Weak::upgrade)
        .expect("B remains bound after A's late finish_retire");
    assert!(Arc::ptr_eq(&bound, &flow_b));
    shared.close();
}

#[tokio::test]
async fn deliver_via_stale_arc_after_retire_does_not_send() {
    let (_tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let shared = session(&inner, wire.clone(), Arc::default());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("9.9.9.9:53".parse().unwrap()),
    };
    let flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow"),
    };
    let bound = bind_default(&flow, &id, &shared).expect("bind");
    assert!(flush_bound(&inner, &bound).await);
    deliver(&inner, &flow, UdpPayload::Borrowed(b"before"), &reply);
    assert_eq!(lock(&wire.sent).len(), 1);

    // Keep a stale handle (as a concurrent reader or batch cache might hold), then retire.
    let stale = flow.clone();
    inner.nat.retire_flow_instance(&id, &flow);
    assert!(matches!(*read(&stale.phase), FlowPhase::Retired));

    deliver(&inner, &stale, UdpPayload::Borrowed(b"after"), &reply);
    assert_eq!(
        lock(&wire.sent).len(),
        1,
        "delivering through a stale Arc after retire must not send packets"
    );
}

#[tokio::test]
async fn dropping_old_session_leaves_replacement_flow_in_nat_table() {
    let (_tunnel, inner) = inner();
    let old = session(&inner, Arc::default(), Arc::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: target(),
    };
    // Hold a live strong Arc to `old_flow` so `end_session(&old)` upgrades it and actually
    // runs instance-scoped removal against the NAT table.
    let old_flow = inner.nat.flows.get(&id).unwrap().clone();

    let new = session(&inner, Arc::default(), Arc::default());
    let replacement = ready_flow(&new);
    inner.nat.flows.insert(id.clone(), replacement.clone());

    inner.nat.end_session(&old);

    assert!(matches!(*read(&old_flow.phase), FlowPhase::Retired));
    let current = inner
        .nat
        .flows
        .get(&id)
        .expect("dropping old session must not delete replacement flow owned by new session");
    assert!(Arc::ptr_eq(&current, &replacement));
}

#[tokio::test]
async fn concurrent_session_for_racers_share_one_session_and_removal_leaves_replacement() {
    let (tunnel, inner) = inner();
    let wire1 = Arc::new(Wire::default());
    let wire2 = Arc::new(Wire::default());
    let gate = GateOutbound::arc(
        true,
        [
            wire1.clone() as Arc<dyn PacketSession>,
            wire2.clone() as Arc<dyn PacketSession>,
        ],
    );
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();

    // Pin both production `session_for` futures and poll each to Pending so both are
    // deterministically contending on the exact same OnceCell slot before releasing the gate.
    let state1 = udp_state(dst.clone());
    let state2 = udp_state(dst.clone());
    let spec1 = SessionSpec {
        scope: None,
        state: &state1,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let spec2 = SessionSpec {
        scope: None,
        state: &state2,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let mut f1 = Box::pin(session_for(&inner, &runtime, &spec1));
    let mut f2 = Box::pin(session_for(&inner, &runtime, &spec2));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);

    assert!(
        f1.as_mut().poll(&mut cx).is_pending(),
        "racer 1 must park Pending inside GateOutbound::associate"
    );
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert!(
        f2.as_mut().poll(&mut cx).is_pending(),
        "racer 2 must park Pending waiting on racer 1's OnceCell slot"
    );
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert_eq!(inner.nat.slots.len(), 1);

    gate.paused.store(false, Ordering::Release);
    gate.release.notify_waiters();

    let (s1, _) = f1.await.expect("racer 1 succeeds");
    let (s2, _) = f2.await.expect("racer 2 succeeds");
    assert!(Arc::ptr_eq(&s1, &s2));
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);

    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };
    let old_flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected old_flow"),
    };
    assert!(bind_default(&old_flow, &id, &s1).is_some());

    // Retire s1 and establish replacement session s2 + replacement flow under the same key.
    retire(&inner, &s1);
    assert!(inner.nat.flows.get(&id).is_none());
    assert!(matches!(*read(&old_flow.phase), FlowPhase::Retired));

    let state3 = udp_state(dst.clone());
    let spec3 = SessionSpec {
        scope: None,
        state: &state3,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let (replacement_session, _) = session_for(&inner, &runtime, &spec3)
        .await
        .expect("replacement session");
    assert!(!Arc::ptr_eq(&s1, &replacement_session));
    assert_eq!(gate.dials.load(Ordering::SeqCst), 2);
    let new_flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected new_flow"),
    };
    assert!(bind_default(&new_flow, &id, &replacement_session).is_some());

    // Holding a live strong Arc to `old_flow`, invoking retirement on it must not remove `new_flow`.
    inner.nat.retire_flow_instance(&id, &old_flow);
    inner.nat.end_session(&s1);
    let current = inner.nat.flows.get(&id).expect("new_flow must remain");
    assert!(Arc::ptr_eq(&current, &new_flow));
    let slot = inner
        .nat
        .slots
        .get(&replacement_session.key)
        .expect("replacement slot must remain");
    assert!(Arc::ptr_eq(slot.ready().unwrap(), &replacement_session));
    replacement_session.close();
}

#[tokio::test]
async fn stale_establish_success_and_retired_session_cannot_bind_or_overwrite() {
    let (_tunnel, inner) = inner();
    let shared = session(&inner, Arc::default(), Arc::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("9.9.9.9:53".parse().unwrap()),
    };
    let flow_a = pending_flow();
    let flow_b = pending_flow();
    inner.nat.retire_flow_instance(&id, &flow_a);
    assert!(bind_default(&flow_b, &id, &shared).is_some());
    assert!(bind_default(&flow_a, &id, &shared).is_none());
    let still_b = lock(&shared.flows)
        .as_ref()
        .unwrap()
        .get(&id)
        .and_then(Weak::upgrade)
        .unwrap();
    assert!(Arc::ptr_eq(&still_b, &flow_b));

    let flow_c = pending_flow();
    assert!(bind_default(&flow_c, &id, &shared).is_none());
    let still_b = lock(&shared.flows)
        .as_ref()
        .unwrap()
        .get(&id)
        .and_then(Weak::upgrade)
        .unwrap();
    assert!(Arc::ptr_eq(&still_b, &flow_b));

    inner.nat.end_session(&shared);
    let late_flow = pending_flow();
    assert!(bind_default(&late_flow, &id, &shared).is_none());
    assert!(matches!(*read(&late_flow.phase), FlowPhase::Setting));
}

#[tokio::test]
async fn answered_flow_exact_fallback_and_multi_flow_read_only_owning_session() {
    let (_tunnel, inner) = inner();
    let old = session(&inner, Arc::default(), Arc::default());
    let new = session(&inner, Arc::default(), Arc::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: target(),
    };
    let replacement = ready_flow(&new);
    inner.nat.flows.insert(id.clone(), replacement.clone());
    lock(&new.flows)
        .as_mut()
        .unwrap()
        .insert(id.clone(), Arc::downgrade(&replacement));

    // Old session's initial flow was overwritten in `nat.flows` so its Weak is dead.
    // Exact match on `old` must NOT reach `replacement` in `nat.flows`.
    assert!(answered_flow(&old, &target()).is_none());

    // Exact match and single-flow fallback on `new` both resolve to `replacement`.
    let other_from = Address::Socket("8.8.4.4:53".parse().unwrap());
    let exact = answered_flow(&new, &target()).expect("exact match on owning session");
    assert!(Arc::ptr_eq(&exact, &replacement));
    let fallback =
        answered_flow(&new, &other_from).expect("single-flow fallback on owning session");
    assert!(Arc::ptr_eq(&fallback, &replacement));

    // Once `new` owns two flows, an unmatched reply address must NOT fall back.
    let second_id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("9.9.9.9:53".parse().unwrap()),
    };
    let second = ready_flow(&new);
    lock(&new.flows)
        .as_mut()
        .unwrap()
        .insert(second_id, Arc::downgrade(&second));
    assert!(answered_flow(&new, &other_from).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_get_or_create_flow_merges_complementary_quic_fragments_plain() {
    let (_tunnel, inner) = inner();
    let dispatcher = Arc::new(quic_dispatcher());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("192.0.2.1:443".parse().unwrap()),
    };
    let pkts = [
        hex::decode(QUIC_NGINX[0]).unwrap(),
        hex::decode(QUIC_NGINX[1]).unwrap(),
    ];
    let barrier = Arc::new(Barrier::new(2));
    let created = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for pkt in pkts {
        let inner = inner.clone();
        let dispatcher = dispatcher.clone();
        let reply = reply.clone();
        let id = id.clone();
        let barrier = barrier.clone();
        let created = created.clone();
        handles.push(std::thread::spawn(move || {
            let mut state = quic_state();
            let plan = dispatcher.plan_udp(&state.sniff_target());
            barrier.wait();
            let slot = inner.nat.get_or_create_flow(id, move || {
                let sniff = match plan {
                    Some(plan) => SniffState::Waiting {
                        sniffer: plan.into_sniffer(),
                        deadline: Instant::now() + QUIC_WAIT,
                    },
                    None => SniffState::Idle,
                };
                Flow::new(0, sniff, UDP_IDLE)
            });
            let flow = match slot {
                FlowSlot::Created(flow) => {
                    created.fetch_add(1, Ordering::SeqCst);
                    flow
                }
                FlowSlot::Existing(flow) => flow,
            };
            deliver(&inner, &flow, UdpPayload::Borrowed(&pkt), &reply);
            flow
        }));
    }
    let f1 = handles.pop().unwrap().join().unwrap();
    let f2 = handles.pop().unwrap().join().unwrap();
    assert!(Arc::ptr_eq(&f1, &f2));
    assert_eq!(created.load(Ordering::SeqCst), 1);

    let mut state = quic_state();
    finish_sniffing(&f1, &mut state).await;
    assert_eq!(state.host.as_deref(), Some("quic.nginx.org"));
    assert_eq!(state.sniff_host.as_deref(), Some("quic.nginx.org"));
}

#[tokio::test]
async fn full_plain_table_existing_caller_does_not_evict() {
    let (_tunnel, inner) = inner();
    let existing_id = FlowId {
        src: SocketAddr::from(([10, 0, 1, 1], 1)),
        conn: 0,
        dst: target(),
    };
    let victim_id = FlowId {
        src: SocketAddr::from(([10, 0, 1, 2], 2)),
        conn: 0,
        dst: target(),
    };
    let _ = inner
        .nat
        .get_or_create_flow(victim_id.clone(), pending_flow);
    let _ = inner
        .nat
        .get_or_create_flow(existing_id.clone(), pending_flow);
    for i in 2..MAX_FLOWS {
        let id = FlowId {
            src: SocketAddr::from(([10, 1, (i >> 8) as u8, (i & 0xff) as u8], 1000)),
            conn: 0,
            dst: target(),
        };
        inner.nat.flows.insert(id, pending_flow());
    }
    assert_eq!(inner.nat.flows.len(), MAX_FLOWS);
    assert!(matches!(
        inner.nat.get_or_create_flow(existing_id, pending_flow),
        FlowSlot::Existing(_)
    ));
    assert!(inner.nat.flows.contains_key(&victim_id));
}

#[tokio::test]
async fn a_flow_routes_with_the_options_of_the_runtime_it_began_in() {
    let (tunnel, inner) = inner();
    let gate = GateOutbound::arc(false, []);
    let began_in = test_runtime(&tunnel, &inner, gate.clone());
    let _next = test_runtime(&tunnel, &inner, gate.clone());
    tunnel.set_live(LiveOptions {
        mode: TunnelMode::Global,
        ..tunnel.live()
    });
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };
    let epoch = CloseEpoch::capture(&inner);
    let flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow"),
    };
    establish(
        inner.clone(),
        FlowInit {
            runtime: began_in,
            flow,
            scope: None,
            id,
            state: udp_state(dst),
            reply,
            epoch,
        },
    )
    .await;
    let records = inner.table.snapshot();
    assert_eq!(
        records.len(),
        1,
        "the flow was not routed as its runtime says"
    );
    assert_eq!(&*records[0].chains, &[Arc::<str>::from("DIRECT")]);
    inner.table.close_all();
}

#[tokio::test]
async fn close_all_after_admission_before_first_poll_blocks_establish() {
    let (tunnel, inner) = inner();
    let gate = GateOutbound::arc(false, []);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };

    // Admit flow and construct the real production `establish` future without polling it yet.
    let epoch = CloseEpoch::capture(&inner);
    let flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow"),
    };
    let fut = establish(
        inner.clone(),
        FlowInit {
            runtime: runtime.clone(),
            flow: flow.clone(),
            scope: None,
            id: id.clone(),
            state: udp_state(dst.clone()),
            reply: reply.clone(),
            epoch,
        },
    );

    // `close_all` completes AFTER admission and BEFORE `establish` receives its first poll.
    inner.table.close_all();

    // Poll the real production `establish` future to completion.
    fut.await;
    assert_eq!(
        gate.dials.load(Ordering::SeqCst),
        0,
        "close_all before first poll must prevent establish from dialing"
    );
    assert_eq!(inner.table.snapshot().len(), 0);
    assert!(
        inner.nat.flows.get(&id).is_none(),
        "cancelled establish must retire and remove the admitted NAT flow entry"
    );
    assert!(matches!(*read(&flow.phase), FlowPhase::Retired));

    // Positive control: without `close_all`, the exact same production `establish` dials,
    // registers one connection, and publishes `FlowPhase::Ready`.
    let live_epoch = CloseEpoch::capture(&inner);
    let live_flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh live flow"),
    };
    establish(
        inner.clone(),
        FlowInit {
            runtime,
            flow: live_flow.clone(),
            scope: None,
            id,
            state: udp_state(dst),
            reply,
            epoch: live_epoch,
        },
    )
    .await;
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert_eq!(inner.table.snapshot().len(), 1);
    assert!(matches!(
        *read(&live_flow.phase),
        FlowPhase::Active(_, ActiveState::Ready(_))
    ));
    inner.table.close_all();
}

#[tokio::test]
async fn a_waiter_takes_over_when_the_session_s_dialer_is_dropped() {
    let (tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let gate = GateOutbound::arc(true, [wire as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let state = udp_state(dst.clone());
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 77,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let mut cx = Context::from_waker(Waker::noop());
    let mut dialer = Box::pin(session_for(&inner, &runtime, &spec));
    assert!(dialer.as_mut().poll(&mut cx).is_pending());
    let mut waiter = Box::pin(session_for(&inner, &runtime, &spec));
    assert!(waiter.as_mut().poll(&mut cx).is_pending());
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);

    gate.paused.store(false, Ordering::Release);
    drop(dialer);

    let (session, _) = timeout(Duration::from_secs(2), waiter)
        .await
        .expect("the waiter wakes")
        .expect("the waiter dials and publishes");
    assert_eq!(gate.dials.load(Ordering::SeqCst), 2);
    assert!(
        inner
            .nat
            .slots
            .get(&session.key)
            .unwrap()
            .is_ready_ptr(&session)
    );
}

#[tokio::test]
async fn plain_session_waiter_cancel_keeps_active_dial_slot() {
    let (tunnel, inner) = inner();
    let wire1: Arc<dyn PacketSession> = Arc::new(Wire::default());
    let wire2: Arc<dyn PacketSession> = Arc::new(Wire::default());
    let gate = GateOutbound::arc(true, [wire1, wire2]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let closes = inner.table.closes();

    let state1 = udp_state(dst.clone());
    let state2 = udp_state(dst.clone());
    let state3 = udp_state(dst.clone());
    let live = LiveOptions::default();
    let make_spec = |state| SessionSpec {
        scope: None,
        state,
        conn: 0,
        decision: &decision,
        live: &live,
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes,
    };
    let spec1 = make_spec(&state1);
    let spec2 = make_spec(&state2);
    let spec3 = make_spec(&state3);

    let mut f1 = Box::pin(session_for(&inner, &runtime, &spec1));
    let mut f2 = Box::pin(session_for(&inner, &runtime, &spec2));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);

    assert!(f1.as_mut().poll(&mut cx).is_pending());
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert!(f2.as_mut().poll(&mut cx).is_pending());
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert_eq!(inner.nat.slots.len(), 1);

    // Cancelling the waiter must not evict the active initializer's Connecting slot.
    drop(f2);
    assert_eq!(inner.nat.slots.len(), 1);

    let mut f3 = Box::pin(session_for(&inner, &runtime, &spec3));
    assert!(f3.as_mut().poll(&mut cx).is_pending());
    assert_eq!(
        gate.dials.load(Ordering::SeqCst),
        1,
        "a third caller after waiter cancellation must join the existing dial, not redial"
    );
    assert_eq!(inner.nat.slots.len(), 1);

    gate.paused.store(false, Ordering::Release);
    gate.release.notify_waiters();

    let (s1, _) = f1.await.expect("initializer succeeds");
    let (s3, _) = f3.await.expect("third caller shares initializer's session");
    assert!(Arc::ptr_eq(&s1, &s3));
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    retire(&inner, &s1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_session_early_receive_exit_does_not_publish_dead_slot() {
    struct EarlyErrWire {
        closed: AtomicBool,
        closed_tx: Mutex<Option<std::sync::mpsc::SyncSender<()>>>,
    }
    impl PacketSession for EarlyErrWire {
        fn poll_send_with(
            &self,
            _cx: &mut Context<'_>,
            _ticket: Option<&mut concord_common::waiters::Ticket>,
            _pkt: &mut PacketBuf,
            _dst: &Address,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_recv(
            &self,
            _cx: &mut Context<'_>,
            _buf: &mut PacketBuf,
        ) -> Poll<io::Result<Address>> {
            Poll::Ready(Err(io::Error::from(io::ErrorKind::BrokenPipe)))
        }
        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
            if let Some(tx) = lock(&self.closed_tx).take() {
                let _ = tx.send(());
            }
        }
    }

    struct CountingSink {
        requests: AtomicUsize,
        closed: AtomicUsize,
        ended: tokio::sync::Notify,
    }
    impl concord_common::EventSink for CountingSink {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: concord_common::CoreEvent) {
            if matches!(event, concord_common::CoreEvent::Request(_)) {
                self.requests.fetch_add(1, Ordering::SeqCst);
            }
        }
        fn closed(&self, _record: &ConnRecord) {
            self.closed.fetch_add(1, Ordering::SeqCst);
            self.ended.notify_one();
        }
    }

    let sink = Arc::new(CountingSink {
        requests: AtomicUsize::new(0),
        closed: AtomicUsize::new(0),
        ended: tokio::sync::Notify::new(),
    });
    let table = ConnTable::new(sink.clone(), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    let (closed_tx, closed_rx) = std::sync::mpsc::sync_channel(1);
    let failing = Arc::new(EarlyErrWire {
        closed: AtomicBool::new(false),
        closed_tx: Mutex::new(Some(closed_tx)),
    });
    let healthy = Arc::new(Wire::default());
    let gate = GateOutbound::arc(
        false,
        [
            failing.clone() as Arc<dyn PacketSession>,
            healthy.clone() as Arc<dyn PacketSession>,
        ],
    );
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let closes = inner.table.closes();

    let closed_rx = Mutex::new(closed_rx);
    *lock(&inner.nat.before_plain_publish) = Some(Arc::new(move || {
        lock(&closed_rx)
            .recv_timeout(Duration::from_secs(2))
            .expect("receive_loop must exit and close wire before publish_once");
    }));

    let state1 = udp_state(dst.clone());
    let spec1 = SessionSpec {
        scope: None,
        state: &state1,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes,
    };
    let first = session_for(&inner, &runtime, &spec1).await;
    assert!(
        first.is_err(),
        "session that ended before publish_once must fail instead of publishing a dead slot"
    );
    assert!(failing.closed.load(Ordering::SeqCst));
    assert!(inner.nat.slots.is_empty());
    assert_eq!(
        sink.requests.load(Ordering::SeqCst),
        1,
        "short-lived plain session that ended before publish still announces Request"
    );
    // The connection closes when the receive task drops the session, after it closed the wire.
    tokio::time::timeout(Duration::from_secs(2), sink.ended.notified())
        .await
        .expect("the dead session's connection must close");
    assert_eq!(sink.closed.load(Ordering::SeqCst), 1);

    let state2 = udp_state(dst.clone());
    let spec2 = SessionSpec {
        scope: None,
        state: &state2,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes,
    };
    let (second, _) = session_for(&inner, &runtime, &spec2)
        .await
        .expect("redial must succeed after dead Connecting slot is cleared");
    assert_eq!(gate.dials.load(Ordering::SeqCst), 2);
    assert_eq!(sink.requests.load(Ordering::SeqCst), 2);
    assert!(!healthy.closed.load(Ordering::SeqCst));
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };
    let flow = Flow::new(0, SniffState::Idle, UDP_IDLE);
    assert!(bind_default(&flow, &id, &second).is_some());
    retire(&inner, &second);
}

#[tokio::test(start_paused = true)]
async fn an_idle_flow_expires_closes_its_wire_and_frees_its_key() {
    let (tunnel, inner) = inner();
    let wires = [Arc::new(Wire::default()), Arc::new(Wire::default())];
    let gate = GateOutbound::arc(
        false,
        wires.clone().map(|wire| wire as Arc<dyn PacketSession>),
    );
    let _runtime = test_runtime(&tunnel, &inner, gate);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let inbound = InboundInfo::new(InboundKind::Socks5);
    let ask = || {
        let flow = UdpFlow {
            inbound: &inbound,
            src: source(),
            conn: 0,
            dst: target(),
            dscp: 0,
        };
        handle(&inner, flow, UdpPayload::Borrowed(b"ask"), &reply);
    };
    let past_the_timeout = idle_for(53, b"ask") + Duration::from_secs(3);

    for wire in &wires {
        ask();
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(lock(&wire.sent).len(), 1);
        assert!(!wire.closed.load(Ordering::Relaxed));

        tokio::time::sleep(past_the_timeout).await;

        assert!(wire.closed.load(Ordering::Relaxed));
        assert!(inner.nat.flows.is_empty());
        assert!(inner.nat.slots.is_empty());
        assert!(!inner.nat.scanning.load(Ordering::Acquire));
    }
}

#[tokio::test(start_paused = true)]
async fn each_flow_idles_by_its_port_and_their_session_by_the_longest() {
    let (tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    let _runtime = test_runtime(&tunnel, &inner, gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let inbound = InboundInfo::new(InboundKind::Socks5);
    let dns = target();
    let game = Address::Socket("1.1.1.1:27015".parse().unwrap());
    for dst in [&dns, &game] {
        let flow = UdpFlow {
            inbound: &inbound,
            src: source(),
            conn: 0,
            dst: dst.clone(),
            dscp: 0,
        };
        handle(&inner, flow, UdpPayload::Borrowed(b"ask"), &reply);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(gate.dials.load(Ordering::SeqCst), 1);
    assert_eq!(lock(&wire.sent).len(), 2);
    let held = |dst: &Address| {
        inner.nat.flows.contains_key(&FlowId {
            src: source(),
            conn: 0,
            dst: dst.clone(),
        })
    };

    tokio::time::sleep(Duration::from_secs(13)).await;
    assert!(!held(&dns));
    assert!(held(&game));
    assert!(!wire.closed.load(Ordering::Relaxed));

    tokio::time::sleep(Duration::from_secs(300)).await;
    assert!(!held(&game));
    assert!(wire.closed.load(Ordering::Relaxed));
}

#[test]
fn start_scanner_runs_on_bound_handle_outside_runtime() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let tasks =
        concord_common::Tasks::new(Default::default(), Default::default(), rt.handle().clone());
    let table = ConnTable::new(Arc::new(NullSink), tasks.clone());
    let tunnel = Tunnel::with_udp_flows(table, LoopbackGuard::new(false), tasks, None);
    let inner = tunnel.inner().clone();

    let id = FlowId {
        src: source(),
        conn: 0,
        dst: target(),
    };
    inner
        .nat
        .flows
        .insert(id, Flow::new(0, SniffState::Idle, UDP_IDLE));

    start_scanner(&inner);
    assert!(
        inner.nat.scanning.load(Ordering::Acquire),
        "start_scanner must spawn onto its bound runtime handle even outside a runtime"
    );

    rt.block_on(async {
        tokio::time::pause();
        tokio::task::yield_now().await;
        assert!(
            inner.nat.scanning.load(Ordering::Acquire),
            "scanner must remain active while flows are present"
        );
        inner.nat.flows.clear();
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(
            !inner.nat.scanning.load(Ordering::Acquire),
            "scanner must clear scanning once NAT tables are empty"
        );
    });
    rt.shutdown_background();
}

#[tokio::test]
async fn session_restore_entries_reclaim_on_flow_retire_and_promote_collisions() {
    let (_tunnel, inner) = inner();
    let shared = session(&inner, Arc::default(), Arc::default());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());

    // Sequential historical destinations over one long-lived session must not accumulate.
    for i in 1u8..=64 {
        let origin = Address::Socket(SocketAddr::from(([198, 18, 0, i], 443)));
        let real = Address::Socket(SocketAddr::from(([93, 184, 216, i], 443)));
        let id = FlowId {
            src: source(),
            conn: 0,
            dst: origin.clone(),
        };
        let flow = match inner
            .nat
            .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
        {
            FlowSlot::Created(f) => f,
            FlowSlot::Existing(_) => panic!("expected fresh flow {i}"),
        };
        let bound = bind_flow_to_session(
            flow.clone(),
            &id,
            shared.clone(),
            socket_of(&real).into(),
            &reply,
        )
        .expect("bind");
        assert!(flush_bound(&inner, &bound).await);
        assert_eq!(shared.restored(&real), origin);
        inner.nat.retire_flow_instance(&id, &flow);
    }
    assert!(
        read(&shared.restore.map).is_empty(),
        "retired flows must reclaim all restore entries"
    );
    assert!(!shared.restore.any.load(Ordering::Acquire));

    // Multiple live flows sharing one real IP: same-origin refcount and cross-origin promotion.
    let real_ip = [203, 0, 113, 10];
    let fake_a = [198, 18, 1, 1];
    let fake_b = [198, 18, 1, 2];
    let bind_one = |origin_ip: [u8; 4], port: u16| {
        let id = FlowId {
            src: source(),
            conn: 0,
            dst: Address::Socket(SocketAddr::from((origin_ip, port))),
        };
        let flow = match inner
            .nat
            .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
        {
            FlowSlot::Created(f) => f,
            FlowSlot::Existing(_) => panic!("expected fresh flow"),
        };
        let bound = bind_flow_to_session(
            flow.clone(),
            &id,
            shared.clone(),
            SocketAddr::from((real_ip, port)).into(),
            &reply,
        )
        .expect("bind");
        (id, flow, bound)
    };
    let (id_a1, flow_a1, _b_a1) = bind_one(fake_a, 443);
    let (id_a2, flow_a2, _b_a2) = bind_one(fake_a, 8443);
    let (id_b, flow_b, _b_b) = bind_one(fake_b, 9443);
    let probe = Address::Socket(SocketAddr::from((real_ip, 443)));

    assert_eq!(
        shared.restored(&probe),
        Address::Socket(SocketAddr::from((fake_a, 443)))
    );
    inner.nat.retire_flow_instance(&id_a1, &flow_a1);
    assert_eq!(
        shared.restored(&probe),
        Address::Socket(SocketAddr::from((fake_a, 443))),
        "second live flow for fake_a must keep fake_a mapped"
    );
    inner.nat.retire_flow_instance(&id_a2, &flow_a2);
    assert_eq!(
        shared.restored(&probe),
        Address::Socket(SocketAddr::from((fake_b, 443))),
        "retiring last fake_a flow must promote still-live fake_b"
    );
    inner.nat.retire_flow_instance(&id_b, &flow_b);
    assert!(read(&shared.restore.map).is_empty());
    assert!(!shared.restore.any.load(Ordering::Acquire));
    assert_eq!(shared.restored(&probe), probe);
    retire(&inner, &shared);
}

#[tokio::test(start_paused = true)]
async fn retire_and_sniff_finish_drop_domain_matcher_outside_pending_lock() {
    struct DropProbingMatcher {
        flow: Mutex<Option<Weak<Flow>>>,
        dropped_unlocked: Arc<AtomicBool>,
    }
    impl DomainMatch for DropProbingMatcher {
        fn matches(&self, _domain: &str) -> bool {
            false
        }
    }
    impl Drop for DropProbingMatcher {
        fn drop(&mut self) {
            let flow = lock(&self.flow)
                .as_ref()
                .and_then(Weak::upgrade)
                .expect("flow still alive during matcher drop");
            let _guard = flow
                .pending
                .try_lock()
                .expect("flow.pending lock must be released before DomainMatch drops");
            self.dropped_unlocked.store(true, Ordering::SeqCst);
        }
    }

    let make_flow = || {
        let dropped_unlocked = Arc::new(AtomicBool::new(false));
        let matcher = Arc::new(DropProbingMatcher {
            flow: Mutex::new(None),
            dropped_unlocked: dropped_unlocked.clone(),
        });
        let dispatcher = Dispatcher::new(DispatcherConfig {
            enable: true,
            sniffers: vec![SnifferEntry {
                kind: SnifferKind::Quic,
                ports: vec![(443, 443)],
                override_dest: true,
            }],
            skip_domain: vec![matcher.clone()],
            parse_pure_ip: true,
            ..DispatcherConfig::default()
        });
        let mut state = quic_state();
        let sniffer = dispatcher
            .plan_udp(&state.sniff_target())
            .expect("port 443 plans QUIC sniffer")
            .into_sniffer();
        let flow = Flow::new(
            0,
            SniffState::Waiting {
                sniffer,
                deadline: Instant::now() + QUIC_WAIT,
            },
            UDP_IDLE,
        );
        *lock(&matcher.flow) = Some(Arc::downgrade(&flow));
        // Drop dispatcher and local matcher Arc so the flow's SniffState owns the last reference.
        drop(dispatcher);
        drop(matcher);
        (flow, dropped_unlocked)
    };

    let (_tunnel, inner) = inner();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let first = hex::decode(QUIC_NGINX[0]).unwrap();
    let second = hex::decode(QUIC_NGINX[1]).unwrap();

    // 1. finish_retire on Waiting drops matcher outside pending lock.
    let (flow_w, dropped_w) = make_flow();
    flow_w.finish_retire(flow_w.take_for_retire());
    assert!(dropped_w.load(Ordering::SeqCst));

    // 2. finish_retire on Done drops matcher outside pending lock.
    let (flow_d, dropped_d) = make_flow();
    let plain_d = flow_d.clone();
    deliver(&inner, &plain_d, UdpPayload::Borrowed(&first), &reply);
    deliver(&inner, &plain_d, UdpPayload::Borrowed(&second), &reply);
    assert!(matches!(lock(&flow_d.pending).sniff, SniffState::Done(_)));
    flow_d.finish_retire(flow_d.take_for_retire());
    assert!(dropped_d.load(Ordering::SeqCst));

    // 3. ready_or_queue finishing with non-QUIC drops matcher outside pending lock.
    let (flow_bad, dropped_bad) = make_flow();
    let plain_bad = flow_bad;
    deliver(
        &inner,
        &plain_bad,
        UdpPayload::Borrowed(b"not-quic"),
        &reply,
    );
    assert!(dropped_bad.load(Ordering::SeqCst));

    // 4. finish_sniffing on expired Waiting drops matcher outside pending lock.
    let (flow_exp, dropped_exp) = make_flow();
    tokio::time::advance(QUIC_WAIT + Duration::from_millis(1)).await;
    let mut state = quic_state();
    finish_sniffing(&flow_exp, &mut state).await;
    assert!(dropped_exp.load(Ordering::SeqCst));
}

// Current-thread, so no receive task can end a session and take the first panic off the closer.
#[tokio::test]
async fn a_wire_close_that_unwinds_still_tells_the_reply_the_session_ended() {
    struct PanicCloseWire;
    impl PacketSession for PanicCloseWire {
        fn poll_send_with(
            &self,
            _cx: &mut Context<'_>,
            _ticket: Option<&mut concord_common::waiters::Ticket>,
            _packet: &mut PacketBuf,
            _target: &Address,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_recv(
            &self,
            _cx: &mut Context<'_>,
            _packet: &mut PacketBuf,
        ) -> Poll<io::Result<Address>> {
            Poll::Pending
        }
        fn close(&self) {
            panic!("simulated panic in wire.close()");
        }
    }

    let (sink, _tunnel, inner) = CountingSink::tunnel();
    let client = Arc::new(Client::default());
    let s = session_with(&inner, Arc::new(PanicCloseWire), client.clone());
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| inner.nat.end_session(&s)));
    assert!(res.is_err(), "the wire.close panic propagates");
    assert_eq!(client.ends.load(Ordering::SeqCst), 1);
    inner.nat.end_session(&s);
    assert_eq!(client.ends.load(Ordering::SeqCst), 1);
    assert_eq!(sink.closed.load(Ordering::SeqCst), 0);
    drop(s);
    assert_eq!(sink.closed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelled_receive_loop_and_write_back_emit_zero_packets_when_both_ready() {
    let (_tunnel, inner) = inner();
    for _ in 0..32 {
        // Scalar receive_loop: cancel and incoming packet both immediately Ready.
        let wire = Arc::new(Wire::default());
        lock(&wire.incoming).push_back(target());
        let client = Arc::new(Client::default());
        let sess = session(&inner, wire, client.clone());
        sess.close();
        receive_loop(inner.clone(), sess.clone()).await;
        assert_eq!(
            client.written.load(Ordering::SeqCst),
            0,
            "cancelled scalar receive_loop must not write back a ready datagram"
        );

        // Batch receive_loop: cancel and arriving batch both immediately Ready.
        let batch_wire = Arc::new(Wire {
            recv_batches: true,
            ..Wire::default()
        });
        lock(&batch_wire.arriving)
            .push_back((b"hi".to_vec(), SocketAddr::from(([1, 1, 1, 1], 53))));
        let batch_client = Arc::new(Client::default());
        let batch_sess = session(&inner, batch_wire, batch_client.clone());
        batch_sess.close();
        receive_loop(inner.clone(), batch_sess.clone()).await;
        assert_eq!(
            batch_client.written.load(Ordering::SeqCst),
            0,
            "cancelled batch receive_loop must not write back a ready datagram"
        );

        // Direct write_back: cancel and poll_write_back both immediately Ready.
        let wb_client = Arc::new(Client::default());
        let wb_sess = session(&inner, Arc::default(), wb_client.clone());
        let record = &wb_sess.registration.tracked().record;
        record.close();
        let cancel = record.cancel.clone();
        let pkt = PacketBuf::from_slice(b"hi");
        assert!(!super::recv::write_back(&wb_sess, &cancel, &pkt, &target()).await);
        assert_eq!(
            wb_client.written.load(Ordering::SeqCst),
            0,
            "cancelled write_back must not write back a ready datagram"
        );
    }
}

#[tokio::test]
async fn take_batch_close_mid_poll_stops_before_write_back() {
    struct CountingBatchWire {
        recv_calls: AtomicUsize,
        on_recv: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }
    impl PacketSession for CountingBatchWire {
        fn poll_send_with(
            &self,
            _cx: &mut Context<'_>,
            _ticket: Option<&mut concord_common::waiters::Ticket>,
            _packet: &mut PacketBuf,
            _target: &Address,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_recv(
            &self,
            _cx: &mut Context<'_>,
            _packet: &mut PacketBuf,
        ) -> Poll<io::Result<Address>> {
            Poll::Pending
        }
        fn recv_batches(&self) -> bool {
            true
        }
        fn poll_recv_batch(
            &self,
            _cx: &mut Context<'_>,
            batch: &mut RecvBatch,
        ) -> Poll<io::Result<()>> {
            self.recv_calls.fetch_add(1, Ordering::SeqCst);
            let slots = batch.prepare();
            slots[..2].copy_from_slice(b"p1");
            slots[RECV_SLOT..RECV_SLOT + 2].copy_from_slice(b"p2");
            let from = SocketAddr::from(([1, 1, 1, 1], 53));
            batch.received(2, |_| (2, Some(from)));
            if let Some(cb) = lock(&self.on_recv).take() {
                cb();
            }
            Poll::Ready(Ok(()))
        }
    }
    struct HookReply {
        writes: AtomicUsize,
        on_write: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    }
    impl UdpReply for HookReply {
        fn poll_write_back(
            &self,
            _cx: &mut Context<'_>,
            _payload: &[u8],
            _from: &Address,
        ) -> Poll<io::Result<()>> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            if let Some(cb) = lock(&self.on_write).take() {
                cb();
            }
            Poll::Ready(Ok(()))
        }
    }

    let (_tunnel, inner) = inner();
    let waker = std::task::Waker::noop();
    let mut cx = Context::from_waker(waker);

    // 1) Pre-closed session: take_batch exits before calling poll_recv_batch.
    let wire1 = Arc::new(CountingBatchWire {
        recv_calls: AtomicUsize::new(0),
        on_recv: Mutex::new(None),
    });
    let reply1 = Arc::new(HookReply {
        writes: AtomicUsize::new(0),
        on_write: Mutex::new(None),
    });
    let sess1 = session_with(&inner, wire1.clone(), reply1.clone());
    let tracked1 = sess1.registration.tracked().clone();
    sess1.close();
    let mut ans1 = None;
    let poll1 = super::recv::take_batch(&mut cx, &inner, &sess1, &tracked1, &mut ans1);
    assert!(matches!(poll1, Poll::Ready(None)));
    assert_eq!(wire1.recv_calls.load(Ordering::SeqCst), 0);
    assert_eq!(reply1.writes.load(Ordering::SeqCst), 0);

    // 2) Close right after poll_recv_batch returns 2 datagrams: zero write_back calls.
    let wire2 = Arc::new(CountingBatchWire {
        recv_calls: AtomicUsize::new(0),
        on_recv: Mutex::new(None),
    });
    let reply2 = Arc::new(HookReply {
        writes: AtomicUsize::new(0),
        on_write: Mutex::new(None),
    });
    let sess2 = session_with(&inner, wire2.clone(), reply2.clone());
    let tracked2 = sess2.registration.tracked().clone();
    let close2 = sess2.clone();
    *lock(&wire2.on_recv) = Some(Box::new(move || close2.close()));
    let mut ans2 = None;
    let poll2 = super::recv::take_batch(&mut cx, &inner, &sess2, &tracked2, &mut ans2);
    assert!(matches!(poll2, Poll::Ready(None)));
    assert_eq!(wire2.recv_calls.load(Ordering::SeqCst), 1);
    assert_eq!(reply2.writes.load(Ordering::SeqCst), 0);

    // 3) Close during first datagram's write_back: second datagram in batch is not written.
    let wire3 = Arc::new(CountingBatchWire {
        recv_calls: AtomicUsize::new(0),
        on_recv: Mutex::new(None),
    });
    let reply3 = Arc::new(HookReply {
        writes: AtomicUsize::new(0),
        on_write: Mutex::new(None),
    });
    let sess3 = session_with(&inner, wire3.clone(), reply3.clone());
    let tracked3 = sess3.registration.tracked().clone();
    let close3 = sess3.clone();
    *lock(&reply3.on_write) = Some(Box::new(move || close3.close()));
    let mut ans3 = None;
    let poll3 = super::recv::take_batch(&mut cx, &inner, &sess3, &tracked3, &mut ans3);
    assert!(matches!(poll3, Poll::Ready(None)));
    assert_eq!(wire3.recv_calls.load(Ordering::SeqCst), 1);
    assert_eq!(reply3.writes.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn open_session_isolates_overlapping_nat_sessions_for_same_pair() {
    struct FactoryReply {
        opened: Mutex<Vec<Arc<Client>>>,
    }

    impl UdpReply for FactoryReply {
        fn poll_write_back(
            &self,
            _cx: &mut Context<'_>,
            _payload: &[u8],
            _from: &Address,
        ) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn open_session(&self) -> Option<Arc<dyn UdpReply>> {
            let writer = Arc::new(Client::default());
            lock(&self.opened).push(writer.clone());
            Some(writer)
        }
    }

    let (tunnel, inner) = inner();
    let wire1 = Arc::new(Wire::default());
    let wire2 = Arc::new(Wire::default());
    let gate = GateOutbound::arc(
        false,
        [
            wire1.clone() as Arc<dyn PacketSession>,
            wire2.clone() as Arc<dyn PacketSession>,
        ],
    );
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate.clone());
    let factory = Arc::new(FactoryReply {
        opened: Mutex::new(Vec::new()),
    });
    let reply_handle: Arc<dyn UdpReply> = factory.clone();
    let origin = Address::Socket("198.18.0.10:53".parse().unwrap());
    let dst = Address::Socket("1.1.1.1:53".parse().unwrap());
    let state = udp_state(origin.clone());
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply_handle,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };

    // Session 1 opens dedicated writer #0.
    let (s1, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    // Simulate end_session removing s1 from nat.slots BEFORE s1 invokes session_ended().
    inner.nat.slots.remove(&s1.key);
    // Session 2 for the exact same (src, dst) opens dedicated writer #1 BEFORE s1 closes.
    let (s2, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    assert!(!Arc::ptr_eq(&s1, &s2));

    let opened = lock(&factory.opened).clone();
    assert_eq!(opened.len(), 2);
    assert!(!Arc::ptr_eq(&opened[0], &opened[1]));

    // Subsequent update_reply on s2 must NOT clobber its dedicated writer #1.
    s2.update_reply(&reply_handle);
    let s2_reply = s2.reply.load();
    assert!(Arc::ptr_eq(
        &s2_reply,
        &(opened[1].clone() as Arc<dyn UdpReply>)
    ));

    // Delayed close from s1 ends ONLY writer #0, leaving s2's writer #1 open.
    inner.nat.end_session(&s1);
    assert!(opened[0].session_ended.load(Ordering::Relaxed));
    assert!(!opened[1].session_ended.load(Ordering::Relaxed));

    inner.nat.end_session(&s2);
    assert!(opened[1].session_ended.load(Ordering::Relaxed));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_end_session_removes_ready_slot_before_ended_is_visible() {
    let (tunnel, inner) = inner();
    let gate = GateOutbound::arc(false, [Arc::new(Wire::default()) as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let state = udp_state(dst.clone());
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 0,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let (s, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    assert!(inner.nat.slots.contains_key(&s.key));

    // Hold `session.flows` so `end_session` pauses right after marking `ended` and removing the slot,
    // before retiring flows. Reverting atomic slot removal leaves a dead `Ready` slot visible here.
    let flows_guard = lock(&s.flows);
    let inner_tx = inner.clone();
    let s_tx = s.clone();
    let closer = std::thread::spawn(move || inner_tx.nat.end_session(&s_tx));

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !s.ended.load(Ordering::Acquire) {
        assert!(
            std::time::Instant::now() < deadline,
            "end_session must mark session.ended while flows lock is held"
        );
        std::thread::yield_now();
    }
    assert!(
        !inner.nat.slots.contains_key(&s.key),
        "Ready slot must already be removed once session.ended is visible"
    );
    drop(flows_guard);
    closer.join().unwrap();
}

fn plain_spec_parts(inner: &Arc<Inner>) -> (Decision, Arc<dyn UdpReply>, Address, FlowState, u64) {
    let decision = direct_decision(GateOutbound::arc(false, []));
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let state = udp_state(dst.clone());
    (decision, reply, dst, state, inner.table.closes())
}

struct CountingSink {
    requests: AtomicUsize,
    closed: AtomicUsize,
}

impl CountingSink {
    fn tunnel() -> (Arc<Self>, Tunnel, Arc<Inner>) {
        let sink = Arc::new(Self {
            requests: AtomicUsize::new(0),
            closed: AtomicUsize::new(0),
        });
        let table = ConnTable::new(sink.clone(), crate::test_tasks());
        let tunnel =
            Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
        let inner = tunnel.inner().clone();
        (sink, tunnel, inner)
    }
}

impl concord_common::EventSink for CountingSink {
    fn enabled(&self) -> bool {
        true
    }
    fn publish(&self, event: concord_common::CoreEvent) {
        if matches!(event, concord_common::CoreEvent::Request(_)) {
            self.requests.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn closed(&self, _record: &ConnRecord) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn a_claim_whose_decision_fails_leaves_the_flow_address_alone() {
    let (tunnel, inner) = inner();
    let runtime = test_runtime(&tunnel, &inner, GateOutbound::arc(false, []));
    let flow = udp_state(target());
    let before = flow.dst_ip;
    let ip = "100.64.0.1".parse().unwrap();
    let taken = crate::route::take_ip(&flow, &runtime, None, Touch::No, ip, Arc::from("peer"));
    assert!(taken.is_err());
    assert_eq!(flow.dst_ip, before);
}

#[tokio::test]
async fn a_session_keeps_its_outbounds_address_from_being_reused() {
    let (tunnel, inner) = inner();
    let runtime = test_runtime(&tunnel, &inner, GateOutbound::arc(false, []));
    let (decision, reply, dst, state, closes) = plain_spec_parts(&inner);
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 98,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes,
    };
    let (_session, _) = session_for(&inner, &runtime, &spec).await.unwrap();
    assert_eq!(Arc::weak_count(&decision.leaf), 1);
}

const HELD: &str = "100.64.0.9";

/// A joined network holding [HELD], as a peer's own address or through a subnet route.
struct Holding {
    subnet: bool,
}

#[async_trait]
impl MeshClaims for Holding {
    fn name(&self, _host: &str) -> NameClaim {
        NameClaim::No
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        (!self.subnet && ip.to_string() == HELD).then(|| Arc::from("peer"))
    }

    fn subnet(&self, ip: IpAddr) -> Option<Arc<str>> {
        (self.subnet && ip.to_string() == HELD).then(|| Arc::from("route"))
    }

    fn has_subnets(&self) -> bool {
        self.subnet
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::NotConnected.into())
    }

    async fn settled(&self) {}
}

pub(crate) fn profile_of(yaml: &str) -> concord_config::Profile {
    concord_config::load(yaml.as_bytes(), &Default::default()).unwrap()
}

/// A runtime joined to a [Holding] network, whose DIRECT dials from the device.
pub(crate) fn joined_runtime(
    tunnel: &Tunnel,
    inner: &Arc<Inner>,
    subnet: bool,
    yaml: &str,
) -> Arc<Runtime> {
    test_runtime_joined(
        tunnel,
        inner,
        GateOutbound::node("DIRECT", true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
        Some(Arc::new(Holding { subnet })),
    )
}

fn held_ip() -> IpAddr {
    HELD.parse().unwrap()
}

pub(crate) fn named_state() -> FlowState {
    udp_state(Address::new("sub.test", 53))
}

fn claimed(runtime: &Runtime, flow: &FlowState) -> Decision {
    let owner = Arc::from("peer");
    crate::route::take_ip(flow, runtime, None, Touch::No, held_ip(), owner).unwrap()
}

#[tokio::test]
async fn preparing_a_held_address_the_route_did_not_see_takes_the_attempt() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let flow = udp_state(target());
    let mut decision = direct_decision(GateOutbound::node("DIRECT", true));
    let held = Address::Socket(SocketAddr::new(held_ip(), 53));
    let prepared = crate::target::prepare(&runtime, &flow, &mut decision, held.clone())
        .await
        .unwrap();
    let rule = decision.rule.as_ref().expect("the network's rule");
    assert_eq!((&*rule.type_name, &*rule.payload), ("Tailscale", "peer"));
    assert_eq!(prepared.dst(), &held);
    assert_eq!(decision.claimed_ip(), Some(held_ip()));
}

#[tokio::test]
async fn a_datagram_name_answered_in_a_subnet_is_prepared_as_that_address() {
    let (tunnel, inner) = inner();
    let yaml = "hosts: {sub.test: 100.64.0.9}";
    let runtime = joined_runtime(&tunnel, &inner, true, yaml);
    let state = named_state();
    let mut decision = direct_decision(GateOutbound::node("DIRECT", true));
    let (sent, via) = crate::target::datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    assert_eq!(sent.addr, SocketAddr::new(held_ip(), 53));
    assert!(!sent.exit);
    assert_eq!(via, Via::Leaf);
    assert_eq!(decision.claimed_ip(), Some(held_ip()));
}

/// A joined network that holds `private.mesh.test` until it is withdrawn.
struct Withdrawing(AtomicBool);

#[async_trait]
impl MeshClaims for Withdrawing {
    fn name(&self, host: &str) -> NameClaim {
        match host == "private.mesh.test" && self.0.load(Ordering::SeqCst) {
            true => NameClaim::Yes,
            false => NameClaim::No,
        }
    }

    fn addr(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn subnet(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> io::Result<Vec<u8>> {
        Err(io::ErrorKind::NotConnected.into())
    }

    async fn settled(&self) {}
}

#[tokio::test]
async fn a_name_the_route_claimed_reaches_the_network_as_its_own_after_withdrawal() {
    let (tunnel, inner) = inner();
    let mesh = Arc::new(Withdrawing(AtomicBool::new(true)));
    let runtime = test_runtime_joined(
        &tunnel,
        &inner,
        GateOutbound::node("DIRECT", true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of("{}"),
        Some(mesh.clone()),
    );
    let live = runtime.live();
    for network in [Network::Tcp, Network::Udp] {
        mesh.0.store(true, Ordering::SeqCst);
        let mut flow = udp_state(Address::new("private.mesh.test", 443));
        flow.meta.network = network;
        let mut decision = crate::route::route(&mut flow, &runtime, &live, Touch::No)
            .await
            .unwrap();
        assert_eq!(decision.target, TAILSCALE);
        mesh.0.store(false, Ordering::SeqCst);
        let err = match network {
            Network::Tcp => {
                let dst = crate::target::stream_target(&runtime, &mut flow, &decision);
                crate::tcp::dial_once(&runtime, &mut flow, &mut decision, &dst, far_off())
                    .await
                    .map(drop)
                    .unwrap_err()
            }
            Network::Udp => {
                crate::target::datagram_target(&runtime, &flow, &mut decision, far_off())
                    .await
                    .unwrap_err()
            }
        };
        assert_eq!(err.kind(), io::ErrorKind::AddrNotAvailable, "{network:?}");
    }
}

#[tokio::test]
async fn a_hosts_entry_does_not_replace_the_claimed_address_of_a_stream() {
    let (tunnel, inner) = inner();
    let yaml = "hosts: {sub.test: 192.0.2.7}";
    let runtime = joined_runtime(&tunnel, &inner, false, yaml);
    let mut flow = named_state();
    let decision = claimed(&runtime, &flow);
    let dst = crate::target::stream_target(&runtime, &mut flow, &decision);
    assert_eq!(dst, Address::Socket(SocketAddr::new(held_ip(), 53)));
}

#[tokio::test]
async fn a_record_of_a_claimed_flow_reports_the_claim_over_the_rules_address() {
    let (tunnel, inner) = inner();
    let runtime = joined_runtime(&tunnel, &inner, false, "{}");
    let mut flow = named_state();
    let rules_ip = "192.0.2.7".parse().ok();
    flow.dst_ip = rules_ip;
    let decision = claimed(&runtime, &flow);
    let error = io::Error::from(io::ErrorKind::TimedOut);
    let record = crate::tcp::failed_record(&flow, &decision, &error);
    assert_eq!(record.meta.dst_ip, Some(held_ip()));
    assert_eq!(flow.dst_ip, rules_ip);
}

struct Carried {
    info: OutboundInfo,
    dialer_proxy: Option<String>,
}

#[async_trait]
impl Outbound for Carried {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    fn underlay(&self) -> Underlay<'_> {
        self.dialer_proxy
            .as_deref()
            .map_or(Underlay::Device, Underlay::Policy)
    }

    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        match self.dialer_proxy {
            None => Ok(Box::new(tokio::io::duplex(64).0)),
            Some(_) => Err(io::ErrorKind::ConnectionRefused.into()),
        }
    }

    async fn associate(&self, _: &DialCx<'_>, _: &Address) -> io::Result<Arc<dyn PacketSession>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[tokio::test]
async fn a_smart_retry_counts_as_where_the_member_it_moved_to_leads() {
    let (tunnel, inner) = inner();
    let yaml = "
proxies:
  - {name: hop, type: socks5, server: 127.0.0.1, port: 1}
  - {name: 'carried:hop', type: socks5, server: 127.0.0.1, port: 1}
  - {name: 'carried:', type: socks5, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: s, type: smart, proxies: ['carried:hop', 'carried:'], url: 'http://probe.test/'}
";
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        GateOutbound::direct(true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
    );
    let mut flow = crate::tcp::inner_flow(&Address::new("x.test", 443), Network::Tcp, Some("s"));
    let live = runtime.live();
    let first = crate::tcp::route_traced(&runtime, &mut flow, &live)
        .await
        .unwrap();
    assert_eq!(&*first.leaf.info().name, "carried:hop");
    assert!(!first.direct);
    let (_, decision, _) = crate::tcp::dial_traced(&inner, &runtime, &mut flow, &live)
        .await
        .map_err(|failed| failed.error)
        .unwrap();
    assert_eq!(&*decision.leaf.info().name, "carried:");
    assert!(decision.direct);
}

#[tokio::test]
async fn a_record_through_a_carried_node_counts_as_where_its_underlay_leads() {
    let (tunnel, inner) = inner();
    let cases = [
        ("", true),
        ("DIRECT", true),
        ("device-only", true),
        ("nested", true),
        ("mixed", false),
        ("nested-mixed", false),
        ("hop", false),
        ("missing", false),
    ];
    let mut yaml = String::from(
        "proxy-groups:
  - {name: device-only, type: select, proxies: [DIRECT]}
  - {name: nested, type: select, proxies: [device-only]}
  - {name: mixed, type: select, proxies: [DIRECT, hop]}
  - {name: nested-mixed, type: select, proxies: [device-only, mixed]}
proxies:
  - {name: hop, type: socks5, server: 127.0.0.1, port: 1}
",
    );
    for (by, _) in cases {
        yaml +=
            &format!("  - {{name: 'carried:{by}', type: socks5, server: 127.0.0.1, port: 1}}\n");
    }
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        GateOutbound::direct(true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(&yaml),
    );
    for (by, direct) in cases {
        let name = format!("carried:{by}");
        let mut flow =
            crate::tcp::inner_flow(&Address::new("x.test", 443), Network::Tcp, Some(&name));
        let decision = crate::tcp::route_traced(&runtime, &mut flow, &runtime.live())
            .await
            .unwrap();
        assert_eq!(decision.leaf.info().kind, OutboundKind::Tailscale, "{by}");
        let record = crate::tcp::new_record(&flow, &decision, String::new(), None);
        assert_eq!(record.direct, direct, "{by}");
    }
}

#[tokio::test]
async fn routing_counts_the_sub_rule_it_accepts_a_candidate_from() {
    let (tunnel, inner) = inner();
    let yaml =
        "rules: ['SUB-RULE,(NETWORK,udp),s1', 'MATCH,DIRECT']\nsub-rules: {s1: ['MATCH,DIRECT']}";
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        GateOutbound::node("DIRECT", true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
    );
    runtime.program.set_stats_enabled(true);
    let live = LiveOptions {
        mode: TunnelMode::Rule,
        ..Default::default()
    };
    let mut flow = udp_state(target());
    crate::route::route(&mut flow, &runtime, &live, Touch::Yes)
        .await
        .unwrap();
    assert_eq!(runtime.program.rules_activity()[0].hit_count, 1);
}

#[tokio::test]
async fn a_rules_route_carries_its_chain_whether_or_not_it_counts() {
    let (tunnel, inner) = inner();
    let yaml = "proxy-groups: [{name: G, type: select, proxies: [DIRECT]}]\nrules: ['MATCH,G']";
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        GateOutbound::node("DIRECT", true),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(yaml),
    );
    let live = LiveOptions {
        mode: TunnelMode::Rule,
        ..Default::default()
    };
    for touch in [Touch::Yes, Touch::No] {
        let mut flow = udp_state(target());
        let decision = crate::route::route(&mut flow, &runtime, &live, touch)
            .await
            .unwrap();
        let chain: Vec<&str> = decision.chain.iter().map(|name| &**name).collect();
        assert_eq!(chain, ["DIRECT", "G"]);
        assert_eq!(decision.provider_chain.len(), 2);
        assert_eq!(&*decision.rule.as_ref().unwrap().type_name, "Match");
    }
}

#[tokio::test]
async fn sessions_through_two_live_outbounds_have_different_keys() {
    let (_tunnel, inner) = inner();
    let (first, reply, dst, state, closes) = plain_spec_parts(&inner);
    let second = direct_decision(GateOutbound::arc(false, []));
    let key = |decision| {
        Keyed::of(&SessionSpec {
            scope: None,
            state: &state,
            conn: 0,
            decision,
            live: &LiveOptions::default(),
            reply: &reply,
            target: socket_of(&dst).into(),
            via: Via::Leaf,
            deadline: far_off(),
            closes,
        })
        .key()
        .clone()
    };
    assert!(key(&first) == key(&first));
    assert!(key(&first) != key(&second));
}

/// The keys of one client's sessions to an IPv4 and an IPv6 address through `leaf`, and whether
/// each could be made from a source the loopback guard knows as one of the device's own sockets.
#[expect(
    clippy::disallowed_methods,
    reason = "loopback test fixture for DIRECT UDP port tracking"
)]
async fn both_families(leaf: Arc<GateOutbound>) -> (bool, [bool; 2]) {
    let table = ConnTable::new(Arc::new(concord_common::NullSink), crate::test_tasks());
    let guard = concord_net::LoopbackGuard::new(true);
    let tunnel = Tunnel::with_udp_flows(table, guard, crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    let runtime = test_runtime(&tunnel, &inner, leaf.clone());
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let _ticket = inner.loopback.track_udp(&socket);
    let mut state = udp_state(target());
    state.meta.src = socket.local_addr().unwrap();
    let mut decision = direct_decision(leaf);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let (mut keys, mut made) = (Vec::new(), [false; 2]);
    for (index, to) in ["192.0.2.1:53", "[2001:db8::1]:53"].into_iter().enumerate() {
        let to: SocketAddr = to.parse().unwrap();
        let aim = Address::Socket(to);
        let prepared = crate::target::prepare(&runtime, &state, &mut decision, aim)
            .await
            .unwrap();
        let spec = SessionSpec {
            scope: None,
            state: &state,
            conn: 0,
            decision: &decision,
            live: &LiveOptions::default(),
            reply: &reply,
            target: to.into(),
            via: prepared.via,
            closes: inner.table.closes(),
            deadline: far_off(),
        };
        keys.push(Keyed::of(&spec).key().clone());
        made[index] = super::session::associate(&inner, &runtime, &spec)
            .await
            .is_ok();
    }
    (keys[0] == keys[1], made)
}

#[tokio::test]
async fn a_direct_outbound_has_one_slot_and_no_loopback_check_when_a_mux_carries_it() {
    assert_eq!(
        both_families(GateOutbound::direct(false)).await,
        (true, [true; 2])
    );
    let (one_slot, made) = both_families(GateOutbound::direct(true)).await;
    assert!(!one_slot);
    assert!(!made[0]);
}

#[tokio::test(start_paused = true)]
async fn a_lookup_and_the_session_after_it_share_one_deadline() {
    let (tunnel, inner) = inner();
    let mut slow = Arc::into_inner(GateOutbound::arc(false, [])).unwrap();
    slow.delay = Duration::from_secs(3);
    let runtime = test_runtime(&tunnel, &inner, Arc::new(slow));
    let dst = Address::new("slow.test", 53);
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: dst.clone(),
    };
    let flow = match inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    {
        FlowSlot::Created(flow) => flow,
        FlowSlot::Existing(_) => panic!("expected fresh flow"),
    };
    let mut init = FlowInit {
        runtime,
        flow,
        scope: None,
        id,
        state: udp_state(dst),
        reply: Arc::new(Client::default()),
        epoch: CloseEpoch::capture(&inner),
    };
    let began = tokio::time::Instant::now();
    let error = super::nat::connect(&inner, &mut init).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(began.elapsed(), Duration::from_secs(5));
    inner.table.close_all();
}

#[derive(Default)]
struct UnwindOnCounterInterest(AtomicBool);

impl concord_common::EventSink for UnwindOnCounterInterest {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, _: concord_common::CoreEvent) {}

    fn wants_connection_counters(&self) -> bool {
        assert!(
            !self.0.swap(false, Ordering::SeqCst),
            "counter interest unwound"
        );
        false
    }
}

#[tokio::test]
async fn a_writer_error_after_management_close_keeps_the_core_reason() {
    struct CloseOnWrite(Mutex<Option<(Arc<ConnTable>, String)>>);
    impl UdpReply for CloseOnWrite {
        fn poll_write_back(
            &self,
            _: &mut Context<'_>,
            _: &[u8],
            _: &Address,
        ) -> Poll<io::Result<()>> {
            let (table, id) = lock(&self.0).take().unwrap();
            table.close(&id);
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }
    }

    let table = ConnTable::new(
        Arc::new(UnwindOnCounterInterest::default()),
        crate::test_tasks(),
    );
    let tunnel = Tunnel::with_udp_flows(
        table.clone(),
        LoopbackGuard::new(false),
        crate::test_tasks(),
        None,
    );
    let inner = tunnel.inner().clone();
    let reply = Arc::new(CloseOnWrite(Mutex::new(None)));
    let session = session_with(&inner, Arc::new(Wire::default()), reply.clone());
    let record = &session.registration.tracked().record;
    *lock(&reply.0) = Some((table, record.id.clone()));
    assert!(
        !super::recv::write_back(&session, &record.cancel, &PacketBuf::take(), &target()).await
    );
    assert!(record.cancel.is_cancelled());
    assert_eq!(record.settle_end().reason, EndReason::Core);
}

#[tokio::test]
async fn a_fatal_adopted_write_closes_before_counter_interest_can_unwind() {
    struct BrokenOut;
    impl ReplyOut for BrokenOut {
        fn room(&mut self) -> usize {
            1
        }

        fn fits(&mut self, _len: usize) -> bool {
            false
        }

        fn put(&mut self, _: &[u8], _: &Address) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }

    let sink = Arc::new(UnwindOnCounterInterest::default());
    let table = ConnTable::new(sink.clone(), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    let wire = Arc::new(Wire {
        recv_batches: true,
        ..Wire::default()
    });
    lock(&wire.arriving).push_back((b"packet".to_vec(), socket_of(&target())));
    let reply = Arc::new(Adopting::default());
    let session = session_with(&inner, wire, reply.clone());
    let writer: Arc<dyn UdpReply> = reply.clone();
    assert!(adopt(&inner, &session, &writer));
    let source = lock(&reply.source).take().unwrap();
    sink.0.store(true, Ordering::SeqCst);

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        source.poll_replies(&mut Context::from_waker(Waker::noop()), &mut BrokenOut)
    }))
    .unwrap_err();
    assert_eq!(
        panic.downcast_ref::<&str>(),
        Some(&"counter interest unwound")
    );
    assert!(session.registration.tracked().record.cancel.is_cancelled());
}

#[tokio::test]
async fn a_failed_adopted_receive_records_why_the_session_ended() {
    struct Unused;
    impl ReplyOut for Unused {
        fn room(&mut self) -> usize {
            1
        }

        fn fits(&mut self, _len: usize) -> bool {
            false
        }

        fn put(&mut self, _: &[u8], _: &Address) -> io::Result<()> {
            Ok(())
        }
    }

    let table = ConnTable::new(
        Arc::new(UnwindOnCounterInterest::default()),
        crate::test_tasks(),
    );
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    let wire = Arc::new(Wire {
        recv_batches: true,
        recv_error: Some(io::ErrorKind::TimedOut),
        ..Wire::default()
    });
    let reply = Arc::new(Adopting::default());
    let session = session_with(&inner, wire, reply.clone());
    let writer: Arc<dyn UdpReply> = reply.clone();
    assert!(adopt(&inner, &session, &writer));
    let source = lock(&reply.source).take().unwrap();

    let polled = source.poll_replies(&mut Context::from_waker(Waker::noop()), &mut Unused);

    assert_eq!(polled, Poll::Ready(Replies::Ended));
    let record = &session.registration.tracked().record;
    assert_eq!(record.settle_end().reason, EndReason::Timeout);
}

/// A flow bound to `session` with one datagram waiting for its flush.
fn bound_with_a_queued_datagram(inner: &Inner, session: &Arc<Session>) -> BoundFlow {
    let id = FlowId {
        src: source(),
        conn: 0,
        dst: Address::Socket("9.9.9.9:53".parse().unwrap()),
    };
    let FlowSlot::Created(flow) = inner
        .nat
        .get_or_create_flow(id.clone(), || Flow::new(0, SniffState::Idle, UDP_IDLE))
    else {
        panic!("a new flow");
    };
    assert!(flow.ready_or_queue(0, b"queued").is_none());
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    bind_flow_to_session(
        flow,
        &id,
        session.clone(),
        socket_of(&target()).into(),
        &reply,
    )
    .expect("bind")
}

#[tokio::test]
async fn a_flush_into_a_closed_session_sends_nothing() {
    let (_tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let session = session_with(&inner, wire.clone(), Arc::new(Client::default()));
    let bound = bound_with_a_queued_datagram(&inner, &session);
    session.close();

    assert!(!flush_bound(&inner, &bound).await);

    assert!(lock(&wire.sent).is_empty());
}

#[tokio::test]
async fn a_flush_that_finds_its_socket_gone_retires_the_session() {
    let (_tunnel, inner) = inner();
    let wire = Arc::new(Wire {
        send_error: Some(io::ErrorKind::BrokenPipe),
        ..Wire::default()
    });
    let session = session_with(&inner, wire.clone(), Arc::new(Client::default()));
    let bound = bound_with_a_queued_datagram(&inner, &session);

    assert!(!flush_bound(&inner, &bound).await);

    assert!(session.ended.load(Ordering::Acquire));
    assert!(wire.closed.load(Ordering::Relaxed));
    assert!(inner.nat.flows.is_empty());
}

#[tokio::test]
async fn a_wire_made_for_an_attempt_close_all_rejected_is_closed() {
    let (tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate);
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let dst = target();
    let state = udp_state(dst.clone());
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 172,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    inner.table.close_all();

    assert!(session_for(&inner, &runtime, &spec).await.is_err());

    assert!(wire.closed.load(Ordering::Relaxed));
    assert!(inner.nat.slots.is_empty());
}

#[tokio::test]
async fn a_wire_is_closed_when_opening_the_reply_unwinds() {
    struct Unwinding;
    impl UdpReply for Unwinding {
        fn poll_write_back(
            &self,
            _: &mut Context<'_>,
            _: &[u8],
            _: &Address,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }

        fn open_session(&self) -> Option<Arc<dyn UdpReply>> {
            panic!("open_session unwinds");
        }
    }

    let (tunnel, inner) = inner();
    let wire = Arc::new(Wire::default());
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let decision = direct_decision(gate);
    let reply: Arc<dyn UdpReply> = Arc::new(Unwinding);
    let dst = target();
    let state = udp_state(dst.clone());
    let spec = SessionSpec {
        scope: None,
        state: &state,
        conn: 179,
        decision: &decision,
        live: &LiveOptions::default(),
        reply: &reply,
        target: socket_of(&dst).into(),
        via: Via::Leaf,
        deadline: far_off(),
        closes: inner.table.closes(),
    };
    let mut made = Box::pin(session_for(&inner, &runtime, &spec));

    let unwound = timeout(
        Duration::from_secs(2),
        std::future::poll_fn(|cx| {
            let polled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                made.as_mut().poll(cx).map(drop)
            }));
            match polled {
                Ok(Poll::Ready(())) => Poll::Ready(false),
                Ok(Poll::Pending) => Poll::Pending,
                Err(_) => Poll::Ready(true),
            }
        }),
    )
    .await;
    drop(made);

    assert_eq!(unwound.ok(), Some(true));
    assert!(wire.closed.load(Ordering::Relaxed));
    assert!(inner.nat.slots.is_empty());
    assert!(inner.table.is_empty());
}

/// Fails each association once it is released. A test of the member is noted and never answered.
struct Unassociable {
    direct: Arc<GateOutbound>,
    error: fn() -> io::Error,
    entered: Notify,
    release: Notify,
    tested: Notify,
}

#[async_trait]
impl Outbound for Unassociable {
    fn info(&self) -> &OutboundInfo {
        self.direct.info()
    }

    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        self.tested.notify_one();
        std::future::pending().await
    }

    async fn associate(&self, _: &DialCx<'_>, _: &Address) -> io::Result<Arc<dyn PacketSession>> {
        self.entered.notify_one();
        self.release.notified().await;
        Err((self.error)())
    }
}

#[derive(Default)]
struct Associations {
    count: usize,
    options: &'static str,
    network_changes: bool,
    awaits_a_test: bool,
    /// Routes to `backup`, whose chain has no smart group.
    plain: bool,
}

async fn choices_as_associations_fail(error: fn() -> io::Error) -> Vec<String> {
    let five = Associations {
        count: 5,
        ..Default::default()
    };
    choices_as(error, five).await
}

async fn choices_as(error: fn() -> io::Error, run: Associations) -> Vec<String> {
    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    tunnel.set_status(TunnelStatus::Running);
    let outbound = Arc::new(Unassociable {
        direct: GateOutbound::direct(false),
        error,
        entered: Notify::new(),
        release: Notify::new(),
        tested: Notify::new(),
    });
    let runtime = test_runtime_with_profile(
        &tunnel,
        &inner,
        outbound.clone(),
        Dispatcher::new(DispatcherConfig::default()),
        profile_of(&format!(
            "proxy-groups:
  - {{name: backup, type: select, proxies: [DIRECT]}}
  - {{name: s, type: smart, proxies: [DIRECT, backup], url: 'http://probe.test/'{}}}
rules: ['MATCH,{}']",
            run.options,
            if run.plain { "backup" } else { "s" }
        )),
    );
    tunnel.set_live(Default::default());
    let group = runtime.outbounds.group("s").unwrap();
    let live = runtime.live();
    let mut state = crate::tcp::inner_flow(&Address::new("203.0.113.8", 53), Network::Udp, None);
    let mut decision = crate::tcp::route_traced(&runtime, &mut state, &live)
        .await
        .unwrap();
    assert_eq!(
        runtime.outbounds.has_smart(&decision.chain),
        !run.plain,
        "{:?}",
        decision.chain
    );
    let (target, via) = crate::target::datagram_target(&runtime, &state, &mut decision, far_off())
        .await
        .unwrap();
    let reply: Arc<dyn UdpReply> = Arc::new(Client::default());
    let spec = SessionSpec {
        state: &state,
        conn: 0,
        decision: &decision,
        live: &live,
        reply: &reply,
        scope: None,
        target,
        via,
        closes: inner.table.closes(),
        deadline: far_off(),
    };
    let mut choices = Vec::new();
    for _ in 0..run.count {
        let (result, ()) = tokio::join!(
            super::session::session_for(&inner, &runtime, &spec),
            async {
                outbound.entered.notified().await;
                if run.network_changes {
                    runtime.outbounds.network_changed();
                }
                outbound.release.notify_one();
            }
        );
        assert!(result.is_err());
        choices.push(group.now(&state.meta));
    }
    if run.awaits_a_test {
        timeout(Duration::from_secs(5), outbound.tested.notified())
            .await
            .expect("the failures asked for no test of the member");
    }
    choices
}

#[tokio::test]
async fn refused_udp_associations_eject_the_smart_member() {
    assert_eq!(
        choices_as_associations_fail(|| io::ErrorKind::ConnectionRefused.into()).await,
        ["DIRECT", "DIRECT", "DIRECT", "DIRECT", "backup"]
    );
}

#[tokio::test]
async fn an_uncorroborated_udp_association_failure_waits_for_a_test() {
    let five = Associations {
        count: 5,
        awaits_a_test: true,
        ..Default::default()
    };
    assert_eq!(
        choices_as(|| io::ErrorKind::TimedOut.into(), five).await,
        ["DIRECT"; 5]
    );
}

#[tokio::test]
async fn a_udp_association_refused_after_the_network_changed_is_not_booked() {
    for (network_changes, expected) in [(false, "backup"), (true, "DIRECT")] {
        let once = Associations {
            count: 1,
            options: ", max-failed-times: 1",
            network_changes,
            ..Default::default()
        };
        assert_eq!(
            choices_as(|| io::ErrorKind::ConnectionRefused.into(), once).await,
            [expected],
            "{network_changes}"
        );
    }
}

#[tokio::test]
async fn only_a_udp_association_through_a_smart_group_reads_the_network_first() {
    for (plain, reads) in [(true, 0), (false, 1)] {
        crate::smart::tests::BEFORE_READS.with(|count| count.set(0));
        let once = Associations {
            count: 1,
            plain,
            ..Default::default()
        };
        choices_as(|| io::ErrorKind::ConnectionRefused.into(), once).await;
        assert_eq!(
            crate::smart::tests::BEFORE_READS.with(std::cell::Cell::get),
            reads,
            "{plain}"
        );
    }
}

#[tokio::test]
async fn a_refusal_from_the_udp_target_is_not_the_members_failure() {
    assert_eq!(
        choices_as_associations_fail(|| {
            io::Error::other(concord_common::CoreError::TargetRefused("refused".into()))
        })
        .await,
        ["DIRECT"; 5]
    );
}
