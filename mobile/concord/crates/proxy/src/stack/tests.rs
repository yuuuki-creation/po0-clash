#![allow(clippy::unwrap_used, reason = "tests assert on fixed packets")]
#![allow(clippy::disallowed_methods, reason = "loopback sockets in stack tests")]

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use concord_netstack::wire::{
    FLAG_ACK, FLAG_SYN, L4Checksum, PROTO_ICMP, PROTO_ICMPV6, TcpHeader, TcpOptions, emit_ip,
    emit_tcp, finish, parse_ip, parse_tcp, pseudo_header, sum_bytes,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;

mod checksum;

const ADDR: Ipv4Addr = Ipv4Addr::new(100, 64, 0, 2);
const ADDR6: Ipv6Addr = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 2);
const PEER6: Ipv6Addr = Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 1);
const NEIGHBOR_SOLICITATION: u8 = 135;

fn icmp(src: IpAddr, dst: IpAddr, kind: u8) -> Packet {
    let (proto, header) = if src.is_ipv4() {
        (PROTO_ICMP, 20)
    } else {
        (PROTO_ICMPV6, 40)
    };
    let mut raw = vec![0u8; header + 12];
    emit_ip(&mut raw, src, dst, proto, 12).unwrap();
    let body = &mut raw[header..];
    body.copy_from_slice(&[kind, 0, 0, 0, 0, 7, 0, 1, 1, 2, 3, 4]);
    let pseudo = if src.is_ipv4() {
        0
    } else {
        pseudo_header(src, dst, proto, 12)
    };
    let sum = finish(sum_bytes(pseudo, body));
    body[2..4].copy_from_slice(&sum.to_be_bytes());
    Packet::from_bytes(raw.as_slice().into())
}

fn tcp_packet(
    src: SocketAddr,
    dst: SocketAddr,
    seq: u32,
    ack: u32,
    flags: u8,
    payload: &[u8],
) -> Packet {
    tcp_packet_with_options(src, dst, seq, ack, flags, &TcpOptions::default(), payload)
}

fn tcp_packet_with_options(
    src: SocketAddr,
    dst: SocketAddr,
    seq: u32,
    ack: u32,
    flags: u8,
    options: &TcpOptions,
    payload: &[u8],
) -> Packet {
    let mut raw = vec![0u8; 80 + payload.len()];
    let header = TcpHeader {
        src,
        dst,
        seq,
        ack,
        flags,
        window: 65_535,
    };
    let len = emit_tcp(
        &mut raw,
        &header,
        options,
        payload.len(),
        L4Checksum::Full,
        |dst_body| {
            dst_body.copy_from_slice(payload);
            Some(())
        },
    )
    .unwrap();
    raw.truncate(len);
    Packet::from_bytes(raw.as_slice().into())
}

#[tokio::test]
async fn a_stopped_stack_ends_its_listeners() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let mut accepted = wired.stack.listen_tcp(1);
    wired.driver.stop();
    let ended = tokio::time::timeout(Duration::from_secs(5), accepted.recv()).await;
    assert!(matches!(ended, Ok(None)));
}

fn unwired() -> Wired {
    Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        None,
        &crate::testing::test_tasks(),
    )
}

async fn stop(driver: &StackDriver) {
    driver.stop();
    driver.wait_exited().await;
}

fn peer_at(port: u16) -> SocketAddr {
    SocketAddr::new(Ipv4Addr::new(100, 64, 0, 1).into(), port)
}

#[tokio::test]
async fn a_stopped_stack_refuses_a_udp_send_it_has_room_for() {
    let wired = unwired();
    let port = wired.stack.bind_udp().unwrap();
    let cx = &mut Context::from_waker(Waker::noop());
    let before = port.poll_send_with(cx, None, b"x", peer_at(53));
    assert!(matches!(before, Poll::Ready(Ok(()))));
    stop(&wired.driver).await;
    let Poll::Ready(Err(err)) = port.poll_send_with(cx, None, b"x", peer_at(53)) else {
        panic!("a stopped stack took a datagram");
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_udp_receive_parked_when_the_stack_stops_fails() {
    let wired = unwired();
    let port = wired.stack.bind_udp().unwrap();
    let cx = &mut Context::from_waker(Waker::noop());
    let mut buf = [0; 16];
    assert!(port.poll_recv_from(cx, &mut buf).is_pending());
    stop(&wired.driver).await;
    let Poll::Ready(Err(err)) = port.poll_recv_from(cx, &mut buf) else {
        panic!("the receive waits on a stopped stack");
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_stopped_stack_delivers_no_queued_datagram() {
    let wired = unwired();
    let port = wired.stack.bind_udp().unwrap();
    {
        let mut inner = lock(&wired.stack.inner);
        let slot = inner.udp.get_mut(&port.port).unwrap();
        let data = b"queued".to_vec();
        slot.queued_bytes += datagram_cost(&data);
        slot.queue.push_back((peer_at(53), data));
    }
    stop(&wired.driver).await;
    let cx = &mut Context::from_waker(Waker::noop());
    let Poll::Ready(Err(err)) = port.poll_recv_from(cx, &mut [0; 16]) else {
        panic!("a stopped stack delivered a datagram");
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_stopped_stack_opens_no_tcp_connection() {
    let wired = unwired();
    stop(&wired.driver).await;
    let Err(err) = wired.stack.connect_tcp(peer_at(80), Congestion::default()) else {
        panic!("a stopped stack opened a connection");
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_stopped_stack_binds_no_udp_port() {
    let wired = unwired();
    stop(&wired.driver).await;
    let Err(err) = wired.stack.bind_udp() else {
        panic!("a stopped stack bound a port");
    };
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn a_listener_opened_on_a_stopped_stack_is_already_over() {
    let wired = unwired();
    stop(&wired.driver).await;
    let mut accepted = wired.stack.listen_tcp(1);
    assert!(matches!(
        accepted.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    ));
}

#[tokio::test]
async fn answers_pings_to_its_own_addresses_only() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into(), ADDR6.into()],
            mtu: 1280,
            gso: false,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let (mut send, mut recv) = (wired.send, wired.recv);
    let peer = IpAddr::from(Ipv4Addr::new(100, 64, 0, 1));
    let peer6 = IpAddr::from(PEER6);
    for (src, dst, kind) in [
        (peer, Ipv4Addr::new(100, 64, 0, 9).into(), 8),
        (
            peer6,
            Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 9).into(),
            128,
        ),
        (peer6, ADDR6.into(), NEIGHBOR_SOLICITATION),
        (peer, ADDR.into(), 8),
        (peer6, ADDR6.into(), 128),
    ] {
        send.send(icmp(src, dst, kind).try_into_ip().unwrap())
            .await
            .unwrap();
    }
    let mut out = Vec::new();
    while out.len() < 2 {
        recv.recv_many(&mut out, 8).await.unwrap();
    }
    let replies: Vec<_> = out
        .iter()
        .map(|reply| {
            let view = parse_ip(reply).unwrap();
            (view.src, view.dst, view.l4[0])
        })
        .collect();
    assert_eq!(
        replies,
        [
            (IpAddr::from(ADDR), peer, 0),
            (IpAddr::from(ADDR6), peer6, 129)
        ]
    );
}

#[tokio::test]
async fn multiple_tcp_segments_reach_an_attached_socket_in_order() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let peer: SocketAddr = "100.64.0.1:8080".parse().unwrap();
    let mut conn = wired
        .stack
        .connect_tcp(peer, Congestion::default())
        .unwrap();
    let (mut send, mut recv) = (wired.send, wired.recv);
    let mut out = Vec::new();
    recv.recv_many(&mut out, 4).await.unwrap();
    let syn_ip = parse_ip(&out[0]).unwrap();
    let syn = parse_tcp(syn_ip.l4).unwrap();
    let local = SocketAddr::new(syn_ip.src, syn.src_port);
    let peer_iss = 10_000u32;
    send.send(
        tcp_packet(
            peer,
            local,
            peer_iss,
            syn.seq.wrapping_add(1),
            FLAG_SYN | FLAG_ACK,
            &[],
        )
        .try_into_ip()
        .unwrap(),
    )
    .await
    .unwrap();
    std::future::poll_fn(|cx| conn.poll_established(cx))
        .await
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (client, accepted) = tokio::join!(
        TcpStream::connect(listener.local_addr().unwrap()),
        listener.accept(),
    );
    let mut client = client.unwrap();
    let (socket, _) = accepted.unwrap();
    let attached = conn
        .direct()
        .unwrap()
        .attach_owned(&mut Some(socket.into()))
        .unwrap();

    let mut expected = Vec::new();
    let mut seq = peer_iss.wrapping_add(1);
    let mut batch = Vec::new();
    for index in 0..8u8 {
        let chunk = vec![index.wrapping_add(1); 1000];
        expected.extend_from_slice(&chunk);
        batch.push(tcp_packet(
            peer,
            local,
            seq,
            syn.seq.wrapping_add(1),
            FLAG_ACK,
            &chunk,
        ));
        seq = seq.wrapping_add(chunk.len() as u32);
    }
    for packet in batch {
        send.send(packet.try_into_ip().unwrap()).await.unwrap();
    }

    let mut received = vec![0u8; expected.len()];
    tokio::time::timeout(Duration::from_secs(2), client.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, expected);
    tokio::time::timeout(Duration::from_secs(2), async {
        while attached.moved().0 < expected.len() as u64 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(attached.moved().0, expected.len() as u64);
}

#[tokio::test]
async fn gso_enabled_stack_emits_segmented_tcp_frames_and_disabled_stack_stays_at_mtu() {
    for gso in [true, false] {
        let wired = Stack::start_within(
            &StackConfig {
                addrs: vec![ADDR.into()],
                mtu: 1280,
                gso,
            },
            None,
            &crate::testing::test_tasks(),
        );
        let peer: SocketAddr = "100.64.0.1:8082".parse().unwrap();
        let mut conn = wired
            .stack
            .connect_tcp(peer, Congestion::default())
            .unwrap();
        let (mut send, mut recv) = (wired.send, wired.recv);
        let mut out = Vec::new();
        recv.recv_many_gso(&mut out, 4).await.unwrap();
        let syn_ip = parse_ip(&out[0].packet).unwrap();
        let syn = parse_tcp(syn_ip.l4).unwrap();
        let local = SocketAddr::new(syn_ip.src, syn.src_port);
        let peer_iss = 30_000u32;
        send.send(
            tcp_packet(
                peer,
                local,
                peer_iss,
                syn.seq.wrapping_add(1),
                FLAG_SYN | FLAG_ACK,
                &[],
            )
            .try_into_ip()
            .unwrap(),
        )
        .await
        .unwrap();
        std::future::poll_fn(|cx| conn.poll_established(cx))
            .await
            .unwrap();

        let payload = vec![0xab; 16 * 1024];
        conn.write_all(&payload).await.unwrap();

        let mut frames = Vec::new();
        let mut data_bytes = 0usize;
        while data_bytes < 4 * 1024 {
            let mut batch = Vec::new();
            tokio::time::timeout(Duration::from_secs(2), recv.recv_many_gso(&mut batch, 32))
                .await
                .unwrap()
                .unwrap();
            for frame in batch {
                let ip = parse_ip(&frame.packet).unwrap();
                let seg = parse_tcp(ip.l4).unwrap();
                data_bytes += seg.payload.len();
                frames.push(frame);
            }
        }
        if gso {
            assert!(
                frames
                    .iter()
                    .any(|f| f.gso_size > 0 && f.packet.len() > 1280),
                "expected at least one segmented frame above MTU"
            );
            recv.recycle_gso(&mut frames);
            assert!(frames.is_empty());
        } else {
            assert!(
                frames
                    .iter()
                    .all(|f| f.gso_size == 0 && f.packet.len() <= 1280),
                "expected all frames at or below MTU when GSO is off"
            );
        }
    }
}

#[tokio::test]
async fn small_mss_gso_frames_stay_within_batch_segment_limit() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: true,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let peer: SocketAddr = "100.64.0.1:8083".parse().unwrap();
    let mut conn = wired
        .stack
        .connect_tcp(peer, Congestion::default())
        .unwrap();
    let (mut send, mut recv) = (wired.send, wired.recv);
    let mut out = Vec::new();
    recv.recv_many_gso(&mut out, 4).await.unwrap();
    let syn_ip = parse_ip(&out[0].packet).unwrap();
    let syn = parse_tcp(syn_ip.l4).unwrap();
    let local = SocketAddr::new(syn_ip.src, syn.src_port);
    let peer_iss = 40_000u32;
    let syn_ack_opts = TcpOptions {
        mss: Some(100),
        window_scale: Some(6),
        ..TcpOptions::default()
    };
    send.send(
        tcp_packet_with_options(
            peer,
            local,
            peer_iss,
            syn.seq.wrapping_add(1),
            FLAG_SYN | FLAG_ACK,
            &syn_ack_opts,
            &[],
        )
        .try_into_ip()
        .unwrap(),
    )
    .await
    .unwrap();
    std::future::poll_fn(|cx| conn.poll_established(cx))
        .await
        .unwrap();

    let payload: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8).collect();
    let expected = payload.clone();
    let writer = tokio::spawn(async move {
        conn.write_all(&payload).await.unwrap();
        conn
    });

    let mut received = Vec::with_capacity(expected.len());
    let mut expected_seq = syn.seq.wrapping_add(1);
    let mut gso_frames = 0usize;
    let mut max_segs = 0usize;
    tokio::time::timeout(Duration::from_secs(5), async {
        while received.len() < expected.len() {
            let mut batch = Vec::new();
            recv.recv_many_gso(&mut batch, 32).await.unwrap();
            for frame in &batch {
                let ip = parse_ip(&frame.packet).unwrap();
                let seg = parse_tcp(ip.l4).unwrap();
                if seg.payload.is_empty() {
                    continue;
                }
                if frame.gso_size > 0 {
                    let segs = seg.payload.len().div_ceil(usize::from(frame.gso_size));
                    assert!(
                        segs <= super::GSO_MAX_SEGMENTS,
                        "GSO frame carried {segs} segments (> GSO_MAX_SEGMENTS {}), payload {} gso {}",
                        super::GSO_MAX_SEGMENTS,
                        seg.payload.len(),
                        frame.gso_size
                    );
                    gso_frames += 1;
                    max_segs = max_segs.max(segs);
                }
                if seg.seq == expected_seq {
                    received.extend_from_slice(seg.payload);
                    expected_seq = expected_seq.wrapping_add(seg.payload.len() as u32);
                }
            }
            recv.recycle_gso(&mut batch);
            send.send(
                tcp_packet(
                    peer,
                    local,
                    peer_iss.wrapping_add(1),
                    expected_seq,
                    FLAG_ACK,
                    &[],
                )
                .try_into_ip()
                .unwrap(),
            )
            .await
            .unwrap();
        }
    })
    .await
    .unwrap();
    let _conn = writer.await.unwrap();
    assert!(gso_frames > 0, "expected segmented frames under MSS=100");
    assert!(
        (64..=super::GSO_MAX_SEGMENTS).contains(&max_segs),
        "expected cwnd to reach multi-segment GSO capped at GSO_MAX_SEGMENTS, got max_segs={max_segs}"
    );
    assert_eq!(received, expected);
}

#[tokio::test]
async fn gso_outbound_queues_bound_in_flight_segments() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: true,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let peer: SocketAddr = "100.64.0.1:8084".parse().unwrap();
    let mut conn = wired
        .stack
        .connect_tcp(peer, Congestion::default())
        .unwrap();
    let (mut send, mut recv) = (wired.send, wired.recv);
    let mut out = Vec::new();
    recv.recv_many_gso(&mut out, 4).await.unwrap();
    let syn_ip = parse_ip(&out[0].packet).unwrap();
    let syn = parse_tcp(syn_ip.l4).unwrap();
    let local = SocketAddr::new(syn_ip.src, syn.src_port);
    let peer_iss = 50_000u32;
    let syn_ack_opts = TcpOptions {
        window_scale: Some(8),
        ..TcpOptions::default()
    };
    send.send(
        tcp_packet_with_options(
            peer,
            local,
            peer_iss,
            syn.seq.wrapping_add(1),
            FLAG_SYN | FLAG_ACK,
            &syn_ack_opts,
            &[],
        )
        .try_into_ip()
        .unwrap(),
    )
    .await
    .unwrap();
    std::future::poll_fn(|cx| conn.poll_established(cx))
        .await
        .unwrap();

    let writer = tokio::spawn(async move {
        let chunk = vec![0x5au8; 256 * 1024];
        for _ in 0..24 {
            if conn.write_all(&chunk).await.is_err() {
                break;
            }
        }
        conn
    });

    // Ramp cwnd past 2 MiB so the sender can saturate the outbound GSO queues.
    let mut expected_seq = syn.seq.wrapping_add(1);
    let mut acked = 0usize;
    while acked < 2 << 20 {
        let mut batch = Vec::new();
        recv.recv_many_gso(&mut batch, 32).await.unwrap();
        for frame in &batch {
            let ip = parse_ip(&frame.packet).unwrap();
            let seg = parse_tcp(ip.l4).unwrap();
            if !seg.payload.is_empty() && seg.seq == expected_seq {
                expected_seq = expected_seq.wrapping_add(seg.payload.len() as u32);
                acked += seg.payload.len();
            }
        }
        recv.recycle_gso(&mut batch);
        send.send(
            tcp_packet(
                peer,
                local,
                peer_iss.wrapping_add(1),
                expected_seq,
                FLAG_ACK,
                &[],
            )
            .try_into_ip()
            .unwrap(),
        )
        .await
        .unwrap();
    }

    // Pause draining so the outbound channel and Inner.tx hit their buffer-capacity caps.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ch_units = wired.stack.channel_units.load(Ordering::Acquire);
    let tx_units = lock(&wired.stack.inner).tx.units;
    assert!(
        (1..=OUTBOUND_QUEUE).contains(&ch_units),
        "channel_units {ch_units} should be in 1..={OUTBOUND_QUEUE}"
    );
    assert!(
        tx_units <= egress::MAX_TX_BACKLOG + 64,
        "tx_units {tx_units} exceeded backlog bound"
    );

    // Draining a batch releases channel credits and lets the driver move queued tx frames.
    let mut drained = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), recv.recv_many_gso(&mut drained, 8))
        .await
        .unwrap()
        .unwrap();
    assert!(!drained.is_empty());
    assert!(
        drained.iter().any(|f| f.gso_size > 0),
        "expected GSO frames in saturated queue"
    );
    wired.driver.stop();
    let _ = writer.await;
}

#[tokio::test]
async fn small_payload_gso_frames_are_charged_by_buffer_capacity() {
    let wired = Stack::start_within(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: true,
        },
        None,
        &crate::testing::test_tasks(),
    );
    let (mut send, mut recv) = (wired.send, wired.recv);
    let mut conns = Vec::new();
    let syn_ack_opts = TcpOptions {
        mss: Some(100),
        ..TcpOptions::default()
    };
    // Open 30 flows with small MSS=100 so each 300 B write emits a 3-segment GSO frame backed by
    // a 64 KiB buffer.
    for i in 0..30u16 {
        let peer: SocketAddr = format!("100.64.0.1:{}", 9000 + i).parse().unwrap();
        let mut conn = wired
            .stack
            .connect_tcp(peer, Congestion::default())
            .unwrap();
        let mut out = Vec::new();
        let (local, syn_seq) = loop {
            out.clear();
            recv.recv_many_gso(&mut out, 8).await.unwrap();
            if let Some(found) = out.iter().find_map(|frame| {
                let ip = parse_ip(&frame.packet).ok()?;
                let seg = parse_tcp(ip.l4).ok()?;
                (seg.has(FLAG_SYN) && ip.dst == peer.ip() && seg.dst_port == peer.port())
                    .then_some((SocketAddr::new(ip.src, seg.src_port), seg.seq))
            }) {
                break found;
            }
        };
        send.send(
            tcp_packet_with_options(
                peer,
                local,
                60_000 + u32::from(i) * 100,
                syn_seq.wrapping_add(1),
                FLAG_SYN | FLAG_ACK,
                &syn_ack_opts,
                &[],
            )
            .try_into_ip()
            .unwrap(),
        )
        .await
        .unwrap();
        std::future::poll_fn(|cx| conn.poll_established(cx))
            .await
            .unwrap();
        conns.push(conn);
    }
    // Drain any handshake ACKs before saturating the outbound GSO queues.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let mut flush = Vec::new();
    while tokio::time::timeout(
        Duration::from_millis(10),
        recv.recv_many_gso(&mut flush, 64),
    )
    .await
    .is_ok()
    {
        flush.clear();
    }

    for conn in &mut conns {
        conn.write_all(&[0x3cu8; 300]).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Each 64 KiB GSO buffer charges ceil(65535/1280) = 52 MTU units, so 30 small 3-segment GSO
    // frames cannot all enter the outbound channel (max floor(1024/52) = 19 frames, ~1.19 MiB) or
    // Inner.tx (max 5 frames, ~320 KiB), capping total queued GSO frames at <= 24 (~1.5 MiB).
    let ch_units = wired.stack.channel_units.load(Ordering::Acquire);
    let (tx_frames, tx_units) = {
        let inner = lock(&wired.stack.inner);
        (inner.tx.queue.len(), inner.tx.units)
    };
    assert!(
        (52..=OUTBOUND_QUEUE).contains(&ch_units),
        "channel_units {ch_units} should reflect full 64 KiB buffer capacity up to {OUTBOUND_QUEUE}"
    );
    assert!(
        tx_frames <= 5,
        "Inner.tx held {tx_frames} GSO frames ({tx_units} units), exceeding 5-frame (~320 KiB) cap"
    );
    let mut in_channel = Vec::new();
    tokio::time::timeout(
        Duration::from_secs(2),
        recv.recv_many_gso(&mut in_channel, 64),
    )
    .await
    .unwrap()
    .unwrap();
    let gso_in_channel = in_channel.iter().filter(|f| f.gso_size > 0).count();
    assert!(
        (1..=19).contains(&gso_in_channel),
        "outbound channel held {gso_in_channel} small-payload GSO frames, expected 1..=19 (~1.19 MiB cap)"
    );
    wired.driver.stop();
}

struct CountingRx {
    wake: Arc<Notify>,
    parks: Arc<AtomicUsize>,
    wakeups: Arc<AtomicUsize>,
}

impl DirectRx for CountingRx {
    fn open(&mut self) {}

    fn close(&mut self) {}

    fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}

    fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        false
    }

    fn wake(&self) -> Arc<Notify> {
        self.wake.clone()
    }

    fn prepare_park(&mut self) -> bool {
        self.parks.fetch_add(1, Ordering::SeqCst);
        false
    }

    fn unpark(&mut self) {
        self.wakeups.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test(start_paused = true)]
async fn an_idle_stack_without_tcp_timers_stays_parked() {
    let wake = Arc::new(Notify::new());
    let parks = Arc::new(AtomicUsize::new(0));
    let wakeups = Arc::new(AtomicUsize::new(0));
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &crate::testing::test_tasks(),
        Some(Box::new(CountingRx {
            wake: wake.clone(),
            parks: parks.clone(),
            wakeups: wakeups.clone(),
        })),
    );
    yield_until(|| parks.load(Ordering::SeqCst) > 0).await;
    let parked = wakeups.load(Ordering::SeqCst);

    tokio::time::sleep(Duration::from_secs(4 * 60 * 60)).await;
    assert_eq!(wakeups.load(Ordering::SeqCst), parked);

    wake.notify_one();
    yield_until(|| wakeups.load(Ordering::SeqCst) > parked).await;
    drop(wired);
}

/// Lets the driver run without moving the paused clock.
async fn yield_until(done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the driver never got there");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn try_inline_rx_never_blocks_on_lock_and_serializes_with_rx_return_teardown() {
    use std::sync::{atomic::AtomicUsize, mpsc as std_mpsc};

    struct BlockingDirectRx {
        wake: Arc<Notify>,
        entered: std_mpsc::SyncSender<()>,
        release: Arc<Mutex<std_mpsc::Receiver<()>>>,
        closed: Arc<AtomicBool>,
        inline_calls: Arc<AtomicUsize>,
    }

    impl DirectRx for BlockingDirectRx {
        fn open(&mut self) {}
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            assert!(
                !self.closed.load(Ordering::SeqCst),
                "inline RX ran after DirectRx::close()"
            );
            self.inline_calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.entered.send(());
            let _ = lock(&self.release).recv_timeout(Duration::from_secs(5));
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let (entered_tx, entered_rx) = std_mpsc::sync_channel(1);
    let (release_tx, release_rx) = std_mpsc::sync_channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let inline_calls = Arc::new(AtomicUsize::new(0));
    let rx = Box::new(BlockingDirectRx {
        wake: Arc::new(Notify::new()),
        entered: entered_tx,
        release: Arc::new(Mutex::new(release_rx)),
        closed: closed.clone(),
        inline_calls: inline_calls.clone(),
    });
    let tasks = crate::testing::test_tasks();
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &tasks,
        Some(rx),
    );

    {
        let _guard = lock(&wired.stack.inner);
        let stack = wired.stack.clone();
        let res = std::thread::spawn(move || stack.try_inline_rx())
            .join()
            .unwrap();
        assert!(!res);
        assert_eq!(inline_calls.load(Ordering::SeqCst), 0);
    }

    let stack_for_inline = wired.stack.clone();
    let calls_for_inline = inline_calls.clone();
    let inline_thread = std::thread::spawn(move || {
        loop {
            let before = calls_for_inline.load(Ordering::SeqCst);
            let consumed = stack_for_inline.try_inline_rx();
            if calls_for_inline.load(Ordering::SeqCst) > before {
                return consumed;
            }
            std::thread::yield_now();
        }
    });
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("inline RX did not enter try_drain_single within timeout");

    wired.driver.stop();
    let mut rx_return = wired.rx_return;
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        rx_return.try_recv().is_err(),
        "rx_return must not deliver DirectRx while an inline drain is still in flight"
    );
    assert!(
        !closed.load(Ordering::SeqCst),
        "DirectRx::close() must not run while an inline drain holds stack.inner"
    );

    release_tx.send(()).unwrap();
    assert!(!inline_thread.join().unwrap());
    assert_eq!(inline_calls.load(Ordering::SeqCst), 1);

    let returned = tokio::time::timeout(Duration::from_secs(2), rx_return)
        .await
        .unwrap()
        .unwrap();
    assert!(returned.is_some());
    assert!(closed.load(Ordering::SeqCst));

    assert!(!wired.stack.try_inline_rx());
    assert_eq!(inline_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn dropped_driver_future_closes_direct_rx_and_revokes_inline() {
    struct CloseTracker {
        wake: Arc<Notify>,
        closed: Arc<AtomicBool>,
        inline_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl DirectRx for CloseTracker {
        fn open(&mut self) {}
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            self.inline_calls.fetch_add(1, Ordering::SeqCst);
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let closed = Arc::new(AtomicBool::new(false));
    let inline_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (kept_stack, mut rx_return) = rt.block_on(async {
        let tasks = crate::testing::test_tasks();
        let wired = Stack::start_with_rx(
            &StackConfig {
                addrs: vec![ADDR.into()],
                mtu: 1280,
                gso: false,
            },
            &tasks,
            Some(Box::new(CloseTracker {
                wake: Arc::new(Notify::new()),
                closed: closed.clone(),
                inline_calls: inline_calls.clone(),
            })),
        );
        tokio::task::yield_now().await;
        (wired.stack, wired.rx_return)
    });
    drop(rt);
    assert!(closed.load(Ordering::SeqCst));
    assert!(rx_return.try_recv().unwrap().is_some());
    assert!(!kept_stack.try_inline_rx());
    assert_eq!(inline_calls.load(Ordering::SeqCst), 0);
}

#[test]
fn unpolled_driver_future_drop_closes_direct_rx_and_marks_finished() {
    struct UnpolledTracker {
        wake: Arc<Notify>,
        closed: Arc<AtomicBool>,
        inline_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl DirectRx for UnpolledTracker {
        fn open(&mut self) {}
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            self.inline_calls.fetch_add(1, Ordering::SeqCst);
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let closed = Arc::new(AtomicBool::new(false));
    let inline_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Return WITHOUT yielding so the spawned driver task is never polled even once.
    let (kept_stack, driver, mut rx_return) = rt.block_on(async {
        let tasks = crate::testing::test_tasks();
        let wired = Stack::start_with_rx(
            &StackConfig {
                addrs: vec![ADDR.into()],
                mtu: 1280,
                gso: false,
            },
            &tasks,
            Some(Box::new(UnpolledTracker {
                wake: Arc::new(Notify::new()),
                closed: closed.clone(),
                inline_calls: inline_calls.clone(),
            })),
        );
        (wired.stack, wired.driver, wired.rx_return)
    });
    assert!(!closed.load(Ordering::SeqCst));
    assert!(!driver.is_finished());

    drop(rt);
    assert!(
        closed.load(Ordering::SeqCst),
        "dropping an unpolled driver future must still close DirectRx"
    );
    assert!(
        driver.is_finished(),
        "dropping an unpolled driver future must publish finished after close/return"
    );
    assert!(rx_return.try_recv().unwrap().is_some());
    assert!(!kept_stack.try_inline_rx());
    assert_eq!(inline_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_while_driver_draining_closes_and_returns_only_after_drain_exits() {
    use std::sync::mpsc as std_mpsc;

    struct PausingDrainRx {
        wake: Arc<Notify>,
        entered: std_mpsc::SyncSender<()>,
        release: Arc<Mutex<std_mpsc::Receiver<()>>>,
        closed: Arc<AtomicBool>,
    }

    impl DirectRx for PausingDrainRx {
        fn open(&mut self) {}
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {
            let _ = self.entered.try_send(());
            let _ = lock(&self.release).recv_timeout(Duration::from_secs(5));
        }
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let (entered_tx, entered_rx) = std_mpsc::sync_channel(1);
    let (release_tx, release_rx) = std_mpsc::sync_channel(1);
    let closed = Arc::new(AtomicBool::new(false));
    let tasks = crate::testing::test_tasks();
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &tasks,
        Some(Box::new(PausingDrainRx {
            wake: Arc::new(Notify::new()),
            entered: entered_tx,
            release: Arc::new(Mutex::new(release_rx)),
            closed: closed.clone(),
        })),
    );
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("driver did not enter drain_batches within timeout");

    wired.driver.stop();
    let mut rx_return = wired.rx_return;
    assert!(
        !wired.driver.wait_finished(Duration::from_millis(50)).await,
        "wait_finished must time out while driver is still inside drain_batches"
    );
    assert!(rx_return.try_recv().is_err());
    assert!(!closed.load(Ordering::SeqCst));
    assert!(!wired.driver.is_finished());

    release_tx.send(()).unwrap();
    assert!(
        wired.driver.wait_finished(Duration::from_secs(2)).await,
        "wait_finished must resolve once drain_batches exits and Stopped::drop runs"
    );
    assert!(closed.load(Ordering::SeqCst));
    assert!(wired.driver.is_finished());
    assert!(rx_return.try_recv().unwrap().is_some());
    assert!(!wired.stack.try_inline_rx());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drain_panic_loses_the_direct_source_and_errs_rx_return() {
    use std::sync::mpsc as std_mpsc;

    struct PanickingDrainRx {
        wake: Arc<Notify>,
        entered: std_mpsc::SyncSender<()>,
    }

    impl DirectRx for PanickingDrainRx {
        fn open(&mut self) {}
        fn close(&mut self) {}
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {
            let _ = self.entered.try_send(());
            panic!("simulated DirectRx panic during drain_batches");
        }
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let (entered_tx, entered_rx) = std_mpsc::sync_channel(1);
    let tasks = crate::testing::test_tasks();
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &tasks,
        Some(Box::new(PanickingDrainRx {
            wake: Arc::new(Notify::new()),
            entered: entered_tx,
        })),
    );
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("driver did not enter panicking drain_batches");

    assert!(wired.driver.wait_finished(Duration::from_secs(2)).await);
    assert!(wired.driver.is_finished());
    let mut rx_return = wired.rx_return;
    assert!(
        matches!(
            rx_return.try_recv(),
            Err(oneshot::error::TryRecvError::Closed)
        ),
        "rx_return must be closed when drain_batches unwinds and drops return_tx"
    );
    assert!(!wired.stack.try_inline_rx());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_rx_return_still_closes_the_direct_source() {
    struct CloseTracker {
        wake: Arc<Notify>,
        closed: Arc<AtomicBool>,
    }

    impl DirectRx for CloseTracker {
        fn open(&mut self) {}
        fn close(&mut self) {
            self.closed.store(true, Ordering::SeqCst);
        }
        fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}
        fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
            false
        }
        fn wake(&self) -> Arc<Notify> {
            self.wake.clone()
        }
    }

    let closed = Arc::new(AtomicBool::new(false));
    let tasks = crate::testing::test_tasks();
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &tasks,
        Some(Box::new(CloseTracker {
            wake: Arc::new(Notify::new()),
            closed: closed.clone(),
        })),
    );
    drop(wired.rx_return);

    wired.driver.stop();
    assert!(wired.driver.wait_finished(Duration::from_secs(2)).await);
    assert!(closed.load(Ordering::SeqCst));
    assert!(wired.driver.is_finished());
    assert!(!wired.stack.try_inline_rx());
}

struct QueueRx {
    wake: Arc<Notify>,
    queue: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl DirectRx for QueueRx {
    fn open(&mut self) {}

    fn close(&mut self) {}

    fn drain_batches(&mut self, visit: &mut dyn FnMut(&[&[u8]])) {
        let packets = std::mem::take(&mut *self.queue.lock().unwrap());
        if !packets.is_empty() {
            let slices: Vec<&[u8]> = packets.iter().map(Vec::as_slice).collect();
            visit(&slices);
        }
    }

    fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        false
    }

    fn wake(&self) -> Arc<Notify> {
        self.wake.clone()
    }
}

#[tokio::test]
async fn a_packet_too_big_through_the_direct_source_shrinks_the_tcp_segments() {
    let wake = Arc::new(Notify::new());
    let queue = Arc::new(Mutex::new(Vec::new()));
    let feed = |packet: &[u8]| {
        queue.lock().unwrap().push(packet.to_vec());
        wake.notify_one();
    };
    let wired = Stack::start_with_rx(
        &StackConfig {
            addrs: vec![ADDR.into()],
            mtu: 1280,
            gso: false,
        },
        &crate::testing::test_tasks(),
        Some(Box::new(QueueRx {
            wake: wake.clone(),
            queue: queue.clone(),
        })),
    );
    let mut recv = wired.recv;
    let mut out = Vec::new();
    let peer: SocketAddr = "100.64.0.1:9000".parse().unwrap();
    let mut conn = wired
        .stack
        .connect_tcp(peer, Congestion::default())
        .unwrap();
    recv.recv_many(&mut out, 8).await.unwrap();
    let ip = parse_ip(&out[0]).unwrap();
    let syn = parse_tcp(ip.l4).unwrap();
    assert!(syn.has(FLAG_SYN));
    let local = SocketAddr::new(ip.src, syn.src_port);
    let syn_ack = tcp_packet_with_options(
        peer,
        local,
        70_000,
        syn.seq.wrapping_add(1),
        FLAG_SYN | FLAG_ACK,
        &TcpOptions {
            mss: Some(1240),
            ..TcpOptions::default()
        },
        &[],
    );
    feed(&syn_ack);
    std::future::poll_fn(|cx| conn.poll_established(cx))
        .await
        .unwrap();

    conn.write_all(&[7u8; 4000]).await.unwrap();
    let first = loop {
        out.clear();
        recv.recv_many(&mut out, 8).await.unwrap();
        if let Some(data) = out.iter().find(|packet| {
            parse_ip(packet)
                .is_ok_and(|ip| parse_tcp(ip.l4).is_ok_and(|seg| !seg.payload.is_empty()))
        }) {
            break data.to_vec();
        }
    };
    assert_eq!(first.len(), 1280);
    let mut ptb = vec![0; concord_netstack::icmp::PACKET_TOO_BIG_MAX];
    let len = concord_netstack::icmp::build_packet_too_big(&mut ptb, &first, 1000).unwrap();
    feed(&ptb[..len]);
    let first_seq = parse_tcp(parse_ip(&first).unwrap().l4).unwrap().seq;
    let resent = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            out.clear();
            recv.recv_many(&mut out, 8).await.unwrap();
            if let Some(packet) = out.iter().find(|packet| {
                parse_ip(packet)
                    .is_ok_and(|ip| parse_tcp(ip.l4).is_ok_and(|seg| seg.seq == first_seq))
            }) {
                break packet.len();
            }
        }
    })
    .await
    .expect("the stack never resent the segment the Packet Too Big quoted");
    assert_eq!(resent, 1000);
    wired.driver.stop();
}
