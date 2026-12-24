use async_trait::async_trait;
use concord_common::{
    BoxStream, ConnRecord, CoreEvent, DialCx, EventSink, FlowHandler, InboundInfo, InboundKind,
    OutboundInfo, OutboundKind, Replies, ReplyOut, ReplySource, UdpAssoc,
};

use super::lifecycle::{GateOutbound, test_runtime};
use super::*;

type Hook = Box<dyn Fn(Site) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Site {
    Request,
    Closed,
    WriteBack,
    SessionEnded,
    WireClose,
    Counters,
    Send,
}

#[derive(Default)]
struct Probe {
    hook: Mutex<Option<Arc<Hook>>>,
    requests: AtomicUsize,
    record: Mutex<Option<Arc<ConnRecord>>>,
    ends: Mutex<Vec<EndReason>>,
    send_blocked: AtomicBool,
    send_polls: AtomicUsize,
    sent: Mutex<Vec<Vec<u8>>>,
    arriving: AtomicUsize,
    write_blocked: AtomicBool,
    write_polls: AtomicUsize,
    wire_closed: AtomicBool,
    wakers: Mutex<Vec<Waker>>,
}

impl Probe {
    fn at(&self, site: Site) {
        let hook = lock(&self.hook).clone();
        if let Some(hook) = hook {
            hook(site);
        }
    }

    fn park(&self, cx: &mut Context<'_>) {
        lock(&self.wakers).push(cx.waker().clone());
    }

    fn unblock(&self) {
        self.send_blocked.store(false, Ordering::SeqCst);
        self.write_blocked.store(false, Ordering::SeqCst);
        for waker in std::mem::take(&mut *lock(&self.wakers)) {
            waker.wake();
        }
    }

    fn sent(&self) -> Vec<Vec<u8>> {
        lock(&self.sent).clone()
    }
}

struct ProbeWire(Arc<Probe>);

impl PacketSession for ProbeWire {
    fn poll_send_with(
        &self,
        cx: &mut Context<'_>,
        _ticket: Option<&mut concord_common::waiters::Ticket>,
        packet: &mut PacketBuf,
        _target: &Address,
    ) -> Poll<io::Result<()>> {
        self.0.send_polls.fetch_add(1, Ordering::SeqCst);
        self.0.at(Site::Send);
        if self.0.send_blocked.load(Ordering::SeqCst) {
            self.0.park(cx);
            return Poll::Pending;
        }
        lock(&self.0.sent).push(packet.as_slice().to_vec());
        Poll::Ready(Ok(()))
    }

    fn poll_recv(&self, cx: &mut Context<'_>, packet: &mut PacketBuf) -> Poll<io::Result<Address>> {
        let take = |left: usize| left.checked_sub(1);
        if self
            .0
            .arriving
            .try_update(Ordering::SeqCst, Ordering::SeqCst, take)
            .is_ok()
        {
            packet.extend_from_slice(b"reply");
            return Poll::Ready(Ok(target()));
        }
        self.0.park(cx);
        Poll::Pending
    }

    fn close(&self) {
        self.0.wire_closed.store(true, Ordering::SeqCst);
        self.0.at(Site::WireClose);
    }
}

struct ProbeReply(Arc<Probe>);

impl UdpReply for ProbeReply {
    fn poll_write_back(
        &self,
        cx: &mut Context<'_>,
        _payload: &[u8],
        _from: &Address,
    ) -> Poll<io::Result<()>> {
        self.0.write_polls.fetch_add(1, Ordering::SeqCst);
        self.0.at(Site::WriteBack);
        if self.0.write_blocked.load(Ordering::SeqCst) {
            self.0.park(cx);
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }

    fn session_ended(&self) {
        self.0.at(Site::SessionEnded);
    }
}

struct ProbeSink(Arc<Probe>);

impl EventSink for ProbeSink {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::Request(record) = event {
            *lock(&self.0.record) = Some(record);
            self.0.requests.fetch_add(1, Ordering::SeqCst);
            self.0.at(Site::Request);
        }
    }

    fn wants_connection_counters(&self) -> bool {
        self.0.at(Site::Counters);
        true
    }

    fn closed(&self, record: &ConnRecord) {
        lock(&self.0.ends).push(record.settle_end().reason);
        self.0.at(Site::Closed);
    }
}

struct Rig {
    probe: Arc<Probe>,
    tunnel: Tunnel,
    inner: Arc<Inner>,
    wire: Arc<ProbeWire>,
    gate: Arc<GateOutbound>,
    _runtime: Arc<Runtime>,
    reply: Arc<dyn UdpReply>,
}

fn rig(dial_paused: bool) -> Rig {
    let probe = Arc::new(Probe::default());
    let table = ConnTable::new(Arc::new(ProbeSink(probe.clone())), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let inner = tunnel.inner().clone();
    let wire = Arc::new(ProbeWire(probe.clone()));
    let gate = GateOutbound::arc(dial_paused, [wire.clone() as Arc<dyn PacketSession>]);
    let runtime = test_runtime(&tunnel, &inner, gate.clone());
    let reply: Arc<dyn UdpReply> = Arc::new(ProbeReply(probe.clone()));
    Rig {
        probe,
        tunnel,
        inner,
        wire,
        gate,
        _runtime: runtime,
        reply,
    }
}

impl Rig {
    fn open(&self) -> Arc<dyn UdpAssoc> {
        self.tunnel
            .open_udp_assoc()
            .expect("a tunnel has associations")
    }

    fn send(&self, assoc: &Arc<dyn UdpAssoc>, dst: &Address, payload: &[u8]) {
        let inbound = InboundInfo::new(InboundKind::Socks5);
        let flow = UdpFlow {
            inbound: &inbound,
            src: source(),
            conn: 900,
            dst: dst.clone(),
            dscp: 0,
        };
        assoc.handle(flow, UdpPayload::Borrowed(payload), &self.reply);
    }

    async fn tables_empty(&self) {
        eventually(
            "the association leaves no flow, session or connection",
            || {
                self.inner.nat.flows.is_empty()
                    && self.inner.nat.slots.is_empty()
                    && self.inner.table.is_empty()
            },
        )
        .await;
    }

    /// Nothing of the association is left, no task that holds the dialed wire included.
    async fn torn_down(&self) {
        self.tables_empty().await;
        eventually("the session's tasks end", || {
            Arc::strong_count(&self.wire) == 1
        })
        .await;
    }
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_closed_association_sends_nothing_even_before_its_session_ends() {
    let rig = rig(false);
    let assoc = rig.open();
    rig.send(&assoc, &target(), b"before");
    eventually("the first packet leaves", || rig.probe.sent().len() == 1).await;
    eventually("the flow is ready", || {
        rig.inner.nat.flows.iter().all(|flow| {
            matches!(
                *read(&flow.phase),
                FlowPhase::Active(_, ActiveState::Ready(_))
            )
        })
    })
    .await;

    let (entered, held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    tokio::spawn(async move {
        entered.send(()).unwrap();
        let _ = released.recv();
    });
    held.recv().unwrap();

    assoc.close();
    rig.send(&assoc, &target(), b"after");
    rig.send(
        &assoc,
        &Address::Socket("1.1.1.2:53".parse().unwrap()),
        b"new",
    );

    assert_eq!(rig.probe.sent(), [b"before".to_vec()]);
    assert_eq!(rig.inner.nat.flows.len(), 1);
    release.send(()).unwrap();
    rig.torn_down().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_polls_no_parked_or_queued_send_again() {
    let rig = rig(false);
    let assoc = rig.open();
    rig.send(&assoc, &target(), b"first");
    eventually("the first packet leaves", || rig.probe.sent().len() == 1).await;
    eventually("the flow is ready", || {
        rig.inner.nat.flows.iter().all(|flow| {
            matches!(
                *read(&flow.phase),
                FlowPhase::Active(_, ActiveState::Ready(_))
            )
        })
    })
    .await;
    rig.probe.send_blocked.store(true, Ordering::SeqCst);
    let polled = rig.probe.send_polls.load(Ordering::SeqCst);
    rig.send(&assoc, &target(), b"parked");
    rig.send(&assoc, &target(), b"queued");
    eventually("the drain task parks", || {
        rig.probe.send_polls.load(Ordering::SeqCst) >= polled + 2
    })
    .await;

    assoc.close();
    rig.probe.unblock();
    rig.torn_down().await;

    assert_eq!(rig.probe.send_polls.load(Ordering::SeqCst), polled + 2);
    assert_eq!(rig.probe.sent(), [b"first".to_vec()]);
    assert!(rig.probe.wire_closed.load(Ordering::SeqCst));
    eventually("the close is heard", || !lock(&rig.probe.ends).is_empty()).await;
    assert_eq!(*lock(&rig.probe.ends), [EndReason::Local]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_inside_a_background_send_attempt_is_followed_by_no_other() {
    // The drain task, behind the reader's one inline attempt, and the first flush.
    for flushing in [false, true] {
        let rig = rig(flushing);
        let assoc = rig.open();
        rig.send(&assoc, &target(), b"first");
        if flushing {
            eventually("the dial starts", || {
                rig.gate.dials.load(Ordering::SeqCst) == 1
            })
            .await;
        } else {
            eventually("the flow is ready", || {
                rig.inner.nat.flows.iter().all(|flow| {
                    matches!(
                        *read(&flow.phase),
                        FlowPhase::Active(_, ActiveState::Ready(_))
                    )
                })
            })
            .await;
        }
        let closing_at = rig.probe.send_polls.load(Ordering::SeqCst) + if flushing { 1 } else { 2 };
        rig.probe.send_blocked.store(true, Ordering::SeqCst);
        let held = Mutex::new(Some(assoc.clone()));
        let probe = Arc::downgrade(&rig.probe);
        let hook: Hook = Box::new(move |at| {
            let polls = probe
                .upgrade()
                .map_or(0, |probe| probe.send_polls.load(Ordering::SeqCst));
            if at == Site::Send
                && polls == closing_at
                && let Some(assoc) = lock(&held).take()
            {
                assoc.close();
            }
        });
        *lock(&rig.probe.hook) = Some(Arc::new(hook));

        if flushing {
            rig.gate.release.notify_waiters();
        } else {
            rig.send(&assoc, &target(), b"parked");
        }
        rig.torn_down().await;

        assert_eq!(
            rig.probe.send_polls.load(Ordering::SeqCst),
            closing_at,
            "flushing: {flushing}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_polls_no_parked_write_back_again() {
    let rig = rig(false);
    rig.probe.write_blocked.store(true, Ordering::SeqCst);
    rig.probe.arriving.store(2, Ordering::SeqCst);
    let assoc = rig.open();
    rig.send(&assoc, &target(), b"ask");
    eventually("the write-back parks", || {
        rig.probe.write_polls.load(Ordering::SeqCst) == 2
    })
    .await;

    assoc.close();
    rig.probe.unblock();
    rig.torn_down().await;

    assert_eq!(rig.probe.write_polls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_drops_the_pending_dial() {
    let rig = rig(true);
    let assoc = rig.open();
    rig.send(&assoc, &target(), b"first");
    eventually("the dial starts", || {
        rig.gate.dials.load(Ordering::SeqCst) == 1
    })
    .await;

    assoc.close();
    rig.gate.release.notify_waiters();
    eventually("the flow retires", || {
        rig.inner.nat.flows.is_empty() && rig.inner.nat.slots.is_empty()
    })
    .await;

    assert_eq!(lock(&rig.gate.wires).len(), 1, "the dial never finished");
    assert_eq!(rig.probe.requests.load(Ordering::SeqCst), 0);
}

/// Closes its association in the same poll that hands out the session.
struct ClosingDialer {
    info: OutboundInfo,
    assoc: Mutex<Option<Arc<dyn UdpAssoc>>>,
    wire: Mutex<Option<Arc<dyn PacketSession>>>,
}

#[async_trait]
impl Outbound for ClosingDialer {
    fn info(&self) -> &OutboundInfo {
        &self.info
    }

    async fn connect(&self, _cx: &DialCx<'_>, _dst: &Address) -> io::Result<BoxStream> {
        Err(io::ErrorKind::Unsupported.into())
    }

    async fn associate(
        &self,
        _cx: &DialCx<'_>,
        _hint: &Address,
    ) -> io::Result<Arc<dyn PacketSession>> {
        if let Some(assoc) = lock(&self.assoc).as_ref() {
            assoc.close();
        }
        lock(&self.wire)
            .take()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dial_that_finishes_as_its_association_closes_leaks_no_socket() {
    let mut rig = rig(false);
    let dialer = Arc::new(ClosingDialer {
        info: OutboundInfo {
            name: Arc::from("DIRECT"),
            kind: OutboundKind::Socks5,
            addr: Arc::from(""),
            udp: true,
            provider: None,
            ip_version: concord_common::IpVersion::Dual,
        },
        assoc: Mutex::new(None),
        wire: Mutex::new(Some(Arc::new(ProbeWire(rig.probe.clone())))),
    });
    rig._runtime = test_runtime(&rig.tunnel, &rig.inner, dialer.clone());
    let assoc = rig.open();
    *lock(&dialer.assoc) = Some(assoc.clone());

    rig.send(&assoc, &target(), b"first");
    eventually("the late socket closes", || {
        rig.probe.wire_closed.load(Ordering::SeqCst)
    })
    .await;
    rig.tables_empty().await;

    assert!(rig.probe.sent().is_empty());
    lock(&dialer.assoc).take();
}

#[tokio::test]
async fn a_close_before_the_establish_task_runs_dials_nothing() {
    let rig = rig(false);
    let assoc = rig.open();
    rig.send(&assoc, &target(), b"first");
    assoc.close();
    rig.tables_empty().await;
    assert_eq!(rig.gate.dials.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_full_table_drops_its_least_recently_active_flow_for_an_association_s_new_one() {
    // When each queued flow was last active, as (the second one's tick, the others', the one
    // that goes): the second one longest ago, then all of them in the new flow's own tick.
    for (second, others, gone) in [(3, 5, 1), (6, 6, 0)] {
        let rig = rig(false);
        let id_of = |n: usize| FlowId {
            src: source(),
            conn: u64::try_from(n).unwrap() + 1000,
            dst: target(),
        };
        for n in 0..MAX_FLOWS {
            let flow = Flow::new(0, SniffState::Idle, UDP_IDLE);
            let _ = rig.inner.nat.get_or_create_flow(id_of(n), || flow.clone());
            let active = if n == 1 { second } else { others };
            flow.last_active.store(active, Ordering::Relaxed);
        }
        rig.inner.nat.clock.store(6, Ordering::Relaxed);
        let assoc = rig.open();

        rig.send(&assoc, &target(), b"one more");

        assert_eq!(rig.inner.nat.flows.len(), MAX_FLOWS);
        assert!(!rig.inner.nat.flows.contains_key(&id_of(gone)));
        eventually("the new flow's first packet leaves", || {
            rig.probe.sent() == [b"one more".to_vec()]
        })
        .await;
        assoc.close();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_an_association_from_any_callback_returns() {
    for site in [
        Site::Request,
        Site::WriteBack,
        Site::Closed,
        Site::SessionEnded,
        Site::WireClose,
    ] {
        let rig = rig(false);
        rig.probe.arriving.store(1, Ordering::SeqCst);
        let assoc = rig.open();
        let other = rig.open();
        let held = Mutex::new(Some((assoc.clone(), other)));
        let returned = Arc::new(AtomicBool::new(false));
        let done = returned.clone();
        let hook: Hook = Box::new(move |at| {
            if at != site {
                return;
            }
            let Some((assoc, other)) = lock(&held).take() else {
                return;
            };
            assoc.close();
            other.close();
            drop((assoc, other));
            done.store(true, Ordering::SeqCst);
        });
        *lock(&rig.probe.hook) = Some(Arc::new(hook));

        rig.send(&assoc, &target(), b"ask");
        if matches!(site, Site::Closed | Site::SessionEnded | Site::WireClose) {
            eventually("the reply arrives", || {
                rig.probe.write_polls.load(Ordering::SeqCst) == 1
            })
            .await;
            assoc.close();
        }
        eventually(&format!("a close from {site:?} returns"), || {
            returned.load(Ordering::SeqCst)
        })
        .await;
        drop(assoc);
        rig.torn_down().await;
        lock(&rig.probe.hook).take();
    }
}

/// Closes its association from inside its first write or put.
#[derive(Default)]
struct ClosingReply {
    assoc: Mutex<Option<Arc<dyn UdpAssoc>>>,
    source: Mutex<Option<Arc<dyn ReplySource>>>,
    adopts: bool,
    written: Mutex<Vec<Vec<u8>>>,
}

impl ClosingReply {
    fn take(&self, payload: &[u8]) {
        lock(&self.written).push(payload.to_vec());
        if let Some(assoc) = lock(&self.assoc).take() {
            assoc.close();
        }
    }
}

impl UdpReply for ClosingReply {
    fn poll_write_back(
        &self,
        _cx: &mut Context<'_>,
        payload: &[u8],
        _from: &Address,
    ) -> Poll<io::Result<()>> {
        self.take(payload);
        Poll::Ready(Ok(()))
    }

    fn adopt(&self, source: Arc<dyn ReplySource>) -> Result<(), Arc<dyn ReplySource>> {
        if !self.adopts {
            return Err(source);
        }
        *lock(&self.source) = Some(source);
        Ok(())
    }
}

struct Puts<'a>(&'a ClosingReply);

impl ReplyOut for Puts<'_> {
    fn room(&mut self) -> usize {
        2
    }

    fn fits(&mut self, _len: usize) -> bool {
        false
    }

    fn put(&mut self, payload: &[u8], _from: &Address) -> io::Result<()> {
        self.0.take(payload);
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_from_a_write_back_stops_the_next_packet_of_its_batch() {
    for adopts in [false, true] {
        let mut rig = rig(false);
        let wire = Arc::new(Wire {
            recv_batches: true,
            ..Wire::default()
        });
        for payload in [b"a", b"b"] {
            lock(&wire.arriving).push_back((payload.to_vec(), socket_of(&target())));
        }
        let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
        rig._runtime = test_runtime(&rig.tunnel, &rig.inner, gate);
        let reply = Arc::new(ClosingReply {
            adopts,
            ..ClosingReply::default()
        });
        rig.reply = reply.clone();
        let assoc = rig.open();
        *lock(&reply.assoc) = Some(assoc.clone());

        rig.send(&assoc, &target(), b"ask");
        if adopts {
            eventually("the writer adopts", || lock(&reply.source).is_some()).await;
            let source = lock(&reply.source).take().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            let polled = source.poll_replies(&mut cx, &mut Puts(&reply));
            assert!(matches!(polled, Poll::Ready(Replies::Ended)));
        }
        rig.tables_empty().await;

        assert_eq!(*lock(&reply.written), [b"a".to_vec()], "adopts: {adopts}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_from_the_download_count_keeps_that_packet_from_the_writer() {
    let mut rig = rig(false);
    let wire = Arc::new(Wire {
        recv_batches: true,
        ..Wire::default()
    });
    lock(&wire.arriving).push_back((b"a".to_vec(), socket_of(&target())));
    let gate = GateOutbound::arc(false, [wire.clone() as Arc<dyn PacketSession>]);
    rig._runtime = test_runtime(&rig.tunnel, &rig.inner, gate);
    let reply = Arc::new(ClosingReply::default());
    rig.reply = reply.clone();
    let assoc = rig.open();
    let downloaded = Arc::new(AtomicUsize::new(0));
    let held = Mutex::new(Some(assoc.clone()));
    let probe = Arc::downgrade(&rig.probe);
    let seen = downloaded.clone();
    let hook: Hook = Box::new(move |at| {
        let Some(probe) = probe.upgrade() else {
            return;
        };
        let bytes = lock(&probe.record)
            .as_ref()
            .map_or(0, |record| record.download.load(Ordering::SeqCst));
        if at == Site::Counters
            && bytes > 0
            && let Some(assoc) = lock(&held).take()
        {
            seen.store(usize::try_from(bytes).unwrap(), Ordering::SeqCst);
            assoc.close();
        }
    });
    *lock(&rig.probe.hook) = Some(Arc::new(hook));

    rig.send(&assoc, &target(), b"ask");
    eventually("the count closes the association", || {
        downloaded.load(Ordering::SeqCst) == 1
    })
    .await;
    rig.tables_empty().await;

    assert!(lock(&reply.written).is_empty());
}

#[test]
fn two_inserts_at_once_take_only_the_one_flow_over_the_cap() {
    let nat = UdpNat::default();
    let id_of = |n: usize| FlowId {
        src: source(),
        conn: u64::try_from(n).unwrap(),
        dst: target(),
    };
    let insert = |n: usize| {
        let _ = nat.get_or_create_flow(id_of(n), || Flow::new(0, SniffState::Idle, UDP_IDLE));
    };
    for n in 0..MAX_FLOWS - 1 {
        insert(n);
    }
    // A write held on one shard stalls `len`, and the queue lock stalls what follows it, so
    // both new flows are in the table before either inserter can take one out.
    let held = nat.flows.get_mut(&id_of(0)).unwrap();
    let queue = lock(&nat.recency);
    let mut free = (MAX_FLOWS..).filter(|&n| !nat.flows.try_get(&id_of(n)).is_locked());
    let new = [free.next().unwrap(), free.next().unwrap()];

    std::thread::scope(|scope| {
        for n in new {
            scope.spawn(move || insert(n));
            while !nat.flows.try_get(&id_of(n)).is_present() {
                std::thread::yield_now();
            }
        }
        drop(held);
        // Only the failure needs this: it lets both inserters count before either takes.
        std::thread::sleep(Duration::from_millis(100));
        drop(queue);
    });

    assert_eq!(nat.flows.len(), MAX_FLOWS);
}
