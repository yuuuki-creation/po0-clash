//! A Linux TCP socket against the TUN stack: the kernel opens, the stack answers, through a real
//! TUN interface with netem on both directions. Needs root in a network namespace of its own,
//! `tc` and `ss`, and the `ifb` and `sch_netem` modules:
//! `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER='sudo unshare -n' cargo test -p concord-tun
//! --test kernel_peer -- --ignored --test-threads=1`. `CONCORD_KERNEL_PEER_EXTENDED=1`, kept
//! through sudo with `--preserve-env`, runs the weekly matrix.

#![cfg(target_os = "linux")]

mod kernel;
mod support;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU8, AtomicU16, Ordering};
use std::time::Duration;

use concord_common::{BoxStream, Tasks};
use concord_tun::{Congestion, DeviceSource, Finished, Prefix, TunDeps, TunOptions, TunRunner};
use kernel::{
    Dropper, LOSS_ROUNDS, MIXED, Netem, PURE_ACK, SYN, SYN_ACK, Toward, connect, echo, exchange,
    impairments, kernel_sockets, pattern, payload_len, rounds, route, transfer_limit,
    unacknowledged, within,
};
use support::{TcpRx, channel_sink};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);
/// The stack's TIME-WAIT (`concord-netstack` `tcp/mod.rs` `TIME_WAIT`, 5 s) plus a FIN
/// retransmitted at most a few times under loss.
const SETTLE: Duration = Duration::from_secs(15);

static DEVICES: AtomicU8 = AtomicU8::new(0);
static PORTS: AtomicU16 = AtomicU16::new(7000);

struct Fixture {
    runner: Option<TunRunner>,
    finished: Finished,
    flows: TcpRx,
    name: String,
    index: u8,
    ipv6: bool,
}

impl Fixture {
    /// A TUN interface at `mtu` whose stack answers every address in 198.19.<n>.0/24 and, from
    /// 1280 up, fd74:<n>::/64.
    async fn start(mtu: u32) -> Fixture {
        let index = DEVICES.fetch_add(1, Ordering::Relaxed);
        let name = format!("kpt{index}");
        let ipv6 = mtu >= 1280;
        let options = TunOptions {
            device: Some(name.clone()),
            mtu,
            inet4_address: vec![Prefix::parse(&format!("198.18.{index}.1/30")).unwrap()],
            inet6_address: if ipv6 {
                vec![Prefix::parse(&format!("fd73:{index:x}::1/126")).unwrap()]
            } else {
                Vec::new()
            },
            ..TunOptions::default()
        };
        let (sink, flows, _udp) = channel_sink();
        let deps = TunDeps {
            sink,
            dns: None,
            congestion: Congestion::default(),
            exclusion: None,
            address_sets: None,
            tasks: Tasks::current(Default::default(), Default::default()),
        };
        let starting = TunRunner::start(&options, DeviceSource::Create, deps);
        let finished = starting.finished();
        let runner = match starting.wait().await {
            Ok(runner) => runner,
            Err(err) => panic!("{:?}: {}", err.step, err.detail),
        };
        route(&name, &format!("198.19.{index}.0/24"));
        if ipv6 {
            route(&name, &format!("fd74:{index:x}::/64"));
        }
        Fixture {
            runner: Some(runner),
            finished,
            flows,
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

    fn target(&self, ipv6: bool) -> SocketAddr {
        let port = PORTS.fetch_add(1, Ordering::Relaxed);
        let ip = if ipv6 {
            IpAddr::V6(Ipv6Addr::new(
                0xfd74,
                self.index.into(),
                0,
                0,
                0,
                0,
                0,
                0x10,
            ))
        } else {
            IpAddr::V4(Ipv4Addr::new(198, 19, self.index, 10))
        };
        SocketAddr::new(ip, port)
    }

    async fn accept(&mut self) -> BoxStream {
        let (flow, stream) = timeout(STEP, self.flows.recv())
            .await
            .expect("the stack handed over no connection")
            .expect("the stack stopped");
        assert_eq!(flow.network, concord_common::Network::Tcp);
        stream
    }

    fn active(&self) -> usize {
        self.runner
            .as_ref()
            .map_or(0, |runner| runner.stats().snapshot().tcp_active)
    }

    /// Both ends let go of every connection: the stack's table and the kernel's sockets.
    async fn settled(&self, port: u16, what: &str) {
        assert!(
            within(SETTLE, || self.active() == 0).await,
            "{what}: the stack still holds {} connections",
            self.active()
        );
        assert!(
            within(SETTLE, || kernel_sockets(port).is_empty()).await,
            "{what}: the kernel still holds {:?}",
            kernel_sockets(port)
        );
    }

    async fn stop(mut self) {
        if let Some(runner) = self.runner.take() {
            runner.stop().await;
        }
        timeout(STEP, self.finished.wait())
            .await
            .expect("the generation did not end");
    }
}

/// The kernel sends a payload and half-closes; the stack echoes it and closes after.
async fn round_trip(fixture: &mut Fixture, ipv6: bool, len: usize, seed: u8, what: &str) {
    let target = fixture.target(ipv6);
    let kernel = timeout(STEP, connect(target))
        .await
        .unwrap_or_else(|_| panic!("{what}: connect timed out"))
        .unwrap_or_else(|err| panic!("{what}: connect: {err}"));
    let stack = fixture.accept().await;
    let echoer = tokio::spawn(echo(stack));
    let data = pattern(len, seed);
    let got = timeout(transfer_limit(len), exchange(kernel, data.clone()))
        .await
        .unwrap_or_else(|_| panic!("{what}: the transfer timed out"))
        .unwrap_or_else(|err| panic!("{what}: kernel side: {err}"));
    assert_eq!(got.len(), data.len(), "{what}: echoed length");
    assert!(got == data, "{what}: the echo differs");
    let copied = timeout(STEP, echoer)
        .await
        .unwrap_or_else(|_| panic!("{what}: the echo did not end"))
        .unwrap()
        .unwrap_or_else(|err| panic!("{what}: stack side: {err}"));
    assert_eq!(copied, len as u64, "{what}: bytes the stack read");
    fixture.settled(target.port(), what).await;
}

/// The handshake completes after `segment` is lost once going `toward` one side. With
/// `stack_first` the kernel sends nothing before the stack speaks, so a lost final ACK is
/// recovered by the handshake itself rather than by the kernel's first data.
async fn lose_in_handshake(segment: (u8, u8), toward: Toward, stack_first: bool) {
    let mut fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("{segment:?} toward {toward:?}, ipv6 {ipv6}");
        let dropper = Dropper::install(&fixture.name, toward, ipv6, segment);
        let target = fixture.target(ipv6);
        let connecting = tokio::spawn(connect(target));
        dropper.after_one(STEP).await;
        let mut kernel = timeout(STEP, connecting)
            .await
            .unwrap_or_else(|_| panic!("{what}: connect timed out"))
            .unwrap()
            .unwrap_or_else(|err| panic!("{what}: connect: {err}"));
        let mut stack = fixture.accept().await;
        let mut greeting = [0u8; 5];
        if stack_first {
            stack.write_all(b"hello").await.unwrap();
            timeout(STEP, kernel.read_exact(&mut greeting))
                .await
                .unwrap_or_else(|_| panic!("{what}: the greeting never came"))
                .unwrap();
        } else {
            kernel.write_all(b"hello").await.unwrap();
            timeout(STEP, stack.read_exact(&mut greeting))
                .await
                .unwrap_or_else(|_| panic!("{what}: the greeting never came"))
                .unwrap();
        }
        assert_eq!(&greeting, b"hello", "{what}");
        drop(stack);
        drop(kernel);
        fixture.settled(target.port(), &what).await;
    }
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_syn_is_retransmitted() {
    lose_in_handshake(SYN, Toward::Stack, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_syn_ack_is_recovered() {
    lose_in_handshake(SYN_ACK, Toward::Kernel, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_lost_final_ack_is_recovered() {
    lose_in_handshake(PURE_ACK, Toward::Stack, true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn data_survives_each_impairment_both_ways() {
    let len = payload_len();
    for (label, impairment) in impairments() {
        let mut fixture = Fixture::start(9000).await;
        let netem = Netem::both(&fixture.name, &impairment);
        for ipv6 in fixture.families() {
            for round in 0..rounds() {
                let what = format!("{label}, ipv6 {ipv6}, round {round}");
                round_trip(&mut fixture, ipv6, len, round as u8, &what).await;
            }
        }
        for extra in 0..LOSS_ROUNDS {
            if !netem.short_of_loss(&impairment) {
                break;
            }
            let what = format!("{label}, until a loss, round {extra}");
            round_trip(&mut fixture, false, len, extra as u8, &what).await;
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
        let mut fixture = Fixture::start(mtu).await;
        let netem = Netem::both(&fixture.name, MIXED);
        for ipv6 in fixture.families() {
            for round in 0..rounds() {
                let what = format!("mtu {mtu}, ipv6 {ipv6}, round {round}");
                round_trip(&mut fixture, ipv6, len, round as u8, &what).await;
            }
        }
        for extra in 0..LOSS_ROUNDS {
            if !netem.short_of_loss(MIXED) {
                break;
            }
            let what = format!("mtu {mtu}, until a loss, round {extra}");
            round_trip(&mut fixture, false, len, extra as u8, &what).await;
        }
        netem.assert_reached(MIXED, &format!("mtu {mtu}"));
        drop(netem);
        fixture.stop().await;
    }
}

async fn stack_closes_first(fixture: &mut Fixture, ipv6: bool, len: usize, what: &str) {
    let target = fixture.target(ipv6);
    let mut kernel = timeout(STEP, connect(target)).await.unwrap().unwrap();
    let stack = fixture.accept().await;
    let data = pattern(len, 3);
    let sending = tokio::spawn(exchange(stack, data.clone()));
    let mut got = Vec::new();
    timeout(transfer_limit(len), kernel.read_to_end(&mut got))
        .await
        .unwrap_or_else(|_| panic!("{what}: the stack's FIN never came"))
        .unwrap();
    assert!(got == data, "{what}: the data differs");
    kernel.write_all(b"bye").await.unwrap();
    kernel.shutdown().await.unwrap();
    let reply = timeout(STEP, sending)
        .await
        .unwrap_or_else(|_| panic!("{what}: the kernel's FIN never came"))
        .unwrap()
        .unwrap();
    assert_eq!(reply, b"bye", "{what}");
    drop(kernel);
    fixture.settled(target.port(), what).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn the_stack_closes_first_under_loss() {
    let len = payload_len();
    let mut fixture = Fixture::start(9000).await;
    let netem = Netem::both(&fixture.name, MIXED);
    for ipv6 in fixture.families() {
        stack_closes_first(&mut fixture, ipv6, len, &format!("ipv6 {ipv6}")).await;
    }
    for extra in 0..LOSS_ROUNDS {
        if !netem.short_of_loss(MIXED) {
            break;
        }
        let what = format!("until a loss, round {extra}");
        stack_closes_first(&mut fixture, false, len, &what).await;
    }
    netem.assert_reached(MIXED, "close");
    drop(netem);
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_kernel_reset_reaches_the_stack() {
    let mut fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("ipv6 {ipv6}");
        let target = fixture.target(ipv6);
        let mut kernel = timeout(STEP, connect(target)).await.unwrap().unwrap();
        let mut stack = fixture.accept().await;
        kernel.write_all(b"x").await.unwrap();
        let mut byte = [0u8; 1];
        timeout(STEP, stack.read_exact(&mut byte))
            .await
            .unwrap()
            .unwrap();
        kernel.set_zero_linger().unwrap();
        drop(kernel);
        let mut rest = Vec::new();
        let read = timeout(STEP, stack.read_to_end(&mut rest))
            .await
            .unwrap_or_else(|_| panic!("{what}: the reset never arrived"));
        assert_eq!(
            read.map_err(|err| err.kind()).err(),
            Some(std::io::ErrorKind::ConnectionReset),
            "{what}"
        );
        drop(stack);
        fixture.settled(target.port(), &what).await;
    }
    fixture.stop().await;
}

/// Dropping a connection with data it never read resets it, as Linux does (RFC 2525 §2.17).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs root in a network namespace of its own, tc, ss, ifb and sch_netem"]
async fn a_stack_reset_reaches_the_kernel() {
    let mut fixture = Fixture::start(9000).await;
    for ipv6 in fixture.families() {
        let what = format!("ipv6 {ipv6}");
        let target = fixture.target(ipv6);
        let mut kernel = timeout(STEP, connect(target)).await.unwrap().unwrap();
        let local = kernel.local_addr().unwrap().port();
        let stack = fixture.accept().await;
        kernel.write_all(&pattern(1024, 5)).await.unwrap();
        assert!(
            within(STEP, || unacknowledged(local) == Some(0)).await,
            "{what}: the stack never acknowledged the data"
        );
        drop(stack);
        let mut rest = Vec::new();
        let read = timeout(STEP, kernel.read_to_end(&mut rest))
            .await
            .unwrap_or_else(|_| panic!("{what}: the reset never arrived"));
        assert_eq!(
            read.map_err(|err| err.kind()).err(),
            Some(std::io::ErrorKind::ConnectionReset),
            "{what}"
        );
        drop(kernel);
        fixture.settled(target.port(), &what).await;
    }
    fixture.stop().await;
}
