#![allow(
    clippy::disallowed_methods,
    clippy::indexing_slicing,
    reason = "integration probe talking to loopback peers and mihomo"
)]

//! Three-arm QUIC JLS differential probe and throughput sanity check for ShadowQUIC
//! (`mihomo alpha 3c0d10a5` vs Concord in-process `Engine` vs Concord `concord-desktop`).
//!
//! Run 3-arm probe:
//! `CONCORD_MIHOMO=<mihomo 3c0d10a5> CONCORD_DESKTOP=<concord-desktop> cargo test -p concord-engine --test shadowquic_probe mihomo_and_concord_answer_shadowquic_probes_alike -- --ignored --nocapture`
//!
//! Run throughput sanity comparison:
//! `CONCORD_MIHOMO=<mihomo 3c0d10a5> CONCORD_DESKTOP=<concord-desktop> cargo test -p concord-engine --test shadowquic_probe shadowquic_throughput_sanity_vs_mihomo -- --ignored --nocapture`

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use concord_common::sync::lock;
use concord_common::{CoreEvent, CoreOptions, EventSink};
use concord_engine::{Engine, EngineConfig, SetupRequest};
use concord_platform::NativePlatform;
use concord_test_support::port_to_bind_later;

struct Quiet;

impl EventSink for Quiet {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _: CoreEvent) {}
}
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;

const SNI: &str = "sq.test";
const USER: &str = "sq-alice";
const PASS: &str = "sq-secret";
const RATE_LIMIT_BPS: u64 = 16_000;
const PATIENCE: Duration = Duration::from_secs(12);

struct Peer(Child);

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[derive(Default)]
struct TapLog {
    to_upstream: Vec<Vec<u8>>,
    from_upstream: HashSet<Vec<u8>>,
}

type SharedTap = Arc<Mutex<TapLog>>;

/// Transparent UDP tap sitting between a ShadowQUIC arm's `jls-upstream` and the real upstream
/// server, recording every packet sent to and returned from the real upstream.
async fn udp_upstream_tap(upstream: SocketAddr) -> (SocketAddr, SharedTap) {
    let front = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let addr = front.local_addr().unwrap();
    let log: SharedTap = Arc::default();
    let log_task = log.clone();
    tokio::spawn(async move {
        let mut sessions: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
        let mut buf = [0u8; 65_535];
        while let Ok((n, src)) = front.recv_from(&mut buf).await {
            let pkt = buf[..n].to_vec();
            lock(&log_task).to_upstream.push(pkt.clone());
            let back = match sessions.get(&src) {
                Some(sock) => sock.clone(),
                None => {
                    let sock = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
                    sock.connect(upstream).await.unwrap();
                    let back_read = sock.clone();
                    let front_send = front.clone();
                    let log_back = log_task.clone();
                    tokio::spawn(async move {
                        let mut rbuf = [0u8; 65_535];
                        while let Ok(rn) = back_read.recv(&mut rbuf).await {
                            let reply = rbuf[..rn].to_vec();
                            lock(&log_back).from_upstream.insert(reply.clone());
                            let _ = front_send.send_to(&reply, src).await;
                        }
                    });
                    sessions.insert(src, sock.clone());
                    sock
                }
            };
            let _ = back.send(&pkt).await;
        }
    });
    (addr, log)
}

#[derive(Default)]
struct ClientTapLog {
    to_server: Vec<Vec<u8>>,
    from_server: Vec<Vec<u8>>,
}

/// Client-side UDP tap recording every exact datagram sent to and returned by the arm under test.
async fn udp_client_tap(target: SocketAddr) -> (SocketAddr, Arc<Mutex<ClientTapLog>>) {
    let front = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let addr = front.local_addr().unwrap();
    let log: Arc<Mutex<ClientTapLog>> = Arc::default();
    let log_task = log.clone();
    tokio::spawn(async move {
        let mut sessions: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
        let mut buf = [0u8; 65_535];
        while let Ok((n, src)) = front.recv_from(&mut buf).await {
            let pkt = buf[..n].to_vec();
            lock(&log_task).to_server.push(pkt.clone());
            let back = match sessions.get(&src) {
                Some(sock) => sock.clone(),
                None => {
                    let sock = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
                    sock.connect(target).await.unwrap();
                    let back_read = sock.clone();
                    let front_send = front.clone();
                    let rec_back = log_task.clone();
                    tokio::spawn(async move {
                        let mut rbuf = [0u8; 65_535];
                        while let Ok(rn) = back_read.recv(&mut rbuf).await {
                            let reply = rbuf[..rn].to_vec();
                            lock(&rec_back).from_server.push(reply.clone());
                            let _ = front_send.send_to(&reply, src).await;
                        }
                    });
                    sessions.insert(src, sock.clone());
                    sock
                }
            };
            let _ = back.send(&pkt).await;
        }
    });
    (addr, log)
}

/// Real QUIC v1 upstream server with its own distinct certificate and ALPN `h3` that echoes
/// bidirectional streams.
async fn start_real_quic_v1_upstream() -> (SocketAddr, CertificateDer<'static>) {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let params = CertificateParams::new(vec![SNI.into(), "wrong.test".into()]).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));

    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let quic_cfg = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let server_cfg = quinn::ServerConfig::with_crypto(Arc::new(quic_cfg));
    let endpoint =
        quinn::Endpoint::server(server_cfg, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    let addr = endpoint.local_addr().unwrap();

    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else {
                    return;
                };
                while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                    tokio::spawn(async move {
                        let Ok(data) = recv.read_to_end(1 << 20).await else {
                            return;
                        };
                        let _ = send.write_all(b"REAL-QUIC-UPSTREAM:").await;
                        let _ = send.write_all(&data).await;
                        let _ = send.finish();
                    });
                }
            });
        }
    });
    (addr, cert_der)
}

async fn start_udp_echo_upstream() -> SocketAddr {
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 65_535];
        while let Ok((n, peer)) = sock.recv_from(&mut buf).await {
            let mut reply = b"UDP-ECHO:".to_vec();
            reply.extend_from_slice(&buf[..n]);
            let _ = sock.send_to(&reply, peer).await;
        }
    });
    addr
}

fn shadowquic_listener_yaml(
    name: &str,
    port: u16,
    upstream: SocketAddr,
    rate_limit: u64,
) -> String {
    format!(
        "  - {{name: {name}, type: shadowquic, listen: 127.0.0.1, port: {port}, \
         users: [{{username: '{USER}', password: '{PASS}'}}], alpn: [h3], \
         quic-versions: [v1, v2], zero-rtt: true, \
         jls-upstream: {{addr: '{upstream}', sni: '{SNI}', rate-limit: {rate_limit}, proxy: DIRECT}}}}\n"
    )
}

async fn start_concord_engine(
    upstreams: &[(SocketAddr, u64)],
) -> (Arc<Engine>, Vec<SocketAddr>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut yaml = String::from("listeners:\n");
    let mut addrs = Vec::new();
    for (idx, (upstream, limit)) in upstreams.iter().enumerate() {
        let port = port_to_bind_later();
        addrs.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        yaml.push_str(&shadowquic_listener_yaml(
            &format!("sq-{idx}"),
            port,
            *upstream,
            *limit,
        ));
    }
    yaml.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(dir.path().join("config.yaml"), yaml).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    (engine, addrs, dir)
}

async fn start_peer_binary(
    binary: &str,
    first: &[&str],
    dir: &Path,
    upstreams: &[(SocketAddr, u64)],
) -> (Peer, Vec<SocketAddr>) {
    let ready_port = port_to_bind_later();
    let mut yaml = format!(
        "log-level: warning\nlisteners:\n  - {{name: ready, type: socks, listen: 127.0.0.1, port: {ready_port}}}\n"
    );
    let mut addrs = Vec::new();
    for (idx, (upstream, limit)) in upstreams.iter().enumerate() {
        let port = port_to_bind_later();
        addrs.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        yaml.push_str(&shadowquic_listener_yaml(
            &format!("sq-{idx}"),
            port,
            *upstream,
            *limit,
        ));
    }
    yaml.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(dir.join("config.yaml"), yaml).unwrap();
    let log = std::fs::File::create(dir.join("peer.log")).unwrap();
    let mut child = Command::new(binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .args(first)
        .arg("-d")
        .arg(dir)
        .arg("-f")
        .arg(dir.join("config.yaml"))
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap();
    let mut up = false;
    for _ in 0..300 {
        if let Ok(Some(status)) = child.try_wait() {
            panic!(
                "{binary} exited ({status}):\n{}",
                std::fs::read_to_string(dir.join("peer.log")).unwrap_or_default()
            );
        }
        if TcpStream::connect((Ipv4Addr::LOCALHOST, ready_port))
            .await
            .is_ok()
        {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(up, "{binary} never became ready");
    (Peer(child), addrs)
}

async fn start_tcp_echo() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 16_384];
                while let Ok(n @ 1..) = s.read(&mut buf).await {
                    if s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

async fn socks5_tcp_echo(
    socks_port: u16,
    target: SocketAddr,
    msg: &[u8],
) -> Result<Vec<u8>, String> {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, socks_port))
        .await
        .map_err(|e| format!("socks connect: {e}"))?;
    s.write_all(&[5, 1, 0]).await.map_err(|e| e.to_string())?;
    let mut auth = [0u8; 2];
    s.read_exact(&mut auth).await.map_err(|e| e.to_string())?;
    if auth != [5, 0] {
        return Err(format!("bad socks auth {auth:?}"));
    }
    let SocketAddr::V4(v4) = target else {
        return Err("expected v4 target".into());
    };
    let mut req = vec![5, 1, 0, 1];
    req.extend_from_slice(&v4.ip().octets());
    req.extend_from_slice(&v4.port().to_be_bytes());
    s.write_all(&req).await.map_err(|e| e.to_string())?;
    let mut rep = [0u8; 10];
    s.read_exact(&mut rep).await.map_err(|e| e.to_string())?;
    if rep[1] != 0 {
        return Err(format!("socks connect failed: {}", rep[1]));
    }
    s.write_all(msg).await.map_err(|e| e.to_string())?;
    s.flush().await.map_err(|e| e.to_string())?;
    let mut out = vec![0u8; msg.len()];
    s.read_exact(&mut out).await.map_err(|e| e.to_string())?;
    Ok(out)
}

/// Runs a single ShadowQUIC client (using Concord's own Engine) against `target` with custom
/// SNI/credentials to test both authenticated ShadowQUIC and rejected-JLS fallback paths.
async fn run_concord_shadowquic_client(
    target: SocketAddr,
    sni: &str,
    user: &str,
    pass: &str,
    echo: SocketAddr,
) -> Result<Vec<u8>, String> {
    let dir = tempfile::tempdir().unwrap();
    let mixed = port_to_bind_later();
    let yaml = format!(
        "listeners:\n\
         \x20 - {{name: in, type: socks, listen: 127.0.0.1, port: {mixed}, proxy: out}}\n\
         proxies:\n\
         \x20 - {{name: out, type: shadowquic, server: 127.0.0.1, port: {}, \
             username: '{user}', password: '{pass}', sni: '{sni}', alpn: [h3], udp: true}}\n\
         rules:\n\
         \x20 - MATCH,out\n",
        target.port()
    );
    std::fs::write(dir.path().join("config.yaml"), yaml).map_err(|e| e.to_string())?;
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .map_err(|e| format!("{e:?}"))?;
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .map_err(|e| format!("{e:?}"))?;
    engine.start_listeners().await;
    let res = timeout(
        Duration::from_secs(6),
        socks5_tcp_echo(mixed, echo, b"shadowquic-authed-ok"),
    )
    .await
    .map_err(|_| "client timeout".to_owned())
    .and_then(|r| r);
    engine.shutdown().await;
    res
}

fn quinn_client_config(cert: CertificateDer<'static>) -> quinn::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let quic_cfg = quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap();
    quinn::ClientConfig::new(Arc::new(quic_cfg))
}

#[derive(Debug, PartialEq, Eq)]
enum ProbeOutcome {
    Authenticated {
        upstream_packets: usize,
        has_post_handshake_nst: bool,
    },
    ReplayedInitial {
        upstream_received: bool,
    },
    StrangerQuicFallback {
        echo_ok: bool,
        all_bytes_from_upstream: bool,
        upstream_received: bool,
    },
    RejectedJlsFallback {
        client_failed: bool,
        upstream_received: bool,
        all_bytes_from_upstream: bool,
    },
    UdpEcho {
        reply: Vec<u8>,
        upstream_packets: usize,
    },
    QuicV2 {
        upstream_received: bool,
        echoed: bool,
    },
    RateLimited {
        burst_passed: bool,
        burst_dropped: bool,
        recovered_after_refill: bool,
    },
    Error(String),
}

async fn run_probe(
    name: &str,
    arm_addr: SocketAddr,
    tap: &SharedTap,
    upstream_cert: &CertificateDer<'static>,
    tcp_echo: SocketAddr,
) -> ProbeOutcome {
    let before_up = lock(tap).to_upstream.len();
    match name {
        "authenticated-shadowquic" => {
            let (client_tap_addr, client_log) = udp_client_tap(arm_addr).await;
            match run_concord_shadowquic_client(client_tap_addr, SNI, USER, PASS, tcp_echo).await {
                Ok(got) if got == b"shadowquic-authed-ok" => {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    let from_srv = lock(&client_log).from_server.clone();
                    let short_lens: Vec<usize> = from_srv
                        .iter()
                        .filter(|p| p.first().is_some_and(|b| b & 0x80 == 0))
                        .map(Vec::len)
                        .collect();
                    let long_lens: Vec<usize> = from_srv
                        .iter()
                        .filter(|p| p.first().is_some_and(|b| b & 0x80 != 0))
                        .map(Vec::len)
                        .collect();
                    println!(
                        "  [wire-shape {arm_addr}] server long={long_lens:?} short_1rtt={short_lens:?}"
                    );
                    // Post-handshake 1-RTT flight must carry the ~156+ B NewSessionTicket CRYPTO
                    // frame (excluding tiny ACK/echo packets <150 B and >1200 B DPLPMTUD probes).
                    let has_post_handshake_nst =
                        short_lens.iter().any(|&len| (150..=500).contains(&len));
                    ProbeOutcome::Authenticated {
                        upstream_packets: lock(tap).to_upstream.len() - before_up,
                        has_post_handshake_nst,
                    }
                }
                Ok(other) => ProbeOutcome::Error(format!("unexpected echo {other:?}")),
                Err(err) => ProbeOutcome::Error(err),
            }
        }
        "replayed-quic-initial" => {
            let (client_tap_addr, client_log) = udp_client_tap(arm_addr).await;
            let res =
                run_concord_shadowquic_client(client_tap_addr, SNI, USER, PASS, tcp_echo).await;
            if res.as_deref() != Ok(b"shadowquic-authed-ok".as_slice()) {
                return ProbeOutcome::Error(format!("initial auth failed: {res:?}"));
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            let captured_initial = lock(&client_log)
                .to_server
                .iter()
                .find(|p| p.len() >= 1200 && p.first().is_some_and(|b| b & 0xf0 == 0xc0))
                .cloned();
            let Some(initial_pkt) = captured_initial else {
                return ProbeOutcome::Error("no QUIC Initial captured".into());
            };
            let before_replay = lock(tap).to_upstream.len();
            let replayer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            replayer.send_to(&initial_pkt, arm_addr).await.unwrap();
            tokio::time::sleep(Duration::from_millis(250)).await;
            ProbeOutcome::ReplayedInitial {
                upstream_received: lock(tap).to_upstream.len() > before_replay,
            }
        }
        "stranger-quic-v1" => {
            let (client_tap_addr, client_rx) = udp_client_tap(arm_addr).await;
            let mut ep =
                quinn::Endpoint::client(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
            ep.set_default_client_config(quinn_client_config(upstream_cert.clone()));
            let conn = match timeout(PATIENCE, ep.connect(client_tap_addr, SNI).unwrap()).await {
                Ok(Ok(conn)) => conn,
                Ok(Err(err)) => {
                    return ProbeOutcome::Error(format!("stranger quic connect: {err}"));
                }
                Err(_) => return ProbeOutcome::Error("stranger quic connect timeout".into()),
            };
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(b"stranger-v1").await.unwrap();
            send.finish().unwrap();
            let reply = timeout(PATIENCE, recv.read_to_end(1024))
                .await
                .unwrap()
                .unwrap();
            conn.close(0u32.into(), b"done");
            ep.wait_idle().await;
            tokio::time::sleep(Duration::from_millis(100)).await;

            let got_pkts = lock(&client_rx).from_server.clone();
            let log = lock(tap);
            let all_from_upstream =
                !got_pkts.is_empty() && got_pkts.iter().all(|p| log.from_upstream.contains(p));
            ProbeOutcome::StrangerQuicFallback {
                echo_ok: reply == b"REAL-QUIC-UPSTREAM:stranger-v1",
                all_bytes_from_upstream: all_from_upstream,
                upstream_received: log.to_upstream.len() > before_up,
            }
        }
        "wrong-sni-quic-v1" | "wrong-user-quic-v1" => {
            let (sni, user, pass) = if name == "wrong-sni-quic-v1" {
                ("wrong.test", USER, PASS)
            } else {
                (SNI, "eve", "wrong")
            };
            let (client_tap_addr, client_rx) = udp_client_tap(arm_addr).await;
            let res =
                run_concord_shadowquic_client(client_tap_addr, sni, user, pass, tcp_echo).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            let got_pkts = lock(&client_rx).from_server.clone();
            let log = lock(tap);
            let all_from_upstream =
                !got_pkts.is_empty() && got_pkts.iter().all(|p| log.from_upstream.contains(p));
            ProbeOutcome::RejectedJlsFallback {
                client_failed: res.is_err(),
                upstream_received: log.to_upstream.len() > before_up,
                all_bytes_from_upstream: all_from_upstream,
            }
        }
        "non-quic-udp" => {
            let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            sock.send_to(b"HELLO-NON-QUIC", arm_addr).await.unwrap();
            let mut buf = [0u8; 256];
            let reply = match timeout(PATIENCE, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, _))) => buf[..n].to_vec(),
                other => return ProbeOutcome::Error(format!("non-quic recv: {other:?}")),
            };
            ProbeOutcome::UdpEcho {
                reply,
                upstream_packets: lock(tap).to_upstream.len() - before_up,
            }
        }
        "greased-fixed-bit-quic-v1" => {
            let mut pkt = vec![0x00u8; 1200];
            pkt[0] = 0x83; // Long header, Fixed Bit = 0 (greased), Initial
            pkt[1..5].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            pkt[5] = 8;
            pkt[6..14].copy_from_slice(&[0xaa; 8]);
            pkt[14] = 0;
            let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            sock.send_to(&pkt, arm_addr).await.unwrap();
            let mut buf = [0u8; 2048];
            let reply = match timeout(PATIENCE, sock.recv_from(&mut buf)).await {
                Ok(Ok((n, _))) => buf[..n].to_vec(),
                other => return ProbeOutcome::Error(format!("greased recv: {other:?}")),
            };
            let expected = [b"UDP-ECHO:".as_slice(), &pkt].concat();
            ProbeOutcome::UdpEcho {
                reply: if reply == expected {
                    b"exact-match".to_vec()
                } else {
                    reply
                },
                upstream_packets: lock(tap).to_upstream.len() - before_up,
            }
        }
        "quic-v2-initial" => {
            let mut pkt = vec![0x00u8; 1200];
            pkt[0] = 0xd3; // QUIC v2 Initial long header
            pkt[1..5].copy_from_slice(&[0x6b, 0x33, 0x43, 0xcf]);
            pkt[5] = 8;
            pkt[6..14].copy_from_slice(&[0xbb; 8]);
            pkt[14] = 0;
            let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            sock.send_to(&pkt, arm_addr).await.unwrap();
            let mut buf = [0u8; 2048];
            let expected = [b"UDP-ECHO:".as_slice(), &pkt].concat();
            let echoed = match timeout(Duration::from_secs(2), sock.recv_from(&mut buf)).await {
                Ok(Ok((n, _))) => buf[..n] == expected,
                _ => false,
            };
            tokio::time::sleep(Duration::from_millis(100)).await;
            ProbeOutcome::QuicV2 {
                upstream_received: lock(tap).to_upstream.len() > before_up,
                echoed,
            }
        }
        "rate-limited-fallback" => {
            let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let payload = vec![0x55u8; 1024];
            let mut burst_got = 0usize;
            for _ in 0..6 {
                sock.send_to(&payload, arm_addr).await.unwrap();
            }
            let deadline = tokio::time::Instant::now() + Duration::from_millis(350);
            let mut buf = [0u8; 2048];
            while let Ok(Ok((n, _))) =
                tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await
            {
                if n == 9 + payload.len() && &buf[9..n] == payload.as_slice() {
                    burst_got += 1;
                }
            }
            // Refill window: 16_000 bps = 2000 B/s; 800 ms refills >= 1452 B burst.
            tokio::time::sleep(Duration::from_millis(800)).await;
            let recovery_payload = vec![0x77u8; 1024];
            sock.send_to(&recovery_payload, arm_addr).await.unwrap();
            let recovered_after_refill =
                match timeout(Duration::from_secs(3), sock.recv_from(&mut buf)).await {
                    Ok(Ok((n, _))) => {
                        n == 9 + recovery_payload.len() && &buf[9..n] == recovery_payload.as_slice()
                    }
                    _ => false,
                };
            ProbeOutcome::RateLimited {
                burst_passed: burst_got >= 1,
                burst_dropped: burst_got < 6,
                recovered_after_refill,
            }
        }
        other => ProbeOutcome::Error(format!("unknown probe {other}")),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO (alpha 3c0d10a5) and optional CONCORD_DESKTOP"]
async fn mihomo_and_concord_answer_shadowquic_probes_alike() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let desktop = std::env::var("CONCORD_DESKTOP").ok();

    let (quic_upstream, upstream_cert) = start_real_quic_v1_upstream().await;
    let udp_echo = start_udp_echo_upstream().await;
    let tcp_echo = start_tcp_echo().await;

    // Three upstream profiles per arm: [0] real QUIC v1, [1] raw UDP echo, [2] rate-limited UDP echo.
    let base_upstreams = [
        (quic_upstream, 0u64),
        (udp_echo, 0u64),
        (udp_echo, RATE_LIMIT_BPS),
    ];

    let mut m_taps = Vec::new();
    let mut c_taps = Vec::new();
    let mut l_taps = Vec::new();
    let (mut m_cfg, mut c_cfg, mut l_cfg) = (Vec::new(), Vec::new(), Vec::new());

    for (addr, limit) in base_upstreams {
        let (tap_addr, log) = udp_upstream_tap(addr).await;
        m_cfg.push((tap_addr, limit));
        m_taps.push(log);

        let (tap_addr, log) = udp_upstream_tap(addr).await;
        c_cfg.push((tap_addr, limit));
        c_taps.push(log);

        let (tap_addr, log) = udp_upstream_tap(addr).await;
        l_cfg.push((tap_addr, limit));
        l_taps.push(log);
    }

    let m_dir = tempfile::tempdir().unwrap();
    let (_mihomo, m_addrs) = start_peer_binary(&binary, &[], m_dir.path(), &m_cfg).await;
    let (engine, c_addrs, _c_dir) = start_concord_engine(&c_cfg).await;

    let l_dir = tempfile::tempdir().unwrap();
    let mut _desktop = None;
    let mut l_addrs = Vec::new();
    if let Some(desktop_bin) = &desktop {
        let (peer, addrs) = start_peer_binary(desktop_bin, &["run"], l_dir.path(), &l_cfg).await;
        _desktop = Some(peer);
        l_addrs = addrs;
    }

    let probes: &[(&str, usize, bool)] = &[
        ("authenticated-shadowquic", 0, false),
        ("stranger-quic-v1", 0, false),
        ("wrong-sni-quic-v1", 0, false),
        ("wrong-user-quic-v1", 0, false),
        ("non-quic-udp", 1, false),
        ("greased-fixed-bit-quic-v1", 1, false),
        ("quic-v2-initial", 1, true), // documented diff: Concord serves v1 only, forwards v2 to upstream
        ("replayed-quic-initial", 0, true), // documented diff: Concord rejects replayed JLS Initials and falls back
        ("rate-limited-fallback", 2, false),
    ];

    let mut table = String::from(
        "| probe | mihomo | Concord | Concord listener | same |\n|---|---|---|---|---|\n",
    );
    let mut differ = Vec::new();
    for &(name, idx, documented_diff) in probes {
        let m_out = run_probe(name, m_addrs[idx], &m_taps[idx], &upstream_cert, tcp_echo).await;
        let c_out = run_probe(name, c_addrs[idx], &c_taps[idx], &upstream_cert, tcp_echo).await;
        let l_out = if desktop.is_some() {
            Some(run_probe(name, l_addrs[idx], &l_taps[idx], &upstream_cert, tcp_echo).await)
        } else {
            None
        };
        let same_concord = l_out.as_ref().is_none_or(|l| *l == c_out);
        let status = if documented_diff {
            let concord_ok = match &c_out {
                ProbeOutcome::QuicV2 {
                    upstream_received: true,
                    echoed: true,
                }
                | ProbeOutcome::ReplayedInitial {
                    upstream_received: true,
                } => same_concord,
                _ => false,
            };
            if !concord_ok {
                differ.push(format!(
                    "{name} (documented diff check): c={c_out:?} l={l_out:?}"
                ));
            }
            if m_out == c_out && same_concord {
                "yes (documented diff)"
            } else {
                "documented diff"
            }
        } else {
            let same = m_out == c_out && same_concord;
            if !same || matches!(m_out, ProbeOutcome::Error(_)) {
                differ.push(format!("{name}: m={m_out:?} c={c_out:?} l={l_out:?}"));
            }
            if same { "yes" } else { "NO" }
        };
        let l_str = l_out
            .as_ref()
            .map_or_else(|| "-".to_owned(), |v| format!("{v:?}"));
        let _ = writeln!(
            table,
            "| {name} | {m_out:?} | {c_out:?} | {l_str} | {status} |"
        );
    }
    println!("{table}");
    engine.shutdown().await;
    assert!(
        differ.is_empty(),
        "ShadowQUIC 3-arm probe diffs:\n{}",
        differ.join("\n")
    );
}

async fn socks5_tcp_bulk(socks_port: u16, target: SocketAddr, bytes: usize) -> f64 {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, socks_port))
        .await
        .unwrap();
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut auth = [0u8; 2];
    s.read_exact(&mut auth).await.unwrap();
    assert_eq!(auth, [5, 0]);
    let SocketAddr::V4(v4) = target else {
        panic!("v4 expected");
    };
    let mut req = vec![5, 1, 0, 1];
    req.extend_from_slice(&v4.ip().octets());
    req.extend_from_slice(&v4.port().to_be_bytes());
    s.write_all(&req).await.unwrap();
    let mut rep = [0u8; 10];
    s.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[1], 0);

    let (mut rd, mut wr) = s.into_split();
    let start = Instant::now();
    let write_task = tokio::spawn(async move {
        let chunk = vec![0x42u8; 32 * 1024];
        let mut left = bytes;
        while left > 0 {
            let n = left.min(chunk.len());
            wr.write_all(&chunk[..n]).await.unwrap();
            left -= n;
        }
        // Hold write half open until all echoed bytes arrive (mihomo's relay closes on FIN).
        wr
    });
    let mut got = 0usize;
    let mut buf = vec![0u8; 32 * 1024];
    while got < bytes {
        let n = rd.read(&mut buf).await.unwrap();
        assert!(n > 0, "short tcp echo read at {got}/{bytes}");
        got += n;
    }
    let mut wr = write_task.await.unwrap();
    let _ = wr.shutdown().await;
    let secs = start.elapsed().as_secs_f64();
    (bytes as f64 * 8.0) / (secs * 1_000_000.0)
}

async fn socks5_udp_bulk(
    socks_port: u16,
    target: SocketAddr,
    packets: usize,
    pkt_len: usize,
) -> f64 {
    let mut ctrl = TcpStream::connect((Ipv4Addr::LOCALHOST, socks_port))
        .await
        .unwrap();
    ctrl.write_all(&[5, 1, 0]).await.unwrap();
    let mut auth = [0u8; 2];
    ctrl.read_exact(&mut auth).await.unwrap();
    assert_eq!(auth, [5, 0]);
    ctrl.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let mut rep = [0u8; 10];
    ctrl.read_exact(&mut rep).await.unwrap();
    assert_eq!(rep[1], 0);
    let relay = SocketAddr::from((
        Ipv4Addr::new(rep[4], rep[5], rep[6], rep[7]),
        u16::from_be_bytes([rep[8], rep[9]]),
    ));

    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    sock.connect(relay).await.unwrap();
    let SocketAddr::V4(v4) = target else {
        panic!("v4 expected");
    };
    let mut hdr = vec![0, 0, 0, 1];
    hdr.extend_from_slice(&v4.ip().octets());
    hdr.extend_from_slice(&v4.port().to_be_bytes());
    let mut dgram = hdr.clone();
    dgram.extend(std::iter::repeat_n(0x7au8, pkt_len));

    let mut rbuf = vec![0u8; 2048];
    let start = Instant::now();
    // Keep modest pipelining (window of 16) so loopback UDP queues do not drop packets.
    let mut sent = 0usize;
    let mut recvd = 0usize;
    while recvd < packets {
        while sent < packets && sent - recvd < 16 {
            sock.send(&dgram).await.unwrap();
            sent += 1;
        }
        let n = timeout(Duration::from_secs(5), sock.recv(&mut rbuf))
            .await
            .expect("udp sanity packet timed out")
            .unwrap();
        assert_eq!(n, hdr.len() + 9 + pkt_len);
        recvd += 1;
    }
    let secs = start.elapsed().as_secs_f64();
    drop(ctrl);
    ((packets * pkt_len) as f64 * 8.0) / (secs * 1_000_000.0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO (alpha 3c0d10a5) and CONCORD_DESKTOP"]
async fn shadowquic_throughput_sanity_vs_mihomo() {
    let mihomo_bin = concord_test_support::peer("CONCORD_MIHOMO");
    let desktop_bin = concord_test_support::peer("CONCORD_DESKTOP");

    let tcp_echo = start_tcp_echo().await;
    let udp_echo = start_udp_echo_upstream().await;

    let m_dir = tempfile::tempdir().unwrap();
    let c_dir = tempfile::tempdir().unwrap();
    let cli_dir = tempfile::tempdir().unwrap();

    let (_m_srv, m_addrs) =
        start_peer_binary(&mihomo_bin, &[], m_dir.path(), &[(udp_echo, 0)]).await;
    let (_c_srv, c_addrs) =
        start_peer_binary(&desktop_bin, &["run"], c_dir.path(), &[(udp_echo, 0)]).await;

    let m_socks = port_to_bind_later();
    let c_socks = port_to_bind_later();
    let cli_yaml = format!(
        "log-level: warning\n\
         listeners:\n\
         \x20 - {{name: via-m, type: socks, listen: 127.0.0.1, port: {m_socks}, proxy: to-m}}\n\
         \x20 - {{name: via-c, type: socks, listen: 127.0.0.1, port: {c_socks}, proxy: to-c}}\n\
         proxies:\n\
         \x20 - {{name: to-m, type: shadowquic, server: 127.0.0.1, port: {}, \
             username: '{USER}', password: '{PASS}', sni: '{SNI}', alpn: [h3], udp: true}}\n\
         \x20 - {{name: to-c, type: shadowquic, server: 127.0.0.1, port: {}, \
             username: '{USER}', password: '{PASS}', sni: '{SNI}', alpn: [h3], udp: true}}\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        m_addrs[0].port(),
        c_addrs[0].port(),
    );
    std::fs::write(cli_dir.path().join("config.yaml"), cli_yaml).unwrap();
    let log = std::fs::File::create(cli_dir.path().join("client.log")).unwrap();
    let cli_child = Command::new(&mihomo_bin)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(cli_dir.path())
        .arg("-f")
        .arg(cli_dir.path().join("config.yaml"))
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap();
    for port in [m_socks, c_socks] {
        let mut up = false;
        for _ in 0..300 {
            if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_ok()
            {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(up, "mihomo client never opened socks port {port}");
    }
    let _cli = Peer(cli_child);

    // Warm up each connection.
    let _ = socks5_tcp_bulk(m_socks, tcp_echo, 256 * 1024).await;
    let _ = socks5_tcp_bulk(c_socks, tcp_echo, 256 * 1024).await;

    let tcp_bytes = 16 * 1024 * 1024;
    let mut m_tcps = Vec::with_capacity(3);
    let mut c_tcps = Vec::with_capacity(3);
    for round in 0..3 {
        if round % 2 == 0 {
            m_tcps.push(socks5_tcp_bulk(m_socks, tcp_echo, tcp_bytes).await);
            c_tcps.push(socks5_tcp_bulk(c_socks, tcp_echo, tcp_bytes).await);
        } else {
            c_tcps.push(socks5_tcp_bulk(c_socks, tcp_echo, tcp_bytes).await);
            m_tcps.push(socks5_tcp_bulk(m_socks, tcp_echo, tcp_bytes).await);
        }
    }
    let m_tcp = m_tcps.iter().sum::<f64>() / m_tcps.len() as f64;
    let c_tcp = c_tcps.iter().sum::<f64>() / c_tcps.len() as f64;

    let udp_pkts = 2048;
    let udp_len = 1024;
    let mut m_udps = Vec::with_capacity(3);
    let mut c_udps = Vec::with_capacity(3);
    for round in 0..3 {
        if round % 2 == 0 {
            m_udps.push(socks5_udp_bulk(m_socks, udp_echo, udp_pkts, udp_len).await);
            c_udps.push(socks5_udp_bulk(c_socks, udp_echo, udp_pkts, udp_len).await);
        } else {
            c_udps.push(socks5_udp_bulk(c_socks, udp_echo, udp_pkts, udp_len).await);
            m_udps.push(socks5_udp_bulk(m_socks, udp_echo, udp_pkts, udp_len).await);
        }
    }
    let m_udp = m_udps.iter().sum::<f64>() / m_udps.len() as f64;
    let c_udp = c_udps.iter().sum::<f64>() / c_udps.len() as f64;

    println!(
        "| workload (3 rounds) | mihomo server (Mbit/s) | Concord server (Mbit/s) | ratio |\n\
         |---|---|---|---|\n\
         | TCP 16 MiB echo | {m_tcp:.1} ({:.1}, {:.1}, {:.1}) | {c_tcp:.1} ({:.1}, {:.1}, {:.1}) | {:.2}x |\n\
         | UDP 2 MiB (2048x1024B) | {m_udp:.1} ({:.1}, {:.1}, {:.1}) | {c_udp:.1} ({:.1}, {:.1}, {:.1}) | {:.2}x |",
        m_tcps[0],
        m_tcps[1],
        m_tcps[2],
        c_tcps[0],
        c_tcps[1],
        c_tcps[2],
        c_tcp / m_tcp.max(0.01),
        m_udps[0],
        m_udps[1],
        m_udps[2],
        c_udps[0],
        c_udps[1],
        c_udps[2],
        c_udp / m_udp.max(0.01),
    );
}
