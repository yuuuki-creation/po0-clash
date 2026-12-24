use std::future::Future;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Waker};

use concord_common::{SockOpts, Tasks};
use concord_proxy::stack::DirectRx;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;
use tokio_util::task::task_tracker::TaskTrackerToken;

use super::*;
use crate::launch::{Attempt, AttemptExit, ManagedNode, NodeSlot};
use crate::slot_view::{NameVerdict, canonical_dir_key};
use crate::testing::{test_env, test_platform};
use crate::tunnel::{Bridge, Start};
use concord_common::mesh::{MeshLogin, NameClaim};
use concord_tsnet::Through;

impl TailnetSlot {
    pub(crate) fn needs_login_url(&self) -> Option<String> {
        match &lock(&self.0.state).phase {
            SlotPhase::Active {
                tunnel: TunnelState::NeedsLogin(MeshLogin::Ready(url)),
                ..
            } => Some(url.clone()),
            _ => None,
        }
    }

    pub(crate) fn try_lock_state_available(&self) -> bool {
        self.0.state.try_lock().is_ok()
    }

    pub(crate) fn is_phase_running(&self) -> bool {
        matches!(
            lock(&self.0.state).phase,
            SlotPhase::Active {
                launch: Some(_),
                ..
            }
        )
    }

    pub(crate) fn is_phase_starting(&self) -> bool {
        matches!(
            lock(&self.0.state).phase,
            SlotPhase::Active { launch: None, .. }
        )
    }

    pub(crate) fn new_for_unit(tailnet: Tailnet) -> Self {
        let tracked = crate::testing::Tracked::new();
        Self::for_test(
            tailnet,
            PathBuf::new(),
            DirReceipts::default(),
            tracked.tasks,
        )
    }

    pub(crate) fn start_for_unit(&self) -> u64 {
        let (attempt, _node_tasks) = Attempt::new_for_unit(1, &self.0.tasks);
        match self.apply(SlotEvent::Start(StartRequest {
            attempt,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })) {
            ApplyResult::Started { generation, .. } => generation,
            other => panic!("unexpected Start result: {other:?}"),
        }
    }

    pub(crate) fn scoped_claims(&self) -> Arc<dyn concord_common::mesh::MeshClaims> {
        Arc::new(ScopedClaims::new(self.clone()))
    }
}

const RUNNING_WITH_ROUTE: &str = r#"{"state":"Running","self":{"id":"s","addrs":["100.64.0.1"]},"peers":[{"id":"p","addrs":["100.64.0.2"],"routes":["192.168.1.0/24"]}],"dns":{"forward":["corp.example"]}}"#;

struct MatrixRx(Arc<Notify>);

impl DirectRx for MatrixRx {
    fn open(&mut self) {}
    fn close(&mut self) {}
    fn drain_batches(&mut self, _visit: &mut dyn FnMut(&[&[u8]])) {}
    fn try_drain_single(&mut self, _visit: &mut dyn FnMut(&[u8]) -> bool) -> bool {
        false
    }
    fn wake(&self) -> Arc<Notify> {
        self.0.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseKind {
    Staged,
    Stopped,
    StartingUnleased,
    StartingLeased,
    RunningUnleased,
    RunningLeased,
    FailedLeased,
    FailedUnleased,
    Retired,
}

impl PhaseKind {
    const ALL: [Self; 9] = [
        Self::Staged,
        Self::Stopped,
        Self::StartingUnleased,
        Self::StartingLeased,
        Self::RunningUnleased,
        Self::RunningLeased,
        Self::FailedLeased,
        Self::FailedUnleased,
        Self::Retired,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Staged => "Staged",
            Self::Stopped => "Stopped",
            Self::StartingUnleased => "Starting(leases=0)",
            Self::StartingLeased => "Starting(leases=1)",
            Self::RunningUnleased => "Running(leases=0)",
            Self::RunningLeased => "Running(leases=1)",
            Self::FailedLeased => "Failed(leases=1)",
            Self::FailedUnleased => "Failed(leases=0)",
            Self::Retired => "Retired",
        }
    }

    fn is_starting(self) -> bool {
        matches!(self, Self::StartingUnleased | Self::StartingLeased)
    }

    fn is_running(self) -> bool {
        matches!(self, Self::RunningUnleased | Self::RunningLeased)
    }

    fn is_active(self) -> bool {
        self.is_starting() || self.is_running()
    }

    fn has_lease(self) -> bool {
        matches!(
            self,
            Self::Staged | Self::StartingLeased | Self::RunningLeased | Self::FailedLeased
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutPhase {
    Staged,
    Stopped,
    Starting,
    Running,
    Closing,
    Failed,
    Sealed,
    Retired,
}

impl OutPhase {
    fn of(phase: &SlotPhase) -> Self {
        match phase {
            SlotPhase::Staged { .. } => Self::Staged,
            SlotPhase::Stopped { .. } => Self::Stopped,
            SlotPhase::Active { launch: None, .. } => Self::Starting,
            SlotPhase::Active {
                launch: Some(_), ..
            } => Self::Running,
            SlotPhase::Closing { .. } => Self::Closing,
            SlotPhase::Failed { .. } => Self::Failed,
            SlotPhase::Sealed { .. } => Self::Sealed,
            SlotPhase::Retired { .. } => Self::Retired,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Staged => "Staged",
            Self::Stopped => "Stopped",
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::Closing => "Closing",
            Self::Failed => "Failed",
            Self::Sealed => "Sealed",
            Self::Retired => "Retired",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResKind {
    Applied,
    LeaseAcquired,
    Kept,
    Ready,
    Terminal,
    AssistTeardown,
    Started,
    Retired,
    Rejected,
    BadDigest,
}

impl ResKind {
    fn of(res: &ApplyResult) -> Self {
        match res {
            ApplyResult::Applied => Self::Applied,
            ApplyResult::LeaseAcquired => Self::LeaseAcquired,
            ApplyResult::Started { .. } => Self::Started,
            ApplyResult::Rejected => Self::Rejected,
            ApplyResult::BadDigest(_) => Self::BadDigest,
        }
    }

    fn of_decision(decision: &SameSlotDecision) -> Self {
        match decision {
            SameSlotDecision::Kept => Self::Kept,
            SameSlotDecision::Ready => Self::Ready,
            SameSlotDecision::Terminal => Self::Terminal,
            SameSlotDecision::AssistTeardown(_) => Self::AssistTeardown,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Applied => "Applied",
            Self::LeaseAcquired => "LeaseAcquired",
            Self::Kept => "Kept",
            Self::Ready => "Ready",
            Self::Terminal => "Terminal",
            Self::AssistTeardown => "AssistTeardown",
            Self::Started => "Started",
            Self::Retired => "Retired",
            Self::Rejected => "Rejected",
            Self::BadDigest => "BadDigest",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventKind {
    AcquireNew,
    AcquireHealthy,
    PrepareKeep,
    Release,
    Start,
    RegisterMatch,
    RegisterWrongGen,
    RegisterWrongId,
    TunnelReadyMatch,
    TunnelReadyWrongVer,
    TunnelLoginNewer,
    TunnelClearedNewer,
    TunnelClearedSameVer,
    TunnelStaleGen,
    NetmapRunning,
    NetmapStarting,
    NetmapBadJson,
    NetmapStaleGen,
    RefreshLinks,
    FailMatch,
    FailStaleGen,
    StopConfigure,
    Retire,
}

impl EventKind {
    const ALL: [Self; 23] = [
        Self::AcquireNew,
        Self::AcquireHealthy,
        Self::PrepareKeep,
        Self::Release,
        Self::Start,
        Self::RegisterMatch,
        Self::RegisterWrongGen,
        Self::RegisterWrongId,
        Self::TunnelReadyMatch,
        Self::TunnelReadyWrongVer,
        Self::TunnelLoginNewer,
        Self::TunnelClearedNewer,
        Self::TunnelClearedSameVer,
        Self::TunnelStaleGen,
        Self::NetmapRunning,
        Self::NetmapStarting,
        Self::NetmapBadJson,
        Self::NetmapStaleGen,
        Self::RefreshLinks,
        Self::FailMatch,
        Self::FailStaleGen,
        Self::StopConfigure,
        Self::Retire,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::AcquireNew => "Acquire(NewSlot)",
            Self::AcquireHealthy => "Acquire(ReuseHealthy)",
            Self::PrepareKeep => "PrepareKeep",
            Self::Release => "Release",
            Self::Start => "Start",
            Self::RegisterMatch => "RegisterLaunch(match)",
            Self::RegisterWrongGen => "RegisterLaunch(wrong gen)",
            Self::RegisterWrongId => "RegisterLaunch(wrong id)",
            Self::TunnelReadyMatch => "Tunnel(Ready, match ver)",
            Self::TunnelReadyWrongVer => "Tunnel(Ready, wrong ver)",
            Self::TunnelLoginNewer => "Tunnel(NeedsLogin, ver+1)",
            Self::TunnelClearedNewer => "Tunnel(Cleared, ver+1)",
            Self::TunnelClearedSameVer => "Tunnel(Cleared, same ver)",
            Self::TunnelStaleGen => "Tunnel(stale gen)",
            Self::NetmapRunning => "Netmap(Running)",
            Self::NetmapStarting => "Netmap(Starting)",
            Self::NetmapBadJson => "Netmap(bad JSON)",
            Self::NetmapStaleGen => "Netmap(stale gen)",
            Self::RefreshLinks => "RefreshLinks",
            Self::FailMatch => "Fail(match)",
            Self::FailStaleGen => "Fail(stale gen)",
            Self::StopConfigure => "ConfigureStopped",
            Self::Retire => "Retire",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TunnelSnapshot {
    None,
    Starting(u64),
    NeedsLogin(u64, MeshLogin),
    Ready(u64),
}

impl TunnelSnapshot {
    fn of(phase: &SlotPhase) -> Self {
        match phase {
            SlotPhase::Active {
                tunnel_ver, tunnel, ..
            } => match tunnel {
                TunnelState::Starting => Self::Starting(*tunnel_ver),
                TunnelState::NeedsLogin(login) => Self::NeedsLogin(*tunnel_ver, login.clone()),
                TunnelState::Ready(_) => Self::Ready(*tunnel_ver),
            },
            _ => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Expected {
    res: ResKind,
    phase: OutPhase,
    claims: ClaimsState,
    sealed: bool,
    publish_watch: bool,
    notify_tunnel: bool,
    lease_delta: isize,
    receipts_recorded: usize,
    gen_delta: u64,
}

struct HoldDrop {
    entered: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl HoldDrop {
    fn new(rx: std::sync::mpsc::Receiver<()>) -> Self {
        Self {
            entered: std::sync::Mutex::new(None),
            release: std::sync::Mutex::new(Some(rx)),
        }
    }

    fn with_entered(
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) -> Self {
        Self {
            entered: std::sync::Mutex::new(Some(entered)),
            release: std::sync::Mutex::new(Some(release)),
        }
    }
}

impl Drop for HoldDrop {
    fn drop(&mut self) {
        if let Some(tx) = lock(&self.entered).take() {
            let _ = tx.send(());
        }
        if let Some(rx) = lock(&self.release).take() {
            let _ = rx.recv();
        }
    }
}

fn stub_launch(tasks: &Tasks) -> (Attempt, Arc<Launch>, std::sync::mpsc::Sender<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let detached = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::new(),
        DirReceipts::default(),
        tasks.clone(),
    );
    let (mut attempt, node_tasks) = Attempt::new_for_unit(1, tasks);
    attempt.generation = 1;
    let exit = AttemptExit::for_start(detached.clone(), attempt.clone(), node_tasks.clone());
    let start = Start {
        name: Arc::from("TAILSCALE"),
        config: "{}".into(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        slot: detached,
        attempt: attempt.clone(),
        exit: Arc::new(Mutex::new(Some(exit))),
        platform: test_platform(),
    };
    let (launch, _bridge) = Launch::spawn_with(start, &node_tasks, |_| {
        Ok(ManagedNode::Stub {
            _guard: Box::new(HoldDrop::new(rx)),
            sent_packets: None,
            dns: None,
        })
    })
    .unwrap();
    (attempt, launch, tx)
}

#[tokio::test(start_paused = true)]
async fn running_without_self_keeps_remembered_names_off_profile_dns() {
    use crate::remembered::{SuffixStore, testing::MemoryFile};
    use concord_common::mesh::{NameClaimOutcome, resolve_name_claim};

    let file = Arc::new(MemoryFile::default());
    *lock(&file.content) = Some(br#"["corp.example"]"#.to_vec());
    let store = SuffixStore::open_for_test(file.clone());
    let slot = TailnetSlot::new_for_unit(Tailnet::from_store(store.clone()));
    let (attempt, launch, _release) = stub_launch(&slot.0.tasks);
    let _ = slot.apply(SlotEvent::Start(StartRequest {
        attempt,
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let _ = slot.apply(SlotEvent::RegisterLaunch {
        id: 1,
        generation: 1,
        launch,
    });
    let update = |json| {
        slot.apply(SlotEvent::Netmap {
            generation: 1,
            json,
            links: &[],
        })
    };
    assert!(matches!(
        update(r#"{"state":"Running"}"#),
        ApplyResult::Applied
    ));
    let view = slot.view();
    assert!(matches!(view.status, ViewStatus::Digest));
    assert_eq!(view.mesh_status().state, MeshState::Starting);
    assert!(!view.is_controllable());
    assert_eq!(store.snapshot(), ["corp.example"]);
    assert!(store.idle_receiver().is_none());
    assert_eq!(
        SuffixStore::open_for_test(file).snapshot(),
        ["corp.example"]
    );
    let host = "db.corp.example";
    assert_eq!(slot.name(host), NameClaim::Unsettled);
    assert!(matches!(
        resolve_name_claim(
            &*slot.scoped_claims(),
            host,
            std::time::Duration::from_secs(1)
        )
        .await,
        NameClaimOutcome::TimedOut
    ));
    assert!(matches!(update(RUNNING_WITH_ROUTE), ApplyResult::Applied));
    assert_eq!(slot.name(host), NameClaim::Yes);
    assert!(slot.view().is_controllable());
}

pub(super) fn stub_tunnel(tasks: &Tasks, stop: &CancellationToken) -> Arc<Tunnel> {
    let detached = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::new(),
        DirReceipts::default(),
        tasks.clone(),
    );
    let (mut attempt, node_tasks) = Attempt::new_for_unit(1, tasks);
    attempt.generation = 1;
    let exit = AttemptExit::for_start(detached.clone(), attempt.clone(), node_tasks.clone());
    let start = Start {
        name: Arc::from("TAILSCALE"),
        config: "{}".into(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        slot: detached,
        attempt,
        exit: Arc::new(Mutex::new(Some(exit))),
        platform: test_platform(),
    };
    let (bridge, _desired) = Bridge::new(start, &node_tasks);
    let node = NodeSlot::new_for_test(ManagedNode::Stub {
        _guard: Box::new(()),
        sent_packets: None,
        dns: None,
    });
    let rx: Box<dyn DirectRx> = Box::new(MatrixRx(Arc::new(Notify::new())));
    let (tunnel, _send, _send_done, _rx_return) = Tunnel::wire(
        bridge,
        node,
        rx,
        vec![IpAddr::from([100, 64, 0, 1])],
        tasks,
        stop,
    );
    tunnel
}

fn closed_tracker() -> TaskTracker {
    let tracker = TaskTracker::new();
    tracker.close();
    tracker
}

/// A receipt that stays pending until the returned token drops.
fn held_receipt() -> (LifecycleReceipt, TaskTrackerToken) {
    let tracker = closed_tracker();
    let token = tracker.token();
    (tracker, token)
}

struct SlotFixture {
    slot: TailnetSlot,
    receipts: DirReceipts,
    prev_rx: Option<LifecycleReceipt>,
    _keep_tx: Option<TaskTrackerToken>,
    _keep_node: Option<Arc<NodeSlot>>,
    _hold_drop: Option<std::sync::mpsc::Sender<()>>,
}

fn make_slot(kind: PhaseKind, dir: PathBuf, tasks: &Tasks) -> SlotFixture {
    let receipts = DirReceipts::default();
    let canon_dir = crate::slot_view::canonical_dir_key(&dir);
    let mut tailnet = Tailnet::ephemeral();
    let mut keep_tx = None;
    let mut keep_node = None;
    let mut hold_drop = None;
    let mut prev_rx = None;
    let (generation, phase, staged_leases) = match kind {
        PhaseKind::Staged => (
            0,
            SlotPhase::Staged {
                authority: Authority::Own,
            },
            1,
        ),
        PhaseKind::Stopped => {
            let (lr, tx) = held_receipt();
            receipts.record(&canon_dir, lr.clone());
            prev_rx = Some(lr.clone());
            keep_tx = Some(tx);
            (
                1,
                SlotPhase::Stopped {
                    authority: Authority::Own,
                    claims: LiveClaims::Unsettled,
                },
                0,
            )
        }
        PhaseKind::StartingUnleased | PhaseKind::StartingLeased => {
            let (mut attempt, _node_tasks) = Attempt::new_for_unit(1, tasks);
            attempt.generation = 1;
            prev_rx = Some(attempt.receipt.clone());
            keep_node = Some(attempt.node.clone());
            (
                1,
                SlotPhase::Active {
                    authority: Authority::Own,
                    attempt,
                    launch: None,
                    gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
                    tunnel_ver: 1,
                    tunnel: TunnelState::NeedsLogin(MeshLogin::Ready(
                        "https://starting.login".into(),
                    )),
                    claims: LiveClaims::Unsettled,
                },
                usize::from(kind.has_lease()),
            )
        }
        PhaseKind::RunningUnleased | PhaseKind::RunningLeased => {
            let (attempt, launch, tx) = stub_launch(tasks);
            prev_rx = Some(attempt.receipt.clone());
            hold_drop = Some(tx);
            let _ = tailnet.plan_update(RUNNING_WITH_ROUTE, &[]);
            (
                1,
                SlotPhase::Active {
                    authority: Authority::Own,
                    attempt,
                    launch: Some(launch),
                    gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
                    tunnel_ver: 1,
                    tunnel: TunnelState::Starting,
                    claims: LiveClaims::Settled,
                },
                usize::from(kind.has_lease()),
            )
        }
        PhaseKind::FailedLeased => {
            let (lr, tx) = held_receipt();
            receipts.record(&canon_dir, lr.clone());
            prev_rx = Some(lr.clone());
            keep_tx = Some(tx);
            (
                1,
                SlotPhase::Failed {
                    authority: Authority::Own,
                    reason: "boom".into(),
                    claims: FailedClaims::PendingRestart,
                },
                1,
            )
        }
        PhaseKind::FailedUnleased => {
            let (lr, tx) = held_receipt();
            receipts.record(&canon_dir, lr.clone());
            prev_rx = Some(lr.clone());
            keep_tx = Some(tx);
            (
                1,
                SlotPhase::Failed {
                    authority: Authority::Own,
                    reason: "boom".into(),
                    claims: FailedClaims::Settled,
                },
                0,
            )
        }
        PhaseKind::Retired => {
            let (lr, tx) = held_receipt();
            receipts.record(&canon_dir, lr.clone());
            prev_rx = Some(lr.clone());
            keep_tx = Some(tx);
            (
                1,
                SlotPhase::Stopped {
                    authority: Authority::Own,
                    claims: LiveClaims::Settled,
                },
                0,
            )
        }
    };
    let slot = TailnetSlot::for_test(tailnet, canon_dir, receipts.clone(), tasks.clone());
    {
        let mut state = lock(&slot.0.state);
        state.generation = generation;
        state.phase = phase;
        if kind == PhaseKind::Retired {
            let _ = state.retire();
        }
        state.staged_leases = staged_leases;
        slot.0.view.store(Arc::new(state.view()));
    }
    SlotFixture {
        slot,
        receipts,
        prev_rx,
        _keep_tx: keep_tx,
        _keep_node: keep_node,
        _hold_drop: hold_drop,
    }
}

fn expected_cell(phase: PhaseKind, event: EventKind) -> Expected {
    use ClaimsState::*;
    use EventKind::*;
    use OutPhase as P;
    use PhaseKind as K;
    use ResKind as R;

    let base_phase = match phase {
        K::Staged => P::Staged,
        K::Stopped => P::Stopped,
        K::StartingUnleased | K::StartingLeased => P::Starting,
        K::RunningUnleased | K::RunningLeased => P::Running,
        K::FailedLeased | K::FailedUnleased => P::Failed,
        K::Retired => P::Retired,
    };
    let base_claims = match phase {
        K::Staged | K::Stopped | K::StartingUnleased | K::StartingLeased => Unsettled,
        K::RunningUnleased | K::RunningLeased | K::FailedUnleased => Settled,
        K::FailedLeased => PendingRestart,
        K::Retired => Frozen,
    };
    let base_sealed = matches!(phase, K::FailedLeased | K::FailedUnleased | K::Retired);
    let has_lease = phase.has_lease();
    let noop = |res| Expected {
        res,
        phase: base_phase,
        claims: base_claims,
        sealed: base_sealed,
        publish_watch: false,
        notify_tunnel: false,
        lease_delta: 0,
        receipts_recorded: 0,
        gen_delta: 0,
    };

    match event {
        AcquireNew => match phase {
            K::Retired => noop(R::Rejected),
            _ => Expected {
                res: R::LeaseAcquired,
                lease_delta: 1,
                ..noop(R::LeaseAcquired)
            },
        },
        AcquireHealthy => match phase {
            K::FailedLeased | K::FailedUnleased | K::Retired => noop(R::Rejected),
            _ => Expected {
                res: R::LeaseAcquired,
                lease_delta: 1,
                ..noop(R::LeaseAcquired)
            },
        },
        PrepareKeep => match phase {
            K::StartingUnleased | K::StartingLeased | K::RunningUnleased | K::RunningLeased => {
                Expected {
                    res: R::Kept,
                    lease_delta: -isize::from(has_lease),
                    ..noop(R::Kept)
                }
            }
            K::Retired => noop(R::Terminal),
            _ => noop(R::Ready),
        },
        Release => match phase {
            K::Staged | K::StartingLeased | K::RunningLeased => Expected {
                res: R::Applied,
                lease_delta: -1,
                ..noop(R::Applied)
            },
            K::FailedLeased => Expected {
                res: R::Applied,
                claims: Settled,
                publish_watch: true,
                lease_delta: -1,
                ..noop(R::Applied)
            },
            _ => noop(R::Applied),
        },
        Start | StopConfigure if phase.is_active() || phase == K::Retired => Expected {
            lease_delta: -isize::from(has_lease),
            ..noop(R::Rejected)
        },
        Start => Expected {
            res: R::Started,
            phase: P::Starting,
            claims: Unsettled,
            sealed: false,
            publish_watch: true,
            notify_tunnel: true,
            lease_delta: -isize::from(has_lease),
            receipts_recorded: 0,
            gen_delta: 1,
        },
        RegisterMatch => {
            if phase.is_starting() {
                Expected {
                    res: R::Applied,
                    phase: P::Running,
                    claims: Unsettled,
                    sealed: false,
                    publish_watch: true,
                    notify_tunnel: true,
                    lease_delta: 0,
                    receipts_recorded: 0,
                    gen_delta: 0,
                }
            } else {
                noop(R::Rejected)
            }
        }
        RegisterWrongGen | RegisterWrongId => noop(R::Rejected),
        TunnelReadyMatch | TunnelLoginNewer | TunnelClearedNewer => {
            if phase.is_active() {
                Expected {
                    res: R::Applied,
                    publish_watch: true,
                    notify_tunnel: true,
                    ..noop(R::Applied)
                }
            } else {
                noop(R::Rejected)
            }
        }
        TunnelReadyWrongVer | TunnelClearedSameVer | TunnelStaleGen => noop(R::Rejected),
        NetmapRunning => {
            if phase.is_active() {
                Expected {
                    res: R::Applied,
                    claims: Settled,
                    publish_watch: true,
                    ..noop(R::Applied)
                }
            } else {
                noop(R::Rejected)
            }
        }
        NetmapStarting => {
            if phase.is_active() {
                Expected {
                    res: R::Applied,
                    claims: Unsettled,
                    publish_watch: true,
                    ..noop(R::Applied)
                }
            } else {
                noop(R::Rejected)
            }
        }
        NetmapBadJson => {
            if phase.is_active() {
                noop(R::BadDigest)
            } else {
                noop(R::Rejected)
            }
        }
        NetmapStaleGen => noop(R::Rejected),
        RefreshLinks => {
            if phase.is_active() {
                Expected {
                    res: R::Applied,
                    publish_watch: true,
                    ..noop(R::Applied)
                }
            } else {
                noop(R::Rejected)
            }
        }
        FailMatch => {
            if phase.is_active() {
                Expected {
                    res: R::Applied,
                    phase: P::Closing,
                    claims: base_claims,
                    sealed: true,
                    publish_watch: false,
                    notify_tunnel: true,
                    lease_delta: 0,
                    receipts_recorded: 0,
                    gen_delta: 0,
                }
            } else {
                noop(R::Rejected)
            }
        }
        FailStaleGen => noop(R::Rejected),
        StopConfigure => match phase {
            K::FailedLeased => Expected {
                res: R::Applied,
                phase: P::Stopped,
                claims: Settled,
                sealed: false,
                publish_watch: true,
                notify_tunnel: true,
                lease_delta: -1,
                receipts_recorded: 0,
                gen_delta: 0,
            },
            _ => Expected {
                res: R::Applied,
                phase: P::Stopped,
                claims: base_claims,
                sealed: false,
                publish_watch: true,
                notify_tunnel: true,
                lease_delta: -isize::from(has_lease),
                receipts_recorded: 0,
                gen_delta: 0,
            },
        },
        Retire => match phase {
            K::Retired => noop(R::Retired),
            _ => Expected {
                res: R::Retired,
                phase: P::Retired,
                claims: Frozen,
                sealed: true,
                publish_watch: true,
                notify_tunnel: true,
                lease_delta: 0,
                receipts_recorded: usize::from(phase.is_active()),
                gen_delta: 0,
            },
        },
    }
}

fn claims_label(claims: ClaimsState) -> &'static str {
    match claims {
        ClaimsState::Unsettled => "Unsettled",
        ClaimsState::Settled => "Settled",
        ClaimsState::PendingRestart => "PendingRestart",
        ClaimsState::Frozen => "Frozen",
    }
}

fn phase_receipt(phase: &SlotPhase) -> Option<&LifecycleReceipt> {
    match phase {
        SlotPhase::Active { attempt, .. } | SlotPhase::Closing { attempt, .. } => {
            Some(&attempt.receipt)
        }
        _ => None,
    }
}

struct CellCheck<'a> {
    phase: PhaseKind,
    event: EventKind,
    exp: &'a Expected,
    view: &'a PublishedView,
    fixture: &'a SlotFixture,
    recorded_rxs: &'a [LifecycleReceipt],
    stored_receipt: Option<&'a LifecycleReceipt>,
    tunnel_state: &'a TunnelSnapshot,
    start_rx: &'a LifecycleReceipt,
    ev_launch_rx: Option<&'a LifecycleReceipt>,
    lease_flag: &'a AtomicBool,
    before_leases: isize,
}

fn assert_cell_effects(c: &CellCheck<'_>) {
    let CellCheck {
        phase,
        event,
        exp,
        view,
        fixture,
        recorded_rxs,
        stored_receipt,
        tunnel_state,
        start_rx,
        ev_launch_rx,
        lease_flag,
        before_leases,
    } = *c;
    let cell = (phase.label(), event.label());

    // 1. Lease flag consumption check (catches reverting `flag.swap(false)` in `consume_lease`).
    if exp.lease_delta < 0 {
        assert!(
            !lease_flag.load(Ordering::Acquire),
            "lease flag must be cleared on consuming transition at {cell:?}"
        );
    } else if before_leases > 0 {
        assert!(
            lease_flag.load(Ordering::Acquire),
            "lease flag must remain active on non-consuming transition at {cell:?}"
        );
    }

    // 2. RefreshLinks effect check (catches deleting `tailnet.refresh_links(links)`).
    if event == EventKind::RefreshLinks && phase.is_running() {
        assert!(
            view.snapshot
                .claims
                .left_out()
                .iter()
                .any(|left| left.route.starts_with("192.168.1.0/24")),
            "RefreshLinks must filter overlapping route 192.168.1.0/24 at {cell:?}"
        );
        assert!(
            !view.snapshot.claims.has_subnets(),
            "RefreshLinks must clear left-out subnet route at {cell:?}"
        );
    }

    // 3. TunnelState + tunnel_ver mutation assertions (catches deleting apply_tunnel writes).
    if phase.is_active() {
        match event {
            EventKind::TunnelReadyMatch => {
                assert_eq!(
                    *tunnel_state,
                    TunnelSnapshot::Ready(1),
                    "Tunnel(Ready) must store Ready at matching target_ver=1 at {cell:?}"
                );
            }
            EventKind::TunnelLoginNewer => {
                assert_eq!(
                    *tunnel_state,
                    TunnelSnapshot::NeedsLogin(2, MeshLogin::Ready("https://login.example".into())),
                    "Tunnel(NeedsLogin) must update tunnel_ver=2 and URL at {cell:?}"
                );
            }
            EventKind::TunnelClearedNewer => {
                assert_eq!(
                    *tunnel_state,
                    TunnelSnapshot::Starting(2),
                    "Tunnel(Cleared) must advance tunnel_ver=2 and reset to Starting at {cell:?}"
                );
            }
            EventKind::TunnelReadyWrongVer
            | EventKind::TunnelClearedSameVer
            | EventKind::TunnelStaleGen => {
                let expected = if phase.is_starting() {
                    TunnelSnapshot::NeedsLogin(1, MeshLogin::Ready("https://starting.login".into()))
                } else {
                    TunnelSnapshot::Starting(1)
                };
                assert_eq!(
                    *tunnel_state, expected,
                    "rejected Tunnel event must leave TunnelState and tunnel_ver untouched at {cell:?}"
                );
            }
            _ => {}
        }
    }

    // 4. Start stores new StartTask receipt and existing unfinished Stopped/Failed receipt stays
    // in `DirReceipts` for `admit()`.
    if event == EventKind::Start && exp.res == ResKind::Started {
        assert!(
            stored_receipt.is_some_and(|r| TaskTracker::ptr_eq(r, start_rx)),
            "Start must store new start_rx on SlotPhase::Starting at {cell:?}"
        );
        assert_eq!(
            *tunnel_state,
            TunnelSnapshot::Starting(0),
            "Start must reset tunnel_ver=0 and Starting at {cell:?}"
        );
        if matches!(
            phase,
            PhaseKind::Stopped | PhaseKind::FailedLeased | PhaseKind::FailedUnleased
        ) {
            let existing = fixture.prev_rx.as_ref().expect("existing fixture receipt");
            assert!(
                recorded_rxs
                    .iter()
                    .any(|r| TaskTracker::ptr_eq(r, existing)),
                "Start must preserve existing unfinished Stopped/Failed receipt in DirReceipts at {cell:?}"
            );
        }
    }

    // 5. RegisterMatch keeps Starting's attempt receipt AND preserves Starting's TunnelState & tunnel_ver.
    if event == EventKind::RegisterMatch && exp.res == ResKind::Applied {
        let starting_rx = fixture.prev_rx.as_ref().expect("Starting attempt receipt");
        assert!(
            stored_receipt.is_some_and(|r| TaskTracker::ptr_eq(r, starting_rx)),
            "RegisterLaunch(match) must preserve Starting attempt receipt on SlotPhase::Running at {cell:?}"
        );
        assert_eq!(
            *tunnel_state,
            TunnelSnapshot::NeedsLogin(1, MeshLogin::Ready("https://starting.login".into())),
            "RegisterLaunch(match) must preserve Starting tunnel_ver and TunnelState at {cell:?}"
        );
    }

    // 6. ConfigureStopped / Retire keep existing unfinished receipts from Stopped / Failed / Retired
    // in `DirReceipts`.
    if matches!(event, EventKind::StopConfigure | EventKind::Retire)
        && matches!(
            phase,
            PhaseKind::Stopped
                | PhaseKind::FailedLeased
                | PhaseKind::FailedUnleased
                | PhaseKind::Retired
        )
    {
        let existing = fixture.prev_rx.as_ref().expect("existing fixture receipt");
        assert!(
            recorded_rxs
                .iter()
                .any(|r| TaskTracker::ptr_eq(r, existing)),
            "Stop/Retire must keep existing unfinished receipt in DirReceipts at {cell:?}"
        );
    }

    // 7. Exact teardown receipt identity in `DirReceipts`.
    if exp.receipts_recorded == 1 {
        let expected_rx = fixture.prev_rx.as_ref().expect("teardown predecessor rx");
        assert!(
            !expected_rx.is_empty(),
            "receipt should still be unfinished at {cell:?}"
        );
        assert!(
            recorded_rxs
                .iter()
                .any(|r| TaskTracker::ptr_eq(r, expected_rx)),
            "DirReceipts did not record exact predecessor rx at {cell:?}"
        );
    }
    let _ = ev_launch_rx;
}

#[tokio::test]
async fn slot_phase_by_event_transition_matrix() {
    let tracked = crate::testing::Tracked::new();
    let dir = PathBuf::from("/tmp/slot-matrix");
    let canon_dir = canonical_dir_key(&dir);
    let env = test_env();
    let opts = SockOpts::default();
    let links: [(IpAddr, u8); 1] = [("192.168.1.0".parse().unwrap(), 24)];
    let starting_json = r#"{"state":"Starting","self":{"id":"s"}}"#;
    let ready_stop = tracked.tasks.child_token();
    let ready_tunnel = stub_tunnel(&tracked.tasks, &ready_stop);

    let mut table = String::from(
        "| Phase | Event | Result | Next Phase | Next Claims | Sealed | Watch | Tunnel | Lease Δ | Receipts+ | Gen Δ |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );

    for phase in PhaseKind::ALL {
        for event in EventKind::ALL {
            let fixture = make_slot(phase, dir.clone(), &tracked.tasks);
            let slot = &fixture.slot;
            if phase.is_running() {
                assert!(slot.snapshot().claims.left_out().is_empty());
                assert!(slot.snapshot().claims.has_subnets());
            }
            let before_view = slot.view();
            let (before_leases, before_gen, before_tunnel) = {
                let state = lock(&slot.0.state);
                (
                    state.staged_leases as isize,
                    state.generation,
                    TunnelSnapshot::of(&state.phase),
                )
            };
            let before_receipts = fixture.receipts.snapshot(&canon_dir).len();
            let lease_flag = AtomicBool::new(before_leases > 0);
            let start_lease = if before_leases > 0 {
                StartLease::Candidate(&lease_flag)
            } else {
                StartLease::Current
            };
            let (start_attempt, _start_tasks) = Attempt::new_for_unit(2, &tracked.tasks);
            let start_rx = start_attempt.receipt.clone();
            let mut _ev_hold_drop = None;
            let mut ev_launch_rx = None;

            let watch_rx = slot.watch();
            let tunnel_wait = slot.0.notify.notified();
            tokio::pin!(tunnel_wait);
            tunnel_wait.as_mut().enable();

            let res_kind = if event == EventKind::PrepareKeep {
                ResKind::of_decision(&slot.prepare_same_slot_commit(
                    CommitTarget::Running,
                    [&NodeIdentity::new(&Default::default(), std::path::Path::new(""), &[]); 2],
                    &lease_flag,
                    &env,
                    &opts,
                ))
            } else if matches!(event, EventKind::Retire) {
                let _ = slot.retire();
                ResKind::Retired
            } else {
                let ev = match event {
                    EventKind::AcquireNew => SlotEvent::Acquire(AcquireKind::NewSlot),
                    EventKind::AcquireHealthy => SlotEvent::Acquire(AcquireKind::ReuseHealthy),
                    EventKind::PrepareKeep => unreachable!(),
                    EventKind::Release => SlotEvent::Release { lease: &lease_flag },
                    EventKind::Start => SlotEvent::Start(StartRequest {
                        attempt: start_attempt.clone(),
                        gen_env: GenerationEnv::new(env.clone(), opts.clone()),
                        lease: start_lease,
                    }),
                    EventKind::RegisterMatch => {
                        let (attempt, launch, tx) = stub_launch(&tracked.tasks);
                        ev_launch_rx = Some(attempt.receipt);
                        _ev_hold_drop = Some(tx);
                        SlotEvent::RegisterLaunch {
                            id: 1,
                            generation: before_gen,
                            launch,
                        }
                    }
                    EventKind::RegisterWrongGen => {
                        let (attempt, launch, tx) = stub_launch(&tracked.tasks);
                        ev_launch_rx = Some(attempt.receipt);
                        _ev_hold_drop = Some(tx);
                        SlotEvent::RegisterLaunch {
                            id: 1,
                            generation: before_gen.wrapping_add(10),
                            launch,
                        }
                    }
                    EventKind::RegisterWrongId => {
                        let (attempt, launch, tx) = stub_launch(&tracked.tasks);
                        ev_launch_rx = Some(attempt.receipt);
                        _ev_hold_drop = Some(tx);
                        SlotEvent::RegisterLaunch {
                            id: 99,
                            generation: before_gen,
                            launch,
                        }
                    }
                    EventKind::TunnelReadyMatch => SlotEvent::Tunnel {
                        generation: before_gen,
                        target_ver: 1,
                        update: TunnelUpdate::Ready(ready_tunnel.clone()),
                    },
                    EventKind::TunnelReadyWrongVer => SlotEvent::Tunnel {
                        generation: before_gen,
                        target_ver: 0,
                        update: TunnelUpdate::Ready(ready_tunnel.clone()),
                    },
                    EventKind::TunnelLoginNewer => SlotEvent::Tunnel {
                        generation: before_gen,
                        target_ver: 2,
                        update: TunnelUpdate::NeedsLogin(MeshLogin::Ready(
                            "https://login.example".into(),
                        )),
                    },
                    EventKind::TunnelClearedNewer => SlotEvent::Tunnel {
                        generation: before_gen,
                        target_ver: 2,
                        update: TunnelUpdate::Cleared,
                    },
                    EventKind::TunnelClearedSameVer => SlotEvent::Tunnel {
                        generation: before_gen,
                        target_ver: 1,
                        update: TunnelUpdate::Cleared,
                    },
                    EventKind::TunnelStaleGen => SlotEvent::Tunnel {
                        generation: before_gen.wrapping_add(7),
                        target_ver: 2,
                        update: TunnelUpdate::NeedsLogin(MeshLogin::Ready(
                            "https://stale.example".into(),
                        )),
                    },
                    EventKind::NetmapRunning => SlotEvent::Netmap {
                        generation: before_gen,
                        json: RUNNING_WITH_ROUTE,
                        links: &links,
                    },
                    EventKind::NetmapStarting => SlotEvent::Netmap {
                        generation: before_gen,
                        json: starting_json,
                        links: &links,
                    },
                    EventKind::NetmapBadJson => SlotEvent::Netmap {
                        generation: before_gen,
                        json: "{bad",
                        links: &links,
                    },
                    EventKind::NetmapStaleGen => SlotEvent::Netmap {
                        generation: before_gen.wrapping_add(7),
                        json: RUNNING_WITH_ROUTE,
                        links: &links,
                    },
                    EventKind::RefreshLinks => SlotEvent::RefreshLinks { links: &links },
                    EventKind::FailMatch => SlotEvent::Fail {
                        attempt_id: 1,
                        generation: before_gen,
                        reason: ExitReason::GoFailed("err".into()),
                    },
                    EventKind::FailStaleGen => SlotEvent::Fail {
                        attempt_id: 1,
                        generation: before_gen.wrapping_add(7),
                        reason: ExitReason::GoFailed("err".into()),
                    },
                    EventKind::StopConfigure => SlotEvent::ConfigureStopped { lease: &lease_flag },
                    EventKind::Retire => unreachable!(),
                };
                ResKind::of(&slot.apply(ev))
            };

            let watch_bumped = watch_rx.has_changed().unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            let tunnel_woke = tunnel_wait.as_mut().poll(&mut cx).is_ready();
            let view = slot.0.view.load_full();
            let recorded_rxs = fixture.receipts.snapshot(&canon_dir);

            let (
                out_phase,
                state_claims,
                sealed,
                lease_delta,
                gen_delta,
                stored_receipt,
                tunnel_state,
            ) = {
                let state = lock(&slot.0.state);
                (
                    OutPhase::of(&state.phase),
                    state.phase.claims_state(),
                    state.phase.is_unhealthy(),
                    state.staged_leases as isize - before_leases,
                    state.generation.wrapping_sub(before_gen),
                    phase_receipt(&state.phase).cloned(),
                    TunnelSnapshot::of(&state.phase),
                )
            };
            assert_eq!(
                view.claims,
                state_claims,
                "PublishedView.claims diverged from SlotState at ({}, {})",
                phase.label(),
                event.label()
            );

            let actual = Expected {
                res: res_kind,
                phase: out_phase,
                claims: state_claims,
                sealed,
                publish_watch: watch_bumped,
                notify_tunnel: tunnel_woke,
                lease_delta,
                receipts_recorded: recorded_rxs.len().saturating_sub(before_receipts),
                gen_delta,
            };
            let exp = expected_cell(phase, event);
            assert_eq!(
                actual,
                exp,
                "mismatch at cell ({}, {})",
                phase.label(),
                event.label()
            );

            if phase.is_active() && matches!(event, EventKind::Start | EventKind::StopConfigure) {
                assert!(Arc::ptr_eq(&before_view, &view));
                assert_eq!(before_tunnel, tunnel_state);
                assert!(TaskTracker::ptr_eq(
                    stored_receipt.as_ref().unwrap(),
                    fixture.prev_rx.as_ref().unwrap(),
                ));
            }
            assert_cell_effects(&CellCheck {
                phase,
                event,
                exp: &exp,
                view: &view,
                fixture: &fixture,
                recorded_rxs: &recorded_rxs,
                stored_receipt: stored_receipt.as_ref(),
                tunnel_state: &tunnel_state,
                start_rx: &start_rx,
                ev_launch_rx: ev_launch_rx.as_ref(),
                lease_flag: &lease_flag,
                before_leases,
            });

            table.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {:+} | +{} | +{} |\n",
                phase.label(),
                event.label(),
                actual.res.label(),
                actual.phase.label(),
                claims_label(actual.claims),
                actual.sealed,
                actual.publish_watch,
                actual.notify_tunnel,
                actual.lease_delta,
                actual.receipts_recorded,
                actual.gen_delta,
            ));
        }
    }

    ready_stop.cancel();
    if std::env::var_os("PRINT_SLOT_TABLE").is_some() {
        println!("\n{table}");
    }
}

#[tokio::test]
async fn halt_and_restart_inherits_ephemeral_in_memory_suffixes() {
    let tracked = crate::testing::Tracked::new();
    let fixture = make_slot(
        PhaseKind::RunningUnleased,
        PathBuf::from("/tmp/slot-stop"),
        &tracked.tasks,
    );
    let slot = fixture.slot;
    assert_eq!(slot.name("db.corp.example"), NameClaim::Yes);
    let attempt = slot
        .declare_teardown(TeardownEvent::Admin {
            target: ClosingTarget::Stopped,
            reason: Some(ExitReason::Halted),
        })
        .expect("Running slot must declare Stopped");
    attempt.revoke();
    slot.finish_close(attempt.id);
    assert!(!slot.is_running());

    let (next_attempt, _) = Attempt::new_for_unit(2, &tracked.tasks);
    let res = slot.apply(SlotEvent::Start(StartRequest {
        attempt: next_attempt,
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    assert_eq!(ResKind::of(&res), ResKind::Started);
    assert_eq!(
        slot.name("db.corp.example"),
        NameClaim::Guarded,
        "Restart after halt must inherit ephemeral in-memory suffixes in PublishedView"
    );
}

#[tokio::test(start_paused = true)]
async fn dir_receipts_admit_enforces_recorded_stop_timeout_and_drained_returns_bounded() {
    use crate::receipts::{AdmitResult, STOP_TIMEOUT};

    let receipts = DirReceipts::default();
    let dir = PathBuf::from("/tmp/dir-receipts-deadline");
    let (lr, done_tx) = held_receipt();
    receipts.record(&dir, lr);

    // At t = 9 s (before recorded 10 s deadline), admit stays Pending.
    let cancel = CancellationToken::new();
    let r_task = receipts.clone();
    let d_task = dir.clone();
    let c_task = cancel.clone();
    let admit_handle = tokio::spawn(async move { r_task.admit(&d_task, &c_task).await });
    tokio::time::advance(STOP_TIMEOUT - std::time::Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(!admit_handle.is_finished());

    // At t = 10 s (recorded deadline reached), admit returns StopTimedOut without the clock
    // moving further (awaiting the handle would let the paused clock jump to any later deadline).
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert!(admit_handle.is_finished());
    assert_eq!(admit_handle.await.unwrap(), AdmitResult::StopTimedOut);

    // A brand-new caller arriving AFTER the recorded deadline immediately sees StopTimedOut
    // (deadline belongs to the ledger entry, NOT the waiter).
    assert_eq!(
        receipts.admit(&dir, &cancel).await,
        AdmitResult::StopTimedOut
    );

    // `wait_all_bounded` (`Mesh::drained()`) also returns immediately without hanging past deadline.
    receipts.wait_all_bounded().await;

    // Once the stuck Go stop finally completes, `admit()` immediately returns Ready.
    drop(done_tx);
    assert_eq!(receipts.admit(&dir, &cancel).await, AdmitResult::Ready);
}

#[tokio::test]
async fn node_slot_launch_permit_blocks_after_revoke_and_drains_mid_start_revoke() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let tracked = crate::testing::Tracked::new();

    // Case A (§13.7 ⑤.5 a): revoke before launch -> closure runs 0 times, empty ticket finishes.
    let (attempt_a, _) = Attempt::new_for_unit(10, &tracked.tasks);
    attempt_a.node.revoke();
    let calls = AtomicUsize::new(0);
    let err = attempt_a
        .node
        .launch(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(ManagedNode::Stub {
                _guard: Box::new(()),
                sent_packets: None,
                dns: None,
            })
        })
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    attempt_a
        .node
        .take_close_ticket()
        .expect("empty ticket must remain for AttemptExit")
        .dispatch_on(&tracked.tasks);
    assert!(attempt_a.receipt.is_empty());

    // Case B (§13.7 ⑤.5 b): revoke while inside start_fn -> handle installed into original ticket,
    // gate stays Revoked, done stays false until ticket runs cts_stop (Drop).
    let (attempt_b, _) = Attempt::new_for_unit(11, &tracked.tasks);
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_start_tx, release_start_rx) = std::sync::mpsc::channel();
    let (drop_entered_tx, drop_entered_rx) = std::sync::mpsc::channel();
    let (release_drop_tx, release_drop_rx) = std::sync::mpsc::channel();
    let node_b = attempt_b.node.clone();
    let start_thread = std::thread::spawn(move || {
        node_b.launch(move || {
            let _ = entered_tx.send(());
            let _ = release_start_rx.recv();
            Ok(ManagedNode::Stub {
                _guard: Box::new(HoldDrop::with_entered(drop_entered_tx, release_drop_rx)),
                sent_packets: None,
                dns: None,
            })
        })
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    attempt_b.node.revoke();
    let _ = release_start_tx.send(());
    let err = start_thread.join().unwrap().unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Interrupted);
    assert!(
        attempt_b.node.while_open(|| ()).is_err(),
        "gate must stay Revoked after mid-start revoke"
    );
    assert!(!attempt_b.receipt.is_empty());

    let ticket = attempt_b
        .node
        .take_close_ticket()
        .expect("original CloseTicket must hold the mid-start handle");
    ticket.dispatch_on(&tracked.tasks);
    drop_entered_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("CloseTicket did not enter cts_stop/Drop");
    let mut stopped = std::pin::pin!(attempt_b.receipt.wait());
    {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert!(
            stopped.as_mut().poll(&mut cx).is_pending(),
            "receipt must stay Pending while cts_stop/Drop is held"
        );
    }
    let _ = release_drop_tx.send(());
    tokio::time::timeout(std::time::Duration::from_secs(2), stopped)
        .await
        .expect("receipt did not finish after cts_stop completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_slot_gates_and_via_seal_reject_after_revoke() {
    use std::io;

    use arc_swap::ArcSwap;
    use async_trait::async_trait;
    use concord_common::{Address, BoxStream, DialCx, NodeDialer, PacketSession};
    use concord_tsnet::Conns;

    struct DuplexNodes {
        peers: Mutex<Vec<tokio::io::DuplexStream>>,
    }

    #[async_trait]
    impl NodeDialer for DuplexNodes {
        async fn dial_via(
            &self,
            _name: &str,
            _cx: &DialCx<'_>,
            _dst: &Address,
        ) -> io::Result<BoxStream> {
            let (client, server) = tokio::io::duplex(64);
            lock(&self.peers).push(server);
            Ok(Box::new(client))
        }

        async fn associate_via(
            &self,
            _name: &str,
            _cx: &DialCx<'_>,
            _hint: &Address,
        ) -> io::Result<Arc<dyn PacketSession>> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    let tracked = crate::testing::Tracked::new();
    let mut env = test_env();
    let nodes = Arc::new(DuplexNodes {
        peers: Mutex::new(Vec::new()),
    });
    env.nodes = nodes.clone();
    let (attempt, _) = Attempt::new(
        20,
        Arc::from("ts"),
        Some(Arc::from("PROXY")),
        Arc::new(ArcSwap::from_pointee(env)),
        &tracked.tasks,
    );
    assert!(
        attempt
            .node
            .launch(|| Ok(ManagedNode::Stub {
                _guard: Box::new(()),
                sent_packets: None,
                dns: None,
            }))
            .is_ok()
    );
    assert!(attempt.node.while_open(|| ()).is_ok());
    assert_eq!(attempt.node.with(|_| 42).unwrap(), 42);

    // Before revoke, Via::open succeeds against the configured proxy and spawns a tracked pump.
    let conns_before = attempt.conns.clone();
    let opened = tokio::task::spawn_blocking(move || {
        conns_before.open(Through::DialerProxy, false, "1.1.1.1:443", None)
    })
    .await
    .unwrap();
    let conn_id = opened.expect("Via::open must succeed before attempt.revoke() seals Via");
    attempt.conns.close(conn_id);

    attempt.revoke();
    assert!(attempt.node.while_open(|| ()).is_err());
    assert_eq!(
        attempt.node.with(|_| 42).unwrap_err().kind(),
        std::io::ErrorKind::BrokenPipe
    );
    let conns_after = attempt.conns.clone();
    let after_revoke = tokio::task::spawn_blocking(move || {
        conns_after.open(Through::DialerProxy, false, "1.1.1.1:443", None)
    })
    .await
    .unwrap();
    assert_eq!(
        after_revoke, None,
        "Via::open must be rejected once attempt.revoke() seals Via"
    );
    attempt
        .node
        .take_close_ticket()
        .unwrap()
        .dispatch_on(&tracked.tasks);
    tokio::time::timeout(std::time::Duration::from_secs(2), attempt.receipt.wait())
        .await
        .expect("no pump tasks should remain after sealed Via::open");
    drop(nodes);
}

#[tokio::test]
async fn closing_phase_rejects_mutations_and_preserves_first_declarer_reason() {
    let tracked = crate::testing::Tracked::new();
    let fixture = make_slot(
        PhaseKind::StartingUnleased,
        PathBuf::from("/tmp/slot-closing"),
        &tracked.tasks,
    );
    let slot = fixture.slot;
    let env = test_env();
    let opts = SockOpts::default();
    let lease_flag = AtomicBool::new(false);
    let ready_stop = tracked.tasks.child_token();
    let ready_tunnel = stub_tunnel(&tracked.tasks, &ready_stop);

    // Step 1: Go Fail declares Closing with reason "go-first-reason".
    let res = slot.apply(SlotEvent::Fail {
        attempt_id: 1,
        generation: 1,
        reason: ExitReason::GoFailed("go-first-reason".into()),
    });
    assert_eq!(ResKind::of(&res), ResKind::Applied);
    assert!(
        slot.is_running(),
        "is_running stays true during Closing until Step 3 publishes terminal phase"
    );
    assert!(
        !slot.is_healthy(),
        "Closing slot must reject healthy reuse leases"
    );
    assert!(slot.stage_lease_if_healthy().is_none());

    // Gate 1 (`tunnel_for_gen()`) closes immediately at Step 1 and surfaces the declared failure reason.
    let err = match slot
        .tunnel_for_gen(1, std::time::Duration::from_millis(50))
        .await
    {
        Err(crate::slot::TunnelGenErr::Io(err)) => err,
        _ => panic!("tunnel_for_gen() must immediately reject during Closing"),
    };
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(err.to_string(), "go-first-reason");

    // Late Netmap, Tunnel, Prepare, RegisterLaunch, RefreshLinks, and competing Fail are rejected.
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::Netmap {
            generation: 1,
            json: RUNNING_WITH_ROUTE,
            links: &[],
        })),
        ResKind::Rejected
    );
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::Tunnel {
            generation: 1,
            target_ver: 1,
            update: TunnelUpdate::Ready(ready_tunnel),
        })),
        ResKind::Rejected
    );
    assert!(matches!(
        slot.prepare_same_slot_commit(
            CommitTarget::Running,
            [&NodeIdentity::new(&Default::default(), std::path::Path::new(""), &[]); 2],
            &lease_flag,
            &env,
            &opts,
        ),
        SameSlotDecision::AssistTeardown(_)
    ));
    let SameSlotDecision::AssistTeardown(closing) = slot.prepare_start_current(&env, &opts) else {
        panic!("expected Closing");
    };
    let (_a, launch, _tx) = stub_launch(&tracked.tasks);
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::RegisterLaunch {
            id: 1,
            generation: 1,
            launch,
        })),
        ResKind::Rejected
    );
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::RefreshLinks { links: &[] })),
        ResKind::Rejected
    );
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::Fail {
            attempt_id: 1,
            generation: 1,
            reason: ExitReason::SupervisorDropped,
        })),
        ResKind::Rejected
    );

    // Step 3 publishes Failed with the FIRST declarer's reason ("go-first-reason") and running=false.
    let (closing_start, _) = Attempt::new_for_unit(99, &tracked.tasks);
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::Start(StartRequest {
            attempt: closing_start,
            gen_env: GenerationEnv::new(env.clone(), opts.clone()),
            lease: StartLease::Current,
        }))),
        ResKind::Rejected,
        "Start must reject Closing so it can never bypass Sealed or first declarer reason"
    );
    assert_eq!(
        ResKind::of(&slot.apply(SlotEvent::ConfigureStopped { lease: &lease_flag })),
        ResKind::Rejected,
        "ConfigureStopped must reject Closing until finish_close completes"
    );
    closing.revoke();
    slot.finish_close(closing.id);
    assert!(!slot.is_running());
    assert_eq!(slot.failed_reason().as_deref(), Some("go-first-reason"));

    // Competing Retire declaration upgrades ClosingTarget to Retired.
    let fixture2 = make_slot(
        PhaseKind::StartingUnleased,
        PathBuf::from("/tmp/slot-closing-retire"),
        &tracked.tasks,
    );
    let slot2 = fixture2.slot;
    let a = slot2
        .declare_teardown(TeardownEvent::Admin {
            target: ClosingTarget::Stopped,
            reason: None,
        })
        .expect("Stopped declaration");
    let _ = slot2.declare_teardown(TeardownEvent::Admin {
        target: ClosingTarget::Retired,
        reason: None,
    });
    a.revoke();
    slot2.finish_close(1);
    assert!(slot2.is_retired());
    assert!(!slot2.is_running());
    ready_stop.cancel();
}

#[tokio::test]
async fn both_retirement_orders_publish_the_claims_captured_at_declaration() {
    for exit_first in [false, true] {
        let slot = TailnetSlot::new_for_unit(Tailnet::ephemeral());
        let generation = slot.start_for_unit();
        let json = r#"{"state":"Running","self":{"id":"s","addrs":["100.64.0.1"]},"dns":{"extra":[{"name":"old.mesh.test","type":"A","value":"100.64.0.2"}]}}"#;
        assert!(matches!(
            slot.apply(SlotEvent::Netmap {
                generation,
                json,
                links: &[]
            }),
            ApplyResult::Applied
        ));
        let closing = slot
            .declare_teardown(TeardownEvent::Admin {
                target: ClosingTarget::Retired,
                reason: None,
            })
            .unwrap();
        let expected = {
            let state = lock(&slot.0.state);
            let SlotPhase::Closing {
                plan: ClosePlan::Retired(claims),
                ..
            } = &state.phase
            else {
                panic!("retirement must freeze claims when declared");
            };
            claims.clone()
        };
        let competing = slot
            .declare_teardown(TeardownEvent::Admin {
                target: ClosingTarget::Retired,
                reason: None,
            })
            .unwrap();
        assert_eq!(competing.id, closing.id);
        let receipts = lock(&slot.0.state).receipts.clone();
        let assert_recorded_once = || {
            let pending = receipts.all_pending();
            assert_eq!(pending.len(), 1);
            assert!(TaskTracker::ptr_eq(&pending[0], &closing.receipt));
        };
        closing.revoke();
        if exit_first {
            slot.finish_close(closing.id);
            assert_recorded_once();
        }
        let frozen = slot.retire();
        assert_recorded_once();
        assert!(Arc::ptr_eq(&frozen, &expected));
        assert_eq!(slot.view().judge_name("old.mesh.test"), NameVerdict::Refuse);
        slot.finish_close(closing.id);
        assert_recorded_once();
        assert!(Arc::ptr_eq(&slot.retire(), &frozen));
        assert_recorded_once();
    }
}

#[tokio::test]
async fn authority_confirm_requires_digest_and_ready_tunnel_and_seals_unconfirmed_handover() {
    let tracked = crate::testing::Tracked::new();
    let ready_stop = tracked.tasks.child_token();
    let ready_tunnel = stub_tunnel(&tracked.tasks, &ready_stop);
    let a_digest = r#"{
        "state":"Running",
        "self":{"id":"a","addrs":["100.64.0.1"]},
        "peers":[{"id":"p1","name":"peer-a","dns_name":"peer-a.tail.test","addrs":["100.64.0.9"],"routes":["10.99.0.0/24"]}],
        "dns":{"forward":["a.internal"],"extra":[{"name":"solo.a.test","type":"A","value":"100.64.0.9"}]}
    }"#;
    let b_digest = r#"{
        "state":"Running",
        "self":{"id":"b","addrs":["100.64.0.2"]},
        "peers":[{"id":"p2","name":"peer-b","dns_name":"peer-b.tail.test","addrs":["100.64.0.10"]}],
        "dns":{"forward":["b.internal"]}
    }"#;

    // 1. Build running slot A with peer, subnet, host record, and suffix, then retire A.
    let slot_a = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/auth-a"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let (a1, _) = Attempt::new_for_unit(1, &tracked.tasks);
    assert!(matches!(
        slot_a.apply(SlotEvent::Start(StartRequest {
            attempt: a1,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })),
        ApplyResult::Started { .. }
    ));
    let _ = slot_a.apply(SlotEvent::Netmap {
        generation: 1,
        json: a_digest,
        links: &[],
    });
    let frozen_a = slot_a.retire();
    assert!(slot_a.has_subnets());
    assert!(slot_a.addr("10.99.0.5".parse().unwrap()).is_some());
    assert_eq!(slot_a.name("solo.a.test"), NameClaim::Yes);

    // 2. Slot B1 adopts A, receives Running digest WITHOUT Ready tunnel -> MUST NOT confirm.
    //    Halt declares Closing{Sealed}; late Ready is rejected; Step 3 seals with A U B.
    let slot_b1 = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/auth-a"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let _ = slot_b1.apply(SlotEvent::Adopt(frozen_a.clone()));
    let (b1, _) = Attempt::new_for_unit(2, &tracked.tasks);
    let _ = slot_b1.apply(SlotEvent::Start(StartRequest {
        attempt: b1,
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let _ = slot_b1.apply(SlotEvent::Netmap {
        generation: 1,
        json: b_digest,
        links: &[],
    });
    assert!(slot_b1.has_subnets(), "must not confirm on digest alone");
    assert_eq!(slot_b1.name("solo.a.test"), NameClaim::Guarded);
    let closing = slot_b1
        .declare_teardown(TeardownEvent::Admin {
            target: ClosingTarget::Stopped,
            reason: Some(ExitReason::Halted),
        })
        .unwrap();
    assert_eq!(
        ResKind::of(&slot_b1.apply(SlotEvent::Tunnel {
            generation: 1,
            target_ver: 0,
            update: TunnelUpdate::Ready(ready_tunnel.clone()),
        })),
        ResKind::Rejected
    );
    closing.revoke();
    slot_b1.finish_close(closing.id);
    assert!(slot_b1.is_sealed_terminal());
    assert!(slot_b1.has_subnets());
    assert!(slot_b1.addr("100.64.0.9".parse().unwrap()).is_some());
    assert!(slot_b1.addr("100.64.0.10".parse().unwrap()).is_some());
    assert_eq!(slot_b1.name("solo.a.test"), NameClaim::Yes);
    let (b1_retry, _) = Attempt::new_for_unit(3, &tracked.tasks);
    assert_eq!(
        ResKind::of(&slot_b1.apply(SlotEvent::Start(StartRequest {
            attempt: b1_retry,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        }))),
        ResKind::Rejected
    );

    // 3. Slot B2 adopts A, gets BOTH Running digest AND Ready usable tunnel -> confirms to Own,
    //    dropping A's frozen subnet/peer/host; subsequent Halt yields ordinary Stopped (NOT Sealed).
    let slot_b2 = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/auth-a"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let _ = slot_b2.apply(SlotEvent::Adopt(frozen_a.clone()));
    let (b2, _) = Attempt::new_for_unit(4, &tracked.tasks);
    let _ = slot_b2.apply(SlotEvent::Start(StartRequest {
        attempt: b2,
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let _ = slot_b2.apply(SlotEvent::Netmap {
        generation: 1,
        json: b_digest,
        links: &[],
    });
    let _ = slot_b2.apply(SlotEvent::Tunnel {
        generation: 1,
        target_ver: 0,
        update: TunnelUpdate::Ready(ready_tunnel.clone()),
    });
    assert!(
        !slot_b2.has_subnets(),
        "confirm must drop A's frozen subnets"
    );
    assert!(slot_b2.addr("100.64.0.9".parse().unwrap()).is_none());
    assert_eq!(slot_b2.name("solo.a.test"), NameClaim::No);
    let halt_b2 = slot_b2
        .declare_teardown(TeardownEvent::Admin {
            target: ClosingTarget::Stopped,
            reason: Some(ExitReason::Halted),
        })
        .unwrap();
    halt_b2.revoke();
    slot_b2.finish_close(halt_b2.id);
    assert!(!slot_b2.is_sealed_terminal());

    // 4. Restarting confirmed B2 (origin = Restart) and failing before confirm yields ordinary
    //    Failed (NOT Sealed), so StartCurrent can retry.
    let (b2_r1, _) = Attempt::new_for_unit(5, &tracked.tasks);
    assert!(matches!(
        slot_b2.apply(SlotEvent::Start(StartRequest {
            attempt: b2_r1,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })),
        ApplyResult::Started { .. }
    ));
    slot_b2.fail_active_for_test(ExitReason::GoFailed("restart fail".into()));
    assert!(!slot_b2.is_sealed_terminal());
    assert_eq!(slot_b2.failed_reason().as_deref(), Some("restart fail"));
    let (b2_r2, _) = Attempt::new_for_unit(6, &tracked.tasks);
    assert!(matches!(
        slot_b2.apply(SlotEvent::Start(StartRequest {
            attempt: b2_r2,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })),
        ApplyResult::Started { .. }
    ));

    // 5. Slot B3 adopts A, gets Running digest, then Fail declares Closing{Sealed} BEFORE Ready ->
    //    late Ready is rejected and Step 3 publishes Sealed{GoFailed} preserving A's frozen claims.
    let slot_b3 = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/auth-a"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let _ = slot_b3.apply(SlotEvent::Adopt(frozen_a));
    let (b3, _) = Attempt::new_for_unit(7, &tracked.tasks);
    let _ = slot_b3.apply(SlotEvent::Start(StartRequest {
        attempt: b3.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let _ = slot_b3.apply(SlotEvent::Netmap {
        generation: 1,
        json: b_digest,
        links: &[],
    });
    assert_eq!(
        ResKind::of(&slot_b3.apply(SlotEvent::Fail {
            attempt_id: 7,
            generation: 1,
            reason: ExitReason::GoFailed("watcher failed".into()),
        })),
        ResKind::Applied
    );
    assert_eq!(
        ResKind::of(&slot_b3.apply(SlotEvent::Tunnel {
            generation: 1,
            target_ver: 0,
            update: TunnelUpdate::Ready(ready_tunnel),
        })),
        ResKind::Rejected
    );
    b3.revoke();
    slot_b3.finish_close(7);
    assert!(slot_b3.is_sealed_terminal());
    assert_eq!(slot_b3.failed_reason().as_deref(), Some("watcher failed"));
    assert!(slot_b3.has_subnets());
    assert_eq!(slot_b3.name("solo.a.test"), NameClaim::Yes);
    ready_stop.cancel();
}

/// §13.7 ⑤.8 (b)(c)(e)(e′):
/// - (b) Ready + NeedsLogin settles frozen host to Refuse with zero Go `query_dns`;
/// - (c) Generation bump `g -> g+1` causes `answer` to re-judge and rejects old-gen permit;
/// - (e) Same-generation `rev` drift `r -> r+1` rejects stale permit with `StaleRev` & zero FFI;
/// - (e′) Three-stage publish `drain()` blocks Refuse view visibility until an in-flight FFI call
///   that already passed the `(Open, g, r)` gate finishes enqueuing (三审 3).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dns_verdict_needs_login_rev_drift_and_drain_barrier_v5_8() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use concord_tsnet::Host;

    use crate::tunnel::ExchangeErr;

    fn make_query(host: &str) -> Vec<u8> {
        let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in host.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, 1, 0, 1]);
        q
    }

    fn wire_stub_tunnel_with_dns(
        slot: &TailnetSlot,
        attempt: &Attempt,
        node_tasks: &Tasks,
        stop: &CancellationToken,
        dns_hits: Arc<AtomicUsize>,
    ) -> Arc<Tunnel> {
        let exit = AttemptExit::for_start(slot.clone(), attempt.clone(), node_tasks.clone());
        let start = Start {
            name: Arc::from("TAILSCALE"),
            config: "{}".into(),
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            slot: slot.clone(),
            attempt: attempt.clone(),
            exit: Arc::new(Mutex::new(Some(exit))),
            platform: test_platform(),
        };
        let (bridge, _) = Bridge::new(start, node_tasks);
        let handler: crate::launch::StubDnsHandler = Arc::new(move |id, query, bridge| {
            dns_hits.fetch_add(1, Ordering::SeqCst);
            bridge.dns_answer(id, Ok(query));
            true
        });
        assert!(
            attempt
                .node
                .launch(|| Ok(ManagedNode::Stub {
                    _guard: Box::new(()),
                    sent_packets: None,
                    dns: Some((bridge.clone(), handler)),
                }))
                .is_ok()
        );
        let rx: Box<dyn DirectRx> = Box::new(MatrixRx(Arc::new(Notify::new())));
        let (tunnel, _send, _send_done, _rx_return) = Tunnel::wire(
            bridge,
            attempt.node.clone(),
            rx,
            vec![IpAddr::from([100, 64, 0, 1])],
            node_tasks,
            stop,
        );
        tunnel
    }

    let tasks = Tasks::current(Default::default(), Default::default());
    let slot_a = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/v5-8"),
        DirReceipts::default(),
        tasks.clone(),
    );
    let (a_attempt, _) = Attempt::new_for_unit(1, &tasks);
    let _ = slot_a.apply(SlotEvent::Start(StartRequest {
        attempt: a_attempt.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let digest_a = r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"extra":[{"name":"only-a.corp","type":"A","value":"100.64.0.9"}]}}"#;
    let _ = slot_a.apply(SlotEvent::Netmap {
        generation: 1,
        json: digest_a,
        links: &[],
    });
    let frozen_a = slot_a.retire();

    // (b) + (e): Slot B adopts A's frozen host, gets Ready + Running(shared) -> then NeedsLogin
    // arrives BEFORE Ready is cleared.
    let slot_b = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/v5-8"),
        DirReceipts::default(),
        tasks.clone(),
    );
    let _ = slot_b.apply(SlotEvent::Adopt(frozen_a.clone()));
    let (b_attempt, b_tasks) = Attempt::new_for_unit(2, &tasks);
    let dns_hits = Arc::new(AtomicUsize::new(0));
    let _ = slot_b.apply(SlotEvent::Start(StartRequest {
        attempt: b_attempt.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let stop_b = CancellationToken::new();
    let tunnel_b =
        wire_stub_tunnel_with_dns(&slot_b, &b_attempt, &b_tasks, &stop_b, dns_hits.clone());
    let _ = slot_b.apply(SlotEvent::Tunnel {
        generation: 1,
        target_ver: 0,
        update: TunnelUpdate::Ready(tunnel_b.clone()),
    });
    let permit_before_login = slot_b.view().permit();
    let _ = slot_b.apply(SlotEvent::Netmap {
        generation: 1,
        json: r#"{"state":"NeedsLogin"}"#,
        links: &[],
    });

    // (b) Frozen host record settles to Refuse with 0 Go query_dns calls.
    let q_only_a = make_query("only-a.corp");
    assert_eq!(slot_b.view().judge_name("only-a.corp"), NameVerdict::Refuse);
    let err = slot_b
        .answer("only-a.corp", &q_only_a)
        .await
        .expect_err("frozen host on NeedsLogin must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(dns_hits.load(Ordering::SeqCst), 0);

    // (e) Stale same-generation permit `(g=1, old_rev)` is rejected at Gate 2 with 0 FFI calls.
    let stale_err = tunnel_b
        .exchange_admitted(permit_before_login.rev, &q_only_a)
        .await
        .expect_err("stale rev permit must be rejected");
    assert!(matches!(stale_err, ExchangeErr::StaleRev));
    assert_eq!(dns_hits.load(Ordering::SeqCst), 0);

    // (e′) Three-stage publish `drain()`: Running digest gives Answer(g=1, r_live) on `only-a.corp`;
    // pause an admitted call right before Go FFI, trigger NeedsLogin on a worker thread, verify
    // the Refuse view is NOT published until the paused call finishes, and verify 0 new FFI calls
    // after the Refuse view becomes visible.
    let slot_e = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/v5-8e"),
        DirReceipts::default(),
        tasks.clone(),
    );
    let _ = slot_e.apply(SlotEvent::Adopt(frozen_a));
    let (e_attempt, e_tasks) = Attempt::new_for_unit(3, &tasks);
    let e_hits = Arc::new(AtomicUsize::new(0));
    let _ = slot_e.apply(SlotEvent::Start(StartRequest {
        attempt: e_attempt.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let stop_e = CancellationToken::new();
    let tunnel_e =
        wire_stub_tunnel_with_dns(&slot_e, &e_attempt, &e_tasks, &stop_e, e_hits.clone());
    let _ = slot_e.apply(SlotEvent::Netmap {
        generation: 1,
        json: r#"{"state":"Running","self":{"id":"e","addrs":["100.64.0.1"]},"dns":{"extra":[{"name":"only-a.corp","type":"A","value":"100.64.0.9"}]}}"#,
        links: &[],
    });
    let _ = slot_e.apply(SlotEvent::Tunnel {
        generation: 1,
        target_ver: 0,
        update: TunnelUpdate::Ready(tunnel_e.clone()),
    });
    let live_view = slot_e.view();
    let live_permit = match live_view.judge_name("only-a.corp") {
        NameVerdict::Answer => live_view.permit(),
        other => panic!("expected Answer, got {other:?}"),
    };
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    e_attempt
        .node
        .set_before_gate_ffi(Some((entered_tx, release_rx)));
    let tunnel_call = tunnel_e.clone();
    let q_call = q_only_a.clone();
    let handle = tokio::runtime::Handle::current();
    let inflight = std::thread::spawn(move || {
        handle.block_on(async move {
            tunnel_call
                .exchange_admitted(live_permit.rev, &q_call)
                .await
        })
    });
    entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("admitted call must pause inside Gate 2 before FFI");
    assert_eq!(e_hits.load(Ordering::SeqCst), 0);

    let (drain_contended_tx, drain_contended_rx) = std::sync::mpsc::sync_channel::<()>(1);
    e_attempt
        .node
        .set_on_drain_contended(Some(Arc::new(move || {
            let _ = drain_contended_tx.try_send(());
        })));
    let (pub_done_tx, pub_done_rx) = std::sync::mpsc::channel();
    let slot_pub = slot_e.clone();
    let pub_thread = std::thread::spawn(move || {
        let res = slot_pub.apply(SlotEvent::Netmap {
            generation: 1,
            json: r#"{"state":"NeedsLogin"}"#,
            links: &[],
        });
        let _ = pub_done_tx.send(matches!(res, ApplyResult::Applied));
    });
    drain_contended_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Stage 2 drain() did not contend on NodeSlot.inner while Gate 2 held it");
    assert!(
        pub_done_rx.try_recv().is_err(),
        "Stage 2 drain() must block Stage 3 view publication while in-flight FFI holds Gate 2"
    );
    assert_eq!(
        slot_e.view().rev,
        live_permit.rev,
        "new rev must not be published before drain() completes"
    );

    release_tx.send(()).unwrap();
    assert!(inflight.join().unwrap().is_ok());
    assert!(pub_done_rx.recv_timeout(Duration::from_secs(2)).unwrap());
    pub_thread.join().unwrap();
    assert_eq!(e_hits.load(Ordering::SeqCst), 1);
    assert!(slot_e.view().rev > live_permit.rev);
    assert!(matches!(
        tunnel_e.exchange_admitted(live_permit.rev, &q_only_a).await,
        Err(ExchangeErr::StaleRev)
    ));
    assert_eq!(
        e_hits.load(Ordering::SeqCst),
        1,
        "Go query_dns count must never increase after the new view is published"
    );

    // (c) Generation change `g=1 -> g=2` (`Guarded { Restart }`): old gen-1 permit cannot enter
    //     gen-2 gate and `answer` re-judges against gen 2.
    let (e2_attempt, e2_tasks) = Attempt::new_for_unit(4, &tasks);
    let e2_hits = Arc::new(AtomicUsize::new(0));
    // Restore Running on gen 1 first so restart freezes `only-a.corp`.
    let _ = slot_e.apply(SlotEvent::Netmap {
        generation: 1,
        json: r#"{"state":"Running","self":{"id":"e","addrs":["100.64.0.1"]},"dns":{"extra":[{"name":"only-a.corp","type":"A","value":"100.64.0.9"}]}}"#,
        links: &[],
    });
    e_attempt.revoke();
    slot_e.fail_active_for_test(ExitReason::GoFailed("restart".into()));
    let _ = slot_e.apply(SlotEvent::Start(StartRequest {
        attempt: e2_attempt.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let stop_e2 = CancellationToken::new();
    let tunnel_e2 =
        wire_stub_tunnel_with_dns(&slot_e, &e2_attempt, &e2_tasks, &stop_e2, e2_hits.clone());
    let _ = slot_e.apply(SlotEvent::Tunnel {
        generation: 2,
        target_ver: 0,
        update: TunnelUpdate::Ready(tunnel_e2.clone()),
    });
    let _ = slot_e.apply(SlotEvent::Netmap {
        generation: 2,
        json: r#"{"state":"NeedsLogin"}"#,
        links: &[],
    });
    assert!(matches!(
        slot_e
            .tunnel_for_gen(live_permit.generation, crate::tunnel::DNS_TIMEOUT)
            .await,
        Err(TunnelGenErr::GenChanged)
    ));
    assert!(matches!(
        tunnel_e.exchange_admitted(live_permit.rev, &q_only_a).await,
        Err(ExchangeErr::Io(err)) if err.kind() == std::io::ErrorKind::BrokenPipe
    ));
    assert_eq!(e_hits.load(Ordering::SeqCst), 1);
    assert_eq!(e2_hits.load(Ordering::SeqCst), 0);
    let g2_err = slot_e
        .answer("only-a.corp", &q_only_a)
        .await
        .expect_err("answer must re-judge on generation 2 and refuse");
    assert_eq!(g2_err.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(e2_hits.load(Ordering::SeqCst), 0);

    stop_b.cancel();
    stop_e.cancel();
    stop_e2.cancel();
    a_attempt.revoke();
    b_attempt.revoke();
    e2_attempt.revoke();
    slot_a.finish_close(1);
    slot_b.finish_close(2);
    slot_e.finish_close(4);
}

/// r14 #5 / r16 #5: Even AFTER Go `cts_stop` has already finished,
/// both `DirReceipts::wait_all_bounded()` (`Mesh::drained()`) and next-gen `DirReceipts::admit()`
/// MUST stay `Poll::Pending` while either (a) a real `Via` carrier pump task or (b) a real `driver`/RX
/// task inside the attempt's `node_tasks` scope has not exited yet, and complete immediately once released.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_drained_and_next_admit_wait_for_via_pump_and_driver_after_go_stopped_r16_5() {
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use arc_swap::ArcSwap;
    use async_trait::async_trait;
    use concord_common::{Address, BoxStream, DialCx, NodeDialer, PacketSession};
    use concord_tsnet::{Conns, Event, Host};
    use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

    struct BlockingDropStream {
        inner: tokio::io::DuplexStream,
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl AsyncRead for BlockingDropStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for BlockingDropStream {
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

    impl concord_common::Stream for BlockingDropStream {}

    impl Drop for BlockingDropStream {
        fn drop(&mut self) {
            if let Some(tx) = lock(&self.entered).take() {
                let _ = tx.send(());
            }
            if let Some(rx) = lock(&self.release).take() {
                let _ = rx.recv_timeout(std::time::Duration::from_secs(5));
            }
        }
    }

    struct ParkedCarrierNodes {
        peers: Mutex<Vec<tokio::io::DuplexStream>>,
        entered: Mutex<Option<std::sync::mpsc::Sender<()>>>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    #[async_trait]
    impl NodeDialer for ParkedCarrierNodes {
        async fn dial_via(
            &self,
            _name: &str,
            _cx: &DialCx<'_>,
            _dst: &Address,
        ) -> io::Result<BoxStream> {
            let (client, server) = tokio::io::duplex(64);
            lock(&self.peers).push(server);
            Ok(Box::new(BlockingDropStream {
                inner: client,
                entered: Mutex::new(lock(&self.entered).take()),
                release: Mutex::new(lock(&self.release).take()),
            }))
        }

        async fn associate_via(
            &self,
            _name: &str,
            _cx: &DialCx<'_>,
            _hint: &Address,
        ) -> io::Result<Arc<dyn PacketSession>> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    // --- Part A: Via carrier pump remains inside `node_tasks` after Go `CloseTicket` finishes ---
    let tracked = crate::testing::Tracked::new();
    let receipts = DirReceipts::default();
    let dir_a = PathBuf::from("/tmp/r16-5-pump-scope");
    let (pump_entered_tx, pump_entered_rx) = std::sync::mpsc::channel();
    let (pump_release_tx, pump_release_rx) = std::sync::mpsc::channel();
    let nodes = Arc::new(ParkedCarrierNodes {
        peers: Mutex::new(Vec::new()),
        entered: Mutex::new(Some(pump_entered_tx)),
        release: Mutex::new(Some(pump_release_rx)),
    });
    let mut env = test_env();
    env.nodes = nodes.clone();
    let (attempt_a, _node_tasks_a) = Attempt::new(
        10,
        Arc::from("ts"),
        Some(Arc::from("PROXY")),
        Arc::new(ArcSwap::from_pointee(env)),
        &tracked.tasks,
    );
    let (node_a_alive, node_a_gone) = std::sync::mpsc::channel::<()>();
    assert!(
        attempt_a
            .node
            .launch(|| Ok(ManagedNode::Stub {
                _guard: Box::new(node_a_alive),
                sent_packets: None,
                dns: None,
            }))
            .is_ok()
    );
    let conns_open = attempt_a.conns.clone();
    let _conn_id = tokio::task::spawn_blocking(move || {
        let conn = conns_open.open(Through::DialerProxy, false, "1.1.1.1:443", None)?;
        let opened = crate::via::settled::status(&*conns_open, conn);
        matches!(opened, concord_tsnet::Io::Done(0)).then_some(conn)
    })
    .await
    .unwrap()
    .expect("Via::open must spawn carrier pump on node_tasks");

    receipts.record(&dir_a, attempt_a.receipt.clone());
    attempt_a.revoke();
    attempt_a.stop.cancel();
    attempt_a
        .node
        .take_close_ticket()
        .unwrap()
        .dispatch_on(&tracked.tasks);

    // Wait until Go stop has ALREADY finished AND the Via pump task is parked in Drop!
    assert_eq!(
        node_a_gone.recv_timeout(std::time::Duration::from_secs(2)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
        "Go CloseTicket must finish while Via pump is still exiting"
    );
    pump_entered_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("Via pump carrier did not reach Drop after stop cancel");

    let mut drained_a = Box::pin(receipts.wait_all_bounded());
    let cancel_a = CancellationToken::new();
    let mut admit_a = Box::pin(receipts.admit(&dir_a, &cancel_a));
    assert!(
        std::future::poll_fn(|cx| Poll::Ready(drained_a.as_mut().poll(cx).is_pending())).await,
        "Mesh::drained() must stay Pending while Via pump in node_tasks has not exited"
    );
    assert!(
        std::future::poll_fn(|cx| Poll::Ready(admit_a.as_mut().poll(cx).is_pending())).await,
        "next-gen DirReceipts::admit() must stay Pending while Via pump in node_tasks has not exited"
    );

    let _ = pump_release_tx.send(());
    tokio::time::timeout(std::time::Duration::from_secs(2), drained_a)
        .await
        .expect("drained() did not complete after Via pump exited");
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), admit_a)
            .await
            .expect("admit() did not complete after Via pump exited"),
        crate::receipts::AdmitResult::Ready
    );
    drop(nodes);

    // --- Part B: Driver/RX task remains inside `node_tasks` after Go `CloseTicket` finishes ---
    let receipts_b = DirReceipts::default();
    let dir_b = PathBuf::from("/tmp/r16-5-driver-scope");
    let slot_b = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        dir_b.clone(),
        receipts_b.clone(),
        tracked.tasks.clone(),
    );
    let gen_env = GenerationEnv::new(test_env(), SockOpts::default());
    let (mut attempt_b, node_tasks_b) = Attempt::new(
        20,
        Arc::from("ts"),
        None,
        gen_env.env.clone(),
        &tracked.tasks,
    );
    let _ = slot_b.apply(SlotEvent::Start(StartRequest {
        attempt: attempt_b.clone(),
        gen_env: gen_env.clone(),
        lease: StartLease::Current,
    }));
    attempt_b.generation = 1;
    let exit_b = AttemptExit::for_start(slot_b.clone(), attempt_b.clone(), node_tasks_b.clone());
    let start_b = Start {
        name: Arc::from("ts"),
        config: "{}".into(),
        gen_env,
        slot: slot_b.clone(),
        attempt: attempt_b.clone(),
        exit: Arc::new(Mutex::new(Some(exit_b))),
        platform: test_platform(),
    };
    let mock_state = Arc::new(crate::launch::tests::MockState::default());
    let (launch_b, bridge_b) = Launch::spawn_with_grace(
        start_b,
        &node_tasks_b,
        std::time::Duration::from_secs(5),
        |_| {
            Ok(ManagedNode::Mock(crate::launch::tests::MockNode {
                state: mock_state.clone(),
                rx_taken: false,
            }))
        },
    )
    .unwrap();
    let _ = slot_b.apply(SlotEvent::RegisterLaunch {
        id: 20,
        generation: 1,
        launch: launch_b,
    });
    bridge_b.event(Event::Addrs(r#"{"ipv4":"100.64.0.1"}"#));
    let _t = slot_b
        .tunnel_for_gen(1, std::time::Duration::from_secs(2))
        .await
        .unwrap();

    // Park the real driver task inside ControlledRx::drain_batches, then Halt + drop Go handle!
    mock_state.handover.arm_pause();
    let _release_b = crate::launch::tests::ReleaseOnDrop(mock_state.handover.clone());
    bridge_b.readable_wake().notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !mock_state.handover.in_visit.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("driver did not enter paused visit");

    let closing_b = slot_b
        .declare_teardown(TeardownEvent::Admin {
            target: ClosingTarget::Stopped,
            reason: Some(ExitReason::Halted),
        })
        .unwrap();
    closing_b.revoke();
    slot_b.finish_close(closing_b.id);
    // Wait until Go handle (`MockNode`) has dropped while driver is still paused!
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !mock_state.dropped.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("Go stop did not finish while driver was parked");
    assert!(mock_state.handover.in_visit.load(Ordering::SeqCst));

    let mut drained_b = Box::pin(receipts_b.wait_all_bounded());
    let cancel_b = CancellationToken::new();
    let mut admit_b = Box::pin(receipts_b.admit(&dir_b, &cancel_b));
    assert!(
        std::future::poll_fn(|cx| Poll::Ready(drained_b.as_mut().poll(cx).is_pending())).await,
        "Mesh::drained() must stay Pending while driver/RX task in node_tasks has not exited"
    );
    assert!(
        std::future::poll_fn(|cx| Poll::Ready(admit_b.as_mut().poll(cx).is_pending())).await,
        "next-gen DirReceipts::admit() must stay Pending while driver/RX task has not exited"
    );

    mock_state.handover.release();
    tokio::time::timeout(std::time::Duration::from_secs(2), drained_b)
        .await
        .expect("drained() did not complete after driver exited");
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(2), admit_b)
            .await
            .expect("admit() did not complete after driver exited"),
        crate::receipts::AdmitResult::Ready
    );
}

/// §13.7 ⑤.9 (c) (三审 1 / r16 #5): REAL `Bridge::event(Event::Failed)` declares `Closing`
/// before a late `TunnelUpdate::Ready` arrives -> `Ready` MUST be rejected, B MUST NOT confirm,
/// A's exclusive claims stay refused, `Sealed` preserves Go's first reason, and `StartCurrent` fails.
#[tokio::test]
async fn bridge_fail_before_ready_blocks_confirm_and_preserves_handover_sealed_v5_9() {
    use concord_tsnet::{Event, Host};

    let tracked = crate::testing::Tracked::new();
    let ready_stop = tracked.tasks.child_token();
    let ready_tunnel = stub_tunnel(&tracked.tasks, &ready_stop);
    let slot_a = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/v5-9-bridge"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let (a_attempt, _) = Attempt::new_for_unit(1, &tracked.tasks);
    let _ = slot_a.apply(SlotEvent::Start(StartRequest {
        attempt: a_attempt.clone(),
        gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
        lease: StartLease::Current,
    }));
    let _ = slot_a.apply(SlotEvent::Netmap {
        generation: 1,
        json: r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"peers":[{"id":"pa","name":"peer-a","addrs":["100.64.0.9"]}],"dns":{"extra":[{"name":"solo.a.test","type":"A","value":"100.64.0.9"}]}}"#,
        links: &[],
    });
    let frozen_a = slot_a.retire();

    let slot_b = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/v5-9-bridge"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let _ = slot_b.apply(SlotEvent::Adopt(frozen_a));
    let gen_env = GenerationEnv::new(test_env(), SockOpts::default());
    let (mut b_attempt, node_tasks_b) = Attempt::new(
        2,
        Arc::from("ts"),
        None,
        gen_env.env.clone(),
        &tracked.tasks,
    );
    let _ = slot_b.apply(SlotEvent::Start(StartRequest {
        attempt: b_attempt.clone(),
        gen_env: gen_env.clone(),
        lease: StartLease::Current,
    }));
    b_attempt.generation = 1;
    let exit_b = AttemptExit::for_start(slot_b.clone(), b_attempt.clone(), node_tasks_b.clone());
    let (bridge_b, _desired) = Bridge::new(
        Start {
            name: Arc::from("ts"),
            config: "{}".into(),
            gen_env,
            slot: slot_b.clone(),
            attempt: b_attempt.clone(),
            exit: Arc::new(Mutex::new(Some(exit_b))),
            platform: test_platform(),
        },
        &node_tasks_b,
    );
    // B receives Running digest (without A's claims), stack built, paused right before Ready.
    bridge_b.event(Event::Netmap(
        r#"{"state":"Running","self":{"id":"b","addrs":["100.64.0.2"]}}"#,
    ));
    // Go watcher fires Failed through real Bridge BEFORE Ready is submitted:
    bridge_b.event(Event::Failed("go-boom-bridge"));
    // Late Ready arrives: MUST be rejected so B does NOT confirm and drop A's frozen claims!
    assert_eq!(
        ResKind::of(&slot_b.apply(SlotEvent::Tunnel {
            generation: 1,
            target_ver: 0,
            update: TunnelUpdate::Ready(ready_tunnel),
        })),
        ResKind::Rejected,
        "Ready after Bridge::event(Failed) must be rejected so unconfirmed Handover stays sealed"
    );
    // Finish AttemptExit -> Sealed with Go's exact reason and A's claims still refused.
    bridge_b
        .take_exit()
        .expect("AttemptExit present")
        .finish(ExitReason::SupervisorDropped);
    assert!(slot_b.is_sealed_terminal());
    assert_eq!(slot_b.failed_reason().as_deref(), Some("go-boom-bridge"));
    assert_eq!(slot_b.view().judge_name("solo.a.test"), NameVerdict::Refuse);
    assert_eq!(
        slot_b.view().judge_addr("100.64.0.9".parse().unwrap()),
        AddrVerdict::Refuse
    );
    let (retry, _) = Attempt::new_for_unit(3, &tracked.tasks);
    assert_eq!(
        ResKind::of(&slot_b.apply(SlotEvent::Start(StartRequest {
            attempt: retry,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        }))),
        ResKind::Rejected
    );
    ready_stop.cancel();
    a_attempt.revoke();
    slot_a.finish_close(1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_three_stage_apply_never_publishes_undrained_newer_rev_f254() {
    use std::sync::mpsc as std_mpsc;
    use std::time::Duration;

    let tracked = crate::testing::Tracked::new();
    let slot = TailnetSlot::for_test(
        Tailnet::ephemeral(),
        PathBuf::from("/tmp/ts-f254-apply-rev"),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let (attempt, _node_tasks) = Attempt::new_for_unit(1, &tracked.tasks);
    assert!(
        attempt
            .node
            .launch(|| Ok(ManagedNode::Stub {
                _guard: Box::new(()),
                sent_packets: None,
                dns: None,
            }))
            .is_ok()
    );
    assert!(matches!(
        slot.apply(SlotEvent::Start(StartRequest {
            attempt: attempt.clone(),
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })),
        ApplyResult::Started { generation: 1 }
    ));
    assert!(matches!(
        slot.apply(SlotEvent::Netmap {
            generation: 1,
            json: r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"forward":["r0.example"]}}"#,
            links: &[],
        }),
        ApplyResult::Applied
    ));
    let r0_view = slot.view();
    let NameVerdict::Answer = r0_view.judge_name("app.r0.example") else {
        panic!("expected production Answer permit for r0.example");
    };
    let r0 = r0_view.rev;

    // Pause Thread A strictly AFTER Stage 2 drain() for rev (r0 + 1) and BEFORE Stage 3 publish.
    let (a_drained_tx, a_drained_rx) = std_mpsc::sync_channel::<()>(1);
    let (a_release_tx, a_release_rx) = std_mpsc::sync_channel::<()>(1);
    slot.set_after_drain_hook(Some(Box::new(move || {
        let _ = a_drained_tx.try_send(());
        a_release_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Thread A Stage-3 release timed out");
    })));
    let slot_a = slot.clone();
    let thread_a = std::thread::spawn(move || {
        slot_a.apply(SlotEvent::Netmap {
            generation: 1,
            json: r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"forward":["r1.example"]}}"#,
            links: &[],
        })
    });
    a_drained_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Thread A did not reach after_drain_hook");
    assert_eq!(slot.view().rev, r0);

    // Hold the real node gate while the next revision waits to drain.
    let (gate_entered_tx, gate_entered_rx) = std_mpsc::sync_channel::<()>(1);
    let (gate_release_tx, gate_release_rx) = std_mpsc::sync_channel::<()>(1);
    let node_gate = attempt.node.clone();
    let gate_thread = std::thread::spawn(move || {
        node_gate.with(|_| {
            let _ = gate_entered_tx.try_send(());
            gate_release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("in-flight control RPC release timed out");
        })
    });
    gate_entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("in-flight control RPC did not park inside NodeSlot.inner");

    // Start Thread B applying rev (r0 + 2): Stage 1 bumps state.rev -> r0 + 2, then Stage 2
    // blocks in NodeSlot::drain() waiting for the held node gate.
    let (drain_contended_tx, drain_contended_rx) = std_mpsc::sync_channel::<()>(1);
    attempt.node.set_on_drain_contended(Some(Arc::new(move || {
        let _ = drain_contended_tx.try_send(());
    })));
    let slot_b = slot.clone();
    let thread_b = std::thread::spawn(move || {
        slot_b.apply(SlotEvent::Netmap {
            generation: 1,
            json: r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"forward":["r2.example"]}}"#,
            links: &[],
        })
    });
    drain_contended_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Thread B did not block in Stage 2 NodeSlot::drain()");

    // Let Thread A finish Stage 3 while Thread B is STILL blocked in drain(): Thread A must
    // publish ONLY its own drained rev (r0 + 1), NEVER the undrained newer rev (r0 + 2).
    a_release_tx.send(()).unwrap();
    assert!(matches!(thread_a.join().unwrap(), ApplyResult::Applied));
    let mid_view = slot.view();
    let NameVerdict::Answer = mid_view.judge_name("app.r1.example") else {
        panic!("Thread A must publish its drained r1.example snapshot");
    };
    assert_eq!(
        mid_view.rev,
        r0 + 1,
        "Thread A must publish only its own drained target_rev, not undrained newer state.rev"
    );
    assert_eq!(
        mid_view.snapshot.digest.dns.forward,
        vec!["r1.example".to_string()]
    );

    // Release in-flight control RPC so Thread B finishes drain() and publishes rev (r0 + 2).
    gate_release_tx.send(()).unwrap();
    assert!(gate_thread.join().unwrap().is_ok());
    assert!(matches!(thread_b.join().unwrap(), ApplyResult::Applied));
    let final_view = slot.view();
    let NameVerdict::Answer = final_view.judge_name("app.r2.example") else {
        panic!("Thread B must publish r2.example after drain");
    };
    assert_eq!(final_view.rev, r0 + 2);
    assert_eq!(
        final_view.snapshot.digest.dns.forward,
        vec!["r2.example".to_string()]
    );

    attempt.revoke();
    slot.finish_close(1);
}

#[tokio::test]
async fn undrained_netmap_does_not_leak_remembered_suffix_before_stage2_drain_f254() {
    use concord_common::mesh::{MeshClaims, NameClaim, NameClaimOutcome, resolve_name_claim};
    use std::sync::mpsc as std_mpsc;
    use std::time::Duration;

    use crate::remembered::StateFile;
    let tracked = crate::testing::Tracked::new();
    let file = Arc::new(crate::remembered::testing::MemoryFile::default());
    file.replace(br#"["old.example"]"#).unwrap();
    let loaded = crate::remembered::read_state_file(&*file);
    let tailnet = Tailnet::from_store(crate::remembered::SuffixStore::from_loaded(
        file, loaded, None,
    ));
    let slot = TailnetSlot::for_test(
        tailnet,
        PathBuf::new(),
        DirReceipts::default(),
        tracked.tasks.clone(),
    );
    let claims = ScopedClaims::new(slot.clone());
    let (attempt, _) = Attempt::new_for_unit(1, &tracked.tasks);
    attempt
        .node
        .launch(|| {
            Ok(crate::launch::ManagedNode::Stub {
                _guard: Box::new(()),
                sent_packets: None,
                dns: None,
            })
        })
        .unwrap();
    assert!(matches!(
        slot.apply(SlotEvent::Start(StartRequest {
            attempt: attempt.clone(),
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        })),
        ApplyResult::Started { generation: 1 }
    ));
    let r0 = slot.view().rev;
    assert_eq!(claims.name("db.old.example"), NameClaim::Unsettled);

    // Hold the real node gate until the test releases it.
    let (rpc_entered_tx, rpc_entered_rx) = std_mpsc::sync_channel::<()>(1);
    let (rpc_release_tx, rpc_release_rx) = std_mpsc::sync_channel::<()>(1);
    let node_rpc = attempt.node.clone();
    let rpc_thread = std::thread::spawn(move || {
        node_rpc.with(|_| {
            let _ = rpc_entered_tx.try_send(());
            rpc_release_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("control RPC release timed out");
        })
    });
    rpc_entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("control RPC did not park inside NodeSlot.inner");

    // Apply a Netmap replacing remembered `old.example` with `new.example`; Stage 1 updates the
    // shared SuffixStore, then Stage 2 blocks in `NodeSlot::drain()` on the held node gate.
    let (drain_tx, drain_rx) = std_mpsc::sync_channel::<()>(1);
    attempt.node.set_on_drain_contended(Some(Arc::new(move || {
        let _ = drain_tx.try_send(());
    })));
    let slot_netmap = slot.clone();
    let netmap_thread = std::thread::spawn(move || {
        slot_netmap.apply(SlotEvent::Netmap {
            generation: 1,
            json: r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"forward":["new.example"]}}"#,
            links: &[],
        })
    });
    drain_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("Netmap Stage 2 did not contend on NodeSlot::drain()");

    // Before Stage 2 drain completes, the published view (rev r0) MUST still retain its
    // snapshotted remembered suffixes so `db.old.example` stays Wait/Unsettled (never NotMine).
    assert_eq!(slot.view().rev, r0);
    assert_eq!(
        slot.view().judge_name("db.old.example"),
        NameVerdict::Wait {
            rev: r0,
            guarded: false,
        }
    );
    assert_eq!(claims.name("db.old.example"), NameClaim::Unsettled);
    assert_eq!(
        resolve_name_claim(&claims, "db.old.example", Duration::from_millis(10)).await,
        NameClaimOutcome::TimedOut,
        "undrained Stage-1 suffix replacement must not flip published view to NotMine"
    );

    // Release control RPC so Stage 2 drain & Stage 3 publish complete; now `old.example` is NotMine.
    rpc_release_tx.send(()).unwrap();
    assert!(rpc_thread.join().unwrap().is_ok());
    assert!(matches!(
        netmap_thread.join().unwrap(),
        ApplyResult::Applied
    ));
    assert_eq!(slot.view().rev, r0 + 1);
    assert_eq!(claims.name("db.old.example"), NameClaim::No);
    assert_eq!(
        resolve_name_claim(&claims, "db.old.example", Duration::from_millis(10)).await,
        NameClaimOutcome::NotMine
    );
    assert_eq!(claims.name("db.new.example"), NameClaim::Yes);

    attempt.revoke();
    slot.finish_close(1);
}

#[tokio::test]
async fn drained_waits_for_a_receipt_recorded_while_it_waits_on_another() {
    let receipts = DirReceipts::default();
    let (first, first_token) = held_receipt();
    receipts.record(&PathBuf::from("/tmp/drained-first"), first);
    let mut drained = Box::pin(receipts.wait_all_bounded());
    let mut pending = || {
        let waker = Waker::noop();
        drained
            .as_mut()
            .poll(&mut Context::from_waker(waker))
            .is_pending()
    };
    assert!(pending());
    let (second, second_token) = held_receipt();
    receipts.record(&PathBuf::from("/tmp/drained-second"), second);
    drop(first_token);
    assert!(
        pending(),
        "drained() must wait for a receipt recorded while it waited on another"
    );
    drop(second_token);
    assert!(!pending());
}

#[test]
fn while_open_runs_only_on_an_open_node_and_holds_off_revocation() {
    use crate::attempt::GateReject;

    let node = NodeSlot::new_for_test(ManagedNode::Stub {
        _guard: Box::new(()),
        sent_packets: None,
        dns: None,
    });
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let reader = {
        let node = node.clone();
        std::thread::spawn(move || {
            node.while_open(|| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                7
            })
        })
    };
    entered_rx.recv().unwrap();
    let revoker = {
        let node = node.clone();
        std::thread::spawn(move || node.revoke())
    };
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(
        !revoker.is_finished(),
        "revoke must wait for a running while_open closure"
    );
    release_tx.send(()).unwrap();
    assert_eq!(reader.join().unwrap(), Ok(7));
    revoker.join().unwrap();
    assert_eq!(node.while_open(|| ()), Err(GateReject::Revoked));
}

#[test]
fn wait_draining_hook_may_unregister_itself() {
    use std::sync::atomic::AtomicUsize;

    let receipts = DirReceipts::default();
    let (held, token) = held_receipt();
    receipts.record(&PathBuf::from("/tmp/hook-self-unregister"), held);
    let calls = Arc::new(AtomicUsize::new(0));
    let hook_receipts = receipts.clone();
    let hook_calls = calls.clone();
    receipts.set_on_wait_draining(Some(Arc::new(move |_: &TaskTracker| {
        hook_calls.fetch_add(1, Ordering::SeqCst);
        hook_receipts.set_on_wait_draining(None);
    })));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let waiter = receipts.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut drained = std::pin::pin!(waiter.wait_all_bounded());
            let pending = drained
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending();
            done_tx.send(pending).unwrap();
        });
    });
    assert_eq!(
        done_rx.recv_timeout(std::time::Duration::from_secs(5)),
        Ok(true),
        "a wait-draining hook that unregisters itself must not deadlock settle"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(token);
}
