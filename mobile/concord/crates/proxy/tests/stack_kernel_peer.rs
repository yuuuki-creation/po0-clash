//! The tunnel stack opening TCP connections to a Linux socket: the stack a WireGuard, MASQUE or
//! OpenVPN outbound runs its connections on, wired to a real TUN interface instead of a tunnel,
//! with netem on both directions. The TUN inbound's stack only answers; this is the side that
//! opens. Needs root in a network namespace of its own, `tc` and `ss`, and the `ifb` and
//! `sch_netem` modules: `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER='sudo unshare -n' cargo test
//! -p concord-proxy --test stack_kernel_peer -- --ignored --test-threads=1`.
//! `CONCORD_KERNEL_PEER_EXTENDED=1`, kept through sudo with `--preserve-env`, runs the weekly
//! matrix.

#![cfg(target_os = "linux")]

#[path = "../../tun/tests/kernel/mod.rs"]
mod kernel;

use std::future::poll_fn;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use concord_common::Tasks;
use concord_proxy::stack::{Congestion, Stack, StackConfig, StackDriver, TcpConn};
use gotatun::packet::Packet;
use gotatun::tun::IpSend;
use kernel::{
    Dropper, LOSS_ROUNDS, MIXED, Netem, PURE_ACK, SYN, SYN_ACK, Toward, echo, exchange,
    impairments, kernel_sockets, pattern, payload_len, rounds, route, transfer_limit,
    unacknowledged, within,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_secs(15);
/// Packets the bridge takes from the stack at a time; the bridge only moves them, so any size
/// tests the same thing.
const BATCH: usize = 64;

static DEVICES: AtomicU8 = AtomicU8::new(0);

struct Fixture {
    stack: Arc<Stack>,
    driver: StackDriver,
    bridge: [JoinHandle<()>; 2],
    name: String,
    index: u8,
    ipv6: bool,
}

impl Fixture {
    /// A TUN interface at `mtu` the kernel holds 198.18.<n>.1 and, from 1280 up, fd75:<n>::1 on,
    /// carrying a stack that holds 198.19.<n>.10 and fd76:<n>::10.
    async fn start(mtu: u16) -> Fixture {
        let index = DEVICES.fetch_add(1, Ordering::Relaxed);
        let name = format!("kpc{index}");
        let ipv6 = mtu >= 1280;
        let mut builder = tun_rs::DeviceBuilder::new().name(&name).mtu(mtu).ipv4(
            Ipv4Addr::new(198, 18, index, 1),
            24u8,
            None,
        );
        if ipv6 {
            builder = builder.ipv6(Ipv6Addr::new(0xfd75, index.into(), 0, 0, 0, 0, 0, 1), 64u8);
        }
        let device = Arc::new(builder.build_async().unwrap());
        route(&name, &format!("198.19.{index}.0/24"));
        let mut addrs = vec![IpAddr::V4(Ipv4Addr::new(198, 19, index, 10))];
        if ipv6 {
            route(&name, &format!("fd76:{index:x}::/64"));
            addrs.push(IpAddr::V6(Ipv6Addr::new(
                0xfd76,
                index.into(),
                0,
                0,
                0,
                0,
                0,
                0x10,
            )));
        }
        let wired = Stack::start_within(
            &StackConfig {
                addrs,
                mtu: mtu.into(),
                gso: false,
            },
            None,
            &Tasks::current(Default::default(), Default::default()),
        );
        let (mut send, mut recv) = (wired.send, wired.recv);
        let from = device.clone();
        let inbound = tokio::spawn(async move {
            let mut buf = vec![0u8; usize::from(u16::MAX)];
            while let Ok(len) = from.recv(&mut buf).await {
                let Ok(packet) = Packet::from_bytes(buf[..len].into()).try_into_ip() else {
                    continue;
                };
                if send.send(packet).await.is_err() {
                    break;
                }
            }
        });
        let outbound = tokio::spawn(async move {
            let mut batch = Vec::new();
            while recv.recv_many_gso(&mut batch, BATCH).await.is_ok() {
                for outbound in batch.drain(..) {
                    let _ = device.send(&outbound.packet).await;
                }
            }
        });
        Fixture {
            stack: wired.stack,
            driver: wired.driver,
            bridge: [inbound, outbound],
            name,
            index,
            ipv6,
        }
    }

    fn families(&self) -> Vec<bool> {
        if self.ipv6 {
            vec![false, true]
        } else {
            vec![false]
        }
    }

    async fn listen(&self, ipv6: bool) -> TcpListener {
        let ip = if ipv6 {
            IpAddr::V6(Ipv6Addr::new(0xfd75, self.index.into(), 0, 0, 0, 0, 0, 1))
        } else {
            IpAddr::V4(Ipv4Addr::new(198, 18, self.index, 1))
        };
        TcpListener::bind((ip, 0)).await.unwrap()
    }

    fn open(&self, to: SocketAddr) -> TcpConn {
        self.stack
            .connect_tcp(to, Congestion::default())
            .unwrap_or_else(|err| panic!("connect to {to}: {err}"))
    }

    async fn stop(self) {
        self.driver.stop();
        assert!(
            self.driver.wait_finished(STEP).await,
            "the stack did not stop"
        );
        for task in self.bridge {
            task.abort();
        }
    }
}

async fn established(conn: &mut TcpConn, what: &str) {
    timeout(STEP, poll_fn(|cx| conn.poll_established(cx)))
        .await
        .unwrap_or_else(|_| panic!("{what}: the handshake timed out"))
        .unwrap_or_else(|err| panic!("{what}: the handshake failed: {err}"));
}

async fn accepted(listener: &TcpListener, what: &str) -> TcpStream {
    timeout(STEP, listener.accept())
        .await
        .unwrap_or_else(|_| panic!("{what}: the kernel accepted nothing"))
        .unwrap()
        .0
}

async fn settled(port: u16, what: &str) {
    assert!(
        within(SETTLE, || kernel_sockets(port).is_empty()).await,
        "{what}: the kernel still holds {:?}",
        kernel_sockets(port)
    );
}

/// The stack sends a payload and half-closes; the kernel echoes it and closes after.
async fn round_trip(fixture: &Fixture, ipv6: bool, len: usize, seed: u8, what: &str) {
    let listener = fixture.listen(ipv6).await;
    let port = listener.local_addr().unwrap().port();
    let mut conn = fixture.open(listener.local_addr().unwrap());
    let kernel = accepted(&listener, what).await;
    established(&mut conn, what).await;
    let echoer = tokio::spawn(echo(kernel));
    let data = pattern(len, seed);
    let got = timeout(transfer_limit(len), exchange(conn, data.clone()))
        .await
        .unwrap_or_else(|_| panic!("{what}: the transfer timed out"))
        .unwrap_or_else(|err| panic!("{what}: stack side: {err}"));
    assert_eq!(got.len(), data.len(), "{what}: echoed length");
    assert!(got == data, "{what}: the echo differs");
    let copied = timeout(STEP, echoer)
        .await
        .unwrap_or_else(|_| panic!("{what}: the echo did not end"))
        .unwrap()
        .unwrap_or_else(|err| panic!("{what}: kernel side: {err}"));
    assert_eq!(copied, len as u64, "{what}: bytes the kernel read");
    drop(listener);
    settled(port, what).await;
}

/// The handshake completes after `segment` is lost once going `toward` one side. With
/// `kernel_first` the stack sends nothing before the kernel speaks, so a lost final ACK is
/// recovered by the handshake itself.
async fn lose_in_handshake(segment: (u8, u8), toward: Toward, kernel_first: bool) {
    let fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("{segment:?} toward {toward:?}, ipv6 {ipv6}");
        let listener = fixture.listen(ipv6).await;
        let port = listener.local_addr().unwrap().port();
        let dropper = Dropper::install(&fixture.name, toward, ipv6, segment);
        let mut conn = fixture.open(listener.local_addr().unwrap());
        dropper.after_one(STEP).await;
        let mut kernel = accepted(&listener, &what).await;
        established(&mut conn, &what).await;
        let mut greeting = [0u8; 5];
        if kernel_first {
            kernel.write_all(b"hello").await.unwrap();
            timeout(STEP, conn.read_exact(&mut greeting))
                .await
                .unwrap_or_else(|_| panic!("{what}: the greeting never came"))
                .unwrap();
        } else {
            conn.write_all(b"hello").await.unwrap();
            timeout(STEP, kernel.read_exact(&mut greeting))
                .await
                .unwrap_or_else(|_| panic!("{what}: the greeting never came"))
                .unwrap();
        }
        assert_eq!(&greeting, b"hello", "{what}");
        conn.shutdown().await.unwrap();
        kernel.shutdown().await.unwrap();
        let mut rest = Vec::new();
        timeout(STEP, kernel.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
        timeout(STEP, conn.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
        drop((conn, kernel, listener));
        settled(port, &what).await;
    }
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_syn_is_retransmitted() {
    lose_in_handshake(SYN, Toward::Kernel, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_syn_ack_is_recovered() {
    lose_in_handshake(SYN_ACK, Toward::Stack, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_final_ack_is_recovered() {
    lose_in_handshake(PURE_ACK, Toward::Kernel, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn data_survives_each_impairment_both_ways() {
    let len = payload_len();
    for (label, impairment) in impairments() {
        let fixture = Fixture::start(9000).await;
        let netem = Netem::both(&fixture.name, &impairment);
        for ipv6 in fixture.families() {
            for round in 0..rounds() {
                let what = format!("{label}, ipv6 {ipv6}, round {round}");
                round_trip(&fixture, ipv6, len, round as u8, &what).await;
            }
        }
        for extra in 0..LOSS_ROUNDS {
            if !netem.short_of_loss(&impairment) {
                break;
            }
            let what = format!("{label}, until a loss, round {extra}");
            round_trip(&fixture, false, len, extra as u8, &what).await;
        }
        netem.assert_reached(&impairment, label);
        drop(netem);
        fixture.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn data_survives_loss_at_small_mtus() {
    let len = payload_len();
    // 1280 is IPv6's minimum link MTU (RFC 8200 §5); 576 the datagram every IPv4 host must
    // accept (RFC 791), below which IPv6 cannot run.
    for mtu in [1280, 576] {
        let fixture = Fixture::start(mtu).await;
        let netem = Netem::both(&fixture.name, MIXED);
        for ipv6 in fixture.families() {
            for round in 0..rounds() {
                let what = format!("mtu {mtu}, ipv6 {ipv6}, round {round}");
                round_trip(&fixture, ipv6, len, round as u8, &what).await;
            }
        }
        for extra in 0..LOSS_ROUNDS {
            if !netem.short_of_loss(MIXED) {
                break;
            }
            let what = format!("mtu {mtu}, until a loss, round {extra}");
            round_trip(&fixture, false, len, extra as u8, &what).await;
        }
        netem.assert_reached(MIXED, &format!("mtu {mtu}"));
        drop(netem);
        fixture.stop().await;
    }
}

async fn kernel_closes_first(fixture: &Fixture, ipv6: bool, len: usize, what: &str) {
    let listener = fixture.listen(ipv6).await;
    let port = listener.local_addr().unwrap().port();
    let mut conn = fixture.open(listener.local_addr().unwrap());
    let kernel = accepted(&listener, what).await;
    established(&mut conn, what).await;
    let data = pattern(len, 3);
    let sending = tokio::spawn(exchange(kernel, data.clone()));
    let mut got = Vec::new();
    timeout(transfer_limit(len), conn.read_to_end(&mut got))
        .await
        .unwrap_or_else(|_| panic!("{what}: the kernel's FIN never came"))
        .unwrap();
    assert!(got == data, "{what}: the data differs");
    conn.write_all(b"bye").await.unwrap();
    conn.shutdown().await.unwrap();
    let reply = timeout(STEP, sending)
        .await
        .unwrap_or_else(|_| panic!("{what}: the stack's FIN never came"))
        .unwrap()
        .unwrap();
    assert_eq!(reply, b"bye", "{what}");
    drop((conn, listener));
    settled(port, what).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn the_kernel_closes_first_under_loss() {
    let len = payload_len();
    let fixture = Fixture::start(9000).await;
    let netem = Netem::both(&fixture.name, MIXED);
    for ipv6 in fixture.families() {
        kernel_closes_first(&fixture, ipv6, len, &format!("ipv6 {ipv6}")).await;
    }
    for extra in 0..LOSS_ROUNDS {
        if !netem.short_of_loss(MIXED) {
            break;
        }
        let what = format!("until a loss, round {extra}");
        kernel_closes_first(&fixture, false, len, &what).await;
    }
    netem.assert_reached(MIXED, "close");
    drop(netem);
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_kernel_reset_reaches_the_stack() {
    let fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("ipv6 {ipv6}");
        let listener = fixture.listen(ipv6).await;
        let port = listener.local_addr().unwrap().port();
        let mut conn = fixture.open(listener.local_addr().unwrap());
        let mut kernel = accepted(&listener, &what).await;
        established(&mut conn, &what).await;
        kernel.write_all(b"x").await.unwrap();
        let mut byte = [0u8; 1];
        timeout(STEP, conn.read_exact(&mut byte))
            .await
            .unwrap()
            .unwrap();
        kernel.set_zero_linger().unwrap();
        drop(kernel);
        let mut rest = Vec::new();
        let read = timeout(STEP, conn.read_to_end(&mut rest))
            .await
            .unwrap_or_else(|_| panic!("{what}: the reset never arrived"));
        assert_eq!(
            read.map_err(|err| err.kind()).err(),
            Some(std::io::ErrorKind::ConnectionReset),
            "{what}"
        );
        drop((conn, listener));
        settled(port, &what).await;
    }
    fixture.stop().await;
}

/// Dropping a connection with data it never read resets it, as Linux does (RFC 2525 §2.17).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_stack_reset_reaches_the_kernel() {
    let fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("ipv6 {ipv6}");
        let listener = fixture.listen(ipv6).await;
        let port = listener.local_addr().unwrap().port();
        let mut conn = fixture.open(listener.local_addr().unwrap());
        let mut kernel = accepted(&listener, &what).await;
        established(&mut conn, &what).await;
        kernel.write_all(&pattern(1024, 5)).await.unwrap();
        assert!(
            within(STEP, || unacknowledged(port) == Some(0)).await,
            "{what}: the stack never acknowledged the data"
        );
        drop(conn);
        let mut rest = Vec::new();
        let read = timeout(STEP, kernel.read_to_end(&mut rest))
            .await
            .unwrap_or_else(|_| panic!("{what}: the reset never arrived"));
        assert_eq!(
            read.map_err(|err| err.kind()).err(),
            Some(std::io::ErrorKind::ConnectionReset),
            "{what}"
        );
        drop((kernel, listener));
        settled(port, &what).await;
    }
    fixture.stop().await;
}
