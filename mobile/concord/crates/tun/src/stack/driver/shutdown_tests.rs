use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll, ready};

use concord_common::sync::lock;
use concord_netstack::wire::{FLAG_RST, Parsed, parse_packet, parse_tcp};
use concord_netstack::{Accepted, Admit, Congestion, Egress, NetStream, StackConfig, TcpStack};

use super::{Driver, QueueRole};
use crate::device::Device;
use crate::stack::pool::TxPool;
use crate::stack::{FlowSink, StackOptions};

const LIVE: usize = 1000;

#[derive(Clone, Copy)]
enum Write {
    Take,
    Fail,
    Wait,
    /// Takes the packet and queues another, as a writer that keeps the pool full.
    Refill,
}

#[derive(Default)]
struct Log {
    resets: Mutex<Vec<Vec<u8>>>,
    attempts: AtomicUsize,
    pool: OnceLock<Arc<TxPool>>,
}

struct Recorder {
    write: Write,
    log: Arc<Log>,
}

impl Device for Recorder {
    fn poll_recv(&self, _: &mut Context<'_>, _: &mut [u8]) -> Poll<io::Result<usize>> {
        Poll::Pending
    }

    /// Charges the coop budget as the Windows device does (`device/windows.rs`).
    fn poll_send(&self, cx: &mut Context<'_>, packet: &[u8]) -> Poll<io::Result<usize>> {
        let budget = ready!(tokio::task::coop::poll_proceed(cx));
        self.log.attempts.fetch_add(1, Ordering::Relaxed);
        let sent = match self.write {
            Write::Take => {
                if let Ok(Parsed::Packet(view)) = parse_packet(packet)
                    && parse_tcp(view.l4).is_ok_and(|seg| seg.has(FLAG_RST))
                {
                    lock(&self.log.resets).push(packet.to_vec());
                }
                Ok(packet.len())
            }
            Write::Refill => {
                if let Some(pool) = self.log.pool.get()
                    && let Some(slot) = pool.take_free()
                {
                    pool.push_filled(slot);
                }
                Ok(packet.len())
            }
            Write::Fail => Err(io::ErrorKind::NotConnected.into()),
            Write::Wait => return Poll::Pending,
        };
        budget.made_progress();
        Poll::Ready(sent)
    }
}

struct Idle;

impl FlowSink for Idle {
    fn tcp(&self, _: concord_common::FlowKey, _: concord_common::BoxStream) {}
    fn udp(&self, _: concord_common::FlowKey, _: &[u8], _: &Arc<dyn concord_common::UdpReply>) {}
}

#[derive(Default)]
struct Packets(Vec<Vec<u8>>);

impl Egress for Packets {
    fn send(&mut self, build: &mut dyn FnMut(&mut [u8]) -> Option<usize>) -> bool {
        let mut buf = vec![0; 1500];
        if let Some(len) = build(&mut buf) {
            buf.truncate(len);
            self.0.push(buf);
        }
        true
    }
}

fn deliver(stack: &mut TcpStack, packet: &[u8], egress: &mut dyn Egress) {
    let Ok(Parsed::Packet(view)) = parse_packet(packet) else {
        panic!("stack emitted a bad packet");
    };
    stack.input(view.src, view.dst, view.l4, egress, |_, _| Admit::Accept(0));
}

struct Live {
    driver: Driver<Recorder>,
    log: Arc<Log>,
    apps: TcpStack,
    _streams: Vec<NetStream>,
    _accepted: Vec<Accepted>,
}

fn driver(write: Write) -> (Driver<Recorder>, Arc<Log>) {
    let log = Arc::<Log>::default();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let device = Recorder {
        write,
        log: Arc::clone(&log),
    };
    let driver = Driver::new(
        StackOptions::new(tasks),
        super::QueueBudget::split(&Default::default(), 1)
            .unwrap()
            .remove(0),
        device,
        Arc::new(Idle),
        QueueRole::Single,
    );
    (driver, log)
}

/// A driver whose stack holds `LIVE` established connections from the apps' own stack.
fn live(write: Write) -> Live {
    let (mut driver, log) = driver(write);
    let mut apps = TcpStack::new(StackConfig::default());
    let server: SocketAddr = "10.0.0.2:80".parse().unwrap();
    let streams = (0..LIVE)
        .map(|n| {
            let local = SocketAddr::new([10, 0, 0, 1].into(), 10_000 + n as u16);
            apps.connect(local, server, Congestion::Cubic).unwrap()
        })
        .collect();
    let (mut to_stack, mut to_apps) = (Packets::default(), Packets::default());
    for _ in 0..3 {
        apps.poll(&mut to_stack);
        for packet in std::mem::take(&mut to_stack.0) {
            deliver(&mut driver.tcp, &packet, &mut to_apps);
        }
        driver.tcp.poll(&mut to_apps);
        for packet in std::mem::take(&mut to_apps.0) {
            deliver(&mut apps, &packet, &mut to_stack);
        }
    }
    let accepted: Vec<_> = std::iter::from_fn(|| driver.tcp.take_accepted()).collect();
    assert_eq!(accepted.len(), LIVE);
    Live {
        driver,
        log,
        apps,
        _streams: streams,
        _accepted: accepted,
    }
}

#[tokio::test]
async fn dropping_the_driver_resets_every_live_connection() {
    let Live {
        driver,
        log,
        mut apps,
        ..
    } = live(Write::Take);
    drop(driver);
    let resets = std::mem::take(&mut *lock(&log.resets));
    assert_eq!(resets.len(), LIVE);
    assert_eq!(apps.len(), LIVE);
    for packet in resets {
        deliver(&mut apps, &packet, &mut Packets::default());
    }
    assert!(apps.is_empty(), "every app's connection took its reset");
}

#[tokio::test]
async fn dropping_the_driver_writes_each_reset_once_when_the_device_takes_none() {
    for write in [Write::Fail, Write::Wait] {
        let Live { driver, log, .. } = live(write);
        drop(driver);
        assert_eq!(log.attempts.load(Ordering::Relaxed), LIVE);
    }
}

#[tokio::test]
async fn dropping_the_driver_sends_only_what_was_queued_while_another_writer_keeps_filling() {
    let (driver, log) = driver(Write::Refill);
    assert!(log.pool.set(Arc::clone(&driver.pool)).is_ok());
    driver.pool.push_filled(driver.pool.take_free().unwrap());
    drop(driver);
    assert_eq!(log.attempts.load(Ordering::Relaxed), 1);
}
