use std::sync::Arc;
use std::time::Duration;

use concord_common::sync::lock;

use super::*;

pub(super) const A: usize = 0;
pub(super) const B: usize = 1;
pub(super) const C: usize = 2;

fn take_site_name_lookups() -> usize {
    owner::SITE_NAME_LOOKUPS.with(|lookups| lookups.replace(0))
}

fn take_summaries() -> usize {
    select::SUMMARIES.with(|count| count.replace(0))
}

pub(super) fn base() -> Stamp {
    Stamp::now()
}

pub(super) fn at(base: Stamp, secs: u64) -> Stamp {
    base.after(Duration::from_secs(secs))
}

pub(super) fn names(list: &[&str]) -> Vec<Arc<str>> {
    list.iter().map(|name| Arc::from(*name)).collect()
}

pub(super) struct TestCands {
    members: crate::group::Members,
    delays: Vec<Option<u16>>,
}

impl TestCands {
    pub fn from_parts(names: &[Arc<str>], delays: &[Option<u16>], factors: &[f64]) -> Self {
        TestCands {
            members: crate::group::Members::for_test(names, factors),
            delays: delays.to_vec(),
        }
    }

    pub fn view(&self) -> CandidateView<'_> {
        CandidateView::from_delays(&self.members, &self.delays)
    }

    pub fn names(&self) -> impl Iterator<Item = &Arc<str>> {
        self.members.nodes().iter().map(crate::node::Node::name)
    }
}

pub(super) fn cands(names: &[Arc<str>], delays: &[u16]) -> TestCands {
    let delays: Vec<Option<u16>> = delays.iter().map(|&delay| Some(delay)).collect();
    let factors = vec![1.0; names.len()];
    TestCands::from_parts(names, &delays, &factors)
}

pub(super) fn settings() -> Settings {
    Settings {
        tolerance_ms: 0,
        max_failed: 5,
        half_life: Duration::from_secs(300),
        probe_timeout: Duration::from_secs(5),
    }
}

pub(super) fn state() -> Arc<SmartState> {
    SmartState::new(settings())
}

pub(super) fn pick(state: &SmartState, now: Stamp, site: Option<&str>, cands: &TestCands) -> usize {
    state.pick(now, site, &cands.view(), None, true).0
}

pub(super) fn pair(actions: &Actions) -> Option<(Arc<str>, Option<Arc<str>>)> {
    actions
        .arbitrate
        .as_ref()
        .map(|arbitration| (arbitration.suspect.clone(), arbitration.witness.clone()))
}

pub(super) fn timeout(state: &SmartState, now: Stamp, node: &str, corroborated: bool) -> Actions {
    state.dial_failed(
        now,
        node,
        None,
        FailKind::Timeout,
        Duration::from_secs(5),
        corroborated,
    )
}

/// What booking a node-level failure that ejects nothing asks for: the picks looked at again.
pub(super) fn booked() -> Actions {
    Actions {
        refresh: true,
        ..Actions::default()
    }
}

pub(super) fn eject(state: &SmartState, now: Stamp, node: &str) -> Actions {
    let mut last = Actions::default();
    for _ in 0..5 {
        last = timeout(state, now, node, true);
    }
    last
}

pub(super) fn penalty(state: &SmartState, node: &str, now: Stamp) -> f64 {
    lock(&state.book)
        .nodes
        .get(node)
        .map_or(0.0, |node| node.penalty_ms(now, settings().half_life))
}

pub(super) fn left(state: &SmartState, node: &str, now: Stamp) -> Duration {
    lock(&state.book)
        .nodes
        .get(node)
        .map_or(Duration::ZERO, |node| node.ejection(now).1)
}

fn ok_round(state: &SmartState, now: Stamp, names: &[Arc<str>]) {
    let results: Vec<_> = names.iter().map(|name| (name.clone(), true)).collect();
    state.probe_round(now, &results);
}

#[test]
fn stamp_takes_the_larger_of_monotonic_and_wall_elapsed() {
    let base = base();
    let slept = Stamp {
        mono: base.mono,
        wall: base.wall + Duration::from_secs(90),
    };
    assert_eq!(slept.since(&base), Duration::from_secs(90));
    let stepped_back = Stamp {
        mono: base.mono + Duration::from_secs(10),
        wall: base.wall - Duration::from_secs(7200),
    };
    assert_eq!(stepped_back.since(&base), Duration::from_secs(10));
    assert_eq!(base.since(&at(base, 5)), Duration::ZERO);
}

#[test]
fn consecutive_failures_eject_and_the_multiplier_grows_then_decays() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[10, 100]);
    pick(&state, t0, None, &cands);

    for _ in 0..4 {
        assert_eq!(timeout(&state, t0, "a", true), booked());
    }
    let ejected = timeout(&state, t0, "a", true);
    assert_eq!(ejected.probe, vec![names[A].clone()]);
    assert_eq!(left(&state, "a", t0), Duration::from_secs(30));
    assert_eq!(pick(&state, t0, None, &cands), B);

    assert!(left(&state, "a", at(t0, 30)).is_zero());
    let second = at(t0, 31);
    eject(&state, second, "a");
    assert_eq!(left(&state, "a", second), Duration::from_secs(60));

    // 91 s is where the second ejection ends; 34 s later the multiplier has fallen from 2 to 0.
    let third = at(t0, 125);
    eject(&state, third, "a");
    assert_eq!(left(&state, "a", third), Duration::from_secs(30));
}

#[test]
fn ejection_time_is_capped_at_300_seconds() {
    let state = state();
    let mut now = base();
    for round in 1..=12u64 {
        eject(&state, now, "a");
        let span = left(&state, "a", now);
        assert_eq!(
            span,
            Duration::from_secs((30 * round).min(300)),
            "round {round}"
        );
        now = now.after(span);
    }
}

#[test]
fn the_next_probe_after_an_ejection_clears_the_counts() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    eject(&state, t0, "a");
    assert!(penalty(&state, "a", t0) > 4000.0);

    ok_round(&state, at(t0, 10), &names);
    assert!(
        penalty(&state, "a", at(t0, 10)) > 4000.0,
        "still ejected: the probe clears nothing"
    );

    ok_round(&state, at(t0, 31), &names);
    assert_eq!(penalty(&state, "a", at(t0, 31)), 0.0);
}

#[test]
fn twenty_percent_failures_move_the_default_and_one_failure_on_a_busy_node_does_not() {
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[100, 160]);

    let busy = state();
    let t0 = base();
    pick(&busy, t0, None, &cands);
    for _ in 0..100 {
        ok_round(&busy, t0, &names);
    }
    timeout(&busy, t0, "a", true);
    let (index, actions) = busy.pick(t0, None, &cands.view(), None, true);
    assert_eq!(index, A);
    assert!(!actions.refresh);

    let flaky = state();
    pick(&flaky, t0, None, &cands);
    for round in 0..100 {
        if round % 5 == 4 {
            timeout(&flaky, t0, "a", true);
        } else {
            ok_round(&flaky, t0, &names);
        }
    }
    let (index, actions) = flaky.pick(t0, None, &cands.view(), None, true);
    assert_eq!(index, B);
    assert!(actions.refresh);
}

#[test]
fn an_idle_node_returns_to_the_default_after_a_single_timeout_in_1994_seconds() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[100, 150]);
    assert_eq!(pick(&state, t0, None, &cands), A);
    timeout(&state, t0, "a", true);
    assert_eq!(pick(&state, t0, None, &cands), B);

    // 100 + 5000 * 2^(-t/300) < 150 first holds at t = 300 * log2(100) = 1993.16 s.
    let back = (1..4000)
        .find(|secs| state.default_index(at(t0, *secs), &cands.view()) == A)
        .expect("the default comes back");
    assert_eq!(back, 1994);
}

#[test]
fn a_failure_is_held_until_arbitration_unless_corroborated() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[10, 20]);
    pick(&state, t0, None, &cands);

    let direct = timeout(&state, t0, "a", true);
    assert_eq!(direct, booked());
    assert!(penalty(&state, "a", t0) > 0.0);

    let held = timeout(&state, t0, "b", false);
    assert_eq!(
        pair(&held),
        Some((names[B].clone(), Some(names[A].clone())))
    );
    assert_eq!(penalty(&state, "b", t0), 0.0);

    state.arbitrated_now(t0, false, true);
    assert!(
        penalty(&state, "b", t0) > 0.0,
        "the witness answered: the failure is booked"
    );
}

#[test]
fn failures_are_dropped_when_both_arbitration_probes_fail() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    pick(&state, t0, None, &cands(&names, &[10, 20]));
    timeout(&state, t0, "b", false);
    state.arbitrated_now(t0, false, false);
    assert_eq!(penalty(&state, "b", t0), 0.0);
    let again = timeout(&state, t0, "b", false);
    assert!(again.arbitrate.is_some(), "the in-flight flag was released");
}

#[test]
fn fifty_failures_ask_for_one_arbitration() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b", "c"]);
    pick(&state, t0, None, &cands(&names, &[10, 20, 30]));
    let asked = (0..50)
        .filter(|round| {
            timeout(&state, t0, ["a", "b", "c"][round % 3], false)
                .arbitrate
                .is_some()
        })
        .count();
    assert_eq!(asked, 1);
    state.arbitrated_now(t0, true, true);
    assert!(penalty(&state, "a", t0) > 0.0 && penalty(&state, "c", t0) > 0.0);
}

#[test]
fn a_failure_with_no_witness_is_settled_by_a_test_of_the_suspect_alone() {
    let state = state();
    let t0 = base();
    let names = names(&["a"]);
    pick(&state, t0, None, &cands(&names, &[10]));
    let held = timeout(&state, t0, "a", false);
    assert_eq!(pair(&held), Some((names[A].clone(), None)));
    assert_eq!(penalty(&state, "a", t0), 0.0);
    state.arbitrated_now(t0, true, false);
    assert!(penalty(&state, "a", t0) > 0.0);
}

#[test]
fn a_probe_round_where_every_result_failed_records_nothing() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    pick(&state, t0, None, &cands(&names, &[10, 20]));
    timeout(&state, t0, "a", false);
    let down: Vec<_> = names.iter().map(|name| (name.clone(), false)).collect();
    for round in 0..8 {
        assert_eq!(state.probe_round(at(t0, round), &down), Actions::default());
    }
    assert_eq!(penalty(&state, "a", t0), 0.0);
    assert!(left(&state, "a", at(t0, 8)).is_zero());
    state.arbitrated_now(t0, true, true);
    assert_eq!(
        penalty(&state, "a", t0),
        0.0,
        "the held failure went with the round"
    );

    let mixed = [(names[A].clone(), true), (names[B].clone(), false)];
    state.probe_round(t0, &mixed);
    assert!(penalty(&state, "b", t0) > 0.0);
}

#[test]
fn a_failed_test_of_one_node_is_held_and_keeps_the_other_held_failures() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b", "c"]);
    pick(&state, t0, None, &cands(&names, &[10, 20, 30]));
    assert!(timeout(&state, t0, "a", false).arbitrate.is_some());
    state.probe_round(t0, &[(names[B].clone(), false)]);
    assert_eq!(penalty(&state, "b", t0), 0.0);
    state.arbitrated_now(t0, false, true);
    assert!(penalty(&state, "a", t0) > 0.0 && penalty(&state, "b", t0) > 0.0);
}

#[test]
fn a_node_failing_probes_five_rounds_in_a_row_is_ejected() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let mixed = [(names[A].clone(), false), (names[B].clone(), true)];
    let mut last = Actions::default();
    for round in 0..5 {
        last = state.probe_round(at(t0, round), &mixed);
    }
    assert_eq!(last.probe, vec![names[A].clone()]);
}

#[test]
fn a_node_without_a_delay_waits_and_none_at_all_means_the_first() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b", "c"]);
    let cold = TestCands::from_parts(&names[..2], &[None, None], &[1.0, 1.0]);
    assert_eq!(pick(&state, t0, None, &cold), A);
    let warm = TestCands::from_parts(&names, &[None, Some(80), Some(60)], &[1.0, 1.0, 1.0]);
    assert_eq!(pick(&state, t0, None, &warm), C);
}

#[test]
fn the_priority_factor_divides_the_delay_and_tolerance_keeps_the_previous_default() {
    let t0 = base();
    let names = names(&["a", "b"]);
    let favoured = TestCands::from_parts(&names, &[Some(100), Some(150)], &[1.0, 2.0]);
    assert_eq!(pick(&state(), t0, None, &favoured), B);

    let tolerant = SmartState::new(Settings {
        tolerance_ms: 50,
        ..settings()
    });
    assert_eq!(pick(&tolerant, t0, None, &cands(&names, &[100, 120])), A);
    assert_eq!(
        pick(&tolerant, t0, None, &cands(&names, &[140, 100])),
        A,
        "within 50 ms"
    );
    assert_eq!(pick(&tolerant, t0, None, &cands(&names, &[170, 100])), B);
}

#[test]
fn every_node_ejected_serves_the_one_whose_ejection_ends_first() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[10, 20]);
    eject(&state, t0, "b");
    eject(&state, at(t0, 10), "a");
    let now = at(t0, 12);
    assert_eq!(pick(&state, now, None, &cands), B);
    assert_eq!(pick(&state, now, Some("x"), &cands), B);
    assert_eq!(state.default_index(now, &cands.view()), B);
}

#[test]
fn a_pin_is_honoured_until_its_node_is_ejected() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[10, 20]);
    let (index, actions) = state.pick(t0, Some("x"), &cands.view(), Some("b"), true);
    assert_eq!((index, actions.revoke_pin), (B, false));
    assert_eq!(state.book_sites(), 0, "a pinned pick leaves no site memory");

    eject(&state, t0, "b");
    let (index, actions) = state.pick(t0, Some("x"), &cands.view(), Some("b"), true);
    assert_eq!((index, actions.revoke_pin), (A, true));
    let (_, quiet) = state.pick(t0, Some("x"), &cands.view(), Some("b"), false);
    assert_eq!(quiet, Actions::default());
}

#[test]
fn a_read_only_pick_changes_nothing() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let (index, actions) = state.pick(t0, Some("x"), &cands(&names, &[10, 20]).view(), None, false);
    assert_eq!((index, actions), (A, Actions::default()));
    assert_eq!(state.book_sites(), 0);
    assert!(lock(&state.book).default.is_none());
    assert_eq!(state.default_index(t0, &cands(&names, &[30, 20]).view()), B);
    assert!(lock(&state.book).default.is_none());
}

#[test]
fn reset_network_clears_everything_and_asks_for_a_full_round() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let cands = cands(&names, &[10, 20]);
    pick(&state, t0, Some("x"), &cands);
    eject(&state, t0, "a");
    timeout(&state, t0, "b", false);
    let actions = state.reset_network(t0);
    assert!(actions.probe_all);
    assert_eq!(state.book_sites(), 0);
    assert!(left(&state, "a", t0).is_zero());
    assert_eq!(penalty(&state, "a", t0), 0.0);
    state.arbitrated_now(t0, true, true);
    assert_eq!(penalty(&state, "b", t0), 0.0);
    assert_eq!(pick(&state, t0, None, &cands), A);
}

#[test]
fn a_node_that_leaves_the_candidates_is_forgotten() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    timeout(&state, t0, "b", true);
    pick(&state, t0, None, &cands(&names[..1], &[10]));
    assert!(!lock(&state.book).nodes.contains_key("b"));
}

#[test]
fn the_first_pick_is_not_a_change_but_a_later_move_is() {
    let state = state();
    let t0 = base();
    let names = names(&["a", "b"]);
    let (_, first) = state.pick(t0, None, &cands(&names, &[10, 20]).view(), None, true);
    assert!(!first.refresh);
    let (_, moved) = state.pick(t0, None, &cands(&names, &[90, 20]).view(), None, true);
    assert!(moved.refresh);
    let (_, same) = state.pick(t0, None, &cands(&names, &[90, 20]).view(), None, true);
    assert!(!same.refresh);
}

impl SmartState {
    pub(super) fn book_sites(&self) -> usize {
        lock(&self.book).sites.len()
    }
}

#[test]
fn a_completed_dial_without_a_site_only_feeds_the_connect_time() {
    let state = state();
    let t0 = base();
    state.dial_succeeded(t0, &Arc::from("a"), None, Duration::from_millis(80));
    state.dial_succeeded(t0, &Arc::from("a"), None, Duration::from_millis(160));
    let srtt = lock(&state.book)
        .nodes
        .get("a")
        .and_then(|node| node.connect_srtt());
    assert!(srtt.is_some_and(|ms| (ms - 90.0).abs() < 1e-6));
    assert_eq!(penalty(&state, "a", t0), 0.0);
    let failed = state.dial_failed(t0, "a", None, FailKind::Other, Duration::from_secs(1), true);
    assert_eq!(failed, booked());
    assert!(penalty(&state, "a", t0) > 0.0);
}

#[test]
#[ignore = "timing; run with --release --ignored --nocapture"]
fn warm_smart_selection_and_feedback() {
    use std::hint::black_box;
    use std::time::Instant;

    println!(
        "bytes node={} site={} book={} tap={}",
        size_of::<node::NodeState>(),
        size_of::<site::Site>(),
        size_of::<Book>(),
        size_of::<FlowTap>()
    );
    let sites: Vec<Arc<str>> = (0..SITE_LIMIT * 2)
        .map(|i| Arc::from(format!("site-{i}.test")))
        .collect();
    for len in [3, 3000] {
        let names: Vec<Arc<str>> = (0..len).map(|i| Arc::from(format!("node-{i}"))).collect();
        let delays: Vec<u16> = (0..len).map(|i| 20 + (i % 100) as u16).collect();
        let candidates = cands(&names, &delays);
        let view = candidates.view();
        let state = state();
        let current = view.name(0).unwrap();
        let rounds = if len == 3 { 32 } else { 2 };
        let time = |case: &str, run: &mut dyn FnMut(usize)| {
            let start = Instant::now();
            let count = rounds * sites.len();
            for i in 0..count {
                run(i % sites.len());
            }
            let ns = start.elapsed().as_nanos() as f64 / count as f64;
            println!("members={len} case={case} n={count} ns={ns:.3}");
        };
        let pick = |site: &str, pin, touch| {
            black_box(state.pick(Stamp::now(), Some(black_box(site)), &view, pin, touch));
        };
        for site in &sites[..SITE_LIMIT] {
            pick(site, None, true);
        }
        time("preview", &mut |_| pick(&sites[0], None, false));
        time("pinned", &mut |_| pick(&sites[0], Some(current), true));
        time("sticky", &mut |_| pick(&sites[0], None, true));
        time("new", &mut |i| {
            pick(&sites[(i + SITE_LIMIT) % sites.len()], None, true)
        });
        let dial = Duration::from_millis(10);
        let mut admitted = Stamp::now();
        admitted.mono -= dial;
        admitted.wall -= dial;
        state.reset_network(admitted);
        for site in &sites[..SITE_LIMIT] {
            state.pick(admitted, Some(site), &view, None, true);
        }
        time("flow", &mut |_| {
            let site = &sites[0];
            pick(site, None, true);
            let tap = state.flow(current.clone(), site.clone(), true);
            tap.dial_succeeded(Stamp::now(), dial);
            tap.on_upload();
            black_box(tap.on_download());
            black_box(tap.finish(FlowEnd {
                download: 1,
                remote_first: None,
                cancelled: false,
                remote_failed: None,
            }));
        });
        assert_eq!(state.book_sites(), SITE_LIMIT);
    }
}

#[test]
fn latency_evidence_has_fixed_site_and_member_budgets() {
    let site = size_of::<Option<latency::SiteLatency>>();
    let node = size_of::<Option<Box<latency::SlowDials>>>() + size_of::<latency::SlowDials>();
    let scores = size_of::<owner::Probe>().saturating_sub(2 * size_of::<f64>());
    assert!(size_of::<latency::Tails>() <= 32);
    println!("site={site}, node={node}, scores={scores}");
    assert!(site <= 128);
    assert!(node + scores <= 128);
    assert_eq!(SITE_LIMIT, 4096);
    assert!(site * SITE_LIMIT <= 512 * 1024);
}

#[tokio::test(start_paused = true)]
async fn a_network_change_drops_both_kinds_of_learning_even_with_the_same_nodes() {
    let state = state();
    let pair = cands(&names(&["a", "b"]), &[20, 60]);
    let view = pair.view();
    let node = view.name(A).unwrap();
    let x: Arc<str> = Arc::from("x.org");
    let y: Arc<str> = Arc::from("y.org");
    let pick = |site| state.pick(Stamp::now(), Some(site), &view, None, true).0;
    let reply = |site: &Arc<str>| state.flow(node.clone(), site.clone(), true);
    let dial = |tap: &FlowTap| tap.dial_succeeded(Stamp::now(), Duration::from_millis(600));
    assert_eq!(pick(&x), A);
    let late = reply(&x);
    let first = reply(&x);
    tokio::time::advance(Duration::from_millis(600)).await;
    assert!(!dial(&first));
    assert_eq!(pick(&y), A);
    let second = reply(&y);
    tokio::time::advance(Duration::from_millis(600)).await;
    assert!(dial(&second));
    assert_eq!(pick("new.org"), B);
    state.reset_network(Stamp::now());
    assert_eq!(pick("new.org"), A);
    assert_eq!(pick(&x), A);
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(!dial(&late));
    assert_eq!(pick(&y), A);
    let other = reply(&y);
    tokio::time::advance(Duration::from_millis(600)).await;
    assert!(!dial(&other));
    assert_eq!(pick("fresh.org"), A);
    let fast = reply(&x);
    fast.on_upload();
    tokio::time::advance(Duration::from_millis(50)).await;
    fast.on_download();
    late.on_upload();
    tokio::time::advance(Duration::from_millis(900)).await;
    late.on_download();
    for expected in [A, B] {
        let slow = reply(&x);
        slow.on_upload();
        tokio::time::advance(Duration::from_millis(900)).await;
        slow.on_download();
        assert_eq!(pick(&x), expected);
    }
}

#[test]
fn three_times_a_submillisecond_precision_reference_is_not_a_slowdown() {
    let state = state();
    let pair = cands(&names(&["a", "b"]), &[20, 60]);
    let view = pair.view();
    let site: Arc<str> = Arc::from("x.org");
    let node = view.name(A).unwrap();
    let mut now = base();
    let reference = Duration::from_nanos(20_000_009);
    for sample in [reference, reference * 3, reference * 3] {
        assert_eq!(state.pick(now, Some(&site), &view, None, true).0, A);
        now = now.after(sample);
        state
            .flow(node.clone(), site.clone(), false)
            .dial_succeeded(now, sample);
    }
    assert_eq!(state.pick(now, Some(&site), &view, None, true).0, A);
    for _ in 0..2 {
        let greater = reference * 3 + Duration::from_nanos(1);
        now = now.after(greater);
        state
            .flow(node.clone(), site.clone(), false)
            .dial_succeeded(now, greater);
    }
    assert_eq!(state.pick(now, Some(&site), &view, None, true).0, B);
}

#[test]
fn a_site_keeps_the_first_match_even_when_a_namesake_is_the_default() {
    let unique = cands(&names(&["a", "b"]), &[20, 40]);
    let view = unique.view();
    take_site_name_lookups();
    assert_eq!(view.site_index(view.name(B).unwrap(), Some(A)), Some(B));
    assert_eq!(take_site_name_lookups(), 1);

    let members = cands(&names(&["a", "b", "a"]), &[20, 40, 10]);
    let view = members.view();
    assert_eq!(view.site_index(view.name(C).unwrap(), Some(C)), Some(A));
    assert_eq!(view.site_index(view.name(B).unwrap(), Some(C)), Some(B));
    assert_eq!(view.site_index(&Arc::from("gone"), Some(C)), None);
}

#[test]
fn warm_picks_reuse_one_summary_until_the_score_inputs_change() {
    let list: Vec<Arc<str>> = (0..3000).map(|i| Arc::from(format!("n{i}"))).collect();
    let mut delays = vec![60; list.len()];
    delays[0] = 20;
    let members = cands(&list, &delays);
    let view = members.view();
    let state = state();
    let node = view.name(A).unwrap();
    let elapsed = Duration::from_millis(600);
    let now = base();
    let x: Arc<str> = Arc::from("x.org");
    let pick = |site: &str, at, touch| state.pick(at, Some(site), &view, None, touch).0;
    take_summaries();
    assert_eq!(pick(&x, now, true), A);
    assert_eq!(take_summaries(), 1);
    assert!(
        !state
            .flow(node.clone(), x.clone(), false)
            .dial_succeeded(now.after(elapsed), elapsed)
    );
    take_row_allocs();
    take_align_scans();
    take_site_name_lookups();
    for i in 1..=SITE_LIMIT {
        let now = at(now, 1);
        assert_eq!(pick(&x, now, false), A);
        assert_eq!(pick(&x, now, true), A);
        assert_eq!(pick(&format!("s{i}.org"), now, true), A);
    }
    assert_eq!(take_summaries(), 0);
    assert_eq!(take_row_allocs(), 0);
    assert_eq!(take_align_scans(), 0);
    assert_eq!(take_site_name_lookups(), 0);
    assert_eq!(state.book_sites(), SITE_LIMIT);
    let y: Arc<str> = Arc::from("y.org");
    assert_eq!(pick(&y, at(now, 2), true), A);
    assert!(
        state
            .flow(node.clone(), y.clone(), false)
            .dial_succeeded(at(now, 3), elapsed)
    );
    assert_eq!(pick("fresh.org", at(now, 3), true), B);
    assert_eq!(take_summaries(), 1);
    assert_eq!(pick("later.org", at(now, 303), true), A);
    assert_eq!(pick("again.org", at(now, 304), true), A);
    assert_eq!(take_summaries(), 1);
    timeout(&state, at(now, 305), node, true);
    assert_eq!(pick("last.org", at(now, 306), true), B);
    assert_eq!(take_summaries(), 1);
}

#[test]
fn ejection_forgets_the_dial_floor_and_recovery_still_uses_the_remaining_penalty() {
    let state = state();
    let list = cands(&names(&["a", "b"]), &[20, 60]);
    let view = list.view();
    let start = base();
    let node = view.name(A).unwrap();
    let pick = |t| state.pick(at(start, t), None, &view, None, true).0;
    for (i, site) in [(0, "x.org"), (1, "y.org")] {
        assert_eq!(state.pick(at(start, i), Some(site), &view, None, true).0, A);
        state
            .flow(node.clone(), Arc::from(site), false)
            .dial_succeeded(at(start, i + 1), Duration::from_millis(600));
    }
    assert_eq!(pick(2), B);
    for _ in 0..5 {
        state.dial_failed(
            at(start, 2),
            node,
            None,
            FailKind::Refused,
            Duration::from_millis(1),
            true,
        );
    }
    assert_eq!(pick(31), B);
    assert_eq!(pick(32), A);
    eject(&state, at(start, 33), node);
    assert_eq!(pick(93), B);
    state.probe_round(at(start, 94), &[(node.clone(), true)]);
    assert_eq!(pick(94), A);
}
