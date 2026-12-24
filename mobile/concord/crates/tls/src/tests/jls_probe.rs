#![allow(
    clippy::disallowed_methods,
    reason = "the 3-arm JLS differential probe talks to loopback listeners directly"
)]

//! Three-arm differential probe for TCP JLS (`mihomo alpha 3c0d10a5` vs Concord direct
//! `JlsServer::admit` vs Concord `concord-desktop` listener).
//!
//! Run with:
//! `CONCORD_MIHOMO=<mihomo 3c0d10a5> CONCORD_DESKTOP=<concord-desktop> cargo test -p concord-tls jls_probe -- --ignored --nocapture`

use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use concord_common::BoxStream;
use concord_common::sync::lock;
use rcgen::{CertificateParams, DistinguishedName, KeyPair, PKCS_ECDSA_P256_SHA256, SerialNumber};
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};

use super::support::{Ca, ServerSpec, server_config};
use crate::server::ServeOutcome;
use crate::server::{JlsServer, JlsServerOptions};
use crate::tls13::schedule::{
    CT_APPLICATION_DATA, CT_CHANGE_CIPHER_SPEC, CT_HANDSHAKE, RecordKey, Suite,
    application_secrets, handshake_secrets,
};
use crate::tls13::wire::{Cursor, HS_NEW_SESSION_TICKET};
use crate::{ClientFingerprint, JlsAuth, TlsConnector, TlsOptions, TrustStore};

const SNI: &str = "jls.test";
const USER: &str = "alice";
const PASS: &str = "jls-secret";
const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
const RATE_LIMIT_BPS: u64 = 16_000; // 16 kbps = 2000 B/s
const PATIENCE: Duration = Duration::from_secs(10);

static DEST_TRUST: OnceLock<Arc<TrustStore>> = OnceLock::new();

const PROBES: &[&str] = &[
    "authenticated",
    "stranger-tls13",
    "non-tls-http",
    "tls12-client",
    "wrong-sni",
    "wrong-user",
    "fragmented-hello-authed",
    "fragmented-hello-stranger",
    "close-at-once",
    "limited-stranger",
];

fn dest_of(probe: &str) -> usize {
    if probe == "limited-stranger" {
        2
    } else if probe == "non-tls-http" {
        1
    } else {
        0
    }
}

fn p256_cert() -> (Vec<u8>, Vec<u8>) {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
    let mut params = CertificateParams::default();
    params.distinguished_name = DistinguishedName::new();
    params.serial_number = Some(SerialNumber::from(vec![1]));
    let now = OffsetDateTime::now_utc();
    params.not_before = now - TimeDuration::days(365);
    params.not_after = now + TimeDuration::days(365);
    let cert = params.self_signed(&key).unwrap();
    (cert.der().to_vec(), key.serialize_der())
}

async fn tls_dest(ca: &Ca) -> SocketAddr {
    let leaf = ca.leaf(&[SNI, "wrong.test"]);
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config(
        &leaf,
        &ServerSpec {
            alpn: vec![b"h2", b"http/1.1"],
            ..ServerSpec::default()
        },
    ));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(stream).await else {
                    return;
                };
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = tls.read(&mut buf).await {
                    if tls.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

async fn http_dest() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                if let Ok(n @ 1..) = stream.read(&mut buf).await {
                    let resp = format!("HTTP/1.1 200 OK\r\nX-Echo-Len: {n}\r\n\r\n");
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                }
            });
        }
    });
    addr
}

async fn echo_dest() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n @ 1..) = stream.read(&mut buf).await {
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

type Received = Arc<Mutex<Vec<Vec<u8>>>>;

async fn tap(dest: SocketAddr) -> (SocketAddr, Received) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let received = Received::default();
    let record = received.clone();
    tokio::spawn(async move {
        while let Ok((server, _)) = listener.accept().await {
            let slot = {
                let mut all = lock(&record);
                all.push(Vec::new());
                all.len() - 1
            };
            let record = record.clone();
            tokio::spawn(async move {
                let Ok(dest) = TcpStream::connect(dest).await else {
                    return;
                };
                let (mut from_server, mut to_server) = server.into_split();
                let (mut from_dest, mut to_dest) = dest.into_split();
                let up = async {
                    let mut buf = vec![0u8; 1 << 16];
                    while let Ok(read @ 1..) = from_server.read(&mut buf).await {
                        lock(&record)[slot].extend_from_slice(&buf[..read]);
                        if to_dest.write_all(&buf[..read]).await.is_err() {
                            return;
                        }
                    }
                    let _ = to_dest.shutdown().await;
                };
                let down = async {
                    let _ = tokio::io::copy(&mut from_dest, &mut to_server).await;
                    let _ = to_server.shutdown().await;
                };
                tokio::join!(up, down);
            });
        }
    });
    (addr, received)
}

async fn start_concord_direct(dest: SocketAddr, rate_limit_bps: u64) -> SocketAddr {
    let (cert_der, cert_key) = p256_cert();
    let server = Arc::new(
        JlsServer::new(
            JlsServerOptions {
                users: vec![JlsAuth {
                    username: USER.into(),
                    password: PASS.into(),
                }],
                server_name: SNI.into(),
                alpn: vec!["h2".into(), "http/1.1".into()],
                rate_limit_bps,
                cert_der,
                cert_key,
            },
            Arc::default(),
        )
        .unwrap(),
    );
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let server = server.clone();
            tokio::spawn(async move {
                let dial = move || async move {
                    let d = TcpStream::connect(dest).await?;
                    Ok(Box::new(d) as BoxStream)
                };
                let Ok(rest) = server.admit(Box::new(client), dial).await else {
                    return;
                };
                if let Ok(ServeOutcome::Established(mut accepted)) = rest.await {
                    let mut buf = [0u8; 4096];
                    while let Ok(n @ 1..) = accepted.stream.read(&mut buf).await {
                        if accepted.stream.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                }
            });
        }
    });
    addr
}

struct Peer(Child);

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn start_peer(
    binary: &str,
    first: &[&str],
    dir: &Path,
    dests: &[(SocketAddr, u64)],
) -> (Peer, Vec<SocketAddr>) {
    let level = std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "warning".to_owned());
    let mut config = format!("log-level: {level}\nipv6: false\nlisteners:\n");
    let mut addrs = Vec::new();
    for (index, (dest, rate_limit)) in dests.iter().enumerate() {
        let port = concord_test_support::port_to_bind_later();
        addrs.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let _ = writeln!(
            config,
            "  - {{name: jls-{index}, type: vless, listen: 127.0.0.1, port: {port}, \
             users: [{{username: probe, uuid: {UUID}}}], \
             jls-config: {{enable: true, dest: '{dest}', sni: '{SNI}', alpn: [h2, http/1.1], \
             users: [{{username: '{USER}', password: '{PASS}'}}], rate-limit: {rate_limit}, proxy: DIRECT}}}}"
        );
    }
    config.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(dir.join("config.yaml"), config).unwrap();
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
    for addr in &addrs {
        let mut listening = false;
        for _ in 0..300 {
            if let Ok(Some(status)) = child.try_wait() {
                panic!(
                    "{binary} exited ({status}):\n{}",
                    std::fs::read_to_string(dir.join("peer.log")).unwrap_or_default()
                );
            }
            if TcpStream::connect(addr).await.is_ok() {
                listening = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(listening, "{binary} never listened on {addr}");
    }
    (Peer(child), addrs)
}

#[derive(Debug, PartialEq, Eq)]
struct HandshakeShape {
    suite: u16,
    sh_exts: Vec<u16>,
    ee_exts: Vec<u16>,
    alpn: Option<String>,
    cert_p256: bool,
    cert_serial_one: bool,
    cert_empty_dn: bool,
    verify_scheme: u16,
    flight_app_records: usize,
    ee_record_len: usize,
    finished_record_len: usize,
    nst_record_len: usize,
    nst_lifetime: u32,
    nst_nonce_len: usize,
    nst_label_len: usize,
    nst_exts_len: usize,
    dest_dials: usize,
}

/// Performs a raw TLS 1.3 JLS handshake to compare ServerHello, EncryptedExtensions,
/// Certificate, CertificateVerify, Finished, and NewSessionTicket wire shape.
async fn inspect_authenticated_handshake(
    addr: SocketAddr,
    split_hello: bool,
) -> Result<HandshakeShape, String> {
    let secret_key = aws_lc_rs::agreement::EphemeralPrivateKey::generate(
        &aws_lc_rs::agreement::X25519,
        &aws_lc_rs::rand::SystemRandom::new(),
    )
    .unwrap();
    let client_pub = secret_key.compute_public_key().unwrap();

    // Build a standard TLS 1.3 ClientHello with X25519 key share, SNI, ALPN, and JLS random.
    let mut ch = build_tls13_client_hello(SNI, client_pub.as_ref(), &["h2", "http/1.1"]);
    let auth = JlsAuth {
        username: USER.into(),
        password: PASS.into(),
    };
    auth.seal(&mut ch).map_err(|e| format!("seal: {e}"))?;

    let mut rec = Vec::with_capacity(5 + ch.len());
    rec.extend_from_slice(&[CT_HANDSHAKE, 3, 1]);
    rec.extend_from_slice(&(ch.len() as u16).to_be_bytes());
    rec.extend_from_slice(&ch);

    let mut conn = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("connect: {e}"))?;
    if split_hello {
        conn.write_all(&rec[..10]).await.unwrap();
        conn.flush().await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        conn.write_all(&rec[10..]).await.unwrap();
    } else {
        conn.write_all(&rec).await.unwrap();
    }
    conn.flush().await.unwrap();

    // Read ServerHello record.
    let (kind, sh_bytes) = read_record(&mut conn).await?;
    if kind != CT_HANDSHAKE || sh_bytes.first() != Some(&2) {
        return Err(format!("expected ServerHello, got kind={kind}"));
    }
    if !auth.verify(&sh_bytes).map_err(|e| format!("verify: {e}"))? {
        return Err("ServerHello JLS verification failed".into());
    }
    let (suite_id, sh_exts, server_pub) = parse_server_hello(&sh_bytes)?;
    let suite = Suite::from_id(suite_id).ok_or_else(|| format!("unknown suite {suite_id:#x}"))?;

    // Compute handshake traffic keys.
    let shared = aws_lc_rs::agreement::agree_ephemeral(
        secret_key,
        aws_lc_rs::agreement::UnparsedPublicKey::new(&aws_lc_rs::agreement::X25519, &server_pub),
        (),
        |key| Ok(key.to_vec()),
    )
    .map_err(|_| "X25519 agree failed".to_owned())?;
    let mut hello_transcript = Vec::with_capacity(ch.len() + sh_bytes.len());
    hello_transcript.extend_from_slice(&ch);
    hello_transcript.extend_from_slice(&sh_bytes);
    let hs = handshake_secrets(suite.hash(), &shared, &hello_transcript);
    let mut server_hs_key = RecordKey::new(suite, &hs.server).map_err(|e| e.to_string())?;

    let mut full_transcript = hello_transcript;
    let mut plain_hs = Vec::new();
    let mut ee_exts = Vec::new();
    let mut alpn = None;
    let mut cert_der = Vec::new();
    let mut verify_scheme = 0u16;
    let mut app_record_lens = Vec::new();
    let mut saw_finished = false;
    while !saw_finished {
        let (kind, mut body) = read_record(&mut conn).await?;
        if kind == CT_CHANGE_CIPHER_SPEC {
            continue;
        }
        if kind != CT_APPLICATION_DATA {
            return Err(format!("unexpected record kind {kind} in server flight"));
        }
        app_record_lens.push(body.len());
        let header = [kind, 3, 3, (body.len() >> 8) as u8, body.len() as u8];
        let (inner_kind, inner_len) = server_hs_key
            .open_in_place(&header, &mut body)
            .map_err(|e| format!("open server hs: {e}"))?;
        if inner_kind != CT_HANDSHAKE {
            return Err(format!("unexpected inner kind {inner_kind}"));
        }
        plain_hs.extend_from_slice(&body[..inner_len]);
        while plain_hs.len() >= 4 {
            let msg_len = ((plain_hs[1] as usize) << 16)
                | ((plain_hs[2] as usize) << 8)
                | plain_hs[3] as usize;
            if plain_hs.len() < 4 + msg_len {
                break;
            }
            let msg: Vec<u8> = plain_hs.drain(..4 + msg_len).collect();
            full_transcript.extend_from_slice(&msg);
            match msg[0] {
                8 => {
                    let (exts, negotiated) = parse_encrypted_extensions(&msg[4..])?;
                    ee_exts = exts;
                    alpn = negotiated;
                }
                11 => {
                    cert_der = parse_first_cert(&msg[4..])?;
                }
                15 => {
                    if msg.len() < 6 {
                        return Err("short CertificateVerify".into());
                    }
                    verify_scheme = u16::from_be_bytes([msg[4], msg[5]]);
                }
                20 => {
                    saw_finished = true;
                }
                _ => {}
            }
        }
    }

    // Server sends NewSessionTicket sealed with the server application key in the first flight.
    let (_, server_app_secret) = application_secrets(suite.hash(), &hs.master, &full_transcript);
    let mut server_app_key =
        RecordKey::new(suite, &server_app_secret).map_err(|e| e.to_string())?;
    let (nst_kind, mut nst_body) = read_record(&mut conn).await?;
    if nst_kind != CT_APPLICATION_DATA {
        return Err(format!(
            "expected NewSessionTicket record, got kind={nst_kind}"
        ));
    }
    let nst_record_len = nst_body.len();
    app_record_lens.push(nst_record_len);
    let nst_header = [
        nst_kind,
        3,
        3,
        (nst_body.len() >> 8) as u8,
        nst_body.len() as u8,
    ];
    let (nst_inner_kind, nst_inner_len) = server_app_key
        .open_in_place(&nst_header, &mut nst_body)
        .map_err(|e| format!("open server NST: {e}"))?;
    if nst_inner_kind != CT_HANDSHAKE {
        return Err(format!("unexpected NST inner kind {nst_inner_kind}"));
    }
    let (nst_lifetime, nst_nonce_len, nst_label_len, nst_exts_len) =
        parse_new_session_ticket(&nst_body[..nst_inner_len])?;
    let mut extra = [0u8; 1];
    if let Ok(Ok(n @ 1..)) = timeout(Duration::from_millis(50), conn.read(&mut extra)).await {
        return Err(format!(
            "unexpected extra {n} byte(s) after NewSessionTicket"
        ));
    }
    drop(conn);

    // P-256 curve OID 1.2.840.10045.3.1.7 = 06 08 2a 86 48 ce 3d 03 01 07
    let p256_oid = [0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
    Ok(HandshakeShape {
        suite: suite_id,
        sh_exts,
        ee_exts,
        alpn,
        cert_p256: cert_der.windows(p256_oid.len()).any(|w| w == p256_oid),
        cert_serial_one: cert_der.windows(3).any(|w| w == [0x02, 0x01, 0x01]),
        cert_empty_dn: !cert_der.windows(3).any(|w| w == [0x06, 0x03, 0x55]),
        verify_scheme,
        flight_app_records: app_record_lens.len(),
        ee_record_len: *app_record_lens.first().unwrap_or(&0),
        finished_record_len: *app_record_lens.get(3).unwrap_or(&0),
        nst_record_len,
        nst_lifetime,
        nst_nonce_len,
        nst_label_len,
        nst_exts_len,
        dest_dials: 0,
    })
}

fn build_tls13_client_hello(sni: &str, x25519_pub: &[u8], alpns: &[&str]) -> Vec<u8> {
    let mut exts = Vec::new();
    // SNI (0x0000)
    let mut sni_list = Vec::new();
    sni_list.push(0u8);
    sni_list.extend_from_slice(&(sni.len() as u16).to_be_bytes());
    sni_list.extend_from_slice(sni.as_bytes());
    exts.extend_from_slice(&0u16.to_be_bytes());
    exts.extend_from_slice(&((2 + sni_list.len()) as u16).to_be_bytes());
    exts.extend_from_slice(&(sni_list.len() as u16).to_be_bytes());
    exts.extend_from_slice(&sni_list);
    // supported_groups (0x000a): X25519, P-256
    exts.extend_from_slice(&10u16.to_be_bytes());
    exts.extend_from_slice(&6u16.to_be_bytes());
    exts.extend_from_slice(&4u16.to_be_bytes());
    exts.extend_from_slice(&0x001du16.to_be_bytes());
    exts.extend_from_slice(&0x0017u16.to_be_bytes());
    // signature_algorithms (0x000d): ecdsa_secp256r1_sha256, ed25519
    exts.extend_from_slice(&13u16.to_be_bytes());
    exts.extend_from_slice(&6u16.to_be_bytes());
    exts.extend_from_slice(&4u16.to_be_bytes());
    exts.extend_from_slice(&0x0403u16.to_be_bytes());
    exts.extend_from_slice(&0x0807u16.to_be_bytes());
    // ALPN (0x0010)
    if !alpns.is_empty() {
        let mut list = Vec::new();
        for p in alpns {
            list.push(p.len() as u8);
            list.extend_from_slice(p.as_bytes());
        }
        exts.extend_from_slice(&16u16.to_be_bytes());
        exts.extend_from_slice(&((2 + list.len()) as u16).to_be_bytes());
        exts.extend_from_slice(&(list.len() as u16).to_be_bytes());
        exts.extend_from_slice(&list);
    }
    // supported_versions (0x002b): TLS 1.3
    exts.extend_from_slice(&43u16.to_be_bytes());
    exts.extend_from_slice(&3u16.to_be_bytes());
    exts.push(2);
    exts.extend_from_slice(&0x0304u16.to_be_bytes());
    // psk_key_exchange_modes (0x002d): psk_dhe_ke (1)
    exts.extend_from_slice(&45u16.to_be_bytes());
    exts.extend_from_slice(&2u16.to_be_bytes());
    exts.push(1);
    exts.push(1);
    // key_share (0x0033): X25519
    let entry_len = 4 + x25519_pub.len();
    exts.extend_from_slice(&51u16.to_be_bytes());
    exts.extend_from_slice(&((2 + entry_len) as u16).to_be_bytes());
    exts.extend_from_slice(&(entry_len as u16).to_be_bytes());
    exts.extend_from_slice(&0x001du16.to_be_bytes());
    exts.extend_from_slice(&(x25519_pub.len() as u16).to_be_bytes());
    exts.extend_from_slice(x25519_pub);

    let mut body = Vec::new();
    body.extend_from_slice(&0x0303u16.to_be_bytes());
    body.extend_from_slice(&[0u8; 32]); // random (filled by JLS)
    body.push(32);
    body.extend_from_slice(&[0x42u8; 32]); // session id
    body.extend_from_slice(&6u16.to_be_bytes());
    body.extend_from_slice(&0x1301u16.to_be_bytes());
    body.extend_from_slice(&0x1302u16.to_be_bytes());
    body.extend_from_slice(&0x1303u16.to_be_bytes());
    body.push(1);
    body.push(0); // null compression
    body.extend_from_slice(&(exts.len() as u16).to_be_bytes());
    body.extend_from_slice(&exts);

    let mut msg = Vec::with_capacity(4 + body.len());
    msg.push(1);
    msg.push((body.len() >> 16) as u8);
    msg.push((body.len() >> 8) as u8);
    msg.push(body.len() as u8);
    msg.extend_from_slice(&body);
    msg
}

async fn read_record(conn: &mut TcpStream) -> Result<(u8, Vec<u8>), String> {
    let mut head = [0u8; 5];
    timeout(PATIENCE, conn.read_exact(&mut head))
        .await
        .map_err(|_| "timeout reading record header".to_owned())?
        .map_err(|e| format!("read header: {e}"))?;
    let len = u16::from_be_bytes([head[3], head[4]]) as usize;
    let mut body = vec![0u8; len];
    timeout(PATIENCE, conn.read_exact(&mut body))
        .await
        .map_err(|_| "timeout reading record body".to_owned())?
        .map_err(|e| format!("read body: {e}"))?;
    Ok((head[0], body))
}

fn parse_server_hello(msg: &[u8]) -> Result<(u16, Vec<u16>, Vec<u8>), String> {
    let mut cur = Cursor::new(msg);
    let _ = cur.take(4).map_err(|e| format!("short sh: {e}"))?;
    let _ = cur.u16().map_err(|e| format!("sh version: {e}"))?;
    let _ = cur.take(32).map_err(|e| format!("sh random: {e}"))?;
    let sid_len = usize::from(cur.u8().map_err(|e| format!("sh sid len: {e}"))?);
    let _ = cur.take(sid_len).map_err(|e| format!("sh sid: {e}"))?;
    let suite = cur.u16().map_err(|e| format!("sh suite: {e}"))?;
    let _ = cur.u8().map_err(|e| format!("sh comp: {e}"))?;
    let mut ext_cur = Cursor::new(cur.vec16().map_err(|e| format!("sh exts: {e}"))?);
    let mut sh_exts = Vec::new();
    let mut server_pub = Vec::new();
    while !ext_cur.is_empty() {
        let kind = ext_cur.u16().map_err(|e| format!("ext kind: {e}"))?;
        let mut body = Cursor::new(ext_cur.vec16().map_err(|e| format!("ext body: {e}"))?);
        sh_exts.push(kind);
        if kind == 51 {
            let _group = body.u16().map_err(|e| format!("ks group: {e}"))?;
            let share = body.vec16().map_err(|e| format!("ks share: {e}"))?;
            server_pub = share.to_vec();
        }
    }
    Ok((suite, sh_exts, server_pub))
}

fn parse_new_session_ticket(msg: &[u8]) -> Result<(u32, usize, usize, usize), String> {
    let mut cur = Cursor::new(msg);
    let kind = cur.u8().map_err(|e| format!("nst kind: {e}"))?;
    if kind != HS_NEW_SESSION_TICKET {
        return Err(format!("expected NewSessionTicket (4), got {kind}"));
    }
    let body_len = cur.u24().map_err(|e| format!("nst len: {e}"))?;
    let mut body = Cursor::new(cur.take(body_len).map_err(|e| format!("nst body: {e}"))?);
    if !cur.is_empty() {
        return Err("trailing bytes after NewSessionTicket".into());
    }
    let life = body.take(4).map_err(|e| format!("nst lifetime: {e}"))?;
    let lifetime = u32::from_be_bytes([life[0], life[1], life[2], life[3]]);
    let _age_add = body.take(4).map_err(|e| format!("nst age_add: {e}"))?;
    let nonce = body.vec8().map_err(|e| format!("nst nonce: {e}"))?;
    let label = body.vec16().map_err(|e| format!("nst label: {e}"))?;
    let exts = body.vec16().map_err(|e| format!("nst exts: {e}"))?;
    if !body.is_empty() {
        return Err("trailing bytes inside NewSessionTicket".into());
    }
    Ok((lifetime, nonce.len(), label.len(), exts.len()))
}

fn parse_encrypted_extensions(body: &[u8]) -> Result<(Vec<u16>, Option<String>), String> {
    let mut cur = Cursor::new(body);
    let mut exts = Cursor::new(cur.vec16().map_err(|e| format!("ee exts: {e}"))?);
    let mut ids = Vec::new();
    let mut alpn = None;
    while !exts.is_empty() {
        let kind = exts.u16().map_err(|e| format!("ee kind: {e}"))?;
        let mut eb = Cursor::new(exts.vec16().map_err(|e| format!("ee body: {e}"))?);
        ids.push(kind);
        if kind == 16 {
            let mut list = Cursor::new(eb.vec16().map_err(|e| format!("alpn list: {e}"))?);
            let len = usize::from(list.u8().map_err(|e| format!("alpn len: {e}"))?);
            let name = list.take(len).map_err(|e| format!("alpn bytes: {e}"))?;
            alpn = Some(String::from_utf8_lossy(name).into_owned());
        }
    }
    Ok((ids, alpn))
}

fn parse_first_cert(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut cur = Cursor::new(body);
    let ctx_len = usize::from(cur.u8().map_err(|e| format!("cert ctx len: {e}"))?);
    let _ = cur.take(ctx_len).map_err(|e| format!("cert ctx: {e}"))?;
    let mut list = Cursor::new(cur.vec24().map_err(|e| format!("cert list: {e}"))?);
    let cert = list.vec24().map_err(|e| format!("first cert: {e}"))?;
    Ok(cert.to_vec())
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Authed(HandshakeShape),
    FallbackTlsEcho { dest_dials: usize },
    FallbackHttp { status: String, dest_dials: usize },
    FallbackTls12 { dest_dials: usize },
    ClosedQuiet { dest_dials: usize },
    FallbackLimited { throttled: bool, dest_dials: usize },
    Error(String),
}

async fn run_probe(name: &str, addr: SocketAddr, received: &Received) -> Outcome {
    let before = lock(received).len();
    match name {
        "authenticated" => match inspect_authenticated_handshake(addr, false).await {
            Ok(mut shape) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                shape.dest_dials = lock(received).len() - before;
                Outcome::Authed(shape)
            }
            Err(err) => Outcome::Error(err),
        },
        "fragmented-hello-authed" => match inspect_authenticated_handshake(addr, true).await {
            Ok(mut shape) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                shape.dest_dials = lock(received).len() - before;
                Outcome::Authed(shape)
            }
            Err(err) => Outcome::Error(err),
        },
        "stranger-tls13" => probe_fallback_tls13(addr, SNI, None, false, received, before).await,
        "fragmented-hello-stranger" => {
            probe_fallback_tls13(addr, SNI, None, true, received, before).await
        }
        "wrong-sni" => {
            probe_rejected_jls_fallback(
                addr,
                "wrong.test",
                JlsAuth {
                    username: USER.into(),
                    password: PASS.into(),
                },
                received,
                before,
            )
            .await
        }
        "wrong-user" => {
            probe_rejected_jls_fallback(
                addr,
                SNI,
                JlsAuth {
                    username: "eve".into(),
                    password: "wrong".into(),
                },
                received,
                before,
            )
            .await
        }
        "non-tls-http" => {
            let mut s = TcpStream::connect(addr).await.unwrap();
            let req = b"GET / HTTP/1.1\r\nHost: jls.test\r\n\r\n";
            s.write_all(req).await.unwrap();
            let mut resp = Vec::new();
            let _ = timeout(PATIENCE, s.read_to_end(&mut resp)).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            Outcome::FallbackHttp {
                status: String::from_utf8_lossy(&resp).into_owned(),
                dest_dials: lock(received).len() - before,
            }
        }
        "tls12-client" => {
            // Minimal TLS 1.2 ClientHello (legacy_version 0x0303, no supported_versions).
            let mut body = vec![0x03, 0x03];
            body.extend_from_slice(&[0x11u8; 32]);
            body.push(0); // sid
            body.extend_from_slice(&2u16.to_be_bytes());
            body.extend_from_slice(&0xc02fu16.to_be_bytes());
            body.extend_from_slice(&[1, 0]);
            let mut hs = vec![1, 0, (body.len() >> 8) as u8, body.len() as u8];
            hs.extend_from_slice(&body);
            let mut rec = vec![CT_HANDSHAKE, 3, 1, (hs.len() >> 8) as u8, hs.len() as u8];
            rec.extend_from_slice(&hs);
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(&rec).await.unwrap();
            let mut resp = [0u8; 64];
            let _ = timeout(Duration::from_secs(3), s.read(&mut resp)).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            Outcome::FallbackTls12 {
                dest_dials: lock(received).len() - before,
            }
        }
        "close-at-once" => {
            let s = TcpStream::connect(addr).await.unwrap();
            drop(s);
            tokio::time::sleep(Duration::from_millis(150)).await;
            Outcome::ClosedQuiet {
                dest_dials: lock(received).len() - before,
            }
        }
        "limited-stranger" => {
            let mut s = TcpStream::connect(addr).await.unwrap();
            let payload = vec![0x61u8; 6 * 1024]; // 6 KiB > 2 KB/s burst -> >= 1 s
            let start = Instant::now();
            s.write_all(&payload).await.unwrap();
            let mut got = vec![0u8; payload.len()];
            let res = timeout(Duration::from_secs(15), s.read_exact(&mut got)).await;
            let elapsed = start.elapsed();
            drop(s);
            tokio::time::sleep(Duration::from_millis(100)).await;
            match res {
                Ok(Ok(_)) if got == payload => Outcome::FallbackLimited {
                    throttled: elapsed >= Duration::from_secs(1),
                    dest_dials: lock(received).len() - before,
                },
                Ok(Ok(_)) => Outcome::Error("echo payload mismatch".into()),
                Ok(Err(err)) => Outcome::Error(format!("echo read error: {err}")),
                Err(_) => Outcome::Error("echo read timeout".into()),
            }
        }
        other => Outcome::Error(format!("unknown probe {other}")),
    }
}

async fn probe_rejected_jls_fallback(
    addr: SocketAddr,
    sni: &str,
    auth: JlsAuth,
    received: &Received,
    before: usize,
) -> Outcome {
    let secret_key = aws_lc_rs::agreement::EphemeralPrivateKey::generate(
        &aws_lc_rs::agreement::X25519,
        &aws_lc_rs::rand::SystemRandom::new(),
    )
    .unwrap();
    let client_pub = secret_key.compute_public_key().unwrap();
    let mut ch = build_tls13_client_hello(sni, client_pub.as_ref(), &["h2", "http/1.1"]);
    let right = JlsAuth {
        username: USER.into(),
        password: PASS.into(),
    };
    if let Err(err) = auth.seal(&mut ch) {
        return Outcome::Error(format!("seal: {err}"));
    }
    let mut rec = Vec::with_capacity(5 + ch.len());
    rec.extend_from_slice(&[CT_HANDSHAKE, 3, 1]);
    rec.extend_from_slice(&(ch.len() as u16).to_be_bytes());
    rec.extend_from_slice(&ch);

    let mut conn = match TcpStream::connect(addr).await {
        Ok(c) => c,
        Err(err) => return Outcome::Error(format!("connect: {err}")),
    };
    if let Err(err) = conn.write_all(&rec).await {
        return Outcome::Error(format!("write: {err}"));
    }
    let (kind, sh_bytes) = match read_record(&mut conn).await {
        Ok(r) => r,
        Err(err) => return Outcome::Error(err),
    };
    if kind != CT_HANDSHAKE || sh_bytes.first() != Some(&2) {
        return Outcome::Error(format!("expected dest ServerHello, got kind={kind}"));
    }
    if auth.verify(&sh_bytes).unwrap_or(false) || right.verify(&sh_bytes).unwrap_or(false) {
        return Outcome::Error("rejected JLS probe received JLS-sealed ServerHello".into());
    }
    drop(conn);
    tokio::time::sleep(Duration::from_millis(100)).await;
    Outcome::FallbackTlsEcho {
        dest_dials: lock(received).len() - before,
    }
}

async fn probe_fallback_tls13(
    addr: SocketAddr,
    sni: &str,
    jls: Option<JlsAuth>,
    fragmented: bool,
    received: &Received,
    before: usize,
) -> Outcome {
    let trust = DEST_TRUST.get().unwrap().clone();
    let opts = TlsOptions {
        jls,
        client_fingerprint: Some(ClientFingerprint::Chrome),
        ..TlsOptions::default()
    };
    let connector = TlsConnector::new(opts, trust).unwrap();
    let stream = TcpStream::connect(addr).await.unwrap();
    let io: BoxStream = if fragmented {
        Box::new(FragmentFirstWrite {
            inner: stream,
            first_done: false,
        })
    } else {
        Box::new(stream)
    };
    match timeout(PATIENCE, connector.connect(io, sni)).await {
        Ok(Ok(mut tls)) => {
            tls.write_all(b"dest-echo").await.unwrap();
            tls.flush().await.unwrap();
            let mut buf = [0u8; 9];
            if let Err(err) = timeout(PATIENCE, tls.read_exact(&mut buf)).await {
                return Outcome::Error(format!("dest echo timeout: {err}"));
            }
            if &buf != b"dest-echo" {
                return Outcome::Error(format!("dest echo mismatch: {buf:?}"));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            Outcome::FallbackTlsEcho {
                dest_dials: lock(received).len() - before,
            }
        }
        Ok(Err(err)) => Outcome::Error(format!("fallback tls connect error: {err}")),
        Err(_) => Outcome::Error("fallback tls connect timeout".into()),
    }
}

struct FragmentFirstWrite {
    inner: TcpStream,
    first_done: bool,
}

impl concord_common::Stream for FragmentFirstWrite {}

impl tokio::io::AsyncRead for FragmentFirstWrite {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for FragmentFirstWrite {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if !self.first_done && buf.len() > 10 {
            self.first_done = true;
            return std::pin::Pin::new(&mut self.inner).poll_write(cx, &buf[..10]);
        }
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[derive(Default)]
struct Arm {
    addrs: Vec<SocketAddr>,
    received: Vec<Received>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO (alpha 3c0d10a5 with JLS) and optional CONCORD_DESKTOP"]
async fn mihomo_and_concord_answer_jls_probes_alike() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let ca = Ca::new();
    let _ = DEST_TRUST.set(ca.trust());

    let dests = [
        (tls_dest(&ca).await, 0u64),
        (http_dest().await, 0u64),
        (echo_dest().await, RATE_LIMIT_BPS),
    ];

    let (mut ours, mut theirs, mut engine) = (Arm::default(), Arm::default(), Arm::default());
    let (mut mihomo_dests, mut engine_dests) = (Vec::new(), Vec::new());
    for (dest, limit) in dests {
        let (addr, rec) = tap(dest).await;
        ours.addrs.push(start_concord_direct(addr, limit).await);
        ours.received.push(rec);

        let (addr, rec) = tap(dest).await;
        mihomo_dests.push((addr, limit));
        theirs.received.push(rec);

        let (addr, rec) = tap(dest).await;
        engine_dests.push((addr, limit));
        engine.received.push(rec);
    }

    let mihomo_dir = tempfile::tempdir().unwrap();
    let (_mihomo, addrs) = start_peer(&binary, &[], mihomo_dir.path(), &mihomo_dests).await;
    theirs.addrs = addrs;

    let desktop = std::env::var("CONCORD_DESKTOP").ok();
    let engine_dir = tempfile::tempdir().unwrap();
    let mut _desktop = None;
    if let Some(desktop) = &desktop {
        let (peer, addrs) = start_peer(desktop, &["run"], engine_dir.path(), &engine_dests).await;
        _desktop = Some(peer);
        engine.addrs = addrs;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    let mut table = String::from(
        "| probe | mihomo | Concord | Concord listener | same |\n|---|---|---|---|---|\n",
    );
    let mut differ = Vec::new();
    for &name in PROBES {
        let idx = dest_of(name);
        let m_out = run_probe(name, theirs.addrs[idx], &theirs.received[idx]).await;
        let c_out = run_probe(name, ours.addrs[idx], &ours.received[idx]).await;
        let l_out = if desktop.is_some() {
            Some(run_probe(name, engine.addrs[idx], &engine.received[idx]).await)
        } else {
            None
        };
        let same = m_out == c_out && l_out.as_ref().is_none_or(|l| *l == m_out);
        if !same || matches!(m_out, Outcome::Error(_)) {
            differ.push(format!("{name}: m={m_out:?} c={c_out:?} l={l_out:?}"));
        }
        let l_str = l_out
            .as_ref()
            .map_or_else(|| "-".to_owned(), |v| format!("{v:?}"));
        let _ = writeln!(
            table,
            "| {name} | {m_out:?} | {c_out:?} | {l_str} | {} |",
            if same { "yes" } else { "NO" }
        );
    }
    println!("{table}");
    assert!(
        differ.is_empty(),
        "JLS 3-arm probe diffs:\n{}",
        differ.join("\n")
    );
}
