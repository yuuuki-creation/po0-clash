use std::time::Duration;

use super::tests::{A, B, base, cands, names, settings};
use super::*;

fn state_with(tolerance_ms: u16) -> Arc<SmartState> {
    SmartState::new(Settings {
        tolerance_ms,
        ..settings()
    })
}

fn fail(state: &SmartState, now: Stamp, node: &str, times: usize, elapsed: Duration) {
    for _ in 0..times {
        state.dial_failed(now, node, None, FailKind::Timeout, elapsed, true);
    }
}

fn ok_round(state: &SmartState, now: Stamp, nodes: &[&str]) {
    let results: Vec<_> = nodes.iter().map(|node| (Arc::from(*node), true)).collect();
    state.probe_round(now, &results);
}

/// The half-life multiple after which `F * T * k / (S * k + 1)` with `k = 2^-x` first equals `limit`.
fn decay_to(failures: f64, t_fail_ms: f64, successes: f64, limit: f64) -> Duration {
    let k = limit / (failures * t_fail_ms - successes * limit);
    settings().half_life.mul_f64(-k.log2())
}

fn close(actual: Option<Duration>, expected: Duration) {
    let actual = actual.expect("a change is due");
    let gap = actual.abs_diff(expected);
    assert!(gap < Duration::from_micros(1), "{actual:?} vs {expected:?}");
}

fn around(
    state: &SmartState,
    t0: Stamp,
    due: Duration,
    cands: &tests::TestCands,
) -> (usize, usize) {
    let tick = Duration::from_millis(1);
    (
        state.default_index(t0.after(due - tick), &cands.view()),
        state.default_index(t0.after(due + tick), &cands.view()),
    )
}

#[test]
fn a_decaying_penalty_hands_the_choice_back_when_it_falls_below_the_runner_up() {
    let state = state_with(0);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 200]);
    ok_round(&state, t0, &["a", "b"]);
    fail(&state, t0, "a", 3, Duration::from_secs(1));
    assert_eq!(state.default_index(t0, &cands.view()), B);
    let due = state.next_change(t0, &cands.view(), None);
    close(due, decay_to(3.0, 1000.0, 1.0, 100.0));
    assert_eq!(around(&state, t0, due.unwrap(), &cands), (B, A));
}

#[test]
fn a_kept_member_returns_once_its_penalty_is_back_within_tolerance() {
    let state = state_with(50);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 120]);
    ok_round(&state, t0, &["a", "b"]);
    assert_eq!(state.pick(t0, None, &cands.view(), None, true).0, A);
    fail(&state, t0, "a", 3, Duration::from_secs(1));
    assert_eq!(state.default_index(t0, &cands.view()), B);
    let due = state.next_change(t0, &cands.view(), None);
    close(due, decay_to(3.0, 1000.0, 1.0, 70.0));
    assert_eq!(around(&state, t0, due.unwrap(), &cands), (B, A));
}

#[test]
fn a_kept_member_gives_way_once_another_decays_beyond_tolerance_below_it() {
    let state = state_with(50);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 40]);
    ok_round(&state, t0, &["a", "b"]);
    fail(&state, t0, "b", 3, Duration::from_secs(1));
    assert_eq!(state.pick(t0, None, &cands.view(), None, true).0, A);
    let due = state.next_change(t0, &cands.view(), None);
    close(due, decay_to(3.0, 1000.0, 1.0, 10.0));
    assert_eq!(around(&state, t0, due.unwrap(), &cands), (A, B));
}

#[test]
fn an_ejection_ending_is_the_next_change() {
    let state = state_with(0);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 200]);
    fail(&state, t0, "a", 5, Duration::from_millis(1));
    assert_eq!(state.default_index(t0, &cands.view()), B);
    let due = state.next_change(t0, &cands.view(), None);
    assert_eq!(due, Some(EJECT_BASE));
    assert_eq!(around(&state, t0, EJECT_BASE, &cands), (B, A));
}

#[test]
fn a_pin_waits_only_for_its_own_ejection_to_end() {
    let state = state_with(0);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 200]);
    ok_round(&state, t0, &["a", "b"]);
    fail(&state, t0, "a", 3, Duration::from_secs(1));
    assert_eq!(state.next_change(t0, &cands.view(), Some("b")), None);
    fail(&state, t0, "b", 5, Duration::from_millis(1));
    assert_eq!(
        state.next_change(t0, &cands.view(), Some("b")),
        Some(EJECT_BASE)
    );
}

#[test]
fn nothing_is_due_when_time_alone_cannot_change_the_choice() {
    let state = state_with(0);
    let t0 = base();
    let cands = cands(&names(&["a", "b"]), &[100, 200]);
    assert_eq!(state.next_change(t0, &cands.view(), None), None);
    ok_round(&state, t0, &["a", "b"]);
    fail(&state, t0, "b", 3, Duration::from_secs(1));
    assert_eq!(state.next_change(t0, &cands.view(), None), None);
    let due = decay_to(3.0, 1000.0, 1.0, 100.0);
    fail(&state, t0, "a", 3, Duration::from_secs(1));
    let after = t0.after(due + Duration::from_secs(1));
    assert_eq!(state.default_index(after, &cands.view()), A);
    assert_eq!(state.next_change(after, &cands.view(), None), None);
}

#[test]
fn evidence_asks_for_a_refresh_only_when_it_can_move_a_score() {
    let state = state_with(0);
    let t0 = base();
    let round = |nodes: &[&str]| {
        let results: Vec<_> = nodes.iter().map(|node| (Arc::from(*node), true)).collect();
        state.probe_round(t0, &results).refresh
    };
    assert!(!round(&["a", "b"]));
    let failed = state.dial_failed(
        t0,
        "a",
        None,
        FailKind::Timeout,
        Duration::from_secs(1),
        true,
    );
    assert!(failed.refresh);
    assert!(!round(&["b"]));
    let flow = |node: &str| state.flow(Arc::from(node), Arc::from("x.org"), false);
    let (on_a, on_b) = (flow("a"), flow("b"));
    assert_eq!(
        on_b.on_download().map(|actions| actions.refresh),
        Some(false)
    );
    assert_eq!(
        on_a.on_download().map(|actions| actions.refresh),
        Some(true)
    );
    assert_eq!(on_a.on_download(), None);
    assert!(round(&["a"]));
}
