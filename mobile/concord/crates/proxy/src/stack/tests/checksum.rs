use std::sync::{Arc, Mutex};

use concord_netstack::wire::{fragment_count, write_fragment};

use super::*;
use crate::stack::egress::StackRecv;

const PORT: u16 = 443;

#[derive(Clone, Default)]
struct Feed {
    packets: Arc<Mutex<Vec<Vec<u8>>>>,
    wake: Arc<Notify>,
}

impl DirectRx for Feed {
    fn open(&mut self) {}
    fn close(&mut self) {}
    fn drain_batches(&mut self, visit: &mut dyn FnMut(&[&[u8]])) {
        let taken = std::mem::take(&mut *lock(&self.packets));
        if !taken.is_empty() {
            let slices: Vec<&[u8]> = taken.iter().map(Vec::as_slice).collect();
            visit(&slices);
        }
    }
    fn try_drain_single(&mut self, _: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        false
    }
    fn wake(&self) -> Arc<Notify> {
        self.wake.clone()
    }
}

enum Entry {
    Channel(StackSend),
    Direct(Feed),
}

impl Entry {
    async fn deliver(&mut self, packet: &[u8]) {
        match self {
            Entry::Channel(send) => send
                .send(Packet::from_bytes(packet.into()).try_into_ip().unwrap())
                .await
                .unwrap(),
            Entry::Direct(feed) => {
                lock(&feed.packets).push(packet.to_vec());
                feed.wake.notify_one();
            }
        }
    }
}

fn config() -> StackConfig {
    StackConfig {
        addrs: vec![ADDR.into(), ADDR6.into()],
        mtu: 1280,
        gso: false,
    }
}

fn peers() -> [(IpAddr, IpAddr); 2] {
    [
        (Ipv4Addr::new(100, 64, 0, 1).into(), ADDR.into()),
        (PEER6.into(), ADDR6.into()),
    ]
}

fn syn(peer: IpAddr, own: IpAddr, from: u16, payload: &[u8]) -> Vec<u8> {
    let packet = tcp_packet(
        SocketAddr::new(peer, from),
        SocketAddr::new(own, PORT),
        1000,
        0,
        FLAG_SYN,
        payload,
    );
    AsRef::<[u8]>::as_ref(&packet).to_vec()
}

fn flip_last(mut packet: Vec<u8>) -> Vec<u8> {
    *packet.last_mut().unwrap() ^= 1;
    packet
}

fn fragmented(packet: &[u8], ident: u32) -> Vec<Vec<u8>> {
    let mtu = if packet[0] >> 4 == 4 {
        20 + 32
    } else {
        48 + 32
    };
    let count = fragment_count(packet, mtu).unwrap();
    assert!(count > 1);
    (0..count)
        .map(|index| {
            let mut frame = vec![0; mtu];
            let len = write_fragment(packet, mtu, ident, index, &mut frame).unwrap();
            frame.truncate(len);
            frame
        })
        .collect()
}

/// The ports the stack answered with a SYN-ACK, up to and including its answer to `last`.
async fn answered_until(recv: &mut StackRecv, last: u16) -> Vec<u16> {
    let mut ports = Vec::new();
    let mut out = Vec::new();
    while !ports.contains(&last) {
        tokio::time::timeout(Duration::from_secs(5), recv.recv_many(&mut out, 8))
            .await
            .expect("an intact SYN was not answered")
            .unwrap();
        for packet in out.drain(..) {
            let view = parse_ip(packet.as_ref()).unwrap();
            let segment = parse_tcp(view.l4).unwrap();
            assert!(segment.has(FLAG_SYN) && segment.has(FLAG_ACK));
            ports.push(segment.dst_port);
        }
    }
    ports
}

/// Sends a corrupted SYN ahead of two intact ones. The second intact one goes only after the
/// first is answered, so anything the corrupted one drew has left the stack by the end.
async fn assert_only_the_intact_are_answered(
    entry: &mut Entry,
    recv: &mut StackRecv,
    corrupted: Vec<Vec<u8>>,
    intact: [Vec<Vec<u8>>; 2],
    ports: [u16; 2],
) {
    let [first, second] = intact;
    for packet in corrupted.iter().chain(&first) {
        entry.deliver(packet).await;
    }
    let mut answered = answered_until(recv, ports[0]).await;
    for packet in &second {
        entry.deliver(packet).await;
    }
    answered.extend(answered_until(recv, ports[1]).await);
    answered.sort_unstable();
    answered.dedup();
    assert_eq!(answered, ports);
}

#[tokio::test]
async fn a_tunnel_stack_drops_a_segment_with_a_bad_checksum() {
    let wired = Stack::start_within(&config(), None, &crate::testing::test_tasks());
    let _accepted = wired.stack.listen_tcp(PORT);
    let (mut entry, mut recv) = (Entry::Channel(wired.send), wired.recv);
    for (peer, own) in peers() {
        assert_only_the_intact_are_answered(
            &mut entry,
            &mut recv,
            vec![flip_last(syn(peer, own, 40_000, b"x"))],
            [
                vec![syn(peer, own, 40_001, b"x")],
                vec![syn(peer, own, 40_002, b"x")],
            ],
            [40_001, 40_002],
        )
        .await;
    }
}

#[tokio::test]
async fn a_direct_receive_stack_drops_a_segment_with_a_bad_checksum() {
    let feed = Feed::default();
    let wired = Stack::start_with_rx(
        &config(),
        &crate::testing::test_tasks(),
        Some(Box::new(feed.clone())),
    );
    let _accepted = wired.stack.listen_tcp(PORT);
    let (mut entry, mut recv) = (Entry::Direct(feed), wired.recv);
    for (peer, own) in peers() {
        assert_only_the_intact_are_answered(
            &mut entry,
            &mut recv,
            vec![flip_last(syn(peer, own, 40_000, b"x"))],
            [
                vec![syn(peer, own, 40_001, b"x")],
                vec![syn(peer, own, 40_002, b"x")],
            ],
            [40_001, 40_002],
        )
        .await;
    }
}

/// The sequence and acknowledgement numbers of the next segment the stack sends to `peer`.
async fn next_to(recv: &mut StackRecv, peer: SocketAddr) -> (u32, u32) {
    let mut out = Vec::new();
    loop {
        tokio::time::timeout(Duration::from_secs(5), recv.recv_many(&mut out, 1))
            .await
            .expect("the stack sent nothing")
            .unwrap();
        for packet in out.drain(..) {
            let view = parse_ip(packet.as_ref()).unwrap();
            let segment = parse_tcp(view.l4).unwrap();
            if SocketAddr::new(view.dst, segment.dst_port) == peer {
                return (segment.seq, segment.ack);
            }
        }
    }
}

async fn assert_reassembled_data_is_checked(
    entry: &mut Entry,
    recv: &mut StackRecv,
    accepted: &mut mpsc::UnboundedReceiver<NetStream>,
    (peer, own): (IpAddr, IpAddr),
) {
    const DATA: u32 = 1001;
    let from = SocketAddr::new(peer, 40_003);
    let segment = |seq, ack, flags, payload: &[u8]| {
        let to = SocketAddr::new(own, PORT);
        AsRef::<[u8]>::as_ref(&tcp_packet(from, to, seq, ack, flags, payload)).to_vec()
    };
    entry.deliver(&segment(DATA - 1, 0, FLAG_SYN, &[])).await;
    let ack = next_to(recv, from).await.0.wrapping_add(1);
    entry.deliver(&segment(DATA, ack, FLAG_ACK, &[])).await;
    let mut stream = tokio::time::timeout(Duration::from_secs(5), accepted.recv())
        .await
        .expect("the connection was not accepted")
        .unwrap();

    let corrupted = flip_last(segment(DATA, ack, FLAG_ACK, &[0xaa; 96]));
    for packet in fragmented(&corrupted, 4) {
        entry.deliver(&packet).await;
    }
    // A segment behind the window is answered with RCV.NXT, after the fragments were handled.
    entry.deliver(&segment(DATA - 1, ack, FLAG_ACK, &[])).await;
    assert_eq!(next_to(recv, from).await.1, DATA);
    let mut byte = [0];
    tokio::select! {
        biased;
        got = stream.read(&mut byte) => panic!("a dropped segment was readable: {got:?}"),
        () = std::future::ready(()) => {}
    }

    let sent: Vec<u8> = (0..96).collect();
    for packet in fragmented(&segment(DATA, ack, FLAG_ACK, &sent), 5) {
        entry.deliver(&packet).await;
    }
    let mut got = vec![0; sent.len()];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut got))
        .await
        .expect("the reassembled payload was not delivered")
        .unwrap();
    assert_eq!(got, sent);
}

#[tokio::test]
async fn a_reassembled_segment_is_checked_against_its_checksum() {
    let wired = Stack::start_within(&config(), None, &crate::testing::test_tasks());
    let mut accepted = wired.stack.listen_tcp(PORT);
    let (mut entry, mut recv) = (Entry::Channel(wired.send), wired.recv);
    for family in peers() {
        assert_reassembled_data_is_checked(&mut entry, &mut recv, &mut accepted, family).await;
    }

    let wired = Stack::start_within(&config(), None, &crate::testing::test_tasks());
    let _accepted = wired.stack.listen_tcp(PORT);
    let (mut entry, mut recv) = (Entry::Channel(wired.send), wired.recv);
    let payload = [7u8; 96];
    for (peer, own) in peers() {
        assert_only_the_intact_are_answered(
            &mut entry,
            &mut recv,
            fragmented(&flip_last(syn(peer, own, 40_000, &payload)), 1),
            [
                fragmented(&syn(peer, own, 40_001, &payload), 2),
                fragmented(&syn(peer, own, 40_002, &payload), 3),
            ],
            [40_001, 40_002],
        )
        .await;
    }
}
