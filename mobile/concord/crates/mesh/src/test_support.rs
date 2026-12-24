//! Test-only node injection for integration tests in `concord-engine`.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use concord_common::Tasks;
use concord_platform::Platform;
use concord_tsnet::{Event, Host, Library};
use tokio_util::sync::CancellationToken;

use crate::launch::{Attempt, Launch, ManagedNode};
use crate::service::{Mesh, NodeStarter};
use crate::slot::{
    DirReceipts, GenerationEnv, ScopedClaims, SlotEvent, StartLease, StartRequest, TailnetSlot,
};
use crate::tailnet::Tailnet;
use crate::tunnel::{Bridge, Start};

pub use crate::slot_view::WaitDrainingHook;

/// Opaque startup arguments passed by `Mesh` into a test starter.
pub struct StartArgs(Start);

impl StartArgs {
    /// The JSON node configuration `Mesh` built for Go's `cts_start`.
    pub fn config(&self) -> &str {
        &self.0.config
    }
}

/// Handle to a started node returned from a test starter.
pub struct StartedNode(Arc<Launch>);

/// Controllable `Bridge` handle for stub nodes in `concord-engine` tests.
#[derive(Clone)]
pub struct StubBridge(Arc<Bridge>);

impl StubBridge {
    pub fn lookup(&self, host: &str) -> Option<Vec<std::net::IpAddr>> {
        self.0.lookup(host, concord_common::IpVersion::Dual)
    }

    pub fn emit_addrs(&self, json: &str) {
        self.0.event(Event::Addrs(json));
    }

    pub fn emit_netmap(&self, json: &str) {
        self.0.event(Event::Netmap(json));
    }

    pub fn emit_failed(&self, why: &str) {
        self.0.event(Event::Failed(why));
    }

    pub fn dns_answer(&self, id: u64, answer: Result<&[u8], &str>) {
        self.0.dns_answer(id, answer);
    }
}

pub type StubDnsHandler = Arc<dyn Fn(u64, &[u8], &StubBridge) -> bool + Send + Sync>;

pub type TestStartFuture = Pin<Box<dyn Future<Output = io::Result<StartedNode>> + Send>>;
pub type TestNodeStarter =
    Arc<dyn Fn(StartArgs, Tasks, CancellationToken) -> TestStartFuture + Send + Sync>;

/// Spawns a controllable stub node through the production `Bridge` and `Launch` supervisor.
pub fn spawn_stub(
    start: StartArgs,
    tasks: &Tasks,
    sent_packets: Option<Arc<AtomicUsize>>,
    dns: Option<StubDnsHandler>,
    guard: Box<dyn Send + 'static>,
) -> (StartedNode, StubBridge) {
    let (launch, bridge) = Launch::spawn_with(start.0, tasks, |bridge| {
        let stub_bridge = StubBridge(bridge.clone());
        let dns = dns.map(|handler| {
            let wrapped: crate::launch::StubDnsHandler = Arc::new(move |id, query, raw_bridge| {
                let _ = raw_bridge;
                handler(id, query, &stub_bridge)
            });
            (bridge.clone(), wrapped)
        });
        Ok(ManagedNode::Stub {
            _guard: guard,
            sent_packets,
            dns,
        })
    })
    .expect("spawn_stub called on already-revoked attempt");
    (StartedNode(launch), StubBridge(bridge))
}

/// Test-loaded FFI library handle (leaked for process lifetime so the Go runtime never unloads).
#[derive(Clone, Copy)]
pub struct TestLibrary(&'static Library);

/// Builds `crates/tsnet/go` with `-tags ctstest` into an exclusive `TempDir` and loads it
/// without touching the production `LOADED` singleton.
pub fn build_and_load_ctstest_library() -> io::Result<TestLibrary> {
    Library::build_and_load_ctstest()
        .map(TestLibrary)
        .map_err(|err| io::Error::other(err.to_string()))
}

/// Spawns a real FFI `Node` against a test-loaded `Library` through the production `Launch::spawn`.
pub fn spawn_library(start: StartArgs, lib: TestLibrary, tasks: &Tasks) -> io::Result<StartedNode> {
    Launch::spawn(start.0, lib.0, tasks).map(StartedNode)
}

/// Builds a `Mesh` backed by a test starter.
pub fn mesh_with_starter(
    platform: Arc<dyn Platform>,
    tasks: Tasks,
    starter: TestNodeStarter,
) -> Arc<Mesh> {
    let wrapped: NodeStarter = Arc::new(move |start, tasks, cancel| {
        let starter = starter.clone();
        Box::pin(async move { starter(StartArgs(start), tasks, cancel).await.map(|n| n.0) })
    });
    Mesh::with_starter(platform, tasks, wrapped)
}

/// Slot-backed test harness exposing `MeshClaims` via the production `TailnetSlot` / `PublishedView`
/// path (eliminating any parallel `Tailnet` DNS view outside `TailnetSlot`).
pub struct TestSlotClaims {
    slot: TailnetSlot,
    generation: u64,
    claims: Arc<dyn concord_common::mesh::MeshClaims>,
}

impl TestSlotClaims {
    pub fn new() -> Self {
        let tasks = Tasks::current(Default::default(), Default::default());
        let slot = TailnetSlot::for_test(
            Tailnet::ephemeral(),
            std::path::PathBuf::new(),
            DirReceipts::default(),
            tasks.clone(),
        );
        let (attempt, _node_tasks) = Attempt::new_for_unit(1, &tasks);
        let env = crate::testing::test_env();
        let generation = match slot.apply(SlotEvent::Start(StartRequest {
            attempt,
            gen_env: GenerationEnv::new(env, concord_common::SockOpts::default()),
            lease: StartLease::Current,
        })) {
            crate::slot::ApplyResult::Started { generation, .. } => generation,
            other => panic!("unexpected Start result in TestSlotClaims: {other:?}"),
        };
        let claims: Arc<dyn concord_common::mesh::MeshClaims> =
            Arc::new(ScopedClaims::new(slot.clone()));
        Self {
            slot,
            generation,
            claims,
        }
    }

    pub fn apply_netmap(&self, json: &str, links: &[(std::net::IpAddr, u8)]) {
        let res = self.slot.apply(SlotEvent::Netmap {
            generation: self.generation,
            json,
            links,
        });
        assert!(
            matches!(res, crate::slot::ApplyResult::Applied),
            "TestSlotClaims::apply_netmap failed: {res:?}"
        );
    }

    pub fn claims(&self) -> Arc<dyn concord_common::mesh::MeshClaims> {
        self.claims.clone()
    }
}

impl Default for TestSlotClaims {
    fn default() -> Self {
        Self::new()
    }
}
