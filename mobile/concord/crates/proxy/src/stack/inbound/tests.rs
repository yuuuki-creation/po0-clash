#![allow(clippy::unwrap_used, reason = "tests assert on fixed packets")]

use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;

use concord_common::mesh::InboundPorts;
use concord_common::{BoxStream, Tasks};
use concord_netstack::wire::{L4Checksum, Parsed, build_udp, parse_packet, parse_udp};
use concord_netstack::{StackConfig as PeerConfig, TcpConfig, TcpStack};
use gotatun::packet::Packet;
use gotatun::tun::IpRecv;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

use super::*;
use crate::stack::{StackConfig, StackRecv, StackSend, Wired};

const NODE_V4: IpAddr = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1));
const NODE_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0xfd7a, 0, 0, 0, 0, 0, 0, 1));
const PEER_V4: IpAddr = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 2));
const PEER_V6: IpAddr = IpAddr::V6(Ipv6Addr::new(0xfd7a, 0, 0, 0, 0, 0, 0, 2));
const OTHER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 7));

enum Seen {
    Tcp(FlowMeta, BoxStream, CancellationToken),
    Udp {
        src: SocketAddr,
        dst: Address,
        payload: Vec<u8>,
        reply: Arc<dyn UdpReply>,
    },
}

struct Assoc {
    seen: mpsc::UnboundedSender<Seen>,
    closed: CancellationToken,
}

impl UdpAssoc for Assoc {
    fn handle(&self, flow: UdpFlow<'_>, payload: UdpPayload<'_>, reply: &Arc<dyn UdpReply>) {
        let _ = self.seen.send(Seen::Udp {
            src: flow.src,
            dst: flow.dst,
            payload: payload.as_slice().to_vec(),
            reply: reply.clone(),
        });
    }

    fn close(&self) {
        self.closed.cancel();
    }
}

struct Handler {
    seen: mpsc::UnboundedSender<Seen>,
    assocs: Mutex<Vec<CancellationToken>>,
}

impl FlowHandler for Handler {
    fn handle_tcp(&self, _: FlowMeta, _: BoxStream) {
        panic!("admitted connections take the fixed path");
    }

    fn handle_udp(&self, _: UdpFlow<'_>, _: UdpPayload<'_>, _: &Arc<dyn UdpReply>) {
        panic!("admitted datagrams take the fixed path");
    }

    fn handle_tcp_fixed(&self, meta: FlowMeta, stream: BoxStream, scope: CancellationToken) {
        let _ = self.seen.send(Seen::Tcp(meta, stream, scope));
    }

    fn open_udp_assoc_fixed(&self) -> Option<Arc<dyn UdpAssoc>> {
        let closed = CancellationToken::new();
        lock(&self.assocs).push(closed.clone());
        Some(Arc::new(Assoc {
            seen: self.seen.clone(),
            closed,
        }))
    }
}

struct Rig {
    stack: Arc<Stack>,
    send: StackSend,
    recv: StackRecv,
    peer: TcpStack,
    handler: Arc<dyn FlowHandler>,
    record: Arc<Handler>,
    seen: mpsc::UnboundedReceiver<Seen>,
    tasks: Tasks,
    driver: crate::stack::StackDriver,
}

fn ports(tcp: &[u16], udp: &[u16]) -> InboundPorts {
    InboundPorts {
        tcp: tcp.iter().copied().collect(),
        udp: udp.iter().copied().collect(),
    }
}

#[derive(Default)]
struct Packets(Vec<Vec<u8>>);

impl concord_netstack::Egress for Packets {
    fn send(&mut self, build: &mut dyn FnMut(&mut [u8]) -> Option<usize>) -> bool {
        let mut buf = vec![0; 2048];
        if let Some(len) = build(&mut buf) {
            buf.truncate(len);
            self.0.push(buf);
        }
        true
    }
}

impl Rig {
    fn new() -> Self {
        let tasks = crate::testing::test_tasks();
        let Wired {
            stack,
            send,
            recv,
            driver,
            ..
        } = Stack::start_within(
            &StackConfig {
                addrs: vec![NODE_V4, NODE_V6],
                mtu: 1280,
                gso: false,
            },
            None,
            &tasks,
        );
        let (tx, seen) = mpsc::unbounded_channel();
        let record = Arc::new(Handler {
            seen: tx,
            assocs: Mutex::new(Vec::new()),
        });
        Rig {
            stack,
            send,
            recv,
            peer: TcpStack::new(PeerConfig {
                tcp: TcpConfig {
                    mtu: 1280,
                    ..TcpConfig::default()
                },
                ..PeerConfig::default()
            }),
            handler: record.clone(),
            record,
            seen,
            tasks,
            driver,
        }
    }

    fn admit(&self, tcp: &[u16], udp: &[u16]) {
        drop(self.stack.admit_inbound(&ports(tcp, udp), &self.handler));
    }

    fn feed(&self, packet: &[u8]) {
        self.send.offer(Packet::copy_from(packet));
    }

    /// What the stack sends within `wait`, as raw IP packets.
    async fn sent(&mut self, wait: Duration) -> Vec<Vec<u8>> {
        let mut pool = gotatun::packet::PacketBufPool::new(64);
        let mut out = Vec::new();
        let deadline = tokio::time::Instant::now() + wait;
        while let Ok(Ok(packets)) =
            tokio::time::timeout_at(deadline, self.recv.recv(&mut pool)).await
        {
            out.extend(packets.map(|packet| packet.into_bytes().as_ref().to_vec()));
            if !out.is_empty() {
                break;
            }
        }
        out
    }

    fn give_peer(&mut self, packets: &[Vec<u8>]) {
        let mut replies = Packets::default();
        for packet in packets {
            let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
                continue;
            };
            self.peer
                .input(view.src, view.dst, view.l4, &mut replies, |_, _| {
                    Admit::Reject
                });
        }
        self.peer.poll(&mut replies);
        for packet in replies.0 {
            self.feed(&packet);
        }
    }

    fn peer_out(&mut self) -> Vec<Vec<u8>> {
        let mut out = Packets::default();
        self.peer.poll(&mut out);
        out.0
    }

    fn connect(&mut self, from: SocketAddr, to: SocketAddr) -> NetStream {
        self.peer
            .connect(from, to, concord_netstack::Congestion::default())
            .unwrap()
    }

    /// Runs both stacks against each other until neither has anything left to say.
    async fn exchange(&mut self) {
        for _ in 0..32 {
            for packet in self.peer_out() {
                self.feed(&packet);
            }
            let sent = self.sent(Duration::from_millis(30)).await;
            if sent.is_empty() {
                return;
            }
            self.give_peer(&sent);
        }
    }

    async fn delivered_tcp(&mut self) -> Option<(FlowMeta, BoxStream, CancellationToken)> {
        match tokio::time::timeout(Duration::from_millis(300), self.seen.recv()).await {
            Ok(Some(Seen::Tcp(meta, stream, scope))) => Some((meta, stream, scope)),
            _ => None,
        }
    }

    async fn delivered_udp(&mut self) -> Option<(SocketAddr, Address, Vec<u8>, Arc<dyn UdpReply>)> {
        match tokio::time::timeout(Duration::from_millis(300), self.seen.recv()).await {
            Ok(Some(Seen::Udp {
                src,
                dst,
                payload,
                reply,
            })) => Some((src, dst, payload, reply)),
            _ => None,
        }
    }

    fn datagram(&self, from: SocketAddr, to: SocketAddr, payload: &[u8]) {
        let mut buf = vec![0; 1500];
        let len = build_udp(&mut buf, from, to, payload, L4Checksum::Full).unwrap();
        self.feed(&buf[..len]);
    }
}

fn at(ip: IpAddr, port: u16) -> SocketAddr {
    SocketAddr::new(ip, port)
}

fn loopback_v4(port: u16) -> Address {
    Address::Socket(at(Ipv4Addr::LOCALHOST.into(), port))
}

fn loopback_v6(port: u16) -> Address {
    Address::Socket(at(Ipv6Addr::LOCALHOST.into(), port))
}

async fn connects(rig: &mut Rig, peer: SocketAddr, to: SocketAddr) -> Option<FlowMeta> {
    let _stream = rig.connect(peer, to);
    rig.exchange().await;
    rig.delivered_tcp().await.map(|(meta, ..)| meta)
}

#[tokio::test]
async fn a_stack_told_nothing_admits_nothing() {
    let mut rig = Rig::new();
    assert!(
        connects(&mut rig, at(PEER_V4, 40000), at(NODE_V4, 22))
            .await
            .is_none()
    );
    rig.datagram(at(PEER_V4, 40000), at(NODE_V4, 53), b"q");
    assert!(rig.delivered_udp().await.is_none());
}

#[tokio::test]
async fn a_listed_tcp_port_leads_to_the_same_port_of_loopback() {
    let mut rig = Rig::new();
    rig.admit(&[22], &[]);
    let meta = connects(&mut rig, at(PEER_V4, 40000), at(NODE_V4, 22))
        .await
        .unwrap();
    assert_eq!(meta.dst, loopback_v4(22));
    assert_eq!(meta.src, at(PEER_V4, 40000));
    assert_eq!(meta.inbound.kind, InboundKind::Tailscale);
    let meta = connects(&mut rig, at(PEER_V6, 40001), at(NODE_V6, 22))
        .await
        .unwrap();
    assert_eq!(meta.dst, loopback_v6(22));
}

#[tokio::test]
async fn only_the_listed_port_and_protocol_of_the_stacks_own_address_is_admitted() {
    let mut rig = Rig::new();
    rig.admit(&[22], &[53]);
    assert!(
        connects(&mut rig, at(PEER_V4, 40000), at(NODE_V4, 23))
            .await
            .is_none()
    );
    assert!(
        connects(&mut rig, at(PEER_V4, 40001), at(NODE_V4, 53))
            .await
            .is_none()
    );
    assert!(
        connects(&mut rig, at(PEER_V4, 40002), at(OTHER, 22))
            .await
            .is_none()
    );
    for (to, why) in [
        (at(NODE_V4, 22), "a TCP port"),
        (at(NODE_V4, 54), "an unlisted port"),
        (at(OTHER, 53), "another address"),
    ] {
        rig.datagram(at(PEER_V4, 40000), to, b"q");
        assert!(rig.delivered_udp().await.is_none(), "{why}");
    }
}

#[tokio::test]
async fn nothing_from_the_stacks_own_address_is_admitted() {
    let mut rig = Rig::new();
    rig.admit(&[], &[53]);
    rig.datagram(at(NODE_V4, 40000), at(NODE_V4, 53), b"q");
    assert!(rig.delivered_udp().await.is_none());
}

#[tokio::test]
async fn a_listed_udp_port_is_answered_from_the_address_the_peer_sent_to() {
    let mut rig = Rig::new();
    rig.admit(&[], &[53]);
    for (peer, node, target) in [
        (at(PEER_V4, 40000), at(NODE_V4, 53), loopback_v4(53)),
        (at(PEER_V6, 40000), at(NODE_V6, 53), loopback_v6(53)),
    ] {
        rig.datagram(peer, node, b"ask");
        let (src, dst, payload, reply) = rig.delivered_udp().await.unwrap();
        assert_eq!(
            (src, dst.clone(), payload.as_slice()),
            (peer, target, &b"ask"[..])
        );
        reply.write_back(b"told", &dst).await.unwrap();
        let sent = rig.sent(Duration::from_secs(1)).await;
        let Ok(Parsed::Packet(view)) = parse_packet(&sent[0]) else {
            panic!("a whole packet");
        };
        let udp = parse_udp(&view).unwrap();
        assert_eq!(at(view.src, udp.src_port), node);
        assert_eq!(at(view.dst, udp.dst_port), peer);
        assert_eq!(udp.payload, b"told");
    }
}

#[tokio::test]
async fn a_handshake_begun_under_a_removed_entry_is_reset() {
    let mut rig = Rig::new();
    rig.admit(&[22], &[]);
    let mut stream = rig.connect(at(PEER_V4, 40000), at(NODE_V4, 22));
    for packet in rig.peer_out() {
        rig.feed(&packet);
    }
    let syn_ack = rig.sent(Duration::from_secs(1)).await;
    assert!(!syn_ack.is_empty());
    rig.admit(&[], &[]);
    rig.admit(&[22], &[]);
    rig.give_peer(&syn_ack);
    rig.exchange().await;
    assert!(rig.delivered_tcp().await.is_none());
    let read = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut [0; 8])).await;
    let error = read.expect("the peer hears back").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
}

#[tokio::test]
async fn removing_a_port_cancels_what_it_admitted_and_nothing_else() {
    let mut rig = Rig::new();
    rig.admit(&[22, 80], &[]);
    let _a = rig.connect(at(PEER_V4, 40000), at(NODE_V4, 22));
    rig.exchange().await;
    let (_, _ssh, ssh) = rig.delivered_tcp().await.unwrap();
    let _b = rig.connect(at(PEER_V4, 40001), at(NODE_V4, 80));
    rig.exchange().await;
    let (_, _web, web) = rig.delivered_tcp().await.unwrap();

    let retired = rig.stack.admit_inbound(&ports(&[80], &[]), &rig.handler);
    assert!(
        !ssh.is_cancelled(),
        "ended when the retirement drops, outside the caller's locks"
    );
    drop(retired);
    assert!(ssh.is_cancelled());
    assert!(!web.is_cancelled());
    assert!(
        connects(&mut rig, at(PEER_V4, 40002), at(NODE_V4, 22))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn removing_a_udp_port_closes_its_association_and_a_new_listing_opens_another() {
    let rig = Rig::new();
    rig.admit(&[], &[53, 123]);
    rig.admit(&[], &[123]);
    let closed: Vec<bool> = lock(&rig.record.assocs)
        .iter()
        .map(CancellationToken::is_cancelled)
        .collect();
    assert_eq!(closed, [true, false]);
    rig.admit(&[], &[53, 123]);
    assert_eq!(lock(&rig.record.assocs).len(), 3);
    assert!(!lock(&rig.record.assocs)[2].is_cancelled());
}

#[tokio::test]
async fn a_stopped_stack_ends_what_it_admitted_and_admits_no_more() {
    let mut rig = Rig::new();
    rig.admit(&[22], &[53]);
    let _a = rig.connect(at(PEER_V4, 40000), at(NODE_V4, 22));
    rig.exchange().await;
    let (_, _stream, scope) = rig.delivered_tcp().await.unwrap();
    rig.driver.stop();
    rig.driver.wait_exited().await;
    assert!(scope.is_cancelled());
    assert!(lock(&rig.record.assocs)[0].is_cancelled());
    rig.admit(&[22], &[53]);
    assert!(lock(&rig.record.assocs)[1].is_cancelled());
    let _ = &rig.tasks;
}

#[tokio::test]
async fn an_outbound_socket_skips_admitted_udp_ports() {
    let rig = Rig::new();
    lock(&rig.stack.inner).next_port = 40000;
    rig.admit(&[], &[40000, 40001]);
    let socket = rig.stack.bind_udp().unwrap();
    assert_eq!(socket.port, 40002);
}

#[tokio::test]
async fn a_table_covering_the_ephemeral_range_refuses_outbound_sockets() {
    let rig = Rig::new();
    let all: Vec<u16> = (crate::stack::EPHEMERAL_START..=crate::stack::EPHEMERAL_END).collect();
    rig.admit(&[], &all);
    let error = rig.stack.bind_udp().err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
    rig.admit(&[], &[]);
    assert!(rig.stack.bind_udp().is_ok());
}

#[tokio::test]
async fn a_dropped_write_back_withdraws_its_waiter() {
    struct Unwoken;
    #[allow(
        clippy::manual_noop_waker,
        reason = "the test counts who holds the waker"
    )]
    impl std::task::Wake for Unwoken {
        fn wake(self: Arc<Self>) {}
    }

    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec!["10.9.0.1".parse().unwrap()],
            mtu: 1400,
            gso: false,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let reply = super::Reply {
        stack: Arc::downgrade(&wired.stack),
        node: "10.9.0.1:53".parse().unwrap(),
        peer: "10.9.0.2:4000".parse().unwrap(),
    };
    let from = Address::new("10.9.0.1", 53);
    let noop = &mut Context::from_waker(std::task::Waker::noop());
    let full = (0..4096).any(|_| reply.poll_write_back(noop, &[0; 1024], &from).is_pending());
    assert!(full);
    let waiter = Arc::new(Unwoken);
    let waker = std::task::Waker::from(waiter.clone());
    let mut write = reply.write_back(b"waits", &from);
    assert!(
        write
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    assert!(Arc::strong_count(&waiter) > 2);
    drop((write, waker));
    assert_eq!(Arc::strong_count(&waiter), 1);
}
