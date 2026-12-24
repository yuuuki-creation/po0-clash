use std::sync::atomic::AtomicU64;

use super::*;
use crate::launch::tests::{MockNode, MockState};
use crate::testing::{AdmissionProbe, Tracked};
use crate::tunnel::Bridge;

type Bridges = Arc<Mutex<Vec<Arc<Bridge>>>>;

/// Nodes that leave a logout unanswered until the test answers it.
struct Rig {
    tracked: Tracked,
    mesh: Arc<Mesh>,
    bridges: Bridges,
    logout: Arc<AtomicU64>,
    probe: Arc<AdmissionProbe>,
}

impl Rig {
    fn new() -> Self {
        let tracked = Tracked::new();
        let bridges = Bridges::default();
        let logout = Arc::new(AtomicU64::new(0));
        let (seen, asked) = (bridges.clone(), logout.clone());
        let starter: NodeStarter = Arc::new(move |start, tasks, _cancel| {
            let (seen, asked) = (seen.clone(), asked.clone());
            Box::pin(async move {
                let (launch, bridge) = Launch::spawn_with(start, &tasks, |_bridge| {
                    let state = Arc::new(MockState::default());
                    *lock(&state.on_control) = Some(Box::new(move |id, req| {
                        if req.contains("logout") {
                            assert!(req.contains("timeout_ms"), "{req}");
                            asked.store(id, Ordering::SeqCst);
                        }
                        true
                    }));
                    Ok(ManagedNode::Mock(MockNode {
                        state,
                        rx_taken: false,
                    }))
                })?;
                lock(&seen).push(bridge);
                Ok(launch)
            })
        });
        Rig {
            mesh: Mesh::with_starter(test_platform(), tracked.tasks.clone(), starter),
            tracked,
            bridges,
            logout,
            probe: Arc::default(),
        }
    }

    async fn spec(&self, hostname: &str) -> TailscaleSpec {
        self.spec_in(hostname, hostname).await
    }

    async fn spec_in(&self, hostname: &str, state_dir: &str) -> TailscaleSpec {
        let mut config = base_config(true);
        config.hostname = hostname.into();
        let dir = PathBuf::from("/tmp/ts-inbound").join(state_dir);
        stage_spec(&self.mesh, config, dir, Vec::new(), None).await
    }

    async fn apply(&self, spec: TailscaleSpec, udp: &[u16]) {
        let plan = self.mesh.prepare(ReconcileGoal::EnsureRunning(spec)).await;
        let committed = plan.unwrap().with_inbound(self.probe.inbound(udp)).apply();
        assert_eq!(committed, Committed::Applied);
    }

    async fn node(&self, index: usize) -> Arc<Bridge> {
        until(|| {
            lock(&self.bridges).len() > index && self.mesh.inner.active.load().is_phase_running()
        })
        .await;
        lock(&self.bridges)[index].clone()
    }

    async fn running(&self, udp: &[u16]) -> Arc<Bridge> {
        self.apply(self.spec("first").await, udp).await;
        let node = self.node(0).await;
        node.event(Event::Netmap(r#"{"state":"Running","self":{"id":"s"}}"#));
        node.event(Event::Addrs(r#"{"ipv4":"100.64.0.1"}"#));
        until(|| self.probe.open() == udp.len()).await;
        node
    }

    fn start_logout(&self) -> tokio::task::JoinHandle<io::Result<()>> {
        let mesh = self.mesh.clone();
        tokio::spawn(async move { mesh.logout().await })
    }

    async fn logout_id(&self) -> u64 {
        until(|| self.logout.load(Ordering::SeqCst) != 0).await;
        self.logout.load(Ordering::SeqCst)
    }

    async fn finish(self) {
        self.mesh.stop().await;
        self.tracked.token.cancel();
        self.tracked.tracker.close();
        self.tracked.tracker.wait().await;
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    let wait = async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("the mesh gets there");
}

#[tokio::test]
async fn a_table_applied_to_the_running_node_replaces_the_one_it_had() {
    let rig = Rig::new();
    let _node = rig.running(&[53]).await;
    rig.apply(rig.spec("first").await, &[123, 5353]).await;
    assert_eq!((rig.probe.opened(), rig.probe.open()), (3, 2));
    assert_eq!(lock(&rig.bridges).len(), 1);
    rig.finish().await;
}

#[tokio::test]
async fn a_table_that_comes_with_another_node_never_reaches_the_old_one() {
    let rig = Rig::new();
    let _old = rig.running(&[53]).await;
    rig.apply(rig.spec("second").await, &[123]).await;
    assert_eq!((rig.probe.opened(), rig.probe.open()), (1, 0));
    let new = rig.node(1).await;
    new.event(Event::Addrs(r#"{"ipv4":"100.64.0.9"}"#));
    until(|| rig.probe.open() == 1).await;
    assert_eq!(rig.probe.opened(), 2);
    rig.finish().await;
}

#[tokio::test]
async fn a_table_that_comes_with_a_restart_in_the_same_slot_never_reaches_the_old_node() {
    let rig = Rig::new();
    let _old = rig.running(&[53]).await;
    rig.apply(rig.spec_in("second", "first").await, &[123, 5353])
        .await;
    assert_eq!((rig.probe.opened(), rig.probe.open()), (1, 0));
    let new = rig.node(1).await;
    new.event(Event::Addrs(r#"{"ipv4":"100.64.0.9"}"#));
    until(|| rig.probe.open() == 2).await;
    assert_eq!(rig.probe.opened(), 3);
    rig.finish().await;
}

#[tokio::test]
async fn a_restart_that_comes_with_no_ports_does_not_inherit_the_old_ones() {
    let rig = Rig::new();
    let _old = rig.running(&[53]).await;
    rig.apply(rig.spec_in("second", "first").await, &[]).await;
    let new = rig.node(1).await;
    new.event(Event::Addrs(r#"{"ipv4":"100.64.0.9"}"#));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((rig.probe.opened(), rig.probe.open()), (1, 0));
    rig.apply(rig.spec_in("second", "first").await, &[123])
        .await;
    until(|| rig.probe.open() == 1).await;
    assert_eq!(rig.probe.opened(), 2);
    rig.finish().await;
}

#[tokio::test]
async fn a_node_told_to_stop_running_loses_its_entries_until_it_sends_addresses_again() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    node.event(Event::State("Stopped"));
    assert_eq!(rig.probe.open(), 0);
    node.event(Event::Addrs(r#"{"ipv4":"100.64.0.1"}"#));
    until(|| rig.probe.open() == 1).await;
    rig.finish().await;
}

#[tokio::test]
async fn other_node_states_keep_the_entries() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    node.event(Event::State("Starting"));
    node.event(Event::State("Running"));
    assert_eq!(rig.probe.open(), 1);
    rig.finish().await;
}

#[tokio::test]
async fn a_logout_revokes_before_the_node_is_asked_and_holds_plans_until_it_answers() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    let logout = rig.start_logout();
    let id = rig.logout_id().await;
    assert_eq!(rig.probe.open(), 0);

    let spec = rig.spec("first").await;
    let mesh = rig.mesh.clone();
    let waiting = mesh.prepare(ReconcileGoal::EnsureRunning(spec));
    let mut waiting = std::pin::pin!(waiting);
    let early = tokio::time::timeout(Duration::from_millis(200), waiting.as_mut()).await;
    assert!(early.is_err(), "a plan was admitted during the logout");

    node.control_reply(id, Ok("{}"));
    logout.await.unwrap().unwrap();
    let plan = waiting.await.unwrap();
    plan.with_inbound(rig.probe.inbound(&[53])).apply();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        rig.probe.opened(),
        1,
        "the logged-out stack was opened again"
    );

    node.event(Event::Addrs(r#"{"ipv4":"100.64.0.1"}"#));
    until(|| rig.probe.open() == 1).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_logout_whose_caller_gave_up_still_holds_plans_until_the_node_answers() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    let logout = rig.start_logout();
    let id = rig.logout_id().await;
    logout.abort();
    let _ = logout.await;

    let right = rig.mesh.inner.commit_right.clone();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(right.try_lock().is_err());
    node.control_reply(id, Ok("{}"));
    until(|| right.try_lock().is_ok()).await;
    rig.finish().await;
}

#[tokio::test]
async fn a_logout_the_node_has_not_answered_holds_plans_past_the_callers_deadline() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    let logout = rig.start_logout();
    let id = rig.logout_id().await;

    tokio::time::pause();
    tokio::time::advance(concord_common::mesh::CONTROL_TIMEOUT + Duration::from_secs(1)).await;
    let gave_up = logout.await.unwrap().unwrap_err();
    assert_eq!(gave_up.kind(), io::ErrorKind::TimedOut);
    tokio::time::resume();

    let spec = rig.spec("first").await;
    let mesh = rig.mesh.clone();
    let waiting = mesh.prepare(ReconcileGoal::EnsureRunning(spec));
    let mut waiting = std::pin::pin!(waiting);
    let early = tokio::time::timeout(Duration::from_millis(200), waiting.as_mut()).await;
    assert!(
        early.is_err(),
        "a plan was admitted before the node answered"
    );

    node.control_reply(id, Ok("{}"));
    let plan = waiting.await.unwrap();
    plan.with_inbound(rig.probe.inbound(&[53])).apply();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        rig.probe.opened(),
        1,
        "the logged-out stack was opened again"
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_logout_the_node_never_answers_ends_with_the_node() {
    let rig = Rig::new();
    let _node = rig.running(&[53]).await;
    let logout = rig.start_logout();
    rig.logout_id().await;
    let right = rig.mesh.inner.commit_right.clone();
    assert!(right.try_lock().is_err());

    rig.mesh.stop().await;
    until(|| right.try_lock().is_ok()).await;
    logout.await.unwrap().unwrap_err();
    rig.finish().await;
}

#[tokio::test]
async fn a_failed_logout_leaves_the_table_empty_until_the_next_apply() {
    let rig = Rig::new();
    let node = rig.running(&[53]).await;
    let logout = rig.start_logout();
    let id = rig.logout_id().await;
    node.control_reply(id, Err(io::Error::other("control plane unreachable")));
    logout.await.unwrap().unwrap_err();

    node.event(Event::Addrs(r#"{"ipv4":"100.64.0.1"}"#));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rig.probe.open(), 0);
    rig.apply(rig.spec("first").await, &[53]).await;
    assert_eq!(rig.probe.open(), 1);
    rig.finish().await;
}
