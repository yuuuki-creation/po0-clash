use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::task::Context;

use concord_common::sync::lock;
use concord_common::{BoxStream, NodeDialer, PacketSession, Tasks};
use tokio::sync::mpsc;

use super::super::transport::{Carrier, WireFactory};
use super::*;
use crate::testing::{Tracked, capture_errors, test_tasks};

struct MemoryWire {
    incoming: Mutex<mpsc::UnboundedReceiver<PacketBuf>>,
    outgoing: mpsc::UnboundedSender<PacketBuf>,
    peer: SocketAddr,
}

impl PacketSession for MemoryWire {
    fn poll_send_with(
        &self,
        _cx: &mut Context<'_>,
        _ticket: Option<&mut concord_common::waiters::Ticket>,
        packet: &mut PacketBuf,
        dst: &Address,
    ) -> Poll<io::Result<()>> {
        assert_eq!(*dst, Address::Socket(self.peer));
        let mut copy = PacketBuf::take();
        copy.extend_from_slice(packet.as_slice());
        Poll::Ready(
            self.outgoing
                .send(copy)
                .map_err(|_| io::ErrorKind::BrokenPipe.into()),
        )
    }

    fn poll_recv(&self, cx: &mut Context<'_>, packet: &mut PacketBuf) -> Poll<io::Result<Address>> {
        lock(&self.incoming).poll_recv(cx).map(|incoming| {
            *packet = incoming.ok_or(io::ErrorKind::BrokenPipe)?;
            Ok(Address::Socket(self.peer))
        })
    }
}

struct MemoryHop(Arc<MemoryWire>);

#[async_trait::async_trait]
impl NodeDialer for MemoryHop {
    async fn dial_via(&self, _: &str, _: &DialCx<'_>, _: &Address) -> io::Result<BoxStream> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn associate_via(
        &self,
        name: &str,
        _: &DialCx<'_>,
        hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        assert_eq!(name, "memory");
        assert_eq!(*hint, Address::Socket(self.0.peer));
        Ok(self.0.clone())
    }
}

async fn memory_pair(
    tasks: Tasks,
) -> (
    Device<(WireFactory, StackSend, StackRecv)>,
    Arc<WireGuard>,
    DialEnv,
) {
    let server_address: SocketAddr = "192.0.2.1:51820".parse().unwrap();
    let client_address: SocketAddr = "192.0.2.2:51820".parse().unwrap();
    let (to_server, server_in) = mpsc::unbounded_channel();
    let (to_client, client_in) = mpsc::unbounded_channel();
    let server_wire = Arc::new(MemoryWire {
        incoming: Mutex::new(server_in),
        outgoing: to_client,
        peer: client_address,
    });
    let client_wire = Arc::new(MemoryWire {
        incoming: Mutex::new(client_in),
        outgoing: to_server,
        peer: server_address,
    });
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![SERVER_TUNNEL_IP.into()],
            mtu: 1408,
            gso: false,
        },
        None,
        &test_tasks(),
    );
    wired.stack.serve_tcp_echo(7);

    let server_secret = secret(1);
    let server_public = PublicKey::from(&server_secret);
    let peer = Peer::new(PublicKey::from(&secret(2)))
        .with_allowed_ip(ipnetwork::IpNetwork::new(CLIENT_TUNNEL_IP.into(), 32).unwrap());
    let server = DeviceBuilder::new()
        .with_udp(WireFactory::new(
            Carrier::Session(server_wire),
            Default::default(),
            None,
            Default::default(),
        ))
        .with_ip_pair(wired.send, wired.recv)
        .with_private_key(server_secret)
        .with_peer(peer)
        .build()
        .await
        .unwrap();
    let outbound = client_with(
        &server_address.ip().to_string(),
        server_address.port(),
        &server_public,
        json!({"dialer-proxy": "memory", "persistent-keepalive": 0}),
        tasks,
    );
    (
        server,
        outbound,
        test_env_with(Arc::new(MemoryHop(client_wire))),
    )
}

async fn retire_without_traffic(outbound: &WireGuard) {
    let old = outbound.shared.current().expect("the echo built a tunnel");
    assert_eq!(
        old.stack.active(),
        0,
        "the echo must have released its flow"
    );
    old.touch();

    // Both WireGuard devices are on the in-memory wire, including while time is paused.
    let next_tick = Duration::from_secs(90) + Duration::from_millis(1);
    tokio::time::pause();
    // The first observation sees a changed epoch. One quiet observation after it
    // must still preserve the same tunnel.
    for _ in 0..2 {
        tokio::time::sleep(next_tick).await;
        let current = outbound
            .shared
            .current()
            .expect("retired before two quiet ticks");
        assert!(Arc::ptr_eq(&old, &current));
    }
    tokio::time::sleep(next_tick).await;
    tokio::time::resume();

    assert!(
        old.usable(),
        "the retired tunnel did not fail before its idle check"
    );
    assert!(
        outbound.shared.current().is_none(),
        "the second quiet tick must retire the tunnel"
    );
}

#[tokio::test]
async fn an_idle_tunnel_is_dropped_and_comes_back_on_demand() {
    let tracked = Tracked::new();
    let (_server, outbound, env) = memory_pair(tracked.tasks.clone()).await;
    let target = Address::new(&SERVER_TUNNEL_IP.to_string(), 7);
    echo_in(&env, &*outbound, target.clone(), 16).await;
    retire_without_traffic(&outbound).await;
    assert!(tracked.ended_within(Duration::from_secs(5)).await);
    echo_in(&env, &*outbound, target, 16).await;
    assert!(outbound.shared.current().is_some());
}

#[tokio::test]
async fn retiring_an_idle_tunnel_emits_no_tun_errors() {
    let tracked = Tracked::new();
    let (_server, outbound, env) = memory_pair(tracked.tasks.clone()).await;
    let target = Address::new(&SERVER_TUNNEL_IP.to_string(), 7);
    echo_in(&env, &*outbound, target, 16).await;

    let (errors, _guard) = capture_errors();
    retire_without_traffic(&outbound).await;
    assert!(tracked.ended_within(Duration::from_secs(5)).await);
    let recorded = lock(&errors);
    assert!(
        recorded.is_empty(),
        "retiring an idle tunnel logged errors: {recorded:?}"
    );
}
