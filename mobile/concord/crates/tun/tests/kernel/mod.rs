//! The kernel's side of a TCP connection whose other end is a Concord stack behind a TUN
//! interface: `ip`, `tc` and `ss`, netem on both directions of the interface, dropping a
//! handshake segment, and payloads to send and check. Built on sing-tun `611d83b7`'s kernel
//! tests (`stack_go_integration_lifecycle_linux_test.go`), which put a kernel socket against
//! its Go stack the same way.
//!
//! On a TUN interface the root qdisc sees what the kernel sends toward the stack, and the
//! ingress hook what the stack writes toward the kernel.

#![allow(dead_code, reason = "the two test binaries use different parts")]

use std::net::{IpAddr, SocketAddr};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

/// sing-tun's `kernelCommand` bound (`stack_go_integration_lifecycle_test.go:340-346`).
const COMMAND_LIMIT: Duration = Duration::from_secs(3);

pub const PAYLOAD: usize = 4 << 20;
pub const EXTENDED_PAYLOAD: usize = 64 << 20;

/// The weekly run's wider matrix: `CONCORD_KERNEL_PEER_EXTENDED=1`.
pub fn extended() -> bool {
    std::env::var("CONCORD_KERNEL_PEER_EXTENDED").is_ok_and(|value| value == "1")
}

pub fn payload_len() -> usize {
    if extended() {
        EXTENDED_PAYLOAD
    } else {
        PAYLOAD
    }
}

pub fn rounds() -> usize {
    if extended() { 5 } else { 1 }
}

/// How long a transfer of `len` bytes may take on the slowest impairment, the weekly heavy one,
/// whose 64 MiB round trips took up to 71 s through the tunnel stack on the Linux VM.
pub fn transfer_limit(len: usize) -> Duration {
    Duration::from_secs(30 + 2 * u64::try_from(len >> 20).unwrap_or(u64::MAX / 4))
}

/// Round trips a lossy case adds, at most, until netem has dropped something: on the TUN
/// inbound's interface netem sees a few hundred GSO batches per transfer, so 1% loss can miss
/// them all.
pub const LOSS_ROUNDS: usize = 8;

/// Runs `program`, failing on a non-zero exit or after [`COMMAND_LIMIT`].
pub fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{program}: {err}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < COMMAND_LIMIT => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} {args:?} did not finish"));
            }
            Err(err) => return Err(format!("{program}: {err}")),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|err| format!("{program}: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{program} {args:?}: {}: {}{stdout}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

pub fn must(program: &str, args: &[&str]) -> String {
    run(program, args).unwrap_or_else(|err| panic!("{err}"))
}

/// The same netem impairment on both directions of a TUN interface until dropped: the root
/// qdisc for what the kernel sends, an IFB the ingress hook redirects to for what it
/// receives, as sing-tun's `configureKernelNetem`
/// (`stack_go_integration_lifecycle_linux_test.go:245-269`). Its `limit 4096` keeps netem's
/// 1000-packet default queue from dropping on its own under delay. netem acts on whole skbs: on
/// the TUN inbound's interface, which runs with offload, a loss takes out a GSO batch of
/// segments at once, while the tunnel stack's interface has none and loses single segments.
pub struct Netem {
    device: String,
    ifb: String,
}

impl Netem {
    pub fn both(device: &str, impairment: &[&str]) -> Netem {
        let ifb = format!("ifb-{device}");
        must("ip", &["link", "add", &ifb, "type", "ifb"]);
        let netem = Netem {
            device: device.to_owned(),
            ifb: ifb.clone(),
        };
        must("ip", &["link", "set", &ifb, "up"]);
        let qdisc = |dev: &str| {
            let mut args = vec!["qdisc", "add", "dev", dev, "root", "netem"];
            args.extend_from_slice(impairment);
            args.extend_from_slice(&["limit", "4096"]);
            must("tc", &args);
        };
        qdisc(device);
        must("tc", &["qdisc", "add", "dev", device, "ingress"]);
        must(
            "tc",
            &[
                "filter", "add", "dev", device, "parent", "ffff:", "protocol", "all", "u32",
                "match", "u32", "0", "0", "action", "mirred", "egress", "redirect", "dev", &ifb,
            ],
        );
        qdisc(&ifb);
        netem
    }

    /// Whether `impairment` loses packets and netem has not dropped one yet.
    pub fn short_of_loss(&self, impairment: &[&str]) -> bool {
        impairment.contains(&"loss") && self.counts().iter().all(|(_, dropped)| *dropped == 0)
    }

    /// Panics unless both directions' netem forwarded packets and, for an impairment with loss,
    /// dropped some: a redirect that missed the traffic would leave a transfer unimpaired and
    /// passing.
    pub fn assert_reached(&self, impairment: &[&str], what: &str) {
        for (dev, (sent, _)) in [&self.device, &self.ifb].into_iter().zip(self.counts()) {
            assert!(sent > 0, "{what}: netem on {dev} forwarded nothing");
        }
        assert!(
            !self.short_of_loss(impairment),
            "{what}: netem dropped nothing"
        );
    }

    /// Packets sent and dropped by the netem on the interface and on the IFB.
    fn counts(&self) -> [(u64, u64); 2] {
        [&self.device, &self.ifb].map(|dev| {
            let stats = must("tc", &["-s", "qdisc", "show", "dev", dev, "root"]);
            qdisc_counts(&stats).unwrap_or_else(|| panic!("no netem counters for {dev}:\n{stats}"))
        })
    }
}

/// The packets sent and dropped in `tc -s qdisc show` output: `Sent <bytes> bytes <pkt> pkt
/// (dropped <n>, ...`.
fn qdisc_counts(stats: &str) -> Option<(u64, u64)> {
    let words: Vec<&str> = stats.split_whitespace().collect();
    let at = words.iter().position(|word| *word == "Sent")?;
    let sent = words.get(at + 3)?.parse().ok()?;
    let dropped = words.get(at + 6)?.trim_end_matches(',').parse().ok()?;
    Some((sent, dropped))
}

impl Drop for Netem {
    fn drop(&mut self) {
        let _ = run("tc", &["qdisc", "del", "dev", &self.device, "root"]);
        let _ = run("tc", &["qdisc", "del", "dev", &self.device, "ingress"]);
        let _ = run("ip", &["link", "del", &self.ifb]);
    }
}

/// The impairments every transfer runs under: sing-tun's mixed one
/// (`stack_go_integration_lifecycle_linux_test.go:292`), duplication, and the 50 ms delay its
/// window tests use (`stack_go_integration_flow_linux_test.go:294`).
pub fn impairments() -> Vec<(&'static str, Vec<&'static str>)> {
    let mut all = vec![
        ("clean", vec![]),
        ("mixed", MIXED.to_vec()),
        ("duplicate", vec!["duplicate", "5%"]),
        ("delay", vec!["delay", "50ms"]),
    ];
    if extended() {
        all.push((
            "heavy",
            vec![
                "delay",
                "10ms",
                "5ms",
                "loss",
                "5%",
                "duplicate",
                "2%",
                "reorder",
                "25%",
                "50%",
            ],
        ));
    }
    all
}

pub const MIXED: &[&str] = &["delay", "2ms", "1ms", "loss", "1%", "reorder", "10%", "50%"];

#[derive(Clone, Copy, Debug)]
pub enum Toward {
    Stack,
    Kernel,
}

pub const SYN: (u8, u8) = (0x02, 0x12);
pub const SYN_ACK: (u8, u8) = (0x12, 0x12);
/// An ACK with no SYN, FIN, RST or PSH: the handshake's last segment.
pub const PURE_ACK: (u8, u8) = (0x10, 0x1f);

/// Drops TCP segments whose flags match, in one direction, until removed: sing-tun's
/// handshake-loss filter (`stack_go_integration_lifecycle_linux_test.go:36-55`), also matching
/// the protocol so nothing but TCP is counted.
pub struct Dropper {
    device: String,
    hook: &'static str,
}

impl Dropper {
    pub fn install(device: &str, toward: Toward, ipv6: bool, (value, mask): (u8, u8)) -> Dropper {
        let (hook, parent) = match toward {
            Toward::Stack => ("root", "1:"),
            Toward::Kernel => ("ingress", "ffff:"),
        };
        match toward {
            Toward::Stack => must(
                "tc",
                &[
                    "qdisc", "add", "dev", device, "root", "handle", "1:", "prio",
                ],
            ),
            Toward::Kernel => must("tc", &["qdisc", "add", "dev", device, "ingress"]),
        };
        let dropper = Dropper {
            device: device.to_owned(),
            hook,
        };
        let (protocol, next_header, flags) = if ipv6 {
            ("ipv6", "6", "53")
        } else {
            ("ip", "9", "33")
        };
        let (value, mask) = (format!("{value:#04x}"), format!("{mask:#04x}"));
        must(
            "tc",
            &[
                "filter",
                "add",
                "dev",
                device,
                "parent",
                parent,
                "protocol",
                protocol,
                "u32",
                "match",
                "u8",
                "6",
                "0xff",
                "at",
                next_header,
                "match",
                "u8",
                &value,
                &mask,
                "at",
                flags,
                "action",
                "drop",
            ],
        );
        dropper
    }

    pub fn dropped(&self) -> u64 {
        let parent = if self.hook == "root" { "1:" } else { "ffff:" };
        let shown = must(
            "tc",
            &[
                "-s",
                "filter",
                "show",
                "dev",
                &self.device,
                "parent",
                parent,
            ],
        );
        shown
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("Sent ")?;
                let mut words = rest.split_whitespace();
                let _bytes = words.next()?;
                let _ = words.next()?;
                words.next()?.parse::<u64>().ok()
            })
            .max()
            .unwrap_or(0)
    }

    /// Waits until the filter has dropped a segment, then lets the rest through.
    pub async fn after_one(self, limit: Duration) {
        let started = Instant::now();
        while self.dropped() == 0 {
            assert!(
                started.elapsed() < limit,
                "no segment matched the filter on {} {}",
                self.device,
                self.hook
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for Dropper {
    fn drop(&mut self) {
        let _ = run("tc", &["qdisc", "del", "dev", &self.device, self.hook]);
    }
}

pub fn route(device: &str, prefix: &str) {
    let family = if prefix.contains(':') { "-6" } else { "-4" };
    must("ip", &[family, "route", "add", prefix, "dev", device]);
}

pub async fn connect(addr: SocketAddr) -> std::io::Result<TcpStream> {
    let socket = match addr.ip() {
        IpAddr::V4(_) => TcpSocket::new_v4()?,
        IpAddr::V6(_) => TcpSocket::new_v6()?,
    };
    socket.connect(addr).await
}

/// `len` bytes that differ at every offset within a period no TCP window lines up with.
pub fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).unwrap_or(0).wrapping_mul(7) ^ seed)
        .collect()
}

/// Writes `data` and half-closes while reading the peer's reply to its end.
pub async fn exchange<S>(stream: S, data: Vec<u8>) -> std::io::Result<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut read, mut write) = tokio::io::split(stream);
    let writer = tokio::spawn(async move {
        write.write_all(&data).await?;
        write.shutdown().await?;
        Ok::<_, std::io::Error>(write)
    });
    let mut got = Vec::new();
    read.read_to_end(&mut got).await?;
    drop(writer.await.map_err(std::io::Error::other)??);
    Ok(got)
}

/// Sends back everything it reads, then half-closes after the peer does.
pub async fn echo<S>(stream: S) -> std::io::Result<u64>
where
    S: AsyncRead + AsyncWrite,
{
    let (mut read, mut write) = tokio::io::split(stream);
    let copied = tokio::io::copy(&mut read, &mut write).await?;
    write.shutdown().await?;
    Ok(copied)
}

/// The kernel's TCP connections on `port` in any state but TIME-WAIT: what a connection that
/// ended properly leaves on the kernel's side is at most a TIME-WAIT entry.
pub fn kernel_sockets(port: u16) -> Vec<String> {
    let suffix = format!(":{port}");
    must("ss", &["-Htan"])
        .lines()
        .filter(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words
                .first()
                .is_some_and(|state| !matches!(*state, "TIME-WAIT" | "LISTEN"))
                && words
                    .get(3..5)
                    .is_some_and(|ends| ends.iter().any(|end| end.ends_with(&suffix)))
        })
        .map(str::to_owned)
        .collect()
}

/// Bytes the kernel sent on the connection from local `port` that the peer has not
/// acknowledged: `ss`'s Send-Q of an established socket.
pub fn unacknowledged(port: u16) -> Option<u64> {
    let suffix = format!(":{port}");
    must("ss", &["-Htn", "state", "established"])
        .lines()
        .find_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let local = words.iter().rev().nth(1)?;
            if !local.ends_with(&suffix) {
                return None;
            }
            words.iter().rev().nth(2)?.parse().ok()
        })
}

pub async fn within(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if check() {
            return true;
        }
        if started.elapsed() >= limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
