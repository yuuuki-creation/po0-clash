use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::super::*;
use super::Sent;
use crate::stream::NetStream;
use crate::wire::{
    FLAG_ACK, FLAG_RST, FLAG_SYN, L4Checksum, Parsed, TcpHeader, TcpOptions, emit_tcp,
    ip_header_len, parse_packet, parse_tcp,
};

const PEER_ISS: u32 = 999;
const DATA: u32 = PEER_ISS + 1;

#[derive(Clone, Copy)]
struct Peer {
    local: SocketAddr,
    remote: SocketAddr,
    ack: u32,
}

fn families() -> [Peer; 2] {
    [
        ("10.0.0.2:443", "10.0.0.1:40000"),
        ("[fd00::2]:443", "[fd00::1]:40000"),
    ]
    .map(|(local, remote)| Peer {
        local: local.parse().unwrap(),
        remote: remote.parse().unwrap(),
        ack: 0,
    })
}

impl Peer {
    fn packet(&self, flags: u8, seq: u32, payload: &[u8]) -> Vec<u8> {
        let header = TcpHeader {
            src: self.remote,
            dst: self.local,
            seq,
            ack: self.ack,
            flags,
            window: 65_535,
        };
        let options = TcpOptions {
            mss: (flags & FLAG_SYN != 0).then_some(1400),
            timestamp: Some((1, 0)),
            ..TcpOptions::default()
        };
        let mut packet = vec![0; 128 + payload.len()];
        let len = emit_tcp(
            &mut packet,
            &header,
            &options,
            payload.len(),
            L4Checksum::Full,
            |body| {
                body.copy_from_slice(payload);
                Some(())
            },
        )
        .unwrap();
        packet.truncate(len);
        packet
    }

    /// One flipped bit in the checksum field, and one in the last byte of the segment.
    fn corruptions(&self, packet: &[u8]) -> [Vec<u8>; 2] {
        [ip_header_len(self.local.ip()) + 16, packet.len() - 1].map(|at| {
            let mut bad = packet.to_vec();
            bad[at] ^= 1;
            bad
        })
    }
}

fn verifying() -> TcpStack {
    TcpStack::new(StackConfig {
        verify_tcp_checksum: true,
        ..StackConfig::default()
    })
}

fn input(stack: &mut TcpStack, out: &mut Sent, packet: &[u8], admit: Admit) -> TcpInput {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("invalid peer packet");
    };
    stack.input(view.src, view.dst, view.l4, out, |_, _| admit)
}

fn establish(stack: &mut TcpStack, out: &mut Sent, peer: &mut Peer) -> NetStream {
    let syn = peer.packet(FLAG_SYN, PEER_ISS, &[]);
    assert_eq!(input(stack, out, &syn, Admit::Accept(1)), TcpInput::Opened);
    stack.poll(out);
    let syn_ack = out.0.pop().unwrap();
    let Ok(Parsed::Packet(view)) = parse_packet(&syn_ack) else {
        panic!("invalid SYN-ACK");
    };
    peer.ack = parse_tcp(view.l4).unwrap().seq.wrapping_add(1);
    let ack = peer.packet(FLAG_ACK, DATA, &[]);
    assert_eq!(input(stack, out, &ack, Admit::Reject), TcpInput::Handled);
    stack.poll(out);
    out.0.clear();
    stack.take_accepted().unwrap().stream
}

fn rcv_nxt(stack: &TcpStack) -> u32 {
    stack.slots[0].conn.as_deref().unwrap().tcb.rcv_nxt().0
}

async fn read(stream: &mut NetStream, len: usize) -> Vec<u8> {
    let mut got = vec![0; len];
    tokio::time::timeout(Duration::from_secs(1), stream.read_exact(&mut got))
        .await
        .expect("the payload was not delivered")
        .unwrap();
    got
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn segments_with_a_valid_checksum_are_delivered_as_sent() {
    for mut peer in families() {
        let (mut stack, mut out) = (verifying(), Sent::default());
        let mut stream = establish(&mut stack, &mut out, &mut peer);
        let mut seq = DATA;
        for len in [1usize, 2, 1199, 1200] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let data = peer.packet(FLAG_ACK, seq, &payload);
            assert_eq!(
                input(&mut stack, &mut out, &data, Admit::Reject),
                TcpInput::Handled
            );
            stack.poll(&mut out);
            assert_eq!(read(&mut stream, len).await, payload);
            seq += len as u32;
            assert_eq!(rcv_nxt(&stack), seq);
        }
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_segment_with_a_bad_checksum_is_neither_delivered_nor_acknowledged() {
    for family in families() {
        for which in 0..2 {
            let mut peer = family;
            let (mut stack, mut out) = (verifying(), Sent::default());
            let mut stream = establish(&mut stack, &mut out, &mut peer);
            let good = peer.packet(FLAG_ACK, DATA, b"payload");
            let bad = &peer.corruptions(&good)[which];
            assert_eq!(
                input(&mut stack, &mut out, bad, Admit::Reject),
                TcpInput::Dropped(DropReason::Checksum)
            );
            stack.poll(&mut out);
            tokio::time::advance(Duration::from_millis(300)).await;
            stack.poll(&mut out);
            assert!(out.0.is_empty(), "a dropped segment drew a reply");
            assert_eq!(rcv_nxt(&stack), DATA);
            let mut byte = [0];
            tokio::select! {
                biased;
                got = stream.read(&mut byte) => panic!("a dropped segment was readable: {got:?}"),
                () = std::future::ready(()) => {}
            }

            assert_eq!(
                input(&mut stack, &mut out, &good, Admit::Reject),
                TcpInput::Handled
            );
            stack.poll(&mut out);
            assert_eq!(read(&mut stream, 7).await, b"payload");
            assert_eq!(rcv_nxt(&stack), DATA + 7);
        }
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_bad_checksum_opens_no_connection_and_draws_no_reset() {
    for mut peer in families() {
        peer.ack = 7;
        let cases = [
            (FLAG_SYN, Admit::Accept(1), TcpInput::Opened),
            (FLAG_SYN, Admit::Reject, TcpInput::Reset),
            (FLAG_ACK, Admit::Reject, TcpInput::Reset),
        ];
        for (flags, admit, answer) in cases {
            let good = peer.packet(flags, PEER_ISS, &[]);
            for bad in peer.corruptions(&good) {
                let (mut stack, mut out) = (verifying(), Sent::default());
                assert_eq!(
                    input(&mut stack, &mut out, &bad, admit),
                    TcpInput::Dropped(DropReason::Checksum)
                );
                stack.poll(&mut out);
                assert_eq!(stack.len(), 0);
                assert!(stack.take_accepted().is_none());
                assert!(out.0.is_empty(), "a dropped segment drew a reply");

                assert_eq!(input(&mut stack, &mut out, &good, admit), answer);
                stack.poll(&mut out);
                assert!(!out.0.is_empty(), "the intact segment is answered");
            }
        }
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_reset_with_a_bad_checksum_leaves_the_connection_open() {
    for family in families() {
        for which in 0..2 {
            let mut peer = family;
            let (mut stack, mut out) = (verifying(), Sent::default());
            let mut stream = establish(&mut stack, &mut out, &mut peer);
            let reset = peer.packet(FLAG_RST | FLAG_ACK, DATA, &[]);
            let bad = &peer.corruptions(&reset)[which];
            assert_eq!(
                input(&mut stack, &mut out, bad, Admit::Reject),
                TcpInput::Dropped(DropReason::Checksum)
            );
            stack.poll(&mut out);
            assert_eq!(stack.len(), 1);
            let data = peer.packet(FLAG_ACK, DATA, b"still open");
            input(&mut stack, &mut out, &data, Admit::Reject);
            stack.poll(&mut out);
            assert_eq!(read(&mut stream, 10).await, b"still open");
            out.0.clear();
            stream.write_all(b"and sending").await.unwrap();
            stack.poll(&mut out);
            assert!(out.0.iter().any(|packet| {
                let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
                    return false;
                };
                parse_tcp(view.l4).is_ok_and(|seg| seg.payload == b"and sending")
            }));

            let reset = peer.packet(FLAG_RST | FLAG_ACK, DATA + 10, &[]);
            input(&mut stack, &mut out, &reset, Admit::Reject);
            stack.poll(&mut out);
            let mut byte = [0];
            let ended = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut byte))
                .await
                .expect("the intact reset did not end the connection");
            assert!(!matches!(ended, Ok(1..)));
        }
    }
}
