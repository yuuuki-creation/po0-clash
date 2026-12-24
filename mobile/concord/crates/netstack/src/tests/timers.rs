use super::*;
use crate::wire::{FLAG_ACK, FLAG_RST, TcpSegment};

fn segments(wire: &mut Wire) -> Vec<(u8, usize)> {
    std::mem::take(&mut wire.packets)
        .iter()
        .map(|packet| {
            let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
                panic!("stack emitted a bad packet");
            };
            let seg: TcpSegment<'_> = parse_tcp(view.l4).unwrap();
            (seg.flags, seg.payload.len())
        })
        .collect()
}

/// Polls `stack` every 10 ms until `until`, returning the second at which each segment left.
async fn watch(stack: &mut TcpStack, wire: &mut Wire, until: Duration) -> Vec<(f64, u8, usize)> {
    let start = tokio::time::Instant::now();
    let mut sent = Vec::new();
    while start.elapsed() < until {
        stack.poll(wire);
        let at = start.elapsed().as_secs_f64();
        sent.extend(
            segments(wire)
                .into_iter()
                .map(|(flags, len)| (at, flags, len)),
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    sent
}

async fn established() -> (Link, NetStream, NetStream) {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let client = link
        .client
        .connect(client_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let server = link.accepted.pop().unwrap();
    while link.step() {}
    (link, client, server)
}

fn assert_times(sent: &[f64], expected: &[f64]) {
    assert_eq!(sent.len(), expected.len(), "{sent:?}");
    for (at, want) in sent.iter().zip(expected) {
        assert!((at - want).abs() < 0.05, "{sent:?} against {expected:?}");
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_unanswered_syn_ack_is_resent_four_times_then_dropped() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let _client = link
        .client
        .connect(client_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    hand_over(&mut link, true);
    assert_eq!(link.server.len(), 1);
    let sent = watch(
        &mut link.server,
        &mut link.to_client,
        Duration::from_secs(15),
    )
    .await;
    let syn_acks: Vec<f64> = sent
        .iter()
        .filter(|(_, flags, _)| flags & FLAG_SYN != 0)
        .map(|(at, _, _)| *at)
        .collect();
    assert_times(&syn_acks, &[0.0, 0.5, 1.5, 3.5, 7.5]);
    assert_eq!(link.server.len(), 1);
    watch(
        &mut link.server,
        &mut link.to_client,
        Duration::from_secs(1),
    )
    .await;
    assert!(link.server.is_empty());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_unanswered_syn_is_resent_five_times_then_given_up() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let _client = link
        .client
        .connect(client_addr, server_addr, Congestion::Cubic)
        .unwrap();
    let sent = watch(
        &mut link.client,
        &mut link.to_server,
        Duration::from_secs(62),
    )
    .await;
    let syns: Vec<f64> = sent.iter().map(|(at, _, _)| *at).collect();
    assert_times(&syns, &[0.0, 1.0, 3.0, 7.0, 15.0, 31.0]);
    assert!(!link.client.is_empty());
    watch(
        &mut link.client,
        &mut link.to_server,
        Duration::from_secs(2),
    )
    .await;
    assert!(link.client.is_empty());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn data_nobody_acknowledges_is_retransmitted_seven_times_then_reset() {
    let (mut link, mut client, _server) = established().await;
    client.write_all(b"lost").await.unwrap();
    let sent = watch(
        &mut link.client,
        &mut link.to_server,
        Duration::from_secs(300),
    )
    .await;
    let reset = sent
        .iter()
        .position(|(_, flags, _)| flags & FLAG_RST != 0)
        .expect("the connection is reset");
    let payloads = sent[..reset].iter().filter(|(_, _, len)| *len > 0).count();
    assert_eq!(
        payloads,
        1 + 1 + 7,
        "the send, one tail probe, seven RTO retransmissions"
    );
    assert!(link.client.is_empty());
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_answered_keepalive_keeps_an_idle_connection() {
    let (mut link, mut client, mut server) = established().await;
    let start = tokio::time::Instant::now();
    let mut first_probe = None;
    while start.elapsed() < Duration::from_secs(3 * 3600) {
        link.client.poll(&mut link.to_server);
        if first_probe.is_none() && !link.to_server.packets.is_empty() {
            first_probe = Some(start.elapsed().as_secs());
        }
        while link.step() {}
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    assert_eq!(first_probe, Some(2 * 3600 + 4 * 60));
    client.write_all(b"ping").await.unwrap();
    while link.step() {}
    let mut got = [0u8; 4];
    server.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"ping");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn nine_unanswered_keepalives_reset_the_connection() {
    let (mut link, _client, _server) = established().await;
    let start = tokio::time::Instant::now();
    let mut probes = Vec::new();
    let mut reset_at = None;
    while reset_at.is_none() && start.elapsed() < Duration::from_secs(3 * 3600) {
        link.client.poll(&mut link.to_server);
        let at = start.elapsed().as_secs();
        for (flags, _) in segments(&mut link.to_server) {
            if flags & FLAG_RST != 0 {
                reset_at = Some(at);
            } else {
                probes.push(at);
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let idle = 2 * 3600 + 4 * 60;
    let expected: Vec<u64> = (0..9).map(|n| idle + 75 * n).collect();
    assert_eq!(probes, expected);
    assert_eq!(reset_at, Some(idle + 75 * 9));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn full_table_evicts_time_wait_before_syn_received_and_keeps_established() {
    let mut link = Link::new(0, 0);
    link.server = TcpStack::new(StackConfig {
        max_connections: 3,
        ..StackConfig::default()
    });
    let (base, server_addr) = addrs();
    let tw_addr = SocketAddr::new(base.ip(), base.port());
    let est_addr = SocketAddr::new(base.ip(), base.port() + 1);
    let syn_addr = SocketAddr::new(base.ip(), base.port() + 2);
    let next1_addr = SocketAddr::new(base.ip(), base.port() + 3);
    let next2_addr = SocketAddr::new(base.ip(), base.port() + 4);
    let refused_addr = SocketAddr::new(base.ip(), base.port() + 5);

    let mut tw_client = link
        .client
        .connect(tw_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let mut tw_server = link.accepted.pop().unwrap();
    tw_server.shutdown().await.unwrap();
    while link.step() {}
    tw_client.shutdown().await.unwrap();
    while link.step() {}
    drop(tw_server);
    drop(tw_client);
    while link.step() {}
    assert!(link.server.owns(server_addr, tw_addr));

    let _est_client = link
        .client
        .connect(est_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let _est_server = link.accepted.pop().unwrap();
    while link.step() {}

    let _syn_client = link
        .client
        .connect(syn_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    hand_over(&mut link, true);
    link.server.poll(&mut link.to_client);
    link.to_client.packets.clear();
    assert_eq!(link.server.len(), 3);

    let _next1 = link
        .client
        .connect(next1_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let _next1_server = link.accepted.pop().unwrap();
    assert!(
        !link.server.owns(server_addr, tw_addr),
        "TIME_WAIT evicted first"
    );
    assert!(
        link.server.owns(server_addr, syn_addr),
        "SYN_RECEIVED kept while TIME_WAIT existed"
    );
    assert!(link.server.owns(server_addr, est_addr));

    let _next2 = link
        .client
        .connect(next2_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let _next2_server = link.accepted.pop().unwrap();
    assert!(
        !link.server.owns(server_addr, syn_addr),
        "SYN_RECEIVED evicted when no TIME_WAIT"
    );
    assert!(link.server.owns(server_addr, est_addr));
    assert_eq!(link.server.len(), 3);

    let _refused = link
        .client
        .connect(refused_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let packet = link.to_server.packets.remove(0);
    let Ok(Parsed::Packet(view)) = parse_packet(&packet) else {
        panic!("expected SYN packet");
    };
    let result = link
        .server
        .input(view.src, view.dst, view.l4, &mut link.to_client, |_, _| {
            Admit::Accept(0)
        });
    assert_eq!(result, TcpInput::Refused);
    assert_eq!(link.server.len(), 3);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn full_table_eviction_scans_past_leading_established_flows() {
    let mut link = Link::new(0, 0);
    link.server = TcpStack::new(StackConfig {
        max_connections: 80,
        ..StackConfig::default()
    });
    let (base, server_addr) = addrs();
    let mut next_port = base.port();
    let mut established_flows = Vec::new();
    for _ in 0..78 {
        let addr = SocketAddr::new(base.ip(), next_port);
        next_port += 1;
        let client = link
            .client
            .connect(addr, server_addr, Congestion::Cubic)
            .unwrap();
        drive(&mut link, |l| l.accepted.len() == 1, 10).await;
        let server = link.accepted.pop().unwrap();
        while link.step() {}
        established_flows.push((addr, client, server));
    }

    // Slot 78: SYN_RECEIVED beyond the first 64 ESTABLISHED slots.
    let syn_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let _syn_client = link
        .client
        .connect(syn_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    hand_over(&mut link, true);
    link.server.poll(&mut link.to_client);
    link.to_client.packets.clear();

    // Slot 79: TIME_WAIT beyond the first 64 ESTABLISHED slots.
    let tw_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let mut tw_client = link
        .client
        .connect(tw_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let mut tw_server = link.accepted.pop().unwrap();
    tw_server.shutdown().await.unwrap();
    while link.step() {}
    tw_client.shutdown().await.unwrap();
    while link.step() {}
    drop(tw_server);
    drop(tw_client);
    while link.step() {}
    assert_eq!(link.server.len(), 80);
    assert!(link.server.owns(server_addr, syn_addr));
    assert!(link.server.owns(server_addr, tw_addr));

    // Pass 1 scans slots 0..64 (all ESTABLISHED); pass 2 continues from 64 and evicts slot 78.
    let next1_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let next1_client = link
        .client
        .connect(next1_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let next1_server = link.accepted.pop().unwrap();
    while link.step() {}
    established_flows.push((next1_addr, next1_client, next1_server));
    assert!(
        !link.server.owns(server_addr, syn_addr),
        "pass 2 must scan past the leading 64 ESTABLISHED slots to evict SYN_RECEIVED"
    );
    assert!(link.server.owns(server_addr, tw_addr));

    // Cursor now points at slot 79, so the next SYN evicts TIME_WAIT there.
    let next2_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let next2_client = link
        .client
        .connect(next2_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let next2_server = link.accepted.pop().unwrap();
    while link.step() {}
    established_flows.push((next2_addr, next2_client, next2_server));
    assert!(
        !link.server.owns(server_addr, tw_addr),
        "rotating cursor must reach TIME_WAIT past the first 64 slots"
    );

    // Move slot 70 into TIME_WAIT while cursor wrapped to 0: first SYN rotates cursor to 64,
    // second SYN evicts slot 70 in pass 1.
    let (late_tw_addr, mut late_client, mut late_server) = established_flows.remove(70);
    late_server.shutdown().await.unwrap();
    while link.step() {}
    late_client.shutdown().await.unwrap();
    while link.step() {}
    drop(late_server);
    drop(late_client);
    while link.step() {}
    assert!(link.server.owns(server_addr, late_tw_addr));

    let miss_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let _miss_client = link
        .client
        .connect(miss_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let packet = link.to_server.packets.remove(0);
    let Ok(Parsed::Packet(view)) = parse_packet(&packet) else {
        panic!("expected SYN packet");
    };
    let first = link
        .server
        .input(view.src, view.dst, view.l4, &mut link.to_client, |_, _| {
            Admit::Accept(0)
        });
    assert_eq!(first, TcpInput::Refused);

    let next3_addr = SocketAddr::new(base.ip(), next_port);
    next_port += 1;
    let next3_client = link
        .client
        .connect(next3_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| l.accepted.len() == 1, 10).await;
    let next3_server = link.accepted.pop().unwrap();
    while link.step() {}
    established_flows.push((next3_addr, next3_client, next3_server));
    assert!(
        !link.server.owns(server_addr, late_tw_addr),
        "cursor advance on miss must let the next SYN evict TIME_WAIT in the second window"
    );

    // Table is now 80 ESTABLISHED flows; another SYN must be refused.
    let refused_addr = SocketAddr::new(base.ip(), next_port);
    let _refused = link
        .client
        .connect(refused_addr, server_addr, Congestion::Cubic)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let packet = link.to_server.packets.remove(0);
    let Ok(Parsed::Packet(view)) = parse_packet(&packet) else {
        panic!("expected SYN packet");
    };
    let result = link
        .server
        .input(view.src, view.dst, view.l4, &mut link.to_client, |_, _| {
            Admit::Accept(0)
        });
    assert_eq!(result, TcpInput::Refused);
    assert_eq!(link.server.len(), 80);
    drop(established_flows);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn tlp_applies_floor_before_delayed_ack_margin() {
    let (mut link, mut client, mut server) = established().await;
    // Take a low-RTT (~1 ms) sample so 2 * srtt < PROBE_FLOOR (50 ms).
    client.write_all(b"seed").await.unwrap();
    link.client.poll(&mut link.to_server);
    hand_over(&mut link, true);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let mut buf = [0u8; 4];
    server.read_exact(&mut buf).await.unwrap();
    while link.step() {}

    client.write_all(b"tail").await.unwrap();
    let sent = watch(
        &mut link.client,
        &mut link.to_server,
        Duration::from_millis(290),
    )
    .await;
    let payloads: Vec<f64> = sent
        .iter()
        .filter(|(_, _, len)| *len > 0)
        .map(|(at, _, _)| *at)
        .collect();
    assert_eq!(
        payloads.len(),
        2,
        "expected initial send plus one TLP: {payloads:?}"
    );
    let probe_at = payloads[1] - payloads[0];
    assert!(
        (0.24..=0.27).contains(&probe_at),
        "expected TLP at max(2*srtt, 50ms) + 200ms = 250ms, got {probe_at:.3}s ({payloads:?})"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn drs_grows_receive_window_on_sub_millisecond_rtt() {
    let (mut link, mut client, mut server) = established().await;
    let payload = pattern(128 * 1024, 9);
    client.write_all(&payload).await.unwrap();
    let mut received = vec![0u8; payload.len()];
    let mut filled = 0;
    let mut max_window = 0u32;
    let start = tokio::time::Instant::now();
    while filled < received.len() && start.elapsed() < Duration::from_micros(900) {
        link.client.poll(&mut link.to_server);
        hand_over(&mut link, true);
        tokio::select! {
            read = server.read(&mut received[filled..]) => filled += read.unwrap(),
            () = tokio::task::yield_now() => {}
        }
        link.server.poll(&mut link.to_client);
        for packet in &link.to_client.packets {
            if let Ok(Parsed::Packet(view)) = parse_packet(packet)
                && let Ok(seg) = parse_tcp(view.l4)
            {
                max_window = max_window.max(u32::from(seg.window) << 7);
            }
        }
        hand_over(&mut link, false);
        tokio::time::sleep(Duration::from_micros(150)).await;
    }
    assert!(
        max_window > 64 * 1024,
        "expected DRS to grow receive window above 64 KiB within 900 us, got {max_window}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn attached_download_bounds_readahead_when_peer_window_closes() {
    use concord_common::DirectIo;
    use std::task::{Context, Poll};

    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, Congestion::Cubic)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let (near, mut far) = concord_test_support::tcp_pair().await;
    let mut attached = server
        .attach_owned(&mut Some(near.into()))
        .expect("a fresh connection takes a socket");

    let payload = pattern(1024 * 1024, 17);
    let far_task = {
        let payload = payload.clone();
        tokio::spawn(async move {
            far.write_all(&payload).await.unwrap();
            far.shutdown().await.unwrap();
        })
    };

    // Drive while the peer never reads, so its initial 64 KiB receive window fills and closes.
    let mut idle_steps = 0;
    let mut last_down = 0;
    for _ in 0..200 {
        link.step();
        tokio::task::yield_now().await;
        let down = attached.moved().1;
        if down > 0 && down == last_down {
            idle_steps += 1;
            if idle_steps >= 10 {
                break;
            }
        } else {
            last_down = down;
            idle_steps = 0;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let buffered_at_stall = attached.moved().1 as usize;
    assert!(
        buffered_at_stall > 0 && buffered_at_stall <= 64 * 1024 + 512 * 1024,
        "download should stay bounded by UNSENT_LIMIT once peer window closes, read {buffered_at_stall}"
    );

    let client_task = tokio::spawn(async move {
        let mut got = Vec::new();
        client.read_to_end(&mut got).await.unwrap();
        got
    });
    let mut outcome = None;
    drive(
        &mut link,
        |_| {
            let waker = futures_util::task::noop_waker();
            if let Poll::Ready(result) = attached.poll_done(&mut Context::from_waker(&waker)) {
                outcome = Some(result.map_err(|err| err.kind()));
            }
            outcome.is_some() && client_task.is_finished() && far_task.is_finished()
        },
        30,
    )
    .await;
    far_task.await.unwrap();
    assert_eq!(outcome, Some(Ok(())));
    assert_eq!(attached.moved().1, payload.len() as u64);
    assert!(
        client_task.await.unwrap() == payload,
        "remaining download bytes resume and arrive intact once peer reads"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_orphaned_fin_wait_2_is_reset_when_its_timer_ends() {
    let (mut link, mut client, mut server) = established().await;
    server.shutdown().await.unwrap();
    while link.step() {}
    drop(server);
    let start = tokio::time::Instant::now();
    let mut reset = None;
    while reset.is_none() && start.elapsed() < Duration::from_secs(120) {
        link.server.poll(&mut link.to_client);
        for packet in std::mem::take(&mut link.to_client.packets) {
            let Ok(Parsed::Packet(view)) = parse_packet(&packet) else {
                panic!("stack emitted a bad packet");
            };
            let flags = parse_tcp(view.l4).unwrap().flags;
            assert_eq!(flags, FLAG_RST | FLAG_ACK, "only the reset leaves");
            reset = Some((start.elapsed().as_secs(), packet));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (at, packet) = reset.expect("the orphan is reset");
    assert_eq!(at, 60);
    assert!(link.server.is_empty());
    link.deliver(false, &packet);
    assert!(
        client.write_all(b"x").await.is_err(),
        "the peer took the reset"
    );
}
