use concord_config::proxy::{Capabilities, ProxyKind, ProxyParse, parse_proxy};
use serde_json::{Value, json};

use super::config::{DEFAULT_MTU, mtu, render, static_ipv4};

fn opts(node: Value) -> concord_config::proxy::EasyTierOpts {
    let Ok(ProxyParse::Ok(def)) = parse_proxy(node.as_object().unwrap(), &Capabilities::full())
    else {
        panic!("the node does not parse");
    };
    let ProxyKind::EasyTier(opts) = def.kind else {
        panic!("not an easytier node");
    };
    *opts
}

#[test]
fn render_matches_mihomo_but_runs_in_tun_mode() {
    let opts = opts(json!({
        "name": "et", "type": "easytier", "network-name": "net", "network-secret": "s\"x",
        "hostname": "me", "peers": ["tcp://192.0.2.1:11010?peer-public-key=pk"],
        "exit-nodes": ["10.144.0.1"], "proxy-networks": ["192.168.1.0/24"],
        "enable-encryption": true, "encryption-algorithm": "chacha20", "latency-first": false,
        "mtu": 1300, "tld-dns-zone": "lan."
    }));
    assert_eq!(
        render(&opts, "et"),
        concat!(
            "instance_name = \"et\"\n",
            "hostname = \"me\"\n",
            "dhcp = true\n",
            "listeners = []\n",
            "exit_nodes = [\"10.144.0.1\"]\n",
            "\n[network_identity]\n",
            "network_name = \"net\"\n",
            "network_secret = \"s\\\"x\"\n",
            "\n[secure_mode]\nenabled = true\n",
            "\n[[peer]]\n",
            "uri = \"tcp://192.0.2.1:11010\"\n",
            "peer_public_key = \"pk\"\n",
            "\n[[proxy_network]]\n",
            "cidr = \"192.168.1.0/24\"\n",
            "\n[flags]\nno_tun = false\nbind_device = false\n",
            "enable_encryption = true\n",
            "encryption_algorithm = \"chacha20\"\n",
            "latency_first = false\n",
            "mtu = 1300\n",
            "tld_dns_zone = \"lan.\"\n",
        )
    );
    assert_eq!(mtu(&opts), 1300);
    assert_eq!(static_ipv4(&opts), None);
}

#[test]
fn a_static_address_skips_dhcp() {
    let opts = opts(json!({
        "name": "et", "type": "easytier", "network-name": "net", "ipv4": "10.144.0.7/24",
        "no-listener": false
    }));
    let toml = render(&opts, "et");
    assert!(toml.contains("ipv4 = \"10.144.0.7/24\"\n"));
    assert!(!toml.contains("dhcp"));
    assert!(toml.contains("listeners = [\"tcp://0.0.0.0:11010\"]\n"));
    assert_eq!(static_ipv4(&opts), Some([10, 144, 0, 7].into()));
    assert_eq!(mtu(&opts), DEFAULT_MTU);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a built EasyTier library, named by CONCORD_EASYTIER_LIB"]
async fn two_nodes_exchange_routes_and_packets() {
    use std::sync::Arc;
    use std::time::Duration;

    use concord_common::{Address, DialCx, Initiator, Outbound};
    use hickory_proto::op::{Message, Query};
    use hickory_proto::rr::{Name, RData, RecordType};
    use tokio::time::{Instant, sleep, timeout};

    let home = tempfile::tempdir().unwrap();
    let env = crate::testing::test_env();
    let tracked = crate::testing::Tracked::new();
    let ctx = tracked
        .ctx()
        .with_home(Arc::new(concord_platform::HomeDir::new(home.path())));
    ctx.underlay.bind(&env);
    let port = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().port()
    };
    let node = |name: &str, ipv4: &str, extra: (&str, Value)| -> Arc<dyn Outbound> {
        let mut map = json!({
            "name": name, "type": "easytier", "network-name": "smoke", "network-secret": "s",
            "hostname": name, "ipv4": ipv4, "disable-p2p": true,
        });
        map[extra.0] = extra.1;
        let Ok(ProxyParse::Ok(def)) = parse_proxy(map.as_object().unwrap(), &Capabilities::full())
        else {
            panic!("{name} does not parse");
        };
        crate::build_outbound(&def, &ctx).unwrap()
    };
    let address = format!("tcp://127.0.0.1:{port}");
    let alpha = node("alpha", "10.144.144.1/24", ("listeners", json!([address])));
    let beta = node("beta", "10.144.144.2/24", ("peers", json!([address])));

    let mut query = Message::query();
    query.add_query(Query::query(
        Name::from_utf8("alpha.et.net.").unwrap(),
        RecordType::A,
    ));
    let query = query.to_vec().unwrap();
    let cx = DialCx::new(&env, Initiator::Proxy, None);
    let started = timeout(Duration::from_secs(20), alpha.exchange_dns(&cx, &query)).await;
    assert!(matches!(started, Ok(Some(Ok(_)))), "alpha: {started:?}");

    let give_up = Instant::now() + Duration::from_secs(60);
    loop {
        let reply = timeout(Duration::from_secs(20), beta.exchange_dns(&cx, &query))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply = Message::from_vec(&reply).unwrap();
        if reply
            .answers
            .iter()
            .any(|record| matches!(&record.data, RData::A(a) if a.0.octets() == [10, 144, 144, 1]))
        {
            break;
        }
        assert!(Instant::now() < give_up, "beta never learned alpha's name");
        sleep(Duration::from_millis(500)).await;
    }

    let dialed = timeout(
        Duration::from_secs(20),
        beta.connect(&cx, &Address::new("10.144.144.1", 9)),
    )
    .await
    .expect("alpha's stack never answered the SYN");
    let err = dialed.err().expect("nothing listens on alpha's port 9");
    assert!(
        matches!(
            err.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
        ),
        "{err:?}"
    );

    drop((alpha, beta));
    assert!(
        tracked.ended_within(Duration::from_secs(20)).await,
        "the nodes did not stop"
    );
}

fn node_def(extra: Value) -> concord_config::proxy::ProxyDef {
    let mut map = json!({
        "name": "solo", "type": "easytier", "network-name": "smoke", "network-secret": "s",
        "ipv4": "10.144.144.9/24", "peers": ["tcp://127.0.0.1:1"],
    });
    for (key, value) in extra.as_object().unwrap() {
        map[key] = value.clone();
    }
    let Ok(ProxyParse::Ok(def)) = parse_proxy(map.as_object().unwrap(), &Capabilities::full())
    else {
        panic!("the node does not parse");
    };
    *def
}

struct Holds(std::net::IpAddr);

#[async_trait::async_trait]
impl concord_common::mesh::MeshClaims for Holds {
    fn name(&self, _host: &str) -> concord_common::mesh::NameClaim {
        concord_common::mesh::NameClaim::No
    }

    fn addr(&self, ip: std::net::IpAddr) -> Option<std::sync::Arc<str>> {
        (ip == self.0).then(|| std::sync::Arc::from(concord_common::mesh::TAILSCALE))
    }

    fn subnet(&self, _ip: std::net::IpAddr) -> Option<std::sync::Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

fn reach(extra: Value) -> super::underlay::Reach {
    let env = concord_common::DialEnv {
        mesh: Some(std::sync::Arc::new(Holds([127, 0, 0, 2].into()))),
        ..crate::testing::test_env()
    };
    let def = node_def(extra);
    let egress = crate::node::Egress::new(&def.name, &def.common);
    super::underlay::Reach::new(egress, &env, None)
}

#[tokio::test]
async fn a_node_without_a_dialer_proxy_stays_off_the_joined_network() {
    let reach = reach(json!({}));
    let held: std::net::SocketAddr = "127.0.0.2:11010".parse().unwrap();
    let err = reach.connect(held).await.err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("dialer-proxy: TAILSCALE"), "{err}");
    assert!(!reach.send_allowed(held));
    assert_eq!(
        reach.local_addr_for(held).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let free: std::net::SocketAddr = "127.0.0.1:11010".parse().unwrap();
    assert!(reach.send_allowed(free));
    assert_eq!(reach.local_addr_for(free).unwrap().ip(), free.ip());
}

#[tokio::test]
async fn an_ip4p_peer_is_admitted_as_the_address_it_dials() {
    use concord_common::SocketFactory as _;
    use std::time::Duration;
    use tokio::time::timeout;

    let sockets = std::sync::Arc::new(concord_net::Sockets::new(std::sync::Arc::new(
        concord_platform::NativePlatform::new(),
    )));
    sockets.set_ip4p(true);
    let listener = sockets
        .listen_tcp("127.0.0.1:0".parse().unwrap(), false, &Default::default())
        .unwrap();
    let [high, low] = listener.local_addr().unwrap().port().to_be_bytes();
    let encoded = [0x20, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, high, low, 127, 0, 0, 1];
    let encoded = std::net::SocketAddr::new(std::net::Ipv6Addr::from(encoded).into(), 9);
    let claiming = |held: [u8; 4]| {
        let env = concord_common::DialEnv {
            sockets: sockets.clone(),
            mesh: Some(std::sync::Arc::new(Holds(held.into()))),
            ..crate::testing::test_env()
        };
        let def = node_def(json!({}));
        let egress = crate::node::Egress::new(&def.name, &def.common);
        super::underlay::Reach::new(egress, &env, None)
    };

    let err = claiming([127, 0, 0, 1])
        .connect(encoded)
        .await
        .err()
        .unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    let none = timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(none.is_err());

    let free = claiming([127, 0, 0, 2]);
    let (dialed, accepted) = tokio::join!(
        free.connect(encoded),
        timeout(Duration::from_secs(5), listener.accept())
    );
    dialed.unwrap();
    accepted.unwrap().unwrap();
}

struct TurnsIp4pOn(std::sync::Arc<concord_net::Sockets>);

#[async_trait::async_trait]
impl concord_common::mesh::MeshClaims for TurnsIp4pOn {
    fn name(&self, _host: &str) -> concord_common::mesh::NameClaim {
        concord_common::mesh::NameClaim::No
    }

    fn addr(&self, _ip: std::net::IpAddr) -> Option<std::sync::Arc<str>> {
        self.0.set_ip4p(true);
        None
    }

    fn subnet(&self, _ip: std::net::IpAddr) -> Option<std::sync::Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

#[tokio::test]
async fn ip4p_turned_on_after_admission_does_not_move_the_dial() {
    use concord_common::SocketFactory as _;
    use std::time::Duration;
    use tokio::time::timeout;

    let sockets = std::sync::Arc::new(concord_net::Sockets::new(std::sync::Arc::new(
        concord_platform::NativePlatform::new(),
    )));
    let listener = sockets
        .listen_tcp("127.0.0.1:0".parse().unwrap(), false, &Default::default())
        .unwrap();
    let [high, low] = listener.local_addr().unwrap().port().to_be_bytes();
    let encoded = [0x20, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, high, low, 127, 0, 0, 1];
    let encoded = std::net::SocketAddr::new(std::net::Ipv6Addr::from(encoded).into(), 9);
    let env = concord_common::DialEnv {
        sockets: sockets.clone(),
        // Only a socket for a global address looks its interface up, so a dial to the admitted
        // address fails here without sending anything.
        sock_opts: concord_common::SockOpts {
            interface: Some("concord-test-none".into()),
            ..Default::default()
        },
        mesh: Some(std::sync::Arc::new(TurnsIp4pOn(sockets.clone()))),
        ..crate::testing::test_env()
    };
    let def = node_def(json!({}));
    let egress = crate::node::Egress::new(&def.name, &def.common);
    let reach = super::underlay::Reach::new(egress, &env, None);

    let err = reach.connect(encoded).await.err().unwrap();
    assert!(err.to_string().contains("concord-test-none"), "{err}");
    assert_ne!(sockets.ip4p(encoded), encoded);
    let none = timeout(Duration::from_millis(100), listener.accept()).await;
    assert!(none.is_err());
}

#[tokio::test]
async fn a_node_with_a_dialer_proxy_leaves_admission_to_the_proxy() {
    let reach = reach(json!({"dialer-proxy": "front"}));
    let held: std::net::SocketAddr = "127.0.0.2:11010".parse().unwrap();
    assert!(reach.via());
    assert!(reach.send_allowed(held));
    assert!(reach.local_addr_for(held).unwrap().ip().is_unspecified());
}

#[tokio::test]
async fn a_udp_socket_knows_its_port_before_it_sends() {
    for extra in [json!({}), json!({"dialer-proxy": "front"})] {
        let socket = reach(extra)
            .bind_udp("127.0.0.1:0".parse().unwrap())
            .unwrap();
        assert_ne!(socket.local_addr().unwrap().port(), 0);
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a built EasyTier library, named by CONCORD_EASYTIER_LIB"]
async fn a_link_change_replaces_a_running_node_with_the_same_id() {
    use std::sync::Arc;
    use std::time::Duration;

    use concord_common::{DialCx, Initiator};
    use tokio::time::{Instant, sleep};

    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(concord_platform::HomeDir::new(dir.path()));
    let env = crate::testing::test_env();
    let tracked = crate::testing::Tracked::new();
    let ctx = tracked.ctx();
    ctx.underlay.bind(&env);
    let def = node_def(json!({}));
    let ProxyKind::EasyTier(opts) = &def.kind else {
        panic!("not an easytier node");
    };
    let state = home.confine_profile_subdir("et").unwrap();
    let runs = super::lifecycle::Runs::new(super::lifecycle::Spec {
        buffers: None,
        egress: crate::node::Egress::new(&def.name, &def.common),
        underlay: ctx.underlay.clone(),
        toml: render(opts, "solo"),
        mtu: mtu(opts),
        ipv4: static_ipv4(opts),
        state: Some((home, state)),
        tasks: tracked.tasks.clone(),
    });
    let cx = DialCx::new(&env, Initiator::Proxy, None);
    let first = runs.current(&cx).await.unwrap();
    let id_file = dir.path().join("et/instance_id");
    let give_up = Instant::now() + Duration::from_secs(20);
    while !id_file.exists() {
        assert!(Instant::now() < give_up, "the instance id was not kept");
        sleep(Duration::from_millis(50)).await;
    }
    let id = std::fs::read_to_string(&id_file).unwrap();

    runs.link_changed();
    let second = loop {
        if let Ok(node) = runs.current(&cx).await
            && !Arc::ptr_eq(&node, &first)
        {
            break node;
        }
        assert!(Instant::now() < give_up, "the node was not replaced");
        sleep(Duration::from_millis(50)).await;
    };
    assert!(
        !first.is_live(),
        "the next run started before the last one had stopped"
    );
    let running = second.phase().borrow().clone();
    let super::generation::Phase::Running(running) = running else {
        panic!("{running:?}");
    };
    assert_eq!(uuid::Uuid::from_bytes(running).to_string(), id.trim());

    drop(runs);
    assert!(
        tracked.ended_within(Duration::from_secs(20)).await,
        "the node did not stop"
    );
}

mod behind_a_proxy {
    use std::io;
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};
    use std::time::Duration;

    use concord_common::sync::lock;
    use concord_common::waiters::{Ticket, Waiters};
    use concord_common::{
        Address, BoxStream, DialCx, Initiator, NodeDialer, PacketBuf, PacketSession, Stream,
    };
    use concord_easytier_host::{Host, Io, Notifier, Open};
    use serde_json::json;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
    use tokio::sync::{Notify, oneshot};
    use tokio::time::{sleep, timeout};

    use super::super::config::DEFAULT_MTU;
    use super::super::generation::Generation;
    use super::super::handles::{Handles, VIA_PATHS};
    use super::super::underlay::Reach;
    use super::node_def;
    use crate::node::Egress;
    use crate::testing::Tracked;

    const PATIENCE: Duration = Duration::from_secs(5);

    #[derive(Default)]
    struct Front {
        entered: Notify,
        dial: Mutex<Option<oneshot::Receiver<BoxStream>>>,
        session: Mutex<Option<Arc<dyn PacketSession>>>,
        associations: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl NodeDialer for Front {
        async fn dial_via(&self, _: &str, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
            let answer = lock(&self.dial)
                .take()
                .ok_or(io::ErrorKind::ConnectionRefused)?;
            self.entered.notify_one();
            answer
                .await
                .map_err(|_| io::ErrorKind::ConnectionAborted.into())
        }

        async fn associate_via(
            &self,
            _: &str,
            _: &DialCx<'_>,
            _: &Address,
        ) -> io::Result<Arc<dyn PacketSession>> {
            self.associations.fetch_add(1, Ordering::SeqCst);
            lock(&self.session)
                .clone()
                .ok_or_else(|| io::ErrorKind::Unsupported.into())
        }
    }

    fn reach(front: &Arc<Front>) -> Arc<Reach> {
        let env = crate::testing::test_env_with(front.clone());
        let def = node_def(json!({"dialer-proxy": "front"}));
        Arc::new(Reach::new(Egress::new(&def.name, &def.common), &env, None))
    }

    /// A notifier, and what a send that was told to wait waits on.
    fn observed() -> (Notifier, Arc<Notify>) {
        let writable = Arc::new(Notify::new());
        let woken = writable.clone();
        let notifier = Notifier::observed(move |_, _, write| {
            if write {
                woken.notify_one();
            }
        });
        (notifier, writable)
    }

    async fn woken(writable: &Notify) {
        timeout(PATIENCE, writable.notified())
            .await
            .expect("the waiting send was never woken");
    }

    fn peer() -> SocketAddr {
        "192.0.2.7:11010".parse().unwrap()
    }

    async fn answered<T>(mut ask: impl FnMut() -> Io<T>) -> Io<T> {
        timeout(PATIENCE, async {
            loop {
                match ask() {
                    Io::Again => sleep(Duration::from_millis(5)).await,
                    answer => return answer,
                }
            }
        })
        .await
        .expect("the operation never ended")
    }

    #[tokio::test]
    async fn a_datagram_to_the_joined_network_is_refused_where_it_is_sent() {
        let tracked = Tracked::new();
        let reach = Arc::new(super::reach(json!({})));
        let handles = Handles::new(Notifier::detached(), reach, tracked.tasks.clone());
        let (socket, _) = handles.udp("0.0.0.0:0".parse().unwrap()).unwrap();
        let receiver = crate::testing::test_env()
            .sockets
            .bind_udp_at("127.0.0.1:0".parse().unwrap(), &Default::default())
            .unwrap();
        let free = receiver.local_addr().unwrap();
        let held = SocketAddr::new([127, 0, 0, 2].into(), free.port());
        let send = |to| {
            let handles = handles.clone();
            answered(move || handles.write(socket, b"x", Some(to)))
        };
        assert_eq!(send(held).await, Io::Failed);
        assert_eq!(send(free).await, Io::Done(1));
        let received = timeout(PATIENCE, receiver.recv(&mut [0; 4])).await;
        assert_eq!(received.unwrap().unwrap(), 1);
    }

    #[tokio::test]
    async fn a_carrier_that_cannot_open_fails_the_send_that_waited_for_it() {
        let front = Arc::new(Front::default());
        let tracked = Tracked::new();
        let (notifier, writable) = observed();
        let handles = Handles::new(notifier, reach(&front), tracked.tasks.clone());
        let (socket, _) = handles.udp("127.0.0.1:0".parse().unwrap()).unwrap();
        let send = || handles.write(socket, b"x", Some(peer()));
        assert_eq!(send(), Io::Again);
        woken(&writable).await;
        assert_eq!(send(), Io::Failed);
        assert_eq!(front.associations.load(Ordering::SeqCst), 1);
    }

    #[derive(Default)]
    struct Silent {
        sends: AtomicUsize,
        ended: AtomicBool,
        reader: Mutex<Option<Waker>>,
    }

    impl PacketSession for Silent {
        fn poll_send_with(
            &self,
            _: &mut Context<'_>,
            _ticket: Option<&mut concord_common::waiters::Ticket>,
            _: &mut PacketBuf,
            _: &Address,
        ) -> Poll<io::Result<()>> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            Poll::Pending
        }

        fn poll_recv(&self, cx: &mut Context<'_>, _: &mut PacketBuf) -> Poll<io::Result<Address>> {
            *lock(&self.reader) = Some(cx.waker().clone());
            if self.ended.load(Ordering::SeqCst) {
                return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
            }
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn a_send_waiting_on_a_carrier_that_stops_receiving_fails() {
        let front = Arc::new(Front::default());
        let session = Arc::new(Silent::default());
        *lock(&front.session) = Some(session.clone());
        let tracked = Tracked::new();
        let (notifier, writable) = observed();
        let handles = Handles::new(notifier, reach(&front), tracked.tasks.clone());
        let (socket, _) = handles.udp("127.0.0.1:0".parse().unwrap()).unwrap();
        let send = || handles.write(socket, b"x", Some(peer()));
        assert_eq!(send(), Io::Again);
        woken(&writable).await;
        assert_eq!(send(), Io::Again);
        assert_eq!(session.sends.load(Ordering::SeqCst), 1);

        session.ended.store(true, Ordering::SeqCst);
        if let Some(reader) = lock(&session.reader).take() {
            reader.wake();
        }
        woken(&writable).await;
        assert_eq!(send(), Io::Failed);
        assert_eq!(front.associations.load(Ordering::SeqCst), 1);
    }

    #[derive(Default)]
    struct Full {
        senders: Waiters,
    }

    impl PacketSession for Full {
        fn poll_send_with(
            &self,
            cx: &mut Context<'_>,
            ticket: Option<&mut Ticket>,
            _: &mut PacketBuf,
            _: &Address,
        ) -> Poll<io::Result<()>> {
            self.senders.register(ticket, cx.waker());
            Poll::Pending
        }

        fn poll_recv(&self, _: &mut Context<'_>, _: &mut PacketBuf) -> Poll<io::Result<Address>> {
            Poll::Pending
        }
    }

    /// `end` runs on a socket whose send to [`peer`] waits on its carrier.
    async fn waiters_left_after(end: impl FnOnce(&Arc<Handles>, i64)) -> usize {
        let front = Arc::new(Front::default());
        let session = Arc::new(Full::default());
        *lock(&front.session) = Some(session.clone());
        let tracked = Tracked::new();
        let (notifier, writable) = observed();
        let handles = Handles::new(notifier, reach(&front), tracked.tasks.clone());
        let (socket, _) = handles.udp("127.0.0.1:0".parse().unwrap()).unwrap();
        let send = || handles.write(socket, b"x", Some(peer()));
        assert_eq!(send(), Io::Again);
        woken(&writable).await;
        assert_eq!(send(), Io::Again);
        assert_eq!(session.senders.take().len(), 1, "the send did not wait");
        assert_eq!(send(), Io::Again);
        end(&handles, socket);
        session.senders.take().len()
    }

    #[tokio::test]
    async fn a_released_socket_withdraws_its_waiting_send() {
        let left = waiters_left_after(|handles, socket| handles.release(socket)).await;
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn an_evicted_destination_withdraws_its_waiting_send() {
        let left = waiters_left_after(|handles, socket| {
            for port in (1..).take(VIA_PATHS) {
                let to = SocketAddr::new([192, 0, 2, 8].into(), port);
                assert_eq!(handles.write(socket, b"x", Some(to)), Io::Again);
            }
        })
        .await;
        assert_eq!(left, 0);
    }

    struct HalfClose(Arc<Mutex<Option<io::Result<()>>>>);

    impl AsyncRead for HalfClose {
        fn poll_read(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Poll::Pending
        }
    }

    impl AsyncWrite for HalfClose {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            data: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Ok(data.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            match lock(&self.0).take() {
                Some(answer) => Poll::Ready(answer),
                None => Poll::Pending,
            }
        }
    }

    impl Stream for HalfClose {}

    #[tokio::test]
    async fn a_half_close_ends_with_the_transports_answer() {
        let front = Arc::new(Front::default());
        let answer = Arc::new(Mutex::new(None));
        let (give, dial) = oneshot::channel();
        assert!(
            give.send(Box::new(HalfClose(answer.clone())) as BoxStream)
                .is_ok()
        );
        *lock(&front.dial) = Some(dial);
        let tracked = Tracked::new();
        let handles = Handles::new(Notifier::detached(), reach(&front), tracked.tasks.clone());
        let (handle, _) = handles.connect(peer());
        assert!(matches!(
            answered(|| handles.connected(handle)).await,
            Io::Done(_)
        ));

        assert_eq!(handles.shutdown(handle), Io::Again);
        *lock(&answer) = Some(Err(io::ErrorKind::BrokenPipe.into()));
        assert_eq!(handles.shutdown(handle), Io::Failed);
        *lock(&answer) = Some(Ok(()));
        assert_eq!(handles.shutdown(handle), Io::Done(()));
    }

    #[tokio::test]
    async fn a_dial_waiting_for_an_address_ends_with_its_run() {
        let tracked = Tracked::new();
        let (node, _from_stack) = Generation::new(
            Notifier::detached(),
            reach(&Arc::default()),
            DEFAULT_MTU,
            Default::default(),
            None,
            &tracked.tasks,
        );
        let env = crate::testing::test_env();
        let cx = DialCx::new(&env, Initiator::Proxy, None);
        let mut waiting = std::pin::pin!(super::super::addressed(&node, &cx));
        assert!(
            timeout(Duration::from_millis(50), waiting.as_mut())
                .await
                .is_err()
        );
        node.revoke();
        let err = timeout(PATIENCE, waiting)
            .await
            .expect("the dial outlived its run")
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AddrNotAvailable);
    }

    #[tokio::test]
    #[allow(
        clippy::disallowed_methods,
        reason = "one half of a loopback connection"
    )]
    async fn a_dial_pending_when_its_run_ends_leaves_no_connection() {
        let front = Arc::new(Front::default());
        let (give, dial) = oneshot::channel();
        *lock(&front.dial) = Some(dial);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let carried = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut far, _) = listener.accept().await.unwrap();

        let tracked = Tracked::new();
        let (node, _from_stack) = Generation::new(
            Notifier::detached(),
            reach(&front),
            DEFAULT_MTU,
            Default::default(),
            None,
            &tracked.tasks,
        );
        // A callback in flight holds the table like this, so revoking has to empty it.
        let handles = node.handles().unwrap();
        let (handle, _) = node.open(Open::Connect, peer()).unwrap();
        timeout(PATIENCE, front.entered.notified())
            .await
            .expect("the dial never reached the dialer-proxy");

        node.revoke();
        drop(give.send(Box::new(carried)));
        let read = timeout(PATIENCE, far.read(&mut [0; 1]))
            .await
            .expect("the connection outlived its run");
        assert!(matches!(read, Ok(0) | Err(_)));
        assert_eq!(handles.connected(handle), Io::Closed);
    }
}

#[tokio::test]
async fn the_hosts_tcp_buffer_ceilings_reach_the_stack() {
    let ceilings = Some(crate::stack::TcpBufferCeilings {
        receive: std::num::NonZeroU32::new(300_000).unwrap(),
        send: std::num::NonZeroU32::new(200_000).unwrap(),
    });
    let def = node_def(json!({}));
    let ProxyKind::EasyTier(opts) = &def.kind else {
        panic!("not an easytier node");
    };
    let mut ctx = crate::ctx::BuildCtx::new(
        concord_tls::TrustStore::new(b"", vec![]),
        crate::testing::test_tasks(),
    );
    ctx.tcp_buffers = ceilings;
    let egress = crate::node::Egress::new(&def.name, &def.common);
    assert_eq!(
        super::spec(opts, "solo", egress, None, &ctx).buffers,
        ceilings
    );
}
