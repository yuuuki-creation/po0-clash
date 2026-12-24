use futures_util::FutureExt;

use super::zero_window::{from_peer, segment};
use super::*;
use crate::wire::{FLAG_ACK, FLAG_RST, TcpSegment};

const MSS: usize = 1460;

/// An established connection this side opened; returns its first unsent sequence and the peer's.
fn established(stack: &mut TcpStack, out: &mut Wire) -> (NetStream, u32, u32) {
    let (local, remote) = addrs();
    let stream = stack.connect(local, remote, Congestion::Cubic).unwrap();
    stack.poll(out);
    let start = segment(&out.packets.pop().unwrap()).seq.wrapping_add(1);
    let peer = 1000;
    let header = TcpHeader {
        src: remote,
        dst: local,
        seq: peer - 1,
        ack: start,
        flags: FLAG_SYN | FLAG_ACK,
        window: 65_535,
    };
    let options = TcpOptions {
        mss: Some(MSS as u16),
        ..TcpOptions::default()
    };
    let mut packet = vec![0; 128];
    let len = emit_tcp(&mut packet, &header, &options, 0, L4Checksum::Full, |_| {
        Some(())
    })
    .unwrap();
    let Ok(Parsed::Packet(view)) = parse_packet(&packet[..len]) else {
        panic!("invalid SYN-ACK");
    };
    stack.input(view.src, view.dst, view.l4, out, |_, _| Admit::Reject);
    stack.poll(out);
    out.packets.clear();
    (stream, start, peer)
}

/// Sends `len` bytes from the peer at `seq` in segments of at most one MSS, the last with `flags`.
fn send_from_peer(
    stack: &mut TcpStack,
    out: &mut Wire,
    start: u32,
    seq: u32,
    len: usize,
    flags: u8,
) {
    let (local, remote) = addrs();
    let data = pattern(len, 4);
    let mut at = 0;
    while at < len {
        let end = (at + MSS).min(len);
        let last = end == len;
        from_peer(
            stack,
            out,
            TcpHeader {
                src: remote,
                dst: local,
                seq: seq.wrapping_add(at as u32),
                ack: start,
                flags: FLAG_ACK | if last { flags } else { 0 },
                window: 65_535,
            },
            &data[at..end],
        );
        at = end;
    }
}

/// The ACK number and window of the last segment sent, if any was.
fn last_ack(stack: &mut TcpStack, out: &mut Wire) -> Option<(u32, u16)> {
    stack.poll(out);
    let packet = out.packets.pop()?;
    out.packets.clear();
    let ack = segment(&packet);
    Some((ack.ack, ack.window))
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_closed_receive_window_takes_no_more_payload() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (_unread, start, peer) = established(&mut stack, &mut out);
    let (local, remote) = addrs();
    let mut next = peer;
    let mut window = u16::MAX;
    // A peer that ignores the window sends at RCV.NXT, which every ACK repeats.
    for _ in 0..200 {
        from_peer(
            &mut stack,
            &mut out,
            TcpHeader {
                src: remote,
                dst: local,
                seq: next,
                ack: start,
                flags: FLAG_ACK,
                window: 65_535,
            },
            &pattern(MSS, 1),
        );
        if let Some(ack) = last_ack(&mut stack, &mut out) {
            (next, window) = ack;
        }
    }
    let taken = next.wrapping_sub(peer) as usize;
    assert!(
        taken <= StackConfig::default().tcp.recv_buffer,
        "took {taken} bytes past a closed window"
    );
    assert_eq!(window, 0, "the unread buffer closed the window");

    from_peer(
        &mut stack,
        &mut out,
        TcpHeader {
            src: remote,
            dst: local,
            seq: next,
            ack: start,
            flags: FLAG_ACK,
            window: 65_535,
        },
        &[1],
    );
    assert_eq!(
        last_ack(&mut stack, &mut out),
        Some((next, 0)),
        "a zero-window probe is answered, not taken"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn consuming_a_full_window_publishes_room_without_transmit_space() {
    let mut config = StackConfig::default();
    config.tcp.recv_buffer = 4 * MSS;
    let mut stack = TcpStack::new(config);
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let next = peer + 4 * MSS as u32;
    send_from_peer(&mut stack, &mut out, start, peer, 4 * MSS, 0);
    assert_eq!(last_ack(&mut stack, &mut out), Some((next, 0)));

    let mut consumed = vec![0; MSS];
    stream.read_exact(&mut consumed).await.unwrap();
    out.limit = Some(0);
    stack.poll(&mut out);
    assert!(out.packets.is_empty());
    send_from_peer(&mut stack, &mut out, start, next, MSS, 0);

    out.limit = None;
    assert_eq!(last_ack(&mut stack, &mut out), Some((next + MSS as u32, 0)));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn data_output_uses_the_published_window_when_a_read_is_below_the_update_threshold() {
    let mut config = StackConfig::default();
    config.tcp.recv_buffer = 4 * MSS;
    let mut stack = TcpStack::new(config);
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    send_from_peer(&mut stack, &mut out, start, peer, MSS, 0);
    assert_eq!(
        last_ack(&mut stack, &mut out),
        Some((peer + MSS as u32, (3 * MSS) as u16))
    );

    stream.read_exact(&mut vec![0; MSS]).await.unwrap();
    stream.write_all(b"reply").await.unwrap();
    stack.poll(&mut out);
    let packet = out.packets.pop().unwrap();
    let reply = segment(&packet);
    assert_eq!(reply.payload, b"reply");
    assert_eq!(reply.window, (3 * MSS) as u16);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn consuming_a_full_window_after_fin_still_schedules_a_window_update() {
    let mut config = StackConfig::default();
    config.tcp.recv_buffer = 4 * MSS;
    let mut stack = TcpStack::new(config);
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let ack = peer + (4 * MSS) as u32 + 1;
    send_from_peer(&mut stack, &mut out, start, peer, 4 * MSS, FLAG_FIN);
    assert_eq!(last_ack(&mut stack, &mut out), Some((ack, 0)));
    stream.read_exact(&mut vec![0; MSS]).await.unwrap();
    assert_eq!(last_ack(&mut stack, &mut out), Some((ack, MSS as u16 - 1)));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn passive_scaled_window_publishes_its_capacity_before_the_first_data() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (local, remote) = addrs();
    let peer = 1000;
    let syn = TcpHeader {
        src: remote,
        dst: local,
        seq: peer - 1,
        ack: 0,
        flags: FLAG_SYN,
        window: 65_535,
    };
    let options = TcpOptions {
        window_scale: Some(0),
        mss: Some(MSS as u16),
        ..TcpOptions::default()
    };
    let mut packet = [0; 128];
    let len = emit_tcp(&mut packet, &syn, &options, 0, L4Checksum::Full, |_| {
        Some(())
    })
    .unwrap();
    let Ok(Parsed::Packet(view)) = parse_packet(&packet[..len]) else {
        panic!("invalid SYN");
    };
    stack.input(view.src, view.dst, view.l4, &mut out, |_, _| {
        Admit::Accept(0)
    });
    stack.poll(&mut out);
    let handshake = out.packets.pop().unwrap();
    let syn_ack = segment(&handshake);
    assert_eq!(syn_ack.window, 65_535);

    send_from_peer(
        &mut stack,
        &mut out,
        syn_ack.seq.wrapping_add(1),
        peer,
        65_536,
        0,
    );
    assert_eq!(last_ack(&mut stack, &mut out), Some((peer + 65_536, 0)));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_ack_for_unsent_data_in_fin_wait_1_drops_the_whole_segment() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let (local, remote) = addrs();
    stream.shutdown().await.unwrap();
    stack.poll(&mut out);
    let fin = out.packets.pop().unwrap();
    assert!(segment(&fin).has(FLAG_FIN));
    out.packets.clear();
    let snd_nxt = start.wrapping_add(1);

    from_peer(
        &mut stack,
        &mut out,
        TcpHeader {
            src: remote,
            dst: local,
            seq: peer,
            ack: snd_nxt.wrapping_add(100),
            flags: FLAG_ACK | FLAG_FIN,
            window: 65_535,
        },
        &pattern(10, 2),
    );
    assert_eq!(
        last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
        Some(peer),
        "RCV.NXT moves past neither the payload nor the FIN"
    );
    let mut buf = [0; 16];
    assert!(
        stream.read(&mut buf).now_or_never().is_none(),
        "no data or EOF reaches the application"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_ack_for_unsent_data_in_established_drops_the_payload_too() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let (local, remote) = addrs();
    from_peer(
        &mut stack,
        &mut out,
        TcpHeader {
            src: remote,
            dst: local,
            seq: peer,
            ack: start.wrapping_add(100),
            flags: FLAG_ACK,
            window: 65_535,
        },
        &pattern(10, 3),
    );
    assert_eq!(
        last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
        Some(peer)
    );
    let mut buf = [0; 16];
    assert!(stream.read(&mut buf).now_or_never().is_none());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_fin_past_the_window_is_not_kept_for_later() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    send_from_peer(&mut stack, &mut out, start, peer, 65_435, 0);
    // 100 bytes of window left; 110 bytes and a FIN arrive.
    send_from_peer(
        &mut stack,
        &mut out,
        start,
        peer.wrapping_add(65_435),
        110,
        FLAG_FIN,
    );
    let (edge, _) = last_ack(&mut stack, &mut out).unwrap();
    assert_eq!(edge, peer.wrapping_add(65_535));

    let mut read = vec![0; 65_535];
    stream.read_exact(&mut read).await.unwrap();
    stack.poll(&mut out);
    out.packets.clear();
    send_from_peer(&mut stack, &mut out, start, edge, 10, 0);
    let mut rest = [0; 10];
    stream.read_exact(&mut rest).await.unwrap();
    let mut more = [0; 1];
    assert!(
        stream.read(&mut more).now_or_never().is_none(),
        "the FIN was outside the window and has not been sent again"
    );
}

/// Fills the window exactly with the last 100 bytes carrying a FIN, so the FIN sits on the right
/// edge. sing-tun keeps it with its payload whether that payload is in order or behind a hole
/// (`stack_go_tcp_input.go:619-624`, `:645`).
async fn a_fin_on_the_right_edge(out_of_order: bool) {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let edge = peer.wrapping_add(65_535);
    let (before, hole) = if out_of_order {
        (65_335, 100)
    } else {
        (65_435, 0)
    };
    send_from_peer(&mut stack, &mut out, start, peer, before, 0);
    send_from_peer(
        &mut stack,
        &mut out,
        start,
        peer.wrapping_add(65_435),
        100,
        FLAG_FIN,
    );
    if hole > 0 {
        assert_eq!(
            last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
            Some(peer.wrapping_add(before as u32))
        );
        send_from_peer(
            &mut stack,
            &mut out,
            start,
            peer.wrapping_add(before as u32),
            hole,
            0,
        );
    }
    assert_eq!(
        last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
        Some(edge.wrapping_add(1))
    );
    let mut read = vec![0; 65_535];
    stream.read_exact(&mut read).await.unwrap();
    let mut more = [0; 1];
    assert_eq!(stream.read(&mut more).await.unwrap(), 0);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_fin_on_the_right_edge_in_order_is_taken() {
    a_fin_on_the_right_edge(false).await;
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_fin_on_the_right_edge_behind_a_hole_is_kept_with_its_payload() {
    a_fin_on_the_right_edge(true).await;
}

/// A FIN with no payload is kept out of order only strictly inside the window
/// (`stack_go_tcp_input.go:609`).
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_bare_fin_on_the_right_edge_behind_a_hole_is_not_kept() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    let edge = peer.wrapping_add(65_535);
    send_from_peer(&mut stack, &mut out, start, peer, 65_335, 0);
    let (local, remote) = addrs();
    from_peer(
        &mut stack,
        &mut out,
        TcpHeader {
            src: remote,
            dst: local,
            seq: edge,
            ack: start,
            flags: FLAG_ACK | FLAG_FIN,
            window: 65_535,
        },
        &[],
    );
    send_from_peer(
        &mut stack,
        &mut out,
        start,
        peer.wrapping_add(65_335),
        200,
        0,
    );
    assert_eq!(
        last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
        Some(edge)
    );
    let mut read = vec![0; 65_535];
    stream.read_exact(&mut read).await.unwrap();
    let mut more = [0; 1];
    assert!(stream.read(&mut more).now_or_never().is_none());
}

/// An in-order FIN is taken as soon as the payload before it is, before segments held out of
/// order are joined (`stack_go_tcp_input.go:619-625`), even when one of those runs past it.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_in_order_fin_is_taken_before_held_segments_join() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, start, peer) = established(&mut stack, &mut out);
    send_from_peer(&mut stack, &mut out, start, peer.wrapping_add(50), 100, 0);
    send_from_peer(&mut stack, &mut out, start, peer, 100, FLAG_FIN);
    assert_eq!(
        last_ack(&mut stack, &mut out).map(|(ack, _)| ack),
        Some(peer.wrapping_add(101))
    );
    let mut read = [0; 100];
    stream.read_exact(&mut read).await.unwrap();
    let mut more = [0; 1];
    assert_eq!(stream.read(&mut more).await.unwrap(), 0);
}

/// A SYN-ACK waiting for its ACK; returns the sequence that ACK should carry and the peer's.
fn half_open(stack: &mut TcpStack, out: &mut Wire, timestamp: Option<u32>) -> (u32, u32) {
    let (local, remote) = addrs();
    let peer = 1000;
    let syn = TcpHeader {
        src: remote,
        dst: local,
        seq: peer - 1,
        ack: 0,
        flags: FLAG_SYN,
        window: 65_535,
    };
    let options = TcpOptions {
        mss: Some(MSS as u16),
        sack_permitted: true,
        timestamp: timestamp.map(|value| (value, 0)),
        ..TcpOptions::default()
    };
    let mut packet = [0; 128];
    let len = emit_tcp(&mut packet, &syn, &options, 0, L4Checksum::Full, |_| {
        Some(())
    })
    .unwrap();
    let Ok(Parsed::Packet(view)) = parse_packet(&packet[..len]) else {
        panic!("invalid SYN");
    };
    stack.input(view.src, view.dst, view.l4, out, |_, _| Admit::Accept(0));
    stack.poll(out);
    let syn_ack = out.packets.pop().unwrap();
    out.packets.clear();
    (segment(&syn_ack).seq.wrapping_add(1), peer)
}

fn handshake_ack(stack: &mut TcpStack, out: &mut Wire, seq: u32, ack: u32) -> Vec<u8> {
    let (local, remote) = addrs();
    from_peer(
        stack,
        out,
        TcpHeader {
            src: remote,
            dst: local,
            seq,
            ack,
            flags: FLAG_ACK,
            window: 65_535,
        },
        &[],
    );
    stack.poll(out);
    let flags = out.packets.iter().map(|p| segment(p).flags).collect();
    out.packets.clear();
    flags
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_handshake_ack_past_the_syn_ack_is_only_acknowledged() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (expected, peer) = half_open(&mut stack, &mut out, None);

    let answered = handshake_ack(&mut stack, &mut out, peer, expected.wrapping_add(100));
    assert_eq!(answered, [FLAG_ACK]);

    assert!(handshake_ack(&mut stack, &mut out, peer, expected).is_empty());
    assert!(stack.take_accepted().is_some());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_handshake_ack_short_of_the_syn_ack_resets_the_connection() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (expected, peer) = half_open(&mut stack, &mut out, None);

    let answered = handshake_ack(&mut stack, &mut out, peer, expected.wrapping_sub(1));
    assert_eq!(answered, [FLAG_RST | FLAG_ACK]);
    assert!(stack.is_empty());
}

fn stamped(stack: &mut TcpStack, out: &mut Wire, seq: u32, ack: u32, value: u32, data: &[u8]) {
    flagged(stack, out, FLAG_ACK, (seq, ack), value, data);
}

fn flagged(
    stack: &mut TcpStack,
    out: &mut Wire,
    flags: u8,
    (seq, ack): (u32, u32),
    value: u32,
    data: &[u8],
) {
    let (local, remote) = addrs();
    let header = TcpHeader {
        src: remote,
        dst: local,
        seq,
        ack,
        flags,
        window: 65_535,
    };
    let options = TcpOptions {
        timestamp: Some((value, 0)),
        ..TcpOptions::default()
    };
    let mut packet = [0; 256];
    let len = emit_tcp(
        &mut packet,
        &header,
        &options,
        data.len(),
        L4Checksum::Full,
        |body| {
            body.copy_from_slice(data);
            Some(())
        },
    )
    .unwrap();
    let Ok(Parsed::Packet(view)) = parse_packet(&packet[..len]) else {
        panic!("invalid peer packet");
    };
    stack.input(view.src, view.dst, view.l4, out, |_, _| Admit::Reject);
}

/// The ACK number and echoed timestamp of the last segment sent.
fn last_echo(stack: &mut TcpStack, out: &mut Wire) -> (u32, u32) {
    stack.poll(out);
    let packet = out.packets.pop().unwrap();
    out.packets.clear();
    let sent = segment(&packet);
    (sent.ack, sent.options.timestamp.unwrap().1)
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_segment_with_an_older_timestamp_is_refused_and_echo_follows_the_acked_edge() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (ack, peer) = half_open(&mut stack, &mut out, Some(100));
    stamped(&mut stack, &mut out, peer, ack, 100, b"abcd");
    assert_eq!(last_echo(&mut stack, &mut out), (peer + 4, 100));

    stamped(&mut stack, &mut out, peer + 4, ack, 50, b"efgh");
    assert_eq!(last_echo(&mut stack, &mut out), (peer + 4, 100));

    stamped(&mut stack, &mut out, peer + 4, ack, 110, b"efgh");
    stamped(&mut stack, &mut out, peer + 8, ack, 120, b"ijkl");
    assert_eq!(last_echo(&mut stack, &mut out), (peer + 12, 110));
}

/// An established connection whose peer sends timestamps and takes SACK.
fn accepted(stack: &mut TcpStack, out: &mut Wire) -> (NetStream, u32, u32) {
    let (ack, peer) = half_open(stack, out, Some(100));
    stamped(stack, out, peer, ack, 100, b"");
    (stack.take_accepted().unwrap().stream, ack, peer)
}

/// The SACK blocks of the last segment sent.
fn last_blocks(stack: &mut TcpStack, out: &mut Wire) -> Vec<(u32, u32)> {
    stack.poll(out);
    let packet = out.packets.pop().unwrap();
    out.packets.clear();
    let options: TcpSegment<'_> = segment(&packet);
    options.options.sack_blocks().to_vec()
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_handshake_ack_half_the_sequence_space_off_is_behind() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (expected, peer) = half_open(&mut stack, &mut out, None);

    let answered = handshake_ack(&mut stack, &mut out, peer, expected.wrapping_add(1 << 31));
    assert_eq!(answered, [FLAG_RST | FLAG_ACK]);
    assert!(stack.is_empty());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_ack_half_the_sequence_space_off_is_an_old_one() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (_stream, ack, peer) = accepted(&mut stack, &mut out);

    stamped(
        &mut stack,
        &mut out,
        peer,
        ack.wrapping_add(1 << 31),
        100,
        b"abcd",
    );
    assert_eq!(last_echo(&mut stack, &mut out).0, peer + 4);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_segment_received_before_is_reported_whatever_refuses_it() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (_stream, ack, peer) = accepted(&mut stack, &mut out);
    stamped(&mut stack, &mut out, peer, ack, 100, b"abcd");
    stack.poll(&mut out);
    stamped(&mut stack, &mut out, peer + 4, ack, 120, b"efgh");
    stack.poll(&mut out);

    stamped(&mut stack, &mut out, peer, ack, 100, b"abcd");
    assert_eq!(last_blocks(&mut stack, &mut out), [(peer, peer + 4)]);

    stamped(&mut stack, &mut out, peer + 16, ack, 120, b"qrst");
    stack.poll(&mut out);
    stamped(&mut stack, &mut out, peer + 18, ack, 120, b"stuv");
    assert_eq!(
        last_blocks(&mut stack, &mut out),
        [(peer + 18, peer + 20), (peer + 16, peer + 22)]
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn time_wait_answers_only_a_fin_and_goes_on_any_reset() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (mut stream, ack, peer) = accepted(&mut stack, &mut out);
    stream.shutdown().await.unwrap();
    stack.poll(&mut out);
    let after_fin = ack.wrapping_add(1);
    stamped(&mut stack, &mut out, peer, after_fin, 110, b"");
    flagged(
        &mut stack,
        &mut out,
        FLAG_FIN | FLAG_ACK,
        (peer, after_fin),
        120,
        b"",
    );
    stack.poll(&mut out);
    out.packets.clear();

    stamped(&mut stack, &mut out, peer + 1, after_fin, 50, b"");
    stamped(&mut stack, &mut out, peer + 1, after_fin, 130, b"late");
    stack.poll(&mut out);
    assert!(out.packets.is_empty());

    flagged(
        &mut stack,
        &mut out,
        FLAG_FIN | FLAG_ACK,
        (peer, after_fin),
        120,
        b"",
    );
    assert_eq!(last_echo(&mut stack, &mut out).0, peer + 1);

    flagged(
        &mut stack,
        &mut out,
        FLAG_RST,
        (peer + 500, after_fin),
        130,
        b"",
    );
    stack.poll(&mut out);
    assert!(stack.is_empty());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_timestamp_is_taken_from_a_segment_without_an_ack() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (_stream, ack, peer) = accepted(&mut stack, &mut out);
    stamped(&mut stack, &mut out, peer, ack, 100, b"abcd");
    stack.poll(&mut out);

    flagged(&mut stack, &mut out, 0, (peer + 4, ack), 120, b"");
    stamped(&mut stack, &mut out, peer + 4, ack, 110, b"efgh");
    assert_eq!(last_echo(&mut stack, &mut out), (peer + 4, 120));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn data_right_behind_a_syn_ack_gives_its_timestamp() {
    let mut stack = TcpStack::new(StackConfig::default());
    let mut out = Wire::default();
    let (local, remote) = addrs();
    let _stream = stack.connect(local, remote, Congestion::Cubic).unwrap();
    stack.poll(&mut out);
    let start = segment(&out.packets.pop().unwrap()).seq.wrapping_add(1);
    let peer = 1000;

    flagged(
        &mut stack,
        &mut out,
        FLAG_SYN | FLAG_ACK,
        (peer - 1, start),
        500,
        b"",
    );
    stamped(&mut stack, &mut out, peer, start, 600, b"abcd");
    assert_eq!(last_echo(&mut stack, &mut out), (peer + 4, 600));
}

#[tokio::test(flavor = "current_thread")]
async fn a_new_syn_leaves_the_old_connection_to_finish_writing_its_socket() {
    use concord_common::DirectIo;
    use std::task::{Context, Poll};

    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut stream = link
        .client
        .connect(client_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let (near, mut far) = small_buffer_pair(4096).await;
    let mut filler = 0;
    loop {
        let before = filler;
        while let Ok(sent) = socket2::SockRef::from(&near).send(&[0; 4096]) {
            filler += sent;
        }
        if filler == before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut attached = stream.attach_owned(&mut Some(near.into())).unwrap();
    far.shutdown().await.unwrap();
    run_for(&mut link, Duration::from_millis(100)).await;
    let up = pattern(48_000, 9);
    server.write_all(&up).await.unwrap();
    server.shutdown().await.unwrap();
    let server_fin = |link: &Link| {
        link.delivered.iter().find_map(|(to_server, packet)| {
            let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
                return None;
            };
            let seg = parse_tcp(view.l4).ok()?;
            (!to_server && seg.has(FLAG_FIN)).then_some(seg.seq + seg.payload.len() as u32)
        })
    };
    drive(&mut link, |l| server_fin(l).is_some(), 10).await;
    let fin = server_fin(&link).unwrap();
    assert!(
        attached.moved().0 < up.len() as u64,
        "the socket has no room for the tail"
    );

    let syn = syn_to_client(fin.wrapping_add(1_000));
    let Ok(Parsed::Packet(view)) = parse_packet(&syn) else {
        panic!("invalid SYN");
    };
    let mut out = Wire::default();
    let result = link
        .client
        .input(view.src, view.dst, view.l4, &mut out, |_, _| {
            Admit::Accept(7)
        });
    assert_eq!(result, TcpInput::Opened, "TIME_WAIT gives the pair up");

    let reader = tokio::spawn(async move {
        let mut got = Vec::new();
        far.read_to_end(&mut got).await.unwrap();
        got
    });
    let mut outcome = None;
    tokio::time::timeout(Duration::from_secs(10), async {
        while outcome.is_none() || !reader.is_finished() {
            link.client.poll(&mut out);
            let waker = futures_util::task::noop_waker();
            if let Poll::Ready(result) = attached.poll_done(&mut Context::from_waker(&waker)) {
                outcome = Some(result.map_err(|err| err.kind()));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        reader.await.unwrap()[filler..] == up,
        "the socket got every byte"
    );
    assert_eq!(outcome, Some(Ok(())));
    assert_eq!(attached.moved(), (up.len() as u64, 0));
    assert_eq!(link.client.len(), 1);
    assert!(
        link.client.is_bound(client_addr, server_addr),
        "the new connection"
    );
}
