#![allow(
    clippy::disallowed_methods,
    reason = "the probe talks to loopback listeners directly"
)]

//! The same inputs to mihomo's REALITY listener and to Concord's `serve`, both with one key, one
//! short id, one name and one dest, compared by what the client hears and how the connection
//! ends. Run with `CONCORD_MIHOMO=<mihomo 3c0d10a5> cargo test -p concord-tls reality_probe --
//! --ignored --nocapture`; `CONCORD_CASE=<name>[,<name>…]` runs those probes.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::agreement::{self, X25519};
use aws_lc_rs::rand::fill;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use concord_common::BoxStream;
use concord_common::sync::lock;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout};

use super::support::{Ca, ServerSpec, server_config};
use crate::fingerprints::ClientFingerprint;
use crate::reality::server::testing::reality_cert_der;
use crate::reality::server::{FallbackLimit, RealityServer, RealityServerOptions};
use crate::reality::{CT_APPLICATION_DATA, CT_HANDSHAKE, RealityClient, RecordKey};
use crate::record_io::RecordIo;
use crate::server::ServeOutcome;
use crate::tls13::schedule::application_secrets;
use crate::{RealityOptions, TlsConnector, TlsOptions, TrustStore};

const NAME: &str = "reality.test";
const SHORT_ID: [u8; 8] = [0x5e, 0x77, 0, 0, 0, 0, 0, 0];
const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
const MAX_TIME_DIFF: Duration = Duration::from_secs(60);
/// How long a quiet connection is watched before it counts as left open.
const QUIET: Duration = Duration::from_secs(3);
/// How long the probes in [`LONG`] watch, to see a server's own deadline.
const LONG_QUIET: Duration = Duration::from_secs(40);
const LONG: &[&str] = &[
    "silent-long",
    "hello-truncated-long",
    "authenticated-then-silent",
];
/// Probes that differ by a choice `.agents/reference-choices.md` records.
const RECORDED: &[(&str, &str)] = &[
    (
        "authenticated-then-silent",
        "REALITY client Finished bound: FINISHED_TIMEOUT",
    ),
    (
        "unparsable-certificate",
        "REALITY client Finished bound: unexpected_message for decode_error",
    ),
];
const BANNER: &[u8] = b"220 dest speaks first\r\n";
const BANNER_LIFE: Duration = Duration::from_millis(200);
const LIMIT: FallbackLimit = FallbackLimit {
    after_bytes: 0,
    bytes_per_sec: 1000,
    burst_bytes_per_sec: 1000,
};
static DEST_TRUST: OnceLock<Arc<TrustStore>> = OnceLock::new();
/// Which listener a probe goes to: 0 to the TLS server, 1 to [`banner_dest`], 2 to
/// [`closing_dest`], 3 to the TLS server with [`LIMIT`] each way, 4 to
/// [`banner_then_closing_dest`] with [`LIMIT`].
fn dest_of(probe: &str) -> usize {
    if probe.starts_with("limited-banner-") {
        4
    } else if probe.starts_with("limited-") {
        3
    } else if probe.starts_with("banner-") {
        1
    } else if probe.starts_with("closing-") {
        2
    } else {
        0
    }
}
const CT_CCS: u8 = 20;
const CT_ALERT: u8 = 21;

const PROBES: &[&str] = &[
    "silent",
    "limited-more-after-dest-closed",
    "limited-stranger-echo",
    "limited-banner-ends-while-the-upload-waits",
    "banner-silent",
    "banner-then-hello",
    "banner-hello-at-once",
    "closing-silent",
    "closing-hello",
    "closing-stranger",
    "silent-long",
    "hello-truncated-long",
    "authenticated-then-silent",
    "unparsable-certificate",
    "close-at-once",
    "no-key",
    "wrong-short-id",
    "stale-time",
    "future-time",
    "wrong-name",
    "stranger-then-close-write",
    "hello-truncated-then-close-write",
    "hello-truncated-then-wait",
    "hello-in-two-records",
    "first-record-16641",
    "first-record-sslv2",
    "first-record-app-data",
    "authenticated-then-wait",
    "authenticated-then-close-write",
    "finished",
    "wrong-finished",
    "finished-then-trailing-byte",
    "wrong-finished-then-trailing-byte",
    "unknown-handshake-type",
    "hello-request",
    "ccs-then-finished",
    "ccs-wrong-content",
    "ccs-16385",
    "ccs-32-then-finished",
    "ccs-33",
    "user-canceled-then-finished",
    "close-notify",
    "warning-alert",
    "fatal-alert",
    "app-data-before-finished",
    "finished-bad-mac",
    "record-16640-garbage",
    "record-16641",
    "plaintext-16385",
    "sslv2-after-flight",
    "fallback-dest-closes",
];

struct Keys {
    private: [u8; 32],
    public: [u8; 32],
}

fn keys() -> Keys {
    let mut private = [0; 32];
    fill(&mut private).unwrap();
    let public = agreement::PrivateKey::from_private_key(&X25519, &private)
        .unwrap()
        .compute_public_key()
        .unwrap()
        .as_ref()
        .try_into()
        .unwrap();
    Keys { private, public }
}

/// A TLS 1.3 echo server on loopback, for both listeners to dial.
async fn dest(ca: &Ca) -> SocketAddr {
    let names: Vec<String> = (0..30).map(|n| format!("name-{n}.dest.test")).collect();
    let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
    names.push(NAME);
    let spec = ServerSpec {
        alpn: Vec::new(),
        tls13_only: true,
        request_client_cert: false,
    };
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config(&ca.leaf(&names), &spec));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(stream).await else {
                    return;
                };
                let mut buf = [0; 4096];
                while let Ok(read @ 1..) = stream.read(&mut buf).await {
                    if stream.write_all(&buf[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

/// What the REALITY listener will do per connection: dial dest, `serve`, then echo.
async fn concord(keys: &Keys, dest: SocketAddr, limit: FallbackLimit) -> SocketAddr {
    let (cert_der, cert_key) = reality_cert_der();
    let server = Arc::new(
        RealityServer::new(
            RealityServerOptions {
                private_key: keys.private,
                server_names: HashSet::from([NAME.to_owned()]),
                short_ids: HashSet::from([SHORT_ID]),
                max_time_diff: MAX_TIME_DIFF,
                upload: limit,
                download: limit,
                cert_der,
                cert_key,
            },
            Arc::default(),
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
                let Ok(dest) = TcpStream::connect(dest).await else {
                    return;
                };
                match server
                    .serve(Box::new(client), Box::new(dest), oneshot::channel().0)
                    .await
                {
                    Ok(ServeOutcome::Established(mut stream)) => {
                        let mut buf = [0; 4096];
                        while let Ok(read @ 1..) = stream.read(&mut buf).await {
                            if stream.write_all(&buf[..read]).await.is_err() {
                                break;
                            }
                        }
                    }
                    Ok(ServeOutcome::Relayed) => {}
                    Err(err) => eprintln!("concord: {err}"),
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

/// mihomo, or Concord's own binary with `run` first, with a REALITY listener per dest in the
/// order of `dests`.
async fn listening(
    binary: &str,
    first: &[&str],
    dir: &Path,
    keys: &Keys,
    dests: &[(SocketAddr, FallbackLimit)],
) -> (Peer, Vec<SocketAddr>) {
    let level = std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "warning".to_owned());
    let mut config = format!("log-level: {level}\nipv6: false\nlisteners:\n");
    let mut addrs = Vec::new();
    for (index, (dest, limit)) in dests.iter().enumerate() {
        let port = concord_test_support::port_to_bind_later();
        addrs.push(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
        let _ = writeln!(
            config,
            "  - {{name: reality-{index}, type: vless, listen: 127.0.0.1, port: {port}, users: \
             [{{username: probe, uuid: {UUID}}}], reality-config: {{dest: '{dest}', private-key: \
             {}, short-id: ['{}'], server-names: ['{NAME}'], max-time-difference: {}, \
             limit-fallback-upload: {}, limit-fallback-download: {}}}}}",
            URL_SAFE_NO_PAD.encode(keys.private),
            hex::encode(SHORT_ID),
            MAX_TIME_DIFF.as_micros(),
            yaml_limit(limit),
            yaml_limit(limit),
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
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(listening, "{binary} never listened on {addr}");
    }
    (Peer(child), addrs)
}

fn yaml_limit(limit: &FallbackLimit) -> String {
    format!(
        "{{after-bytes: {}, bytes-per-sec: {}, burst-bytes-per-sec: {}}}",
        limit.after_bytes, limit.bytes_per_sec, limit.burst_bytes_per_sec
    )
}

/// What each connection to it sent on to `dest`, in the order they came.
type Received = Arc<Mutex<Vec<Vec<u8>>>>;

/// A forwarder in front of `dest` that records what reaches it and passes each end on.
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
                    let mut buf = vec![0; 1 << 16];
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

/// A dest that greets first, then echoes.
async fn banner_dest() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                if stream.write_all(BANNER).await.is_err() {
                    return;
                }
                let (mut read, mut write) = stream.split();
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    addr
}

/// A dest that greets first and closes [`BANNER_LIFE`] later.
async fn banner_then_closing_dest() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = stream.write_all(BANNER).await;
                tokio::time::sleep(BANNER_LIFE).await;
            });
        }
    });
    addr
}

/// A dest that closes each connection as it comes.
async fn closing_dest() -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    addr
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Fin,
    Reset,
    Open,
}

/// What the client heard until the connection ended or went quiet, and when that was.
struct Heard {
    bytes: Vec<u8>,
    end: End,
    after: Duration,
}

async fn hear(io: &mut (impl AsyncRead + Unpin), quiet: Duration) -> Heard {
    let start = Instant::now();
    let mut bytes = Vec::new();
    let mut buf = vec![0; 1 << 16];
    let mut last = Duration::ZERO;
    loop {
        match timeout(quiet, io.read(&mut buf)).await {
            Err(_) => {
                return Heard {
                    bytes,
                    end: End::Open,
                    after: last,
                };
            }
            Ok(Ok(0)) => {
                return Heard {
                    bytes,
                    end: End::Fin,
                    after: start.elapsed(),
                };
            }
            Ok(Ok(read)) => {
                bytes.extend_from_slice(&buf[..read]);
                last = start.elapsed();
            }
            Ok(Err(_)) => {
                return Heard {
                    bytes,
                    end: End::Reset,
                    after: start.elapsed(),
                };
            }
        }
    }
}

/// Each record as `type:length`, or as its alert when `key` opens it.
fn records(bytes: &[u8], mut key: Option<&mut RecordKey>) -> String {
    let mut out = Vec::new();
    let mut rest = bytes;
    while let [kind, _, _, hi, lo, ..] = *rest {
        let len = usize::from(u16::from_be_bytes([hi, lo]));
        let Some(record) = rest.get(..5 + len) else {
            break;
        };
        rest = &rest[5 + len..];
        let opened = match (kind, key.as_deref_mut()) {
            (CT_APPLICATION_DATA, Some(key)) => {
                let header: [u8; 5] = record[..5].try_into().unwrap();
                let mut body = record[5..].to_vec();
                key.open_in_place(&header, &mut body)
                    .ok()
                    .map(|(inner, len)| match (inner, &body[..len]) {
                        (CT_ALERT, [level, code]) => format!("alert{level}:{code}"),
                        (inner, plain) => format!("{inner}:{}(sealed)", plain.len()),
                    })
            }
            _ => None,
        };
        out.push(opened.unwrap_or_else(|| format!("{kind}:{len}")));
    }
    if !rest.is_empty() {
        out.push(format!("partial:{}", rest.len()));
    }
    let mut collapsed: Vec<String> = Vec::new();
    let mut count = 0;
    for (index, item) in out.iter().enumerate() {
        count += 1;
        if out.get(index + 1) != Some(item) {
            collapsed.push(if count > 1 {
                format!("{item}×{count}")
            } else {
                item.clone()
            });
            count = 0;
        }
    }
    if collapsed.is_empty() {
        "nothing".to_owned()
    } else {
        collapsed.join(" ")
    }
}

#[derive(Clone)]
struct Seen {
    heard: String,
    end: End,
    after: Duration,
    /// What the client sent, to tell what of it reached dest.
    sent: Vec<u8>,
    dest: String,
}

impl Seen {
    fn of(heard: &Heard, key: Option<&mut RecordKey>) -> Self {
        Self {
            heard: records(&heard.bytes, key),
            end: heard.end,
            after: heard.after,
            sent: Vec::new(),
            dest: String::new(),
        }
    }

    fn then(mut self, more: &Self) -> Self {
        self.heard = format!("{} / {}", self.heard, more.heard);
        self.end = more.end;
        self.after += more.after;
        self.sent.extend_from_slice(&more.sent);
        self
    }

    fn sending(mut self, sent: &[u8]) -> Self {
        self.sent.extend_from_slice(sent);
        self
    }

    /// What dest got over the connections dialed for this probe, against what was sent.
    fn reaching(mut self, got: &[Vec<u8>]) -> Self {
        let sent = self.sent.as_slice();
        let each: Vec<String> = got
            .iter()
            .map(|got| {
                if got == sent {
                    "all".to_owned()
                } else if sent.starts_with(got) {
                    format!("all but {}", sent.len() - got.len())
                } else {
                    format!("other:{}", got.len())
                }
            })
            .collect();
        self.dest = if each.is_empty() {
            "none".to_owned()
        } else {
            each.join(",")
        };
        self
    }

    fn agrees(&self, other: &Self) -> bool {
        let close = |a: Duration, b: Duration| {
            let (a, b) = (a.as_secs_f64(), b.as_secs_f64());
            (a - b).abs() < 0.3_f64.max(a.max(b) / 10.0)
        };
        same_records(&self.heard, &other.heard)
            && self.end == other.end
            && self.dest == other.dest
            && close(self.after, other.after)
    }

    fn show(&self) -> String {
        format!(
            "{} {:?} {:.1}s, dest got {}",
            self.heard,
            self.end,
            self.after.as_secs_f64(),
            self.dest
        )
    }
}

/// Equal but for dest's encrypted flight, whose ECDSA P-256 signature is 70 to 72 bytes of DER.
fn same_records(ours: &str, theirs: &str) -> bool {
    let length = |token: &str| {
        token
            .strip_prefix("23:")
            .and_then(|len| len.parse::<i64>().ok())
            .filter(|len| *len >= 256)
    };
    let (ours, theirs): (Vec<&str>, Vec<&str>) =
        (ours.split(' ').collect(), theirs.split(' ').collect());
    ours.len() == theirs.len()
        && ours
            .iter()
            .zip(&theirs)
            .all(|(a, b)| match (length(a), length(b)) {
                (Some(a), Some(b)) => (a - b).abs() <= 2,
                _ => a == b,
            })
}

fn client(public: [u8; 32], short_id: [u8; 8]) -> RealityClient {
    RealityClient::new(
        RealityOptions {
            public_key: public,
            short_id,
            support_x25519mlkem768: false,
        },
        Some(ClientFingerprint::Chrome),
        Vec::new(),
        TrustStore::from_parts(Vec::new(), b"", Vec::new()),
        &TlsOptions::default().tasks,
    )
    .unwrap()
}

fn unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn name(text: &str) -> ServerName<'static> {
    ServerName::try_from(text.to_owned()).unwrap()
}

fn hello_record(public: [u8; 32], short_id: [u8; 8], sni: &str, unix: u64) -> Vec<u8> {
    client(public, short_id)
        .hello(&name(sni), unix)
        .unwrap()
        .record()
        .unwrap()
}

fn plain(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut record = vec![kind, 3, 3];
    record.extend_from_slice(&u16::try_from(body.len()).unwrap().to_be_bytes());
    record.extend_from_slice(body);
    record
}

/// A connection past the server's Finished, with what the probe needs to speak and listen.
struct Authenticated {
    io: BoxStream,
    hello: Vec<u8>,
    client_key: RecordKey,
    finished: Vec<u8>,
    alert_key: RecordKey,
}

async fn authenticated(addr: SocketAddr, public: [u8; 32]) -> Authenticated {
    let client = client(public, SHORT_ID);
    let target = name(NAME);
    let hello = client.hello(&target, unix()).unwrap();
    let record = hello.record().unwrap();
    let mut io = RecordIo::new(Box::new(TcpStream::connect(addr).await.unwrap()) as BoxStream);
    io.write_all(&record).await.unwrap();
    io.flush().await.unwrap();
    let handshake = hello.handshake(io).await.unwrap();
    assert!(handshake.is_authenticated(), "{addr} did not authenticate");
    let finished = handshake.client_finished();
    let (_, server) = application_secrets(
        handshake.hash,
        &handshake.secrets.master,
        &handshake.transcript,
    );
    Authenticated {
        alert_key: RecordKey::new(handshake.suite, &server).unwrap(),
        io: handshake.io.into_inner(),
        hello: record,
        client_key: handshake.client_key,
        finished,
    }
}

async fn after_flight(
    addr: SocketAddr,
    quiet: Duration,
    public: [u8; 32],
    sends: impl Fn(&mut Authenticated) -> Vec<u8>,
) -> Seen {
    let mut conn = authenticated(addr, public).await;
    let wire = sends(&mut conn);
    conn.io.write_all(&wire).await.unwrap();
    conn.io.flush().await.unwrap();
    let heard = hear(&mut conn.io, quiet).await;
    Seen::of(&heard, Some(&mut conn.alert_key))
        .sending(&conn.hello)
        .sending(&wire)
}

async fn raw(addr: SocketAddr, quiet: Duration, wire: &[u8], close_write: bool) -> Seen {
    let mut io = TcpStream::connect(addr).await.unwrap();
    io.write_all(wire).await.unwrap();
    if close_write {
        io.shutdown().await.unwrap();
    }
    Seen::of(&hear(&mut io, quiet).await, None).sending(wire)
}

/// What [`banner_dest`] sent back: its banner and the client's own bytes, each named.
fn echoed(heard: Heard, sent: &[u8]) -> Seen {
    let mut rest = heard.bytes.as_slice();
    let mut parts = Vec::new();
    if let Some(after) = rest.strip_prefix(BANNER) {
        parts.push("banner".to_owned());
        rest = after;
    }
    if !sent.is_empty() && rest.starts_with(sent) {
        parts.push("echo".to_owned());
        rest = &rest[sent.len()..];
    }
    if !rest.is_empty() {
        parts.push(format!("other:{}", rest.len()));
    }
    Seen {
        heard: if parts.is_empty() {
            "nothing".to_owned()
        } else {
            parts.join("+")
        },
        end: heard.end,
        after: heard.after,
        sent: sent.to_vec(),
        dest: String::new(),
    }
}

fn sealed(key: &mut RecordKey, message: &[u8]) -> Vec<u8> {
    key.seal(CT_HANDSHAKE, message).unwrap()
}

async fn probe(probe: &str, addr: SocketAddr, public: [u8; 32]) -> Seen {
    let mut other = [0; 32];
    fill(&mut other).unwrap();
    let other = agreement::PrivateKey::from_private_key(&X25519, &other)
        .unwrap()
        .compute_public_key()
        .unwrap()
        .as_ref()
        .try_into()
        .unwrap();
    let good = || hello_record(public, SHORT_ID, NAME, unix());
    let quiet = if LONG.contains(&probe) {
        LONG_QUIET
    } else {
        QUIET
    };
    match probe {
        "banner-silent" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            echoed(hear(&mut io, quiet).await, &[])
        }
        "banner-then-hello" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            let banner = echoed(hear(&mut io, QUIET).await, &[]);
            let hello = good();
            io.write_all(&hello).await.unwrap();
            banner.then(&echoed(hear(&mut io, QUIET).await, &hello))
        }
        "banner-hello-at-once" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            let hello = good();
            io.write_all(&hello).await.unwrap();
            echoed(hear(&mut io, QUIET).await, &hello)
        }
        "closing-silent" => raw(addr, quiet, &[], false).await,
        "closing-hello" => raw(addr, quiet, &good(), false).await,
        "closing-stranger" => {
            raw(
                addr,
                quiet,
                &hello_record(other, SHORT_ID, NAME, unix()),
                false,
            )
            .await
        }
        "silent-long" => raw(addr, quiet, &[], false).await,
        "hello-truncated-long" => raw(addr, quiet, &good()[..100], false).await,
        "authenticated-then-silent" => after_flight(addr, quiet, public, |_| Vec::new()).await,
        "unparsable-certificate" => {
            after_flight(addr, quiet, public, |c| {
                sealed(&mut c.client_key, &[11, 0, 0, 1, 0xff])
            })
            .await
        }
        "silent" => raw(addr, quiet, &[], false).await,
        "close-at-once" => raw(addr, quiet, &[], true).await,
        "no-key" => {
            raw(
                addr,
                quiet,
                &hello_record(other, SHORT_ID, NAME, unix()),
                false,
            )
            .await
        }
        "wrong-short-id" => {
            raw(
                addr,
                quiet,
                &hello_record(public, [1; 8], NAME, unix()),
                false,
            )
            .await
        }
        "stale-time" => {
            raw(
                addr,
                quiet,
                &hello_record(public, SHORT_ID, NAME, unix() - 3600),
                false,
            )
            .await
        }
        "future-time" => {
            raw(
                addr,
                quiet,
                &hello_record(public, SHORT_ID, NAME, unix() + 3600),
                false,
            )
            .await
        }
        "wrong-name" => {
            raw(
                addr,
                quiet,
                &hello_record(public, SHORT_ID, "other.test", unix()),
                false,
            )
            .await
        }
        "stranger-then-close-write" => {
            raw(
                addr,
                quiet,
                &hello_record(other, SHORT_ID, NAME, unix()),
                true,
            )
            .await
        }
        "hello-truncated-then-close-write" => raw(addr, quiet, &good()[..100], true).await,
        "hello-truncated-then-wait" => raw(addr, quiet, &good()[..100], false).await,
        "hello-in-two-records" => {
            let record = good();
            let body = &record[5..];
            let (first, second) = body.split_at(body.len() / 2);
            let mut wire = plain(CT_HANDSHAKE, first);
            wire.extend_from_slice(&plain(CT_HANDSHAKE, second));
            wire[1..3].copy_from_slice(&[3, 1]);
            let second_header = 5 + first.len();
            wire[second_header + 1..second_header + 3].copy_from_slice(&[3, 1]);
            raw(addr, quiet, &wire, false).await
        }
        "first-record-16641" => {
            let mut wire = good();
            wire[3..5].copy_from_slice(&16641u16.to_be_bytes());
            wire.resize(5 + 16641, 0);
            raw(addr, quiet, &wire, false).await
        }
        "first-record-sslv2" => {
            let mut wire = good();
            wire[0] = 0x80;
            raw(addr, quiet, &wire, false).await
        }
        "first-record-app-data" => {
            raw(addr, quiet, &plain(CT_APPLICATION_DATA, &[7; 64]), false).await
        }
        "authenticated-then-wait" => raw(addr, quiet, &good(), false).await,
        "authenticated-then-close-write" => raw(addr, quiet, &good(), true).await,
        "finished" => {
            after_flight(addr, quiet, public, |c| {
                sealed(&mut c.client_key, &c.finished)
            })
            .await
        }
        "wrong-finished" => {
            after_flight(addr, quiet, public, |c| {
                let mut finished = c.finished.clone();
                *finished.last_mut().unwrap() ^= 1;
                sealed(&mut c.client_key, &finished)
            })
            .await
        }
        "finished-then-trailing-byte" => {
            after_flight(addr, quiet, public, |c| {
                let mut finished = c.finished.clone();
                finished.push(0);
                sealed(&mut c.client_key, &finished)
            })
            .await
        }
        "wrong-finished-then-trailing-byte" => {
            after_flight(addr, quiet, public, |c| {
                let mut finished = c.finished.clone();
                *finished.last_mut().unwrap() ^= 1;
                finished.push(0);
                sealed(&mut c.client_key, &finished)
            })
            .await
        }
        "unknown-handshake-type" => {
            after_flight(addr, quiet, public, |c| {
                sealed(&mut c.client_key, &[99, 0, 0, 0])
            })
            .await
        }
        "hello-request" => {
            after_flight(addr, quiet, public, |c| {
                sealed(&mut c.client_key, &[0, 0, 0, 0])
            })
            .await
        }
        "ccs-then-finished" => {
            after_flight(addr, quiet, public, |c| {
                let mut wire = plain(CT_CCS, &[1]);
                wire.extend_from_slice(&sealed(&mut c.client_key, &c.finished));
                wire
            })
            .await
        }
        "ccs-wrong-content" => after_flight(addr, quiet, public, |_| plain(CT_CCS, &[2])).await,
        "ccs-16385" => after_flight(addr, quiet, public, |_| plain(CT_CCS, &[1; 16385])).await,
        "ccs-32-then-finished" => {
            after_flight(addr, quiet, public, |c| {
                let mut wire = plain(CT_CCS, &[1]).repeat(32);
                wire.extend_from_slice(&sealed(&mut c.client_key, &c.finished));
                wire
            })
            .await
        }
        "ccs-33" => after_flight(addr, quiet, public, |_| plain(CT_CCS, &[1]).repeat(33)).await,
        "user-canceled-then-finished" => {
            after_flight(addr, quiet, public, |c| {
                let mut wire = c.client_key.seal(CT_ALERT, &[1, 90]).unwrap();
                wire.extend_from_slice(&sealed(&mut c.client_key, &c.finished));
                wire
            })
            .await
        }
        "close-notify" => {
            after_flight(addr, quiet, public, |c| {
                c.client_key.seal(CT_ALERT, &[1, 0]).unwrap()
            })
            .await
        }
        "warning-alert" => {
            after_flight(addr, quiet, public, |c| {
                c.client_key.seal(CT_ALERT, &[1, 40]).unwrap()
            })
            .await
        }
        "fatal-alert" => {
            after_flight(addr, quiet, public, |c| {
                c.client_key.seal(CT_ALERT, &[2, 40]).unwrap()
            })
            .await
        }
        "app-data-before-finished" => {
            after_flight(addr, quiet, public, |c| {
                c.client_key.seal(CT_APPLICATION_DATA, b"early").unwrap()
            })
            .await
        }
        "finished-bad-mac" => {
            after_flight(addr, quiet, public, |c| {
                let mut wire = sealed(&mut c.client_key, &c.finished);
                wire[7] ^= 1;
                wire
            })
            .await
        }
        "record-16640-garbage" => {
            after_flight(addr, quiet, public, |_| {
                plain(CT_APPLICATION_DATA, &vec![7; 16640])
            })
            .await
        }
        "record-16641" => {
            after_flight(addr, quiet, public, |_| {
                plain(CT_APPLICATION_DATA, &vec![7; 16641])
            })
            .await
        }
        "plaintext-16385" => {
            after_flight(addr, quiet, public, |c| {
                c.client_key.seal(CT_HANDSHAKE, &vec![0; 16385]).unwrap()
            })
            .await
        }
        "sslv2-after-flight" => {
            after_flight(addr, quiet, public, |_| {
                let mut wire = plain(CT_APPLICATION_DATA, &[7; 32]);
                wire[0] = 0x80;
                wire
            })
            .await
        }
        "fallback-dest-closes" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            let hello = hello_record(other, SHORT_ID, NAME, unix());
            io.write_all(&hello).await.unwrap();
            let flight = Seen::of(&hear(&mut io, QUIET).await, None).sending(&hello);
            let garbage = plain(CT_APPLICATION_DATA, &[0; 20]);
            io.write_all(&garbage).await.unwrap();
            let refused = Seen::of(&hear(&mut io, QUIET).await, None).sending(&garbage);
            let wrote = io.write_all(b"x").await;
            let last = Seen::of(&hear(&mut io, QUIET).await, None).sending(b"x");
            let mut seen = flight.then(&refused).then(&last);
            if wrote.is_err() {
                seen.heard.push_str(" (write failed)");
            }
            seen
        }
        "limited-more-after-dest-closed" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            let hello = hello_record(other, SHORT_ID, NAME, unix());
            io.write_all(&hello).await.unwrap();
            let flight = Seen::of(&hear(&mut io, QUIET).await, None).sending(&hello);
            let garbage = plain(CT_APPLICATION_DATA, &[0; 20]);
            io.write_all(&garbage).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            let more = plain(CT_APPLICATION_DATA, &[0; 1995]);
            io.write_all(&more).await.unwrap();
            let after = Seen::of(&hear(&mut io, QUIET).await, None).sending(&garbage);
            flight.then(&after.sending(&more))
        }
        "limited-banner-ends-while-the-upload-waits" => {
            let mut io = TcpStream::connect(addr).await.unwrap();
            let mut banner = vec![0; BANNER.len()];
            io.read_exact(&mut banner).await.unwrap();
            let hello = hello_record(other, SHORT_ID, NAME, unix());
            io.write_all(&hello).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            let held = vec![1; 1500];
            io.write_all(&held).await.unwrap();
            let after = Seen::of(&hear(&mut io, QUIET).await, None)
                .sending(&hello)
                .sending(&held);
            Seen {
                heard: format!(
                    "{} / {}",
                    if banner == BANNER { "banner" } else { "other" },
                    after.heard
                ),
                ..after
            }
        }
        "limited-stranger-echo" => {
            let connector = TlsConnector::new(
                TlsOptions {
                    server_name: Some(NAME.into()),
                    ..TlsOptions::default()
                },
                DEST_TRUST.get().unwrap().clone(),
            )
            .unwrap();
            let (via, sent) = tap(addr).await;
            let start = Instant::now();
            let io = TcpStream::connect(via).await.unwrap();
            let mut conn = connector.connect(Box::new(io), "").await.unwrap();
            let text = vec![7; 3000];
            conn.write_all(&text).await.unwrap();
            let mut back = vec![0; text.len()];
            conn.read_exact(&mut back).await.unwrap();
            let after = start.elapsed();
            drop(conn);
            tokio::time::sleep(Duration::from_millis(100)).await;
            Seen {
                heard: format!("echo:{}", if back == text { "same" } else { "other" }),
                end: End::Open,
                after,
                sent: lock(&sent).concat(),
                dest: String::new(),
            }
        }
        other => panic!("no probe {other}"),
    }
}

/// One server's listeners, one per dest, and what reached each dest through them.
#[derive(Default)]
struct Arm {
    addrs: Vec<SocketAddr>,
    received: Vec<Received>,
}

impl Arm {
    async fn probe(&self, name: &str, public: [u8; 32]) -> Seen {
        let index = dest_of(name);
        let before = lock(&self.received[index]).len();
        let seen = probe(name, self.addrs[index], public).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let got = lock(&self.received[index])[before..].to_vec();
        seen.reaching(&got)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mihomo_and_concord_answer_reality_probes_alike() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let dir = tempfile::tempdir().unwrap();
    let keys = keys();
    let ca = Ca::new();
    let _ = DEST_TRUST.set(ca.trust());
    let tls = dest(&ca).await;
    let dests = [
        (tls, FallbackLimit::default()),
        (banner_dest().await, FallbackLimit::default()),
        (closing_dest().await, FallbackLimit::default()),
        (tls, LIMIT),
        (banner_then_closing_dest().await, LIMIT),
    ];
    let (mut ours, mut theirs, mut engine) = (Arm::default(), Arm::default(), Arm::default());
    let (mut tapped, mut engine_tapped) = (Vec::new(), Vec::new());
    for (dest, limit) in dests {
        let (addr, received) = tap(dest).await;
        ours.addrs.push(self::concord(&keys, addr, limit).await);
        ours.received.push(received);
        let (addr, received) = tap(dest).await;
        tapped.push((addr, limit));
        theirs.received.push(received);
        let (addr, received) = tap(dest).await;
        engine_tapped.push((addr, limit));
        engine.received.push(received);
    }
    let (_mihomo, addrs) = listening(&binary, &[], dir.path(), &keys, &tapped).await;
    theirs.addrs = addrs;
    let desktop = std::env::var("CONCORD_DESKTOP").ok();
    let engine_dir = tempfile::tempdir().unwrap();
    let mut _desktop = None;
    if let Some(desktop) = &desktop {
        let (peer, addrs) =
            listening(desktop, &["run"], engine_dir.path(), &keys, &engine_tapped).await;
        _desktop = Some(peer);
        engine.addrs = addrs;
    }
    // Each peer dials dest for each check that it listens; those land before the counting starts.
    tokio::time::sleep(Duration::from_secs(1)).await;
    let chosen: Vec<String> = match std::env::var("CONCORD_CASE") {
        Ok(names) => names.split(',').map(str::to_owned).collect(),
        Err(_) => PROBES.iter().map(|name| (*name).to_owned()).collect(),
    };
    let mut table = String::from(
        "| probe | mihomo | Concord | Concord listener | same |\n|---|---|---|---|---|\n",
    );
    let mut differ = Vec::new();
    for name in &chosen {
        let through_engine = async {
            match desktop {
                Some(_) => Some(engine.probe(name, keys.public).await),
                None => None,
            }
        };
        let (theirs, ours, listener) = tokio::join!(
            theirs.probe(name, keys.public),
            ours.probe(name, keys.public),
            through_engine
        );
        let same = theirs.agrees(&ours) && listener.as_ref().is_none_or(|seen| theirs.agrees(seen));
        let recorded = RECORDED.iter().find(|(probe, _)| probe == name);
        if !same && recorded.is_none() {
            differ.push(name.clone());
        }
        let listener = listener.map_or_else(|| "-".to_owned(), |seen| seen.show());
        let _ = writeln!(
            table,
            "| {name} | {} | {} | {listener} | {} |",
            theirs.show(),
            ours.show(),
            match (same, recorded) {
                (true, _) => "yes".to_owned(),
                (false, Some((_, why))) => format!("no, recorded: {why}"),
                (false, None) => "NO".to_owned(),
            }
        );
        eprintln!(
            "{name}: mihomo {} / concord {} / listener {listener}",
            theirs.show(),
            ours.show()
        );
    }
    println!("{table}");
    if let Ok(out) = std::env::var("CONCORD_PROBE_TABLE") {
        std::fs::write(out, &table).unwrap();
    }
    assert!(differ.is_empty(), "differ: {differ:?}");
}
