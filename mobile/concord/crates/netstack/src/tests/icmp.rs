use std::task::{Context, Poll, Waker};

use super::*;
use crate::icmp::{PACKET_TOO_BIG_MAX, build_packet_too_big};
use crate::wire::{DropReason, L4Kind};

const PATH_MTU: usize = 1280;

fn seq_of(packet: &[u8]) -> (u32, usize) {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    let seg = parse_tcp(view.l4).unwrap();
    (seg.seq, seg.payload.len())
}

/// `packet` as if it had carried `seq`; only the quote an ICMP error makes of it is read.
fn with_seq(packet: &[u8], seq: u32) -> Vec<u8> {
    let mut packet = packet.to_vec();
    packet[24..28].copy_from_slice(&seq.to_be_bytes());
    packet
}

/// An ICMPv4 Destination Unreachable with `code` about `packet`.
fn unreachable(packet: &[u8], code: u8) -> Vec<u8> {
    let mut icmp = vec![0; PACKET_TOO_BIG_MAX];
    let len = build_packet_too_big(&mut icmp, packet, 0).unwrap();
    icmp.truncate(len);
    let body = &mut icmp[20..];
    body[1] = code;
    body[2..4].fill(0);
    let sum = finish(sum_bytes(0, body));
    body[2..4].copy_from_slice(&sum.to_be_bytes());
    icmp
}

fn established(stream: &NetStream) -> Poll<std::io::Result<()>> {
    stream.poll_established(&mut Context::from_waker(Waker::noop()))
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_resends_the_upload_at_the_path_size() {
    let mut link = Link::new(0, 0);
    link.path_mtu = Some(PATH_MTU);
    let (client_addr, server_addr) = addrs();
    let client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let server = link.accepted.pop().unwrap();
    let up = pattern(256 << 10, 1);
    let up_task = tokio::spawn(send_and_receive(client, up.clone()));
    let down_task = tokio::spawn(send_and_receive(server, Vec::new()));
    drive(
        &mut link,
        |_| up_task.is_finished() && down_task.is_finished(),
        60,
    )
    .await;
    assert!(
        down_task.await.unwrap() == up,
        "the server got the whole upload"
    );
    assert!(link.too_big > 0, "the path refused full-size segments");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_keeps_sack_blocks_within_the_path() {
    let mut link = Link::new(20, 20);
    link.path_mtu = Some(PATH_MTU);
    let link = transfer_with(link, 1 << 20).await;
    assert!(link.too_big > 0, "the path refused full-size segments");
    assert_eq!(
        link.too_big_by_options, 0,
        "a segment cut to the path MSS still went out with SACK blocks past the path"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_counts_only_for_data_in_flight_and_a_smaller_path() {
    let mut link = Link::new(20, 20);
    link.path_mtu = Some(1500);
    link.to_server.mtu = Some(65_535);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let syn = link.to_server.packets[0].clone();
    link.packet_too_big(&syn, PATH_MTU);
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let server = link.accepted.pop().unwrap();

    let head = pattern(64 << 10, 3);
    client.write_all(&head).await.unwrap();
    link.client.poll(&mut link.to_server);
    let first = link.to_server.packets[0].clone();
    let (last_seq, last_len) = seq_of(link.to_server.packets.last().unwrap());
    let beyond = with_seq(&first, last_seq.wrapping_add(last_len as u32));
    link.packet_too_big(&beyond, PATH_MTU);
    link.packet_too_big(&first, 9000);
    let read = tokio::spawn(async move {
        let mut server = server;
        let mut got = vec![0; 64 << 10];
        server.read_exact(&mut got).await.unwrap();
        (server, got)
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    let (server, got) = read.await.unwrap();
    assert!(got == head);
    drive(&mut link, |l| l.held.is_empty(), 10).await;
    link.packet_too_big(&first, PATH_MTU);
    let before = link.delivered.len();

    let up = pattern(1 << 20, 4);
    let down = pattern(1 << 20, 5);
    let up_task = tokio::spawn(send_and_receive(client, up.clone()));
    let down_task = tokio::spawn(send_and_receive(server, down.clone()));
    drive(
        &mut link,
        |_| up_task.is_finished() && down_task.is_finished(),
        60,
    )
    .await;
    assert!(down_task.await.unwrap() == up);
    assert!(up_task.await.unwrap() == down);
    assert_eq!(
        link.too_big, 4,
        "a client segment outgrew the 1500-byte path: the 9000 raised it"
    );
    let largest = link.delivered[before..]
        .iter()
        .filter(|(to_server, _)| *to_server)
        .map(|(_, packet)| packet.len())
        .max();
    assert_eq!(largest, Some(1500), "the connection lowered its MSS");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_tightens_the_path_when_the_peer_already_limits_the_mss() {
    let mut config = StackConfig::default();
    config.tcp.mtu = PATH_MTU;
    let mut link = Link {
        server: TcpStack::new(config),
        ..Link::new(20, 20)
    };
    link.path_mtu = Some(PATH_MTU);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let server = link.accepted.pop().unwrap();
    client.write_all(b"x").await.unwrap();
    link.client.poll(&mut link.to_server);
    let first = link.to_server.packets[0].clone();
    link.packet_too_big(&first, PATH_MTU);

    let up = pattern(1 << 20, 6);
    let down = pattern(1 << 20, 7);
    let up_task = tokio::spawn(send_and_receive(client, up.clone()));
    let down_task = tokio::spawn(send_and_receive(server, down.clone()));
    drive(
        &mut link,
        |_| up_task.is_finished() && down_task.is_finished(),
        60,
    )
    .await;
    assert!(down_task.await.unwrap() == [b"x".as_slice(), &up].concat());
    assert!(up_task.await.unwrap() == down);
    assert_eq!(
        link.too_big, 1,
        "segments with SACK blocks went past the path the Packet Too Big reported"
    );
}

/// `packet`, a pure ACK, advertising `window` instead.
fn with_window(packet: &[u8], window: u16) -> Vec<u8> {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    let pseudo = crate::wire::pseudo_header(view.src, view.dst, PROTO_TCP, view.l4.len());
    let ip = packet.len() - view.l4.len();
    let mut packet = packet.to_vec();
    let tcp = &mut packet[ip..];
    tcp[14..16].copy_from_slice(&window.to_be_bytes());
    tcp[16..18].fill(0);
    let sum = finish(sum_bytes(pseudo, tcp));
    tcp[16..18].copy_from_slice(&sum.to_be_bytes());
    packet
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_resends_nothing_past_a_closed_window() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let data = pattern(64 << 10, 8);
    client.write_all(&data).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = std::mem::take(&mut link.to_server.packets);
    link.deliver(true, &burst[0]);
    link.deliver(true, &burst[1]);
    link.server.poll(&mut link.to_client);
    let ack = link
        .to_client
        .packets
        .pop()
        .expect("the server acknowledged two segments");
    link.to_client.packets.clear();
    link.deliver(false, &with_window(&ack, 0));
    link.packet_too_big(&burst[2], PATH_MTU);
    link.client.poll(&mut link.to_server);
    let resent: Vec<usize> = link
        .to_server
        .packets
        .iter()
        .map(|packet| seq_of(packet).1)
        .filter(|&len| len > 0)
        .collect();
    assert!(
        resent.is_empty(),
        "data went past a closed window: {resent:?}"
    );

    let read = tokio::spawn(async move {
        let mut got = vec![0; 64 << 10];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == data);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_retransmission_restarts_the_retransmission_timer() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let _server = link.accepted.pop().unwrap();
    client.write_all(&pattern(16 << 10, 9)).await.unwrap();
    link.client.poll(&mut link.to_server);
    let first = std::mem::take(&mut link.to_server.packets).remove(0);
    let (first_seq, _) = seq_of(&first);
    tokio::time::advance(Duration::from_millis(10)).await;
    link.packet_too_big(&first, PATH_MTU);
    link.client.poll(&mut link.to_server);
    let resent_at = link.client.now();
    let resent = |link: &mut Link| {
        std::mem::take(&mut link.to_server.packets)
            .iter()
            .any(|packet| seq_of(packet).0 == first_seq)
    };
    assert!(
        resent(&mut link),
        "the Packet Too Big resent the first segment"
    );
    let again = loop {
        tokio::time::advance(Duration::from_millis(1)).await;
        link.client.poll(&mut link.to_server);
        if resent(&mut link) {
            break link.client.now();
        }
    };
    assert!(
        again - resent_at >= crate::cc::MIN_RTO,
        "the first segment went again {}us after it was resent",
        again - resent_at
    );
}

#[test]
fn an_icmp_protocol_of_the_other_family_is_dropped() {
    let mut v4 = vec![0u8; 40];
    v4[0] = 0x45;
    v4[2..4].copy_from_slice(&40u16.to_be_bytes());
    v4[8] = 64;
    v4[9] = PROTO_TCP;
    v4[12..16].copy_from_slice(&[10, 0, 0, 2]);
    v4[16..20].copy_from_slice(&[93, 184, 216, 34]);
    let mut v6 = vec![0u8; 60];
    v6[0] = 0x60;
    v6[4..6].copy_from_slice(&20u16.to_be_bytes());
    v6[6] = PROTO_TCP;
    v6[7] = 64;
    v6[8..24].copy_from_slice(&"fd00::2".parse::<std::net::Ipv6Addr>().unwrap().octets());
    v6[24..40].copy_from_slice(
        &"2606:2800::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets(),
    );
    for (original, protocol_at, other) in [(v4, 9, 58), (v6, 6, 1)] {
        let mut icmp = vec![0; PACKET_TOO_BIG_MAX];
        let len = build_packet_too_big(&mut icmp, &original, PATH_MTU).unwrap();
        icmp.truncate(len);
        assert!(
            matches!(parse_packet(&icmp), Ok(Parsed::Packet(view)) if view.kind == L4Kind::Icmp)
        );
        icmp[protocol_at] = other;
        if protocol_at == 9 {
            icmp[10..12].fill(0);
            let sum = finish(sum_bytes(0, &icmp[..20]));
            icmp[10..12].copy_from_slice(&sum.to_be_bytes());
        }
        assert!(
            matches!(parse_packet(&icmp), Err(DropReason::Unsupported)),
            "protocol {other} parsed as ICMP"
        );
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_unreachable_fails_only_the_connect_it_quotes() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let connecting = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let syn = std::mem::take(&mut link.to_server.packets).remove(0);
    let (iss, _) = seq_of(&syn);

    link.icmp_to_client(&unreachable(&with_seq(&syn, iss.wrapping_add(1)), 3));
    link.client.poll(&mut link.to_server);
    assert!(established(&connecting).is_pending());

    link.icmp_to_client(&unreachable(&syn, 3));
    link.client.poll(&mut link.to_server);
    match established(&connecting) {
        Poll::Ready(Err(err)) => assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused),
        other => panic!("the connect did not fail: {other:?}"),
    }

    let open_addr = SocketAddr::new(client_addr.ip(), client_addr.port() + 1);
    let mut open = link
        .client
        .connect(open_addr, server_addr, link.congestion)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let open_syn = link.to_server.packets[0].clone();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    link.icmp_to_client(&unreachable(&open_syn, 3));
    open.write_all(b"still open").await.unwrap();
    let read = tokio::spawn(async move {
        let mut got = [0; 10];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert_eq!(&read.await.unwrap(), b"still open");
    assert!(matches!(established(&open), Poll::Ready(Ok(()))));
}

async fn largest_after_a_tiny_packet_too_big(
    client_addr: SocketAddr,
    server_addr: SocketAddr,
) -> usize {
    let mut link = Link::new(0, 0);
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    client.write_all(&pattern(64 << 10, 4)).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = link.to_server.packets.len();
    let before = link.delivered.len();
    let first = link.to_server.packets[0].clone();
    link.packet_too_big(&first, 68);
    let read = tokio::spawn(async move {
        let mut got = vec![0; 64 << 10];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == pattern(64 << 10, 4));
    link.delivered[before..]
        .iter()
        .filter(|(to_server, _)| *to_server)
        .skip(burst)
        .map(|(_, packet)| packet.len())
        .max()
        .unwrap()
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_packet_too_big_lowers_no_further_than_the_minimum_mtu() {
    let (client_addr, server_addr) = addrs();
    assert_eq!(
        largest_after_a_tiny_packet_too_big(client_addr, server_addr).await,
        576
    );
    let client_addr = "[fd00::2]:40000".parse().unwrap();
    let server_addr = "[2606:2800::1]:443".parse().unwrap();
    assert_eq!(
        largest_after_a_tiny_packet_too_big(client_addr, server_addr).await,
        1280
    );
}

/// The window scale the server offered in its SYN-ACK.
fn server_shift(link: &Link) -> u32 {
    link.delivered
        .iter()
        .find_map(|(to_server, packet)| {
            let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
                return None;
            };
            let seg = parse_tcp(view.l4).ok()?;
            (!to_server && seg.has(crate::wire::FLAG_SYN))
                .then(|| u32::from(seg.options.window_scale.unwrap_or(0)))
        })
        .unwrap()
}

/// Runs the client's timers until it sends a packet `last` accepts, and returns the stack
/// time then with every packet it sent up to that one.
async fn client_until(link: &mut Link, mut last: impl FnMut(&[u8]) -> bool) -> (u64, Vec<Vec<u8>>) {
    let give_up = link.client.now() + 300_000_000;
    let mut sent = Vec::new();
    loop {
        let next = link.client.poll(&mut link.to_server);
        for packet in std::mem::take(&mut link.to_server.packets) {
            let done = last(&packet);
            sent.push(packet);
            if done {
                return (link.client.now(), sent);
            }
        }
        let now = link.client.now();
        assert!(now < give_up, "the client sent nothing that matched");
        let wait = next.map_or(1_000, |at| at.saturating_sub(now).max(1));
        tokio::time::advance(Duration::from_micros(wait)).await;
    }
}

fn has_fin(packet: &[u8]) -> bool {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    parse_tcp(view.l4).unwrap().has(FLAG_FIN)
}

fn has_data(packet: &[u8]) -> bool {
    seq_of(packet).1 > 0
}

/// A server packet that acknowledges nothing new, and the server's window scale.
async fn shrinkable(link: &mut Link, server: &mut NetStream) -> (Vec<u8>, u32) {
    server.write_all(b"x").await.unwrap();
    link.server.poll(&mut link.to_client);
    let packet = std::mem::take(&mut link.to_client.packets).remove(0);
    (packet, server_shift(link))
}

/// `packet`, an IPv4 segment the client already took, as the pure ACK that follows it,
/// advertising `window`.
fn pure_ack(packet: &[u8], window: u16) -> Vec<u8> {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    let seg = parse_tcp(view.l4).unwrap();
    let ip = packet.len() - view.l4.len();
    let mut ack = packet[..packet.len() - seg.payload.len()].to_vec();
    let total = ack.len() as u16;
    ack[2..4].copy_from_slice(&total.to_be_bytes());
    ack[10..12].fill(0);
    let sum = finish(sum_bytes(0, &ack[..ip]));
    ack[10..12].copy_from_slice(&sum.to_be_bytes());
    let next = seg.seq.wrapping_add(seg.payload.len() as u32);
    ack[ip + 4..ip + 8].copy_from_slice(&next.to_be_bytes());
    with_window(&ack, window)
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_retransmission_leaves_a_fin_past_the_window_behind() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let (reply, shift) = shrinkable(&mut link, &mut server).await;
    let window = (256u32 >> shift).max(1);
    let data = pattern((window << shift) as usize, 10);
    client.write_all(&data).await.unwrap();
    client.shutdown().await.unwrap();
    link.client.poll(&mut link.to_server);
    let first = std::mem::take(&mut link.to_server.packets);
    assert!(
        first.iter().any(|packet| has_fin(packet)),
        "the data went out with its FIN"
    );

    link.deliver(false, &with_window(&reply, window as u16));
    let (_, resent) = client_until(&mut link, has_data).await;
    assert!(
        !resent.iter().any(|packet| has_fin(packet)),
        "a FIN went one past the window's edge"
    );

    link.deliver(false, &pure_ack(&reply, u16::MAX));
    let read = tokio::spawn(async move {
        let mut got = Vec::new();
        server.read_to_end(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == data);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_closed_window_holds_back_new_data_and_the_fin_past_its_edge() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let (reply, shift) = shrinkable(&mut link, &mut server).await;
    let window = (256u32 >> shift).max(1);
    let data = pattern((window << shift) as usize, 11);

    link.deliver(false, &reply);
    link.deliver(false, &pure_ack(&reply, 0));
    client.write_all(&data).await.unwrap();
    client.shutdown().await.unwrap();
    link.client.poll(&mut link.to_server);
    let held = std::mem::take(&mut link.to_server.packets);
    assert!(
        !held
            .iter()
            .any(|packet| has_data(packet) || has_fin(packet)),
        "data or a FIN went into a closed window"
    );

    link.deliver(false, &pure_ack(&reply, window as u16));
    link.client.poll(&mut link.to_server);
    let sent = std::mem::take(&mut link.to_server.packets);
    let payload: usize = sent.iter().map(|packet| seq_of(packet).1).sum();
    assert_eq!(payload, data.len());
    assert!(
        !sent.iter().any(|packet| has_fin(packet)),
        "the FIN went one past the window's edge"
    );
    for packet in &sent {
        link.deliver(true, packet);
    }

    let read = tokio::spawn(async move {
        let mut got = Vec::new();
        server.read_to_end(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == data);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_peer_holding_its_window_shut_keeps_the_connection() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let data = pattern(8 << 10, 12);
    client.write_all(&data).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = std::mem::take(&mut link.to_server.packets);
    let sent: usize = burst.iter().map(|packet| seq_of(packet).1).sum();
    assert_eq!(sent, data.len(), "the whole write is in flight");
    link.deliver(true, &burst[0]);
    link.deliver(true, &burst[1]);
    link.server.poll(&mut link.to_client);
    let ack = link.to_client.packets.pop().unwrap();
    link.to_client.packets.clear();
    let shut = with_window(&ack, 0);
    link.deliver(false, &shut);
    for _ in 0..12 {
        let (_, probes) = client_until(&mut link, |_| true).await;
        for probe in probes {
            let Ok(Parsed::Packet(view)) = parse_packet(&probe) else {
                panic!("stack emitted a bad packet");
            };
            assert!(
                !parse_tcp(view.l4).unwrap().has(crate::wire::FLAG_RST),
                "the client reset a connection whose peer kept answering"
            );
            link.deliver(false, &shut);
        }
    }

    link.deliver(false, &ack);
    let read = tokio::spawn(async move {
        let mut got = vec![0; 8 << 10];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == data);
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_tail_probe_past_the_window_leaves_the_retransmission_timer() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let _server = link.accepted.pop().unwrap();
    client.write_all(&pattern(64 << 10, 13)).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = std::mem::take(&mut link.to_server.packets);
    let shift = server_shift(&link);
    assert!(burst.len() > 4 && (1usize << shift) < 2 * seq_of(&burst[2]).1);
    link.deliver(true, &burst[0]);
    link.deliver(true, &burst[1]);
    link.server.poll(&mut link.to_client);
    let ack = link.to_client.packets.pop().unwrap();
    link.to_client.packets.clear();
    link.deliver(false, &with_window(&ack, 1));
    let shrunk_at = link.client.now();
    let (gap, _) = seq_of(&burst[2]);
    let (resent_at, _) = client_until(&mut link, |packet| {
        has_data(packet) && seq_of(packet).0 == gap
    })
    .await;
    assert!(
        resent_at - shrunk_at <= 2 * crate::cc::MIN_RTO,
        "the gap waited {}us for its retransmission",
        resent_at - shrunk_at
    );
}

/// `packet`, a SYN-ACK, with SACK-permitted turned into no-ops.
fn without_sack(packet: &[u8]) -> Vec<u8> {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    let ip = packet.len() - view.l4.len();
    let header = usize::from(view.l4[12] >> 4) * 4;
    let mut packet = packet.to_vec();
    let mut at = ip + 20;
    while at < ip + header {
        match packet[at] {
            0 => break,
            1 => at += 1,
            4 => {
                packet[at..at + 2].fill(1);
                at += 2;
            }
            _ => at += usize::from(packet[at + 1]),
        }
    }
    let window = u16::from_be_bytes([packet[ip + 14], packet[ip + 15]]);
    with_window(&packet, window)
}

/// Without SACK no tail probe is armed, so only the retransmission timer can resend what
/// was in flight when the window closed.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_window_that_reopens_gives_data_in_flight_its_timer_back() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    link.client.poll(&mut link.to_server);
    let syn = std::mem::take(&mut link.to_server.packets).remove(0);
    link.deliver(true, &syn);
    link.server.poll(&mut link.to_client);
    let syn_ack = std::mem::take(&mut link.to_client.packets).remove(0);
    link.deliver(false, &without_sack(&syn_ack));
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let mut server = link.accepted.pop().unwrap();
    let data = pattern(8 << 10, 14);
    client.write_all(&data).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = std::mem::take(&mut link.to_server.packets);
    let sent: usize = burst.iter().map(|packet| seq_of(packet).1).sum();
    assert_eq!(sent, data.len(), "the whole write is in flight");
    link.deliver(true, &burst[0]);
    link.deliver(true, &burst[1]);
    link.server.poll(&mut link.to_client);
    let ack = link.to_client.packets.pop().unwrap();
    link.to_client.packets.clear();
    link.deliver(false, &with_window(&ack, 0));
    link.client.poll(&mut link.to_server);
    link.deliver(false, &ack);

    let read = tokio::spawn(async move {
        let mut got = vec![0; 8 << 10];
        server.read_exact(&mut got).await.unwrap();
        got
    });
    drive(&mut link, |_| read.is_finished(), 10).await;
    assert!(read.await.unwrap() == data);
}

/// Runs the server's timers until it answers, and returns its last packet.
async fn server_answer(link: &mut Link) -> Vec<u8> {
    for _ in 0..100 {
        link.server.poll(&mut link.to_client);
        if let Some(packet) = link.to_client.packets.pop() {
            link.to_client.packets.clear();
            return packet;
        }
        tokio::time::advance(Duration::from_millis(10)).await;
    }
    panic!("the server never answered");
}

/// Every packet the client sends over the next `secs` seconds, its timers run as they fall due.
async fn client_over(link: &mut Link, secs: u64) -> Vec<Vec<u8>> {
    let until = link.client.now() + secs * 1_000_000;
    let mut sent = Vec::new();
    loop {
        let next = link.client.poll(&mut link.to_server);
        sent.append(&mut link.to_server.packets);
        let now = link.client.now();
        if now >= until {
            return sent;
        }
        let wait = next
            .map_or(until, |at| at.min(until))
            .saturating_sub(now)
            .max(1);
        tokio::time::advance(Duration::from_micros(wait)).await;
    }
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_closed_window_that_acks_the_fin_starts_no_persist_probes() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let _server = link.accepted.pop().unwrap();
    client.write_all(&pattern(1000, 15)).await.unwrap();
    client.shutdown().await.unwrap();
    link.client.poll(&mut link.to_server);
    let sent = std::mem::take(&mut link.to_server.packets);
    assert!(
        sent.iter().any(|packet| has_fin(packet)),
        "the data went out with its FIN"
    );
    for packet in &sent {
        link.deliver(true, packet);
    }
    let ack = server_answer(&mut link).await;
    link.deliver(false, &with_window(&ack, 0));

    let probes = client_over(&mut link, 10).await;
    assert!(
        probes.is_empty(),
        "{} persist probes after the FIN was acknowledged",
        probes.len()
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_closed_window_that_acks_everything_in_flight_ends_the_persist_probes() {
    let mut link = Link::new(0, 0);
    let (client_addr, server_addr) = addrs();
    let mut client = link
        .client
        .connect(client_addr, server_addr, link.congestion)
        .unwrap();
    drive(&mut link, |l| !l.accepted.is_empty(), 10).await;
    let _server = link.accepted.pop().unwrap();
    let data = pattern(8 << 10, 16);
    client.write_all(&data).await.unwrap();
    link.client.poll(&mut link.to_server);
    let burst = std::mem::take(&mut link.to_server.packets);
    let sent: usize = burst.iter().map(|packet| seq_of(packet).1).sum();
    assert_eq!(sent, data.len(), "the whole write is in flight");
    link.deliver(true, &burst[0]);
    link.deliver(true, &burst[1]);
    let partial = server_answer(&mut link).await;
    link.deliver(false, &with_window(&partial, 0));
    let (_, probes) = client_until(&mut link, |_| true).await;
    assert!(
        !probes.is_empty(),
        "the closed window started persist probes"
    );

    for packet in &burst[2..] {
        link.deliver(true, packet);
    }
    let all = server_answer(&mut link).await;
    let (last, len) = seq_of(burst.last().unwrap());
    let Ok(Parsed::Packet(view)) = parse_packet(&all) else {
        panic!("stack emitted a bad packet");
    };
    assert_eq!(
        parse_tcp(view.l4).unwrap().ack,
        last.wrapping_add(len as u32)
    );
    link.deliver(false, &with_window(&all, 0));
    let probes = client_over(&mut link, 10).await;
    assert!(
        probes.is_empty(),
        "{} persist probes after everything in flight was acknowledged",
        probes.len()
    );
}
