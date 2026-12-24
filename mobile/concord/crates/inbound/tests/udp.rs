#![allow(
    clippy::disallowed_methods,
    reason = "test clients bind loopback sockets directly"
)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::*;
use concord_common::sync::lock;
use concord_common::{Address, InboundKind, Network};
use concord_inbound::{ListenSpec, ListenerKind};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

async fn associate(addr: SocketAddr) -> (TcpStream, SocketAddr) {
    let mut control = connect(addr).await;
    control.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_exact(&mut control, 2).await, [5, 0]);
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let reply = read_exact(&mut control, 10).await;
    assert_eq!(reply.get(..4), Some(&[5, 0, 0, 1][..]));
    let ip = std::net::Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]);
    let port = u16::from_be_bytes([reply[8], reply[9]]);
    (control, SocketAddr::new(ip.into(), port))
}

async fn client_socket() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // Some tests send to a port with no UDP socket, which Windows reports on the next receive.
    concord_platform::prepare_udp_socket(&socket2::SockRef::from(&socket)).unwrap();
    socket
}

async fn recv(socket: &UdpSocket) -> Vec<u8> {
    let mut buf = vec![0u8; 2048];
    let (len, _) = tokio::time::timeout(Duration::from_secs(5), socket.recv_from(&mut buf))
        .await
        .expect("timed out")
        .unwrap();
    buf.truncate(len);
    buf
}

fn datagram(header: &[u8], payload: &[u8]) -> Vec<u8> {
    [header, payload].concat()
}

#[tokio::test]
async fn a_datagram_round_trips_through_udp_associate_on_the_mixed_port() {
    let run = start(mixed(), Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let (_control, relay) = associate(tcp).await;
    assert_eq!(relay.ip(), tcp.ip());
    assert_ne!(relay.port(), 0);

    let client = client_socket().await;
    let header = [0, 0, 0, 1, 8, 8, 4, 4, 0, 53];
    client
        .send_to(&datagram(&header, b"query"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"query"));

    let (meta, payload) = lock(&run.fake.datagrams)[0].clone();
    assert_eq!(payload, b"query");
    assert_eq!(meta.network, Network::Udp);
    assert_eq!(meta.inbound.kind, InboundKind::Socks5);
    assert_eq!(&*meta.inbound.name, "DEFAULT-SOCKS");
    assert_eq!(meta.src, client.local_addr().unwrap());
    assert_eq!(meta.dst, Address::new("8.8.4.4", 53));
    assert_eq!(meta.inbound.addr.map(|addr| addr.port()), Some(tcp.port()));
}

#[tokio::test]
async fn domain_and_ipv6_destinations_come_back_with_the_same_header() {
    let spec = ListenSpec {
        socks_port: Some(0),
        ..Default::default()
    };
    let run = start(spec, Fake::echo()).await;
    let (_control, relay) = associate(run.addr(ListenerKind::Socks).await).await;
    let client = client_socket().await;

    let domain = [0, 0, 0, 3, 7, b'a', b'.', b't', b'e', b's', b't', 1, 187];
    client
        .send_to(&datagram(&domain, b"d"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&domain, b"d"));

    let mut v6 = vec![0, 0, 0, 4];
    v6.extend_from_slice(
        &"2001:db8::7"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets(),
    );
    v6.extend_from_slice(&[0, 80]);
    client.send_to(&datagram(&v6, b"six"), relay).await.unwrap();
    assert_eq!(recv(&client).await, datagram(&v6, b"six"));
}

#[tokio::test]
async fn fragmented_and_reserved_datagrams_are_dropped_and_the_next_one_still_works() {
    let run = start(mixed(), Fake::echo()).await;
    let (_control, relay) = associate(run.addr(ListenerKind::Mixed).await).await;
    let client = client_socket().await;
    client
        .send_to(&datagram(&[0, 0, 1, 1, 1, 2, 3, 4, 0, 9], b"frag"), relay)
        .await
        .unwrap();
    client
        .send_to(&datagram(&[0, 1, 0, 1, 1, 2, 3, 4, 0, 9], b"rsv"), relay)
        .await
        .unwrap();
    client.send_to(&[0, 0, 0], relay).await.unwrap();
    let good = [0, 0, 0, 1, 1, 2, 3, 4, 0, 9];
    client
        .send_to(&datagram(&good, b"good"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&good, b"good"));
    assert_eq!(run.fake.datagram_count(), 1);
}

#[tokio::test]
async fn datagrams_after_an_association_ends_are_dropped() {
    let run = start(mixed(), Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let client = client_socket().await;
    let header = [0, 0, 0, 1, 1, 2, 3, 4, 0, 9];

    let (control, relay) = associate(tcp).await;
    client
        .send_to(&datagram(&header, b"live"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"live"));

    drop(control);
    tokio::time::sleep(Duration::from_millis(100)).await;
    client
        .send_to(&datagram(&header, b"late"), relay)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(run.fake.datagram_count(), 1);
}

#[tokio::test]
async fn the_control_connection_stays_open_and_discards_what_it_receives() {
    let run = start(mixed(), Fake::echo()).await;
    let (mut control, _) = associate(run.addr(ListenerKind::Mixed).await).await;
    control.write_all(b"noise").await.unwrap();
    let mut buf = [0u8; 8];
    assert!(
        tokio::time::timeout(Duration::from_millis(200), control.read(&mut buf))
            .await
            .is_err()
    );
    assert_eq!(run.fake.flow_count(), 0);
}

#[tokio::test]
async fn an_authenticated_association_tags_its_datagrams_with_the_user() {
    let spec = ListenSpec {
        mixed_port: Some(0),
        authentication: vec![("alice".into(), "secret".into())],
        ..Default::default()
    };
    let run = start(spec, Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let mut control = connect(tcp).await;
    control.write_all(&[5, 1, 2]).await.unwrap();
    read_exact(&mut control, 2).await;
    let mut auth = vec![1, 5];
    auth.extend_from_slice(b"alice");
    auth.push(6);
    auth.extend_from_slice(b"secret");
    control.write_all(&auth).await.unwrap();
    read_exact(&mut control, 2).await;
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let reply = read_exact(&mut control, 10).await;
    assert_eq!(reply.get(..4), Some(&[5, 0, 0, 1][..]));
    let relay = SocketAddr::new(
        std::net::Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]).into(),
        u16::from_be_bytes([reply[8], reply[9]]),
    );

    let client = client_socket().await;
    let header = [0, 0, 0, 1, 1, 2, 3, 4, 0, 9];
    client
        .send_to(&datagram(&header, b"hi"), relay)
        .await
        .unwrap();
    recv(&client).await;
    let (meta, _) = lock(&run.fake.datagrams)[0].clone();
    assert_eq!(meta.inbound.user.as_deref(), Some("alice"));
}

/// Keeps every reply it is given, as the tunnel's UDP sessions do.
#[derive(Default)]
struct Sessions {
    replies: std::sync::Mutex<Vec<std::sync::Arc<dyn concord_common::UdpReply>>>,
    conns: std::sync::Mutex<Vec<u64>>,
}

impl concord_common::FlowHandler for Sessions {
    fn handle_tcp(&self, _: concord_common::FlowMeta, _: concord_common::BoxStream) {}

    fn handle_udp(
        &self,
        flow: concord_common::UdpFlow<'_>,
        _: concord_common::UdpPayload<'_>,
        reply: &std::sync::Arc<dyn concord_common::UdpReply>,
    ) {
        lock(&self.replies).push(reply.clone());
        lock(&self.conns).push(flow.conn);
    }
}

#[tokio::test]
async fn a_session_that_outlives_its_listener_does_not_hold_the_udp_port() {
    let sessions = std::sync::Arc::new(Sessions::default());
    let listeners = concord_inbound::Listeners::new();
    let bind: SocketAddr = format!("127.0.0.1:{}", concord_test_support::port_to_bind_later())
        .parse()
        .unwrap();
    // A UDP tunnel owns its socket; a SOCKS relay belongs to its control connection instead.
    let tunnel = concord_inbound::NamedListener {
        id: concord_inbound::ListenerId::Named("tunnel".into()),
        name: "tunnel".into(),
        label: "tunnel listener".into(),
        binds: vec![bind],
        routing_mark: 0,
        special: None,
        service: concord_inbound::Service::Tunnel {
            tcp: false,
            udp: true,
            target: Address::new("1.2.3.4", 9),
        },
    };
    let errors = listeners
        .reconcile_with(
            &ListenSpec::default(),
            vec![tunnel],
            sessions.clone(),
            None,
            concord_common::Tasks::current(Default::default(), Default::default()),
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let client = client_socket().await;
    client.send_to(b"hi", bind).await.unwrap();
    wait_for(|| !lock(&sessions.replies).is_empty()).await;

    tokio::time::timeout(Duration::from_secs(5), stop_listeners(&listeners))
        .await
        .expect("stopping waits for a socket the session still holds");

    std::net::UdpSocket::bind(bind).expect("the stopped listener still holds its UDP port");
}

async fn read_socks5_relay(control: &mut TcpStream) -> SocketAddr {
    let head = read_exact(control, 4).await;
    assert_eq!(head.get(..3), Some(&[5, 0, 0][..]), "{head:?}");
    match head[3] {
        1 => {
            let body = read_exact(control, 6).await;
            let ip = std::net::Ipv4Addr::new(body[0], body[1], body[2], body[3]);
            SocketAddr::new(ip.into(), u16::from_be_bytes([body[4], body[5]]))
        }
        4 => {
            let body = read_exact(control, 18).await;
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&body[..16]);
            SocketAddr::new(
                std::net::Ipv6Addr::from(octets).into(),
                u16::from_be_bytes([body[16], body[17]]),
            )
        }
        other => panic!("unexpected ATYP {other}"),
    }
}

async fn associate_with(
    addr: SocketAddr,
    auth: Option<(&str, &str)>,
    declared: SocketAddr,
) -> (TcpStream, SocketAddr) {
    let mut control = connect(addr).await;
    match auth {
        Some((user, pass)) => {
            control.write_all(&[5, 1, 2]).await.unwrap();
            assert_eq!(read_exact(&mut control, 2).await, [5, 2]);
            let mut req = vec![1, user.len() as u8];
            req.extend_from_slice(user.as_bytes());
            req.push(pass.len() as u8);
            req.extend_from_slice(pass.as_bytes());
            control.write_all(&req).await.unwrap();
            assert_eq!(read_exact(&mut control, 2).await, [1, 0]);
        }
        None => {
            control.write_all(&[5, 1, 0]).await.unwrap();
            assert_eq!(read_exact(&mut control, 2).await, [5, 0]);
        }
    }
    let mut req = vec![5, 3, 0];
    match declared {
        SocketAddr::V4(v4) => {
            req.push(1);
            req.extend_from_slice(&v4.ip().octets());
            req.extend_from_slice(&v4.port().to_be_bytes());
        }
        SocketAddr::V6(v6) => {
            req.push(4);
            req.extend_from_slice(&v6.ip().octets());
            req.extend_from_slice(&v6.port().to_be_bytes());
        }
    }
    control.write_all(&req).await.unwrap();
    let relay = read_socks5_relay(&mut control).await;
    (control, relay)
}

#[tokio::test]
async fn concurrent_same_ip_associations_keep_distinct_users_and_flow_ids() {
    let spec = ListenSpec {
        mixed_port: Some(0),
        authentication: vec![("alice".into(), "apw".into()), ("bob".into(), "bpw".into())],
        ..Default::default()
    };
    let run = start(spec, Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let unspec: SocketAddr = "0.0.0.0:0".parse().unwrap();
    let (alice_ctrl, alice_relay) = associate_with(tcp, Some(("alice", "apw")), unspec).await;
    let (bob_ctrl, bob_relay) = associate_with(tcp, Some(("bob", "bpw")), unspec).await;
    assert_ne!(alice_relay, bob_relay);

    let alice_sock = client_socket().await;
    let bob_sock = client_socket().await;
    let header = [0, 0, 0, 1, 8, 8, 4, 4, 0, 53];

    alice_sock
        .send_to(&datagram(&header, b"from-alice"), alice_relay)
        .await
        .unwrap();
    assert_eq!(recv(&alice_sock).await, datagram(&header, b"from-alice"));

    bob_sock
        .send_to(&datagram(&header, b"from-bob"), bob_relay)
        .await
        .unwrap();
    assert_eq!(recv(&bob_sock).await, datagram(&header, b"from-bob"));

    drop(bob_ctrl);
    tokio::time::sleep(Duration::from_millis(100)).await;

    alice_sock
        .send_to(&datagram(&header, b"alice-again"), alice_relay)
        .await
        .unwrap();
    assert_eq!(recv(&alice_sock).await, datagram(&header, b"alice-again"));

    bob_sock
        .send_to(&datagram(&header, b"bob-late"), bob_relay)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let datagrams = lock(&run.fake.datagrams).clone();
    let conns = lock(&run.fake.conns).clone();
    assert_eq!(datagrams.len(), 3);
    assert_eq!(datagrams[0].0.inbound.user.as_deref(), Some("alice"));
    assert_eq!(datagrams[1].0.inbound.user.as_deref(), Some("bob"));
    assert_eq!(datagrams[2].0.inbound.user.as_deref(), Some("alice"));
    assert_ne!(conns[0], 0);
    assert_ne!(conns[1], 0);
    assert_ne!(conns[0], conns[1]);
    assert_eq!(conns[0], conns[2]);
    drop(alice_ctrl);
}

#[tokio::test]
async fn a_declared_port_admits_only_itself_and_port_zero_replies_to_the_latest_source() {
    let run = start(mixed(), Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let header = [0, 0, 0, 1, 1, 2, 3, 4, 0, 53];

    let declared_sock = client_socket().await;
    let stranger = client_socket().await;
    let (_ctrl1, relay1) = associate_with(tcp, None, declared_sock.local_addr().unwrap()).await;
    stranger
        .send_to(&datagram(&header, b"spoof1"), relay1)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(run.fake.datagram_count(), 0);
    declared_sock
        .send_to(&datagram(&header, b"ok1"), relay1)
        .await
        .unwrap();
    assert_eq!(recv(&declared_sock).await, datagram(&header, b"ok1"));

    let pinned_sock = client_socket().await;
    let (_ctrl2, relay2) = associate_with(tcp, None, "0.0.0.0:0".parse().unwrap()).await;
    pinned_sock
        .send_to(&datagram(&header, b"ok2"), relay2)
        .await
        .unwrap();
    assert_eq!(recv(&pinned_sock).await, datagram(&header, b"ok2"));
    stranger
        .send_to(&datagram(&header, b"moved"), relay2)
        .await
        .unwrap();
    assert_eq!(recv(&stranger).await, datagram(&header, b"moved"));
    assert_eq!(run.fake.datagram_count(), 3);
}

#[tokio::test]
async fn a_reply_handed_out_before_the_client_moves_reaches_where_it_moved() {
    let sessions = std::sync::Arc::new(Sessions::default());
    let listeners = concord_inbound::Listeners::new();
    assert!(
        open(&listeners, &mixed(), sessions.clone())
            .await
            .is_empty()
    );
    let tcp = listeners.bound().await[0].addr;
    let (_control, relay) = associate(tcp).await;
    let header = [0, 0, 0, 1, 1, 2, 3, 4, 0, 53];
    let before = client_socket().await;
    before
        .send_to(&datagram(&header, b"before"), relay)
        .await
        .unwrap();
    wait_for(|| lock(&sessions.replies).len() == 1).await;
    let reply = lock(&sessions.replies)[0].clone();

    let moved = client_socket().await;
    moved
        .send_to(&datagram(&header, b"after"), relay)
        .await
        .unwrap();
    wait_for(|| lock(&sessions.replies).len() == 2).await;
    let from = Address::new("1.2.3.4", 53);
    std::future::poll_fn(|cx| reply.poll_write_back(cx, b"late", &from))
        .await
        .unwrap();
    assert_eq!(recv(&moved).await, datagram(&header, b"late"));
    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn closing_control_connection_rejects_in_flight_replies_and_frees_relay_port() {
    let sessions = std::sync::Arc::new(Sessions::default());
    let listeners = concord_inbound::Listeners::new();
    assert!(
        open(&listeners, &mixed(), sessions.clone())
            .await
            .is_empty()
    );
    let tcp = listeners.bound().await[0].addr;
    let (control, relay) = associate(tcp).await;
    let client = client_socket().await;
    let header = [0, 0, 0, 1, 1, 2, 3, 4, 0, 53];
    client
        .send_to(&datagram(&header, b"hi"), relay)
        .await
        .unwrap();
    wait_for(|| !lock(&sessions.replies).is_empty()).await;
    let reply = lock(&sessions.replies)[0].clone();
    assert_ne!(lock(&sessions.conns)[0], 0);

    drop(control);
    let from = Address::new("1.2.3.4", 53);
    wait_for(|| std::net::UdpSocket::bind(relay).is_ok()).await;
    let err = std::future::poll_fn(|cx| reply.poll_write_back(cx, b"late", &from))
        .await
        .expect_err("reply after control close must fail");
    assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
    let mut buf = [0u8; 64];
    let late = tokio::time::timeout(Duration::from_millis(100), client.recv_from(&mut buf)).await;
    assert!(
        late.is_err(),
        "late reply reached client after control close"
    );
    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn reusing_client_udp_endpoint_in_new_association_gets_new_conn_and_user() {
    let spec = ListenSpec {
        mixed_port: Some(0),
        authentication: vec![("alice".into(), "apw".into()), ("bob".into(), "bpw".into())],
        ..Default::default()
    };
    let run = start(spec, Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let client = client_socket().await;
    let declared = client.local_addr().unwrap();
    let header = [0, 0, 0, 1, 8, 8, 8, 8, 0, 53];

    let (ctrl1, relay1) = associate_with(tcp, Some(("alice", "apw")), declared).await;
    client
        .send_to(&datagram(&header, b"first"), relay1)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"first"));
    drop(ctrl1);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (_ctrl2, relay2) = associate_with(tcp, Some(("bob", "bpw")), declared).await;
    client
        .send_to(&datagram(&header, b"second"), relay2)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"second"));

    let datagrams = lock(&run.fake.datagrams).clone();
    let conns = lock(&run.fake.conns).clone();
    assert_eq!(datagrams.len(), 2);
    assert_eq!(datagrams[0].0.inbound.user.as_deref(), Some("alice"));
    assert_eq!(datagrams[1].0.inbound.user.as_deref(), Some("bob"));
    assert_ne!(conns[0], 0);
    assert_ne!(conns[1], 0);
    assert_ne!(conns[0], conns[1]);
}

#[tokio::test]
async fn named_socks_listener_with_udp_disabled_rejects_udp_associate() {
    let listeners = concord_inbound::Listeners::new();
    let fake = Fake::echo();
    let bind: SocketAddr = format!("127.0.0.1:{}", concord_test_support::port_to_bind_later())
        .parse()
        .unwrap();
    let named = concord_inbound::NamedListener {
        id: concord_inbound::ListenerId::Named("no-udp".into()),
        name: "no-udp".into(),
        label: "no-udp listener".into(),
        binds: vec![bind],
        routing_mark: 0,
        special: None,
        service: concord_inbound::Service::Socks {
            auth: concord_inbound::ProxyAuth::Open,
            udp: false,
        },
    };
    let errors = listeners
        .reconcile_with(
            &ListenSpec::default(),
            vec![named],
            fake.clone(),
            None,
            concord_common::Tasks::current(Default::default(), Default::default()),
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");

    let mut control = connect(bind).await;
    control.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_exact(&mut control, 2).await, [5, 0]);
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let reply = read_exact(&mut control, 10).await;
    assert_eq!(reply, [5, 7, 0, 1, 0, 0, 0, 0, 0, 0]);
    assert!(read_to_close(&mut control).await.is_empty());
    assert_eq!(fake.datagram_count(), 0);
    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn ipv6_and_dual_stack_udp_associate_round_trip() {
    let header = [0, 0, 0, 1, 8, 8, 8, 8, 0, 53];

    // Native IPv6 listener on [::1].
    let v6_spec = ListenSpec {
        mixed_port: Some(0),
        allow_lan: true,
        bind_address: "[::1]".into(),
        ..Default::default()
    };
    let v6_run = start(v6_spec, Fake::echo()).await;
    let v6_tcp = v6_run.addr(ListenerKind::Mixed).await;
    assert!(v6_tcp.is_ipv6());
    let (_ctrl_v6, relay_v6) = associate_with(v6_tcp, None, "[::]:0".parse().unwrap()).await;
    assert!(relay_v6.is_ipv6());
    let v6_client = UdpSocket::bind("[::1]:0").await.unwrap();
    v6_client
        .send_to(&datagram(&header, b"v6-ok"), relay_v6)
        .await
        .unwrap();
    assert_eq!(recv(&v6_client).await, datagram(&header, b"v6-ok"));

    // Cross-family loopback port 0 (127.0.0.1:0) over IPv6 loopback control.
    let (_ctrl_xf, relay_xf) = associate_with(v6_tcp, None, "127.0.0.1:0".parse().unwrap()).await;
    assert!(relay_xf.is_ipv6());
    let v6_client2 = UdpSocket::bind("[::1]:0").await.unwrap();
    v6_client2
        .send_to(&datagram(&header, b"xf-v6"), relay_xf)
        .await
        .unwrap();
    assert_eq!(recv(&v6_client2).await, datagram(&header, b"xf-v6"));

    // Dual-stack wildcard listener accepting IPv4 client (IPv4-mapped IPv6 socket peer).
    let ds_spec = ListenSpec {
        mixed_port: Some(0),
        allow_lan: true,
        bind_address: "*".into(),
        ..Default::default()
    };
    let ds_run = start(ds_spec, Fake::echo()).await;
    let ds_port = ds_run.addr(ListenerKind::Mixed).await.port();
    let v4_on_ds: SocketAddr = format!("127.0.0.1:{ds_port}").parse().unwrap();
    let (_ctrl_ds, relay_ds) = associate_with(v4_on_ds, None, "0.0.0.0:0".parse().unwrap()).await;
    assert!(relay_ds.is_ipv4());
    let v4_client = client_socket().await;
    v4_client
        .send_to(&datagram(&header, b"ds-v4"), relay_ds)
        .await
        .unwrap();
    assert_eq!(recv(&v4_client).await, datagram(&header, b"ds-v4"));
}

#[tokio::test]
async fn cross_family_loopback_zero_port_and_invalid_declarations() {
    let spec = ListenSpec {
        mixed_port: Some(0),
        lan_disallowed_ips: vec!["127.0.0.2/32".parse().unwrap()],
        ..Default::default()
    };
    let run = start(spec, Fake::echo()).await;
    let tcp = run.addr(ListenerKind::Mixed).await;
    let header = [0, 0, 0, 1, 8, 8, 8, 8, 0, 53];

    // Cross-family loopback [::1]:0 over IPv4 loopback control succeeds.
    let (_ctrl, relay) = associate_with(tcp, None, "[::1]:0".parse().unwrap()).await;
    let client = client_socket().await;
    client
        .send_to(&datagram(&header, b"xf-v4"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"xf-v4"));

    // Domain (including numeric IP text), unknown ATYP, and cross-family conflicts -> 0x08.
    let mut domain_req = vec![5, 3, 0, 3, 7];
    domain_req.extend_from_slice(b"a.test.");
    domain_req.extend_from_slice(&0u16.to_be_bytes());
    let mut numeric_domain_req = vec![5, 3, 0, 3, 9];
    numeric_domain_req.extend_from_slice(b"127.0.0.1");
    numeric_domain_req.extend_from_slice(&0u16.to_be_bytes());
    let unknown_atyp_req = vec![5, 3, 0, 9, 127, 0, 0, 1, 0, 0];
    let mut v6_non_loopback = vec![5, 3, 0, 4];
    v6_non_loopback.extend_from_slice(
        &"2001:db8::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets(),
    );
    v6_non_loopback.extend_from_slice(&0u16.to_be_bytes());
    let mut v6_nonzero_loopback = vec![5, 3, 0, 4];
    v6_nonzero_loopback.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
    v6_nonzero_loopback.extend_from_slice(&5353u16.to_be_bytes());

    for (req, expected_rep) in [
        (domain_req, 8u8),
        (numeric_domain_req, 8u8),
        (unknown_atyp_req, 8u8),
        (v6_non_loopback, 8u8),
        (v6_nonzero_loopback, 8u8),
        // LAN disallowed explicit IP, multicast, and IPv4 limited broadcast -> 0x02.
        (vec![5, 3, 0, 1, 127, 0, 0, 2, 0x14, 0xe9], 2u8),
        (vec![5, 3, 0, 1, 224, 0, 0, 1, 0x14, 0xe9], 2u8),
        (vec![5, 3, 0, 1, 255, 255, 255, 255, 0x14, 0xe9], 2u8),
    ] {
        let mut control = connect(tcp).await;
        control.write_all(&[5, 1, 0]).await.unwrap();
        assert_eq!(read_exact(&mut control, 2).await, [5, 0]);
        control.write_all(&req).await.unwrap();
        let reply = read_exact(&mut control, 10).await;
        assert_eq!(reply, [5, expected_rep, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert!(read_to_close(&mut control).await.is_empty());
    }
}

#[tokio::test]
async fn dynamic_lan_deny_drops_bound_datagrams_and_reload_preserves_unverified_skip_auth() {
    let fake = Fake::echo();
    let listeners = concord_inbound::Listeners::new();
    let initial = ListenSpec {
        mixed_port: Some(0),
        authentication: vec![("alice".into(), "apw".into())],
        skip_auth: vec!["127.0.0.1/32".parse().unwrap()],
        ..Default::default()
    };
    assert!(open(&listeners, &initial, fake.clone()).await.is_empty());
    let tcp = listeners.bound().await[0].addr;
    // On its own port from here, so the reload below keeps it.
    let initial = ListenSpec {
        mixed_port: Some(tcp.port()),
        ..initial
    };
    assert!(open(&listeners, &initial, fake.clone()).await.is_empty());
    let header = [0, 0, 0, 1, 8, 8, 8, 8, 0, 53];

    // Bind an active association first, then dynamically deny 127.0.0.1 on reload.
    let (_bound_ctrl, relay) = associate(tcp).await;
    let client = client_socket().await;
    client
        .send_to(&datagram(&header, b"before-deny"), relay)
        .await
        .unwrap();
    assert_eq!(recv(&client).await, datagram(&header, b"before-deny"));

    // Accept a second TCP connection while 127.0.0.1 is still in skip-auth-prefixes.
    let mut skip_ctrl = connect(tcp).await;
    skip_ctrl.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_exact(&mut skip_ctrl, 2).await, [5, 0]);

    // Reload: remove 127.0.0.1 from skip-auth-prefixes and deny 127.0.0.1 in LAN list.
    let reloaded = ListenSpec {
        mixed_port: Some(tcp.port()),
        authentication: vec![("alice".into(), "apw".into())],
        skip_auth: Vec::new(),
        lan_disallowed_ips: vec!["127.0.0.1/32".parse().unwrap()],
        ..Default::default()
    };
    assert!(open(&listeners, &reloaded, fake.clone()).await.is_empty());

    // The already-bound association must drop datagrams from the newly denied client IP.
    client
        .send_to(&datagram(&header, b"after-deny"), relay)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(fake.datagram_count(), 1);

    // Reloading away skip-auth must NOT let the unverified TCP connection delegate to 127.0.0.2.
    skip_ctrl
        .write_all(&[5, 3, 0, 1, 127, 0, 0, 2, 0x14, 0xe9])
        .await
        .unwrap();
    assert_eq!(
        read_exact(&mut skip_ctrl, 10).await,
        [5, 2, 0, 1, 0, 0, 0, 0, 0, 0]
    );
    assert!(read_to_close(&mut skip_ctrl).await.is_empty());
    stop_listeners(&listeners).await;
}

#[tokio::test]
async fn authenticated_handshake_allows_cross_ip_after_policy_reload() {
    let fake = Fake::echo();
    let listeners = concord_inbound::Listeners::new();
    let initial = ListenSpec {
        mixed_port: Some(0),
        authentication: vec![("alice".into(), "apw".into())],
        ..Default::default()
    };
    assert!(open(&listeners, &initial, fake.clone()).await.is_empty());
    let tcp = listeners.bound().await[0].addr;
    // On its own port from here, so the reload below keeps it.
    let initial = ListenSpec {
        mixed_port: Some(tcp.port()),
        ..initial
    };
    assert!(open(&listeners, &initial, fake.clone()).await.is_empty());

    // Complete real RFC 1929 authentication from 127.0.0.1 while auth is required.
    let mut auth_ctrl = connect(tcp).await;
    auth_ctrl.write_all(&[5, 1, 2]).await.unwrap();
    assert_eq!(read_exact(&mut auth_ctrl, 2).await, [5, 2]);
    auth_ctrl
        .write_all(&[1, 5, b'a', b'l', b'i', b'c', b'e', 3, b'a', b'p', b'w'])
        .await
        .unwrap();
    assert_eq!(read_exact(&mut auth_ctrl, 2).await, [1, 0]);

    // Reload policy so 127.0.0.1 is now in skip-auth-prefixes while 127.0.0.2 still requires auth.
    let reloaded = ListenSpec {
        mixed_port: Some(tcp.port()),
        authentication: vec![("alice".into(), "apw".into())],
        skip_auth: vec!["127.0.0.1/32".parse().unwrap()],
        ..Default::default()
    };
    assert!(open(&listeners, &reloaded, fake).await.is_empty());

    // Because the handshake actually verified alice:apw, declaring cross-IP 127.0.0.2:5353 succeeds.
    auth_ctrl
        .write_all(&[5, 3, 0, 1, 127, 0, 0, 2, 0x14, 0xe9])
        .await
        .unwrap();
    let relay = read_socks5_relay(&mut auth_ctrl).await;
    assert_eq!(relay.ip(), tcp.ip());
    assert_ne!(relay.port(), 0);
    drop(auth_ctrl);
    stop_listeners(&listeners).await;
}
