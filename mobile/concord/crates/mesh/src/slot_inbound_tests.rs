use std::path::PathBuf;
use std::sync::Arc;

use concord_common::SockOpts;

use super::super::tests::stub_tunnel;
use super::super::{
    ClosingTarget, DirReceipts, ExitReason, GenerationEnv, SlotEvent, StartLease, StartRequest,
    TailnetSlot, TeardownEvent, TunnelUpdate,
};
use crate::launch::Attempt;
use crate::tailnet::Tailnet;
use crate::testing::{AdmissionProbe, Tracked, test_env};
use crate::tunnel::Tunnel;
use concord_common::mesh::MeshLogin;

struct Rig {
    tracked: Tracked,
    slot: TailnetSlot,
    probe: Arc<AdmissionProbe>,
    tunnel: Arc<Tunnel>,
}

impl Rig {
    fn starting() -> Self {
        let tracked = Tracked::new();
        let slot = TailnetSlot::for_test(
            Tailnet::ephemeral(),
            PathBuf::new(),
            DirReceipts::default(),
            tracked.tasks.clone(),
        );
        let (attempt, _tasks) = Attempt::new_for_unit(1, &tracked.tasks);
        let _ = slot.apply(SlotEvent::Start(StartRequest {
            attempt,
            gen_env: GenerationEnv::new(test_env(), SockOpts::default()),
            lease: StartLease::Current,
        }));
        let tunnel = stub_tunnel(&tracked.tasks, &tracked.tasks.child_token());
        Rig {
            tracked,
            slot,
            probe: Arc::default(),
            tunnel,
        }
    }

    fn ready_with(udp: &[u16]) -> Self {
        let rig = Self::starting();
        rig.commit(udp);
        rig.ready(0);
        assert_eq!(rig.probe.open(), udp.len());
        rig
    }

    fn commit(&self, udp: &[u16]) {
        self.slot.set_inbound(Some(self.probe.inbound(udp)));
    }

    fn tunnel_to(&self, target_ver: u64, update: TunnelUpdate) {
        let _ = self.slot.apply(SlotEvent::Tunnel {
            generation: 1,
            target_ver,
            update,
        });
    }

    fn ready(&self, target_ver: u64) {
        self.tunnel_to(target_ver, TunnelUpdate::Ready(self.tunnel.clone()));
    }
}

#[tokio::test]
async fn a_table_waits_for_the_stack_to_be_ready() {
    let rig = Rig::starting();
    rig.commit(&[53]);
    assert_eq!(rig.probe.opened(), 0);
    rig.ready(0);
    assert_eq!(rig.probe.open(), 1);
}

#[tokio::test]
async fn a_slot_without_a_table_admits_nothing() {
    let rig = Rig::starting();
    rig.ready(0);
    assert_eq!(rig.probe.opened(), 0);
}

#[tokio::test]
async fn a_cleared_target_has_revoked_by_the_time_it_is_applied() {
    let rig = Rig::ready_with(&[53]);
    rig.tunnel_to(1, TunnelUpdate::Cleared);
    assert_eq!(rig.probe.open(), 0);
    rig.ready(1);
    assert_eq!(rig.probe.open(), 1);
}

#[tokio::test]
async fn a_login_target_has_revoked_by_the_time_it_is_applied() {
    let rig = Rig::ready_with(&[53]);
    rig.tunnel_to(
        1,
        TunnelUpdate::NeedsLogin(MeshLogin::Ready("https://login.example".into())),
    );
    assert_eq!(rig.probe.open(), 0);
}

#[tokio::test]
async fn a_rejected_target_revokes_nothing() {
    let rig = Rig::ready_with(&[53]);
    rig.tunnel_to(0, TunnelUpdate::Cleared);
    assert_eq!(rig.probe.open(), 1);
}

#[tokio::test]
async fn declaring_teardown_revokes_before_it_returns() {
    let rig = Rig::ready_with(&[53]);
    let attempt = rig.slot.declare_teardown(TeardownEvent::Admin {
        target: ClosingTarget::Stopped,
        reason: Some(ExitReason::Halted),
    });
    assert!(attempt.is_some());
    assert_eq!(rig.probe.open(), 0);
}

#[tokio::test]
async fn a_failed_attempt_revokes_before_the_event_returns() {
    let rig = Rig::ready_with(&[53]);
    let _ = rig.slot.apply(SlotEvent::Fail {
        attempt_id: 1,
        generation: 1,
        reason: ExitReason::GoFailed("watch".into()),
    });
    assert_eq!(rig.probe.open(), 0);
}

#[tokio::test]
async fn a_ready_that_comes_after_teardown_admits_nothing() {
    let rig = Rig::starting();
    rig.commit(&[53]);
    let _ = rig.slot.declare_teardown(TeardownEvent::Admin {
        target: ClosingTarget::Stopped,
        reason: None,
    });
    rig.ready(0);
    assert_eq!(rig.probe.opened(), 0);
}

#[tokio::test]
async fn a_ready_for_an_older_target_admits_nothing() {
    let rig = Rig::starting();
    rig.commit(&[53]);
    rig.tunnel_to(2, TunnelUpdate::Cleared);
    rig.ready(1);
    assert_eq!(rig.probe.opened(), 0);
}

#[tokio::test]
async fn a_new_table_changes_only_the_ports_that_differ() {
    let rig = Rig::ready_with(&[53, 123]);
    rig.commit(&[53, 5353]);
    assert_eq!((rig.probe.opened(), rig.probe.open()), (3, 2));
    rig.commit(&[53, 5353]);
    assert_eq!(rig.probe.opened(), 3);
    rig.commit(&[]);
    assert_eq!(rig.probe.open(), 0);
}

#[tokio::test]
async fn withdrawing_the_table_revokes_and_a_later_ready_admits_nothing() {
    let rig = Rig::ready_with(&[53]);
    rig.slot.set_inbound(None);
    assert_eq!(rig.probe.open(), 0);
    rig.ready(0);
    assert_eq!(rig.probe.opened(), 1);
}

#[tokio::test]
async fn a_stack_that_replaces_the_ready_one_takes_its_entries() {
    let rig = Rig::ready_with(&[53]);
    let next = stub_tunnel(&rig.tracked.tasks, &rig.tracked.tasks.child_token());
    rig.tunnel_to(0, TunnelUpdate::Ready(next));
    assert_eq!((rig.probe.opened(), rig.probe.open()), (2, 1));
}
