#![allow(
    clippy::disallowed_methods,
    reason = "unit tests connect to loopback TCP listeners to verify RST behavior"
)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use concord_common::{FlowHandler, PacketBuf, PacketSession, UdpFlow, UdpPayload, UdpReply};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::server::quic_testing::{inbound_cx, inbound_cx_on};
use crate::snell::V6Profile;
use crate::testing::Tracked;
use crate::util::lock;

#[derive(Default)]
struct EchoHandler {
    tcp_meta: Mutex<Vec<FlowMeta>>,
    udp_users: Mutex<Vec<Option<Arc<str>>>>,
    drop_without_write: bool,
}

impl FlowHandler for EchoHandler {
    fn handle_tcp(&self, meta: FlowMeta, mut stream: BoxStream) {
        lock(&self.tcp_meta).push(meta);
        if self.drop_without_write {
            drop(stream);
            return;
        }
        tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if stream
                    .write_all(buf.get(..n).unwrap_or_default())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = stream.shutdown().await;
        });
    }

    fn handle_udp(&self, flow: UdpFlow<'_>, payload: UdpPayload<'_>, reply: &Arc<dyn UdpReply>) {
        lock(&self.udp_users).push(flow.inbound.user.clone());
        let from = match flow.dst {
            Address::Socket(addr) => Address::Socket(addr),
            Address::Domain(_, port) => Address::Socket(SocketAddr::new(
                IpAddr::V4(std::net::Ipv4Addr::new(198, 51, 100, 1)),
                port,
            )),
        };
        let data = payload.as_slice().to_vec();
        let reply = reply.clone();
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| reply.poll_write_back(cx, &data, &from)).await;
        });
    }
}

fn test_cx(handler: Arc<dyn FlowHandler>) -> (Arc<InboundCx>, Peer) {
    let cx = inbound_cx(handler);
    let peer = Peer {
        src: "127.0.0.1:41000".parse().unwrap(),
        local: "127.0.0.1:8388".parse().unwrap(),
    };
    (cx, peer)
}

fn tcp_req(command: u8, client_id: &str, host: &str, port: u16) -> Vec<u8> {
    let mut out = vec![PROTOCOL, command, client_id.len() as u8];
    out.extend_from_slice(client_id.as_bytes());
    out.push(host.len() as u8);
    out.extend_from_slice(host.as_bytes());
    out.extend_from_slice(&port.to_be_bytes());
    out
}

fn snell_cfg(version: u8, psk: &str, mode: &str, udp: bool) -> SnellServer {
    SnellServer {
        psk: psk.into(),
        version,
        mode: mode.into(),
        udp,
        simple_obfs: None,
        security: None,
    }
}

async fn read_frame<D: Decode>(
    io: &mut (impl AsyncRead + Unpin),
    opener: &mut D,
    input: &mut BytesMut,
    plain: &mut BytesMut,
) -> io::Result<Chunk> {
    loop {
        if let Some(chunk) = opener.open(input, plain)? {
            return Ok(chunk);
        }
        let mut buf = [0u8; 4096];
        let n = io.read(&mut buf).await?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        input.extend_from_slice(buf.get(..n).unwrap_or_default());
    }
}

async fn round_trip_reuse<E: Encode, D: Decode>(
    client: &mut (impl AsyncRead + AsyncWrite + Unpin),
    sealer: &mut E,
    opener: &mut D,
    label: &str,
) {
    let mut wire = Vec::new();
    let mut input = BytesMut::new();
    let mut plain = BytesMut::new();
    for (user, host, port, body, expect) in [
        ("alice", "a.test", 80, &b"one"[..], &b"\x00one"[..]),
        ("bob", "b.test", 443, &b"two"[..], &b"\x00two"[..]),
    ] {
        let mut req = tcp_req(CONNECT_V2, user, host, port);
        req.extend_from_slice(body);
        sealer.seal_stream(&mut wire, &req).unwrap();
        sealer.seal_zero(&mut wire).unwrap();
        client.write_all(&wire).await.unwrap();
        wire.clear();

        let mut got = Vec::new();
        while let Chunk::Data = read_frame(client, opener, &mut input, &mut plain)
            .await
            .unwrap()
        {
            got.extend_from_slice(&plain.split());
        }
        assert_eq!(got, expect, "{label} {user}");
    }
}

#[tokio::test]
async fn tcp_echo_and_reuse_across_v1_through_v6_modes() {
    let psk = "0123456789abcdef";
    for (version, mode) in [
        (1, ""),
        (2, ""),
        (3, ""),
        (4, ""),
        (5, ""),
        (6, "default"),
        (6, "unshaped"),
        (6, "unsafe-raw"),
    ] {
        let kept = Arc::default();
        let server = build(&snell_cfg(version, psk, mode, true), &kept, None).unwrap();
        let handler = Arc::new(EchoHandler::default());
        let (cx, peer) = test_cx(handler.clone());
        let (mut client, server_io) = tokio::io::duplex(64 * 1024);
        let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));
        let label = format!("v{version} {mode}");
        if version == 6 {
            let v6_mode = V6Mode::new(psk, mode).unwrap();
            let mut sealer = V6Sealer::new(v6_mode.clone(), psk.as_bytes()).unwrap();
            let mut opener = V6Opener::new(v6_mode, psk.as_bytes());
            round_trip_reuse(&mut client, &mut sealer, &mut opener, &label).await;
        } else {
            let scheme = match version {
                1 => Scheme::Chacha,
                2 | 3 => Scheme::Aes,
                _ => Scheme::V4,
            };
            let mut sealer = Sealer::new(scheme, psk.as_bytes());
            let mut opener = Opener::new(scheme, psk.as_bytes());
            round_trip_reuse(&mut client, &mut sealer, &mut opener, &label).await;
        }
        drop(client);
        srv.await.unwrap();
        let metas = lock(&handler.tcp_meta);
        assert_eq!(metas.len(), 2, "{label}");
        let [first, second] = metas.as_slice() else {
            panic!("expected two flows for {label}");
        };
        assert_eq!(first.inbound.kind, InboundKind::Snell);
        assert_eq!(first.inbound.user.as_deref(), Some("alice"));
        assert_eq!(second.inbound.user.as_deref(), Some("bob"));
        assert_eq!(second.dst, Address::new("b.test", 443));
    }
}

#[tokio::test]
async fn ping_remote_eof_wrong_psk_and_replayed_salt_across_reloads() {
    let psk = "0123456789abcdef";
    let kept = Arc::default();
    let server = build(&snell_cfg(4, psk, "", true), &kept, None).unwrap();

    // Ping -> Pong
    let (cx, peer) = test_cx(Arc::new(EchoHandler::default()));
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(
        server
            .clone()
            .serve_stream(Box::new(server_io), None, peer, cx),
    );
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    sealer.seal_stream(&mut wire, &[PROTOCOL, PING]).unwrap();
    client.write_all(&wire).await.unwrap();
    let mut input = BytesMut::new();
    let mut plain = BytesMut::new();
    assert!(matches!(
        read_frame(&mut client, &mut opener, &mut input, &mut plain)
            .await
            .unwrap(),
        Chunk::Data
    ));
    assert_eq!(plain.as_ref(), &[PONG]);
    drop(client);
    srv.await.unwrap();

    // Remote EOF before any write -> CommandError(0x65, "Remote EOF")
    let (cx, peer) = test_cx(Arc::new(EchoHandler {
        drop_without_write: true,
        ..EchoHandler::default()
    }));
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(
        server
            .clone()
            .serve_stream(Box::new(server_io), None, peer, cx),
    );
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    wire.clear();
    sealer
        .seal_stream(&mut wire, &tcp_req(CONNECT, "", "x.test", 80))
        .unwrap();
    client.write_all(&wire).await.unwrap();
    let mut input = BytesMut::new();
    let mut plain = BytesMut::new();
    assert!(matches!(
        read_frame(&mut client, &mut opener, &mut input, &mut plain)
            .await
            .unwrap(),
        Chunk::Data
    ));
    assert_eq!(plain.first(), Some(&REPLY_ERROR));
    assert_eq!(plain.get(1), Some(&ERR_REMOTE_EOF));
    assert_eq!(plain.get(3..), Some(&b"Remote EOF"[..]));
    drop(client);
    srv.await.unwrap();

    // Wrong PSK -> closed immediately on AEAD tag failure without waiting for EOF.
    let (cx, peer) = test_cx(Arc::new(EchoHandler::default()));
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(
        server
            .clone()
            .serve_stream(Box::new(server_io), None, peer, cx),
    );
    let mut wrong = Sealer::new(Scheme::V4, b"wrong-psk-000000");
    let mut bad = Vec::new();
    wrong
        .seal_stream(&mut bad, &tcp_req(CONNECT, "", "x.test", 80))
        .unwrap();
    client.write_all(&bad).await.unwrap();
    srv.await.unwrap();
    drop(client);

    // Replay of the exact captured v4 request after reload is refused.
    let reloaded = build(&snell_cfg(4, psk, "", true), &kept, None).unwrap();
    let handler = Arc::new(EchoHandler::default());
    let (cx, peer) = test_cx(handler.clone());
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(reloaded.serve_stream(Box::new(server_io), None, peer, cx));
    client.write_all(&wire).await.unwrap();
    // The client stays open: only a refusal ends the connection.
    let mut reply = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client.read_to_end(&mut reply),
    )
    .await
    .expect("a replayed salt closes the connection")
    .unwrap();
    assert!(reply.is_empty(), "{reply:?}");
    srv.await.unwrap();
    assert!(lock(&handler.tcp_meta).is_empty());
}

#[tokio::test]
async fn udp_round_trip_and_disabled_udp_rejection() {
    let psk = "0123456789abcdef";
    let kept = Arc::default();
    let server = build(&snell_cfg(4, psk, "", true), &kept, None).unwrap();
    let (cx, peer) = test_cx(Arc::new(EchoHandler::default()));
    let (mut client, server_io) = tokio::io::duplex(64 * 1024);
    let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));

    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    sealer.seal_chunk(&mut wire, &[PROTOCOL, UDP, 0]).unwrap();
    client.write_all(&wire).await.unwrap();
    client.flush().await.unwrap();
    let tasks = crate::testing::test_tasks();
    let packets = SnellPackets::new(Box::new(client), Scheme::V4, psk.as_bytes(), sealer, &tasks);
    packets.read_reply().await.unwrap();

    for dst in [
        Address::new("dns.test", 53),
        Address::Socket("203.0.113.7:5353".parse().unwrap()),
        Address::Socket("[2001:db8::1]:53".parse().unwrap()),
    ] {
        let mut pkt = PacketBuf::take();
        pkt.extend_from_slice(b"ping-udp");
        std::future::poll_fn(|cx| packets.poll_send_with(cx, None, &mut pkt, &dst))
            .await
            .unwrap();
        let mut out = PacketBuf::take();
        let from = std::future::poll_fn(|cx| packets.poll_recv(cx, &mut out))
            .await
            .unwrap();
        assert_eq!(out.as_slice(), b"ping-udp");
        assert_eq!(from.port(), dst.port());
    }
    packets.close();
    drop(packets);
    srv.await.unwrap();

    // udp: false closes without writing CommandTunnel
    let disabled = build(&snell_cfg(4, psk, "", false), &Arc::default(), None).unwrap();
    let (cx, peer) = test_cx(Arc::new(EchoHandler::default()));
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(disabled.serve_stream(Box::new(server_io), None, peer, cx));
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    sealer.seal_chunk(&mut wire, &[PROTOCOL, UDP, 0]).unwrap();
    client.write_all(&wire).await.unwrap();
    client.shutdown().await.unwrap();
    let mut got = Vec::new();
    client.read_to_end(&mut got).await.unwrap();
    assert!(got.is_empty());
    srv.await.unwrap();
}

struct CountingDuplex {
    inner: tokio::io::DuplexStream,
    read_bytes: Arc<AtomicUsize>,
}

impl AsyncRead for CountingDuplex {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before);
            self.read_bytes.fetch_add(delta, Ordering::Relaxed);
        }
        res
    }
}

impl AsyncWrite for CountingDuplex {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

impl Stream for CountingDuplex {
    concord_common::stream_policy!(default: all);
}

#[tokio::test]
async fn pre_auth_random_probe_reads_only_needed_bytes_and_resets_tcp() {
    let psk = "0123456789abcdef";
    let profile = V6Profile::new(psk.as_bytes());
    let expected_v6_default = profile.salt_len + profile.prefix_len(0) + 7 + 16;
    let mut probe = [0u8; 600];
    rand::fill(&mut probe[..]);

    for (version, mode, expected) in [
        (1, "", 16 + 2 + 16),
        (2, "", 16 + 2 + 16),
        (4, "", 16 + 7 + 16),
        (6, "unshaped", 16 + 7 + 16),
        (6, "default", expected_v6_default),
    ] {
        let server = build(&snell_cfg(version, psk, mode, true), &Arc::default(), None).unwrap();
        let (cx, peer) = test_cx(Arc::new(EchoHandler::default()));
        let (mut client, server_io) = tokio::io::duplex(4096);
        let read_bytes = Arc::new(AtomicUsize::new(0));
        let counted = CountingDuplex {
            inner: server_io,
            read_bytes: read_bytes.clone(),
        };
        let srv = tokio::spawn(server.serve_stream(Box::new(counted), None, peer, cx));
        client.write_all(&probe).await.unwrap();
        client.flush().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), srv)
            .await
            .expect("random probe timed out")
            .unwrap();
        assert_eq!(
            read_bytes.load(Ordering::Relaxed),
            expected,
            "v{version} ({mode}) must stop reading at first-frame auth failure"
        );
        drop(client);
    }

    // Real loopback TCP probe: leaving unread bytes in the kernel recv queue sends RST, not FIN.
    for (version, mode) in [(1, ""), (4, ""), (6, "default")] {
        let server = build(&snell_cfg(version, psk, mode, true), &Arc::default(), None).unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let (cx, _) = test_cx(Arc::new(EchoHandler::default()));
        let srv = tokio::spawn(async move {
            let (sock, src) = listener.accept().await.unwrap();
            let peer = Peer { src, local: addr };
            server.serve_stream(Box::new(sock), None, peer, cx).await;
        });
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client.write_all(&probe).await.unwrap();
        client.flush().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), srv)
            .await
            .expect("TCP probe server timed out")
            .unwrap();
        let mut buf = [0u8; 64];
        let res = tokio::time::timeout(std::time::Duration::from_secs(5), client.read(&mut buf))
            .await
            .expect("TCP probe read timed out");
        assert!(
            matches!(res, Err(ref e) if e.kind() == io::ErrorKind::ConnectionReset),
            "v{version} ({mode}) expected TCP RST on 600 B random probe, got {res:?}"
        );
    }
}

struct PartialWriteDropHandler;

impl FlowHandler for PartialWriteDropHandler {
    fn handle_tcp(&self, _meta: FlowMeta, mut stream: BoxStream) {
        let done_payload = vec![b'Z'; 4096];
        tokio::spawn(async move {
            let mut buf = [0u8; 64];
            while let Ok(n) = stream.read(&mut buf).await {
                if n == 0 {
                    break;
                }
            }
            let _ = stream.write(&done_payload).await;
            drop(stream);
        });
    }

    fn handle_udp(&self, _: UdpFlow<'_>, _: UdpPayload<'_>, _: &Arc<dyn UdpReply>) {}
}

#[tokio::test]
async fn dropped_flow_with_unflushed_out_does_not_reuse_or_write_zero() {
    let psk = "secret";
    let server = build(&snell_cfg(4, psk, "", true), &Arc::default(), None).unwrap();
    let (cx, peer) = test_cx(Arc::new(PartialWriteDropHandler));
    let (mut client, server_io) = tokio::io::duplex(64);
    let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));

    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    let mut head = vec![PROTOCOL, CONNECT_V2, 0, 10];
    head.extend_from_slice(b"example.co");
    head.extend_from_slice(&80u16.to_be_bytes());
    sealer.seal_stream(&mut wire, &head).unwrap();
    sealer.seal_zero(&mut wire).unwrap();
    let writer = tokio::spawn(async move {
        client.write_all(&wire).await.unwrap();
        client.flush().await.unwrap();
        client
    });
    let mut client = writer.await.unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(5), srv)
        .await
        .expect("server hung trying to write zero chunk after partial frame drop")
        .unwrap();

    let mut got = Vec::new();
    client.read_to_end(&mut got).await.unwrap();
    assert!(
        got.len() <= 64,
        "unexpected extra bytes written after drop: {}",
        got.len()
    );
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let mut input = BytesMut::from(got.as_slice());
    let mut plain = BytesMut::new();
    while let Some(chunk) = opener.open(&mut input, &mut plain).unwrap() {
        assert!(
            !matches!(chunk, Chunk::Zero),
            "connection must not append a zero chunk after partial frame drop"
        );
    }
    assert!(!opener.at_chunk_boundary());
}

#[tokio::test]
async fn non_utf8_hostname_dials_and_returns_remote_eof() {
    let psk = "secret";
    let handler = Arc::new(EchoHandler {
        drop_without_write: true,
        ..EchoHandler::default()
    });
    let server = build(&snell_cfg(4, psk, "", true), &Arc::default(), None).unwrap();
    let (cx, peer) = test_cx(handler.clone());
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));

    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    let raw_host = [0xffu8, 0xfe, b'.', b't'];
    let mut head = vec![PROTOCOL, CONNECT, 0, raw_host.len() as u8];
    head.extend_from_slice(&raw_host);
    head.extend_from_slice(&80u16.to_be_bytes());
    sealer.seal_stream(&mut wire, &head).unwrap();
    client.write_all(&wire).await.unwrap();
    client.shutdown().await.unwrap();

    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let (mut input, mut plain) = (BytesMut::new(), BytesMut::new());
    read_frame(&mut client, &mut opener, &mut input, &mut plain)
        .await
        .unwrap();
    assert_eq!(plain.first().copied(), Some(REPLY_ERROR));
    assert_eq!(plain.get(1).copied(), Some(ERR_REMOTE_EOF));
    assert!(plain.ends_with(b"Remote EOF"), "{plain:?}");
    assert_eq!(lock(&handler.tcp_meta).len(), 1);
    srv.await.unwrap();
}

#[tokio::test]
async fn reuse_shutdown_without_data_emits_single_remote_eof_and_keeps_reuse_sync() {
    struct ShutdownWithoutWrite;
    impl FlowHandler for ShutdownWithoutWrite {
        fn handle_tcp(&self, _meta: FlowMeta, mut stream: BoxStream) {
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
                let _ = stream.shutdown().await;
                let _ = stream.shutdown().await;
                drop(stream);
            });
        }
        fn handle_udp(&self, _: UdpFlow<'_>, _: UdpPayload<'_>, _: &Arc<dyn UdpReply>) {}
    }

    let psk = "secret";
    let server = build(&snell_cfg(4, psk, "", true), &Arc::default(), None).unwrap();
    let (cx, peer) = test_cx(Arc::new(ShutdownWithoutWrite));
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));

    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let (mut input, mut plain) = (BytesMut::new(), BytesMut::new());

    let mut wire = Vec::new();
    sealer
        .seal_stream(&mut wire, &tcp_req(CONNECT_V2, "", "example.com", 443))
        .unwrap();
    sealer.seal_zero(&mut wire).unwrap();
    client.write_all(&wire).await.unwrap();

    let chunk = read_frame(&mut client, &mut opener, &mut input, &mut plain)
        .await
        .unwrap();
    assert!(matches!(chunk, Chunk::Data));
    assert_eq!(plain.first().copied(), Some(REPLY_ERROR));
    assert_eq!(plain.get(1).copied(), Some(ERR_REMOTE_EOF));
    plain.clear();

    // Reuse the same connection immediately with PING; a stray zero chunk would desync framing.
    let mut ping = Vec::new();
    sealer.seal_stream(&mut ping, &[PROTOCOL, PING]).unwrap();
    client.write_all(&ping).await.unwrap();

    let chunk = read_frame(&mut client, &mut opener, &mut input, &mut plain)
        .await
        .unwrap();
    assert!(
        matches!(chunk, Chunk::Data),
        "reused request after Remote EOF must not emit a trailing zero chunk"
    );
    assert_eq!(&plain[..], &[PONG]);
    srv.await.unwrap();
}

/// A reusable v4 connection whose first request has been answered to its end.
async fn idle_reused_connection() -> (tokio::io::DuplexStream, Tracked) {
    let psk = "secret";
    let server = build(&snell_cfg(4, psk, "", true), &Arc::default(), None).unwrap();
    let tracked = Tracked::new();
    let cx = inbound_cx_on(Arc::new(EchoHandler::default()), tracked.tasks.clone());
    let peer = Peer {
        src: "127.0.0.1:41000".parse().unwrap(),
        local: "127.0.0.1:8388".parse().unwrap(),
    };
    let (mut client, server_io) = tokio::io::duplex(4096);
    tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));

    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let (mut input, mut plain) = (BytesMut::new(), BytesMut::new());

    let mut req = tcp_req(CONNECT_V2, "", "example.com", 80);
    req.extend_from_slice(b"hi");
    let mut wire = Vec::new();
    sealer.seal_stream(&mut wire, &req).unwrap();
    sealer.seal_zero(&mut wire).unwrap();
    client.write_all(&wire).await.unwrap();

    assert!(matches!(
        read_frame(&mut client, &mut opener, &mut input, &mut plain)
            .await
            .unwrap(),
        Chunk::Data
    ));
    assert_eq!(&plain[..], &[REPLY_TUNNEL, b'h', b'i']);
    plain.clear();
    assert!(matches!(
        read_frame(&mut client, &mut opener, &mut input, &mut plain)
            .await
            .unwrap(),
        Chunk::Zero
    ));
    (client, tracked)
}

/// Asserts the connection closes `bound` after now, and every task serving it ends.
async fn closes_after(
    mut client: tokio::io::DuplexStream,
    tracked: Tracked,
    bound: std::time::Duration,
    open: &str,
    closed: &str,
) {
    use std::time::Duration;

    tokio::task::yield_now().await;
    let start = tokio::time::Instant::now();
    tokio::time::advance(bound - Duration::from_millis(100)).await;
    tokio::task::yield_now().await;
    assert!(tracked.running() > 0, "{open}");

    tokio::time::advance(Duration::from_millis(200)).await;
    let mut tail = [0u8; 16];
    let n = tokio::time::timeout(Duration::from_millis(50), client.read(&mut tail))
        .await
        .expect(closed)
        .unwrap();
    assert_eq!(n, 0);
    assert!(start.elapsed() < bound + Duration::from_secs(1));
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(tracked.running(), 0);
}

#[tokio::test(start_paused = true)]
async fn reuse_connection_closes_after_idle_timeout() {
    let (client, tracked) = idle_reused_connection().await;
    closes_after(
        client,
        tracked,
        concord_transport::server::IDLE,
        "idle reuse conn closed too early",
        "idle reuse conn did not close promptly after IDLE",
    )
    .await;
}

#[tokio::test(start_paused = true)]
async fn reuse_connection_bounds_half_encrypted_frame_with_handshake_timeout() {
    let (mut client, tracked) = idle_reused_connection().await;
    // Send only 1 raw wire byte of the next AEAD frame and stall.
    client.write_all(&[0x42]).await.unwrap();
    closes_after(
        client,
        tracked,
        concord_common::serve::HANDSHAKE_TIMEOUT,
        "half-frame reuse conn closed too early",
        "half-frame reuse conn did not close promptly after HANDSHAKE_TIMEOUT",
    )
    .await;
}

#[tokio::test]
async fn signed_front_user_takes_precedence_over_snell_client_id() {
    let psk = "secret";
    let handler = Arc::new(EchoHandler::default());
    let server = build(&snell_cfg(4, psk, "", true), &Arc::default(), None).unwrap();

    // TCP with outer signed user + inner spoofed client_id.
    let (cx, peer) = test_cx(handler.clone());
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(server.clone().serve_stream(
        Box::new(server_io),
        Some(Arc::from("front-alice")),
        peer,
        cx,
    ));
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    let mut req = tcp_req(CONNECT, "spoofed-bob", "example.com", 443);
    req.extend_from_slice(b"ok");
    sealer.seal_stream(&mut wire, &req).unwrap();
    client.write_all(&wire).await.unwrap();
    client.shutdown().await.unwrap();
    let mut sink = Vec::new();
    let _ = client.read_to_end(&mut sink).await;
    srv.await.unwrap();
    assert_eq!(
        lock(&handler.tcp_meta)
            .last()
            .and_then(|m| m.inbound.user.as_deref()),
        Some("front-alice")
    );

    // UDP with outer signed user + inner spoofed client_id.
    let (cx, peer) = test_cx(handler.clone());
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(server.clone().serve_stream(
        Box::new(server_io),
        Some(Arc::from("front-alice")),
        peer,
        cx,
    ));
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    let mut udp_head = vec![PROTOCOL, UDP, 11];
    udp_head.extend_from_slice(b"spoofed-bob");
    sealer.seal_stream(&mut wire, &udp_head).unwrap();
    // Snell UDP packet: cmd=1 (FORWARD), host_len=0, atyp=4 (IPv4), 1.1.1.1:53, payload="hi"
    let pkt = [1u8, 0, 4, 1, 1, 1, 1, 0, 53, b'h', b'i'];
    sealer.seal_stream(&mut wire, &pkt).unwrap();
    client.write_all(&wire).await.unwrap();
    let mut opener = Opener::new(Scheme::V4, psk.as_bytes());
    let (mut input, mut plain) = (BytesMut::new(), BytesMut::new());
    read_frame(&mut client, &mut opener, &mut input, &mut plain)
        .await
        .unwrap();
    assert_eq!(plain.first().copied(), Some(REPLY_TUNNEL));
    plain.clear();
    read_frame(&mut client, &mut opener, &mut input, &mut plain)
        .await
        .unwrap();
    drop(client);
    srv.await.unwrap();
    assert_eq!(
        lock(&handler.udp_users).last().and_then(|u| u.as_deref()),
        Some("front-alice")
    );

    // Control: without signed front user, Snell client_id is still used.
    let (cx, peer) = test_cx(handler.clone());
    let (mut client, server_io) = tokio::io::duplex(4096);
    let srv = tokio::spawn(server.serve_stream(Box::new(server_io), None, peer, cx));
    let mut sealer = Sealer::new(Scheme::V4, psk.as_bytes());
    let mut wire = Vec::new();
    let mut req = tcp_req(CONNECT, "inner-bob", "example.com", 443);
    req.extend_from_slice(b"ok");
    sealer.seal_stream(&mut wire, &req).unwrap();
    client.write_all(&wire).await.unwrap();
    client.shutdown().await.unwrap();
    let mut sink = Vec::new();
    let _ = client.read_to_end(&mut sink).await;
    srv.await.unwrap();
    assert_eq!(
        lock(&handler.tcp_meta)
            .last()
            .and_then(|m| m.inbound.user.as_deref()),
        Some("inner-bob")
    );
}

#[test]
fn build_holds_a_v6_listener_to_the_config_checks() {
    let kept = Arc::default();
    for (len, mode, accepted) in [
        (11, "", false),
        (12, "", true),
        (255, "unshaped", true),
        (256, "", false),
        (16, "shaped", false),
    ] {
        let cfg = snell_cfg(6, &"p".repeat(len), mode, true);
        assert_eq!(build(&cfg, &kept, None).is_ok(), accepted, "{len} {mode}");
    }
}
