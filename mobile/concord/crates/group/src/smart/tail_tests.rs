use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::flow::FlowRef;
use super::owner::CandidateView;
use super::tests::{A, B, TestCands, at, base, cands, eject, names, settings};
use super::*;
use crate::TestUrl;
use crate::group::Members;
use crate::health::{History, NodeHealth, ProbeResult};

/// A member whose tests take 40 ms ahead of one whose tests take 75 ms, under an injected clock.
struct Run<'a> {
    state: Arc<SmartState>,
    view: CandidateView<'a>,
    now: Stamp,
    sites_tried: u32,
}

impl<'a> Run<'a> {
    fn new(view: CandidateView<'a>) -> Self {
        Run {
            state: SmartState::new(settings()),
            view,
            now: base(),
            sites_tried: 0,
        }
    }

    fn pick(&mut self, site: &str) -> usize {
        self.now = at(self.now, 1);
        self.state
            .pick(self.now, Some(site), &self.view, None, true)
            .0
    }

    fn new_site(&mut self) -> usize {
        self.sites_tried += 1;
        self.pick(&format!("new{}.org", self.sites_tried))
    }

    fn dial(&mut self, site: &str, ms: u64) {
        assert_eq!(self.pick(site), A, "{site} is not on the member under test");
        let node = self.view.name(A).unwrap().clone();
        self.state
            .flow(node, Arc::from(site), false)
            .dial_succeeded(self.now, Duration::from_millis(ms));
    }

    fn reply(&mut self, site: &str, ms: u64) {
        assert_eq!(self.pick(site), A, "{site} is not on the member under test");
        let id = self.state.flows.fetch_add(1, Ordering::Relaxed);
        self.answer(id, site, ms);
    }

    fn pinned(&mut self, site: &str) {
        self.now = at(self.now, 1);
        let pinned = self
            .state
            .pick(self.now, Some(site), &self.view, Some("a"), true);
        assert_eq!(pinned.0, A);
    }

    fn answer(&self, id: u64, site: &str, ms: u64) {
        let node = self.view.name(A).unwrap().clone();
        let site: Arc<str> = Arc::from(site);
        let elapsed = Duration::from_millis(ms);
        let flow = FlowRef {
            id,
            node: &node,
            site: &site,
            tls: true,
            upload_at: Some(self.now),
        };
        self.state.flow_uploaded(&flow, self.now);
        self.state
            .flow_answered(&flow, self.now.after(elapsed), Some(elapsed));
    }
}

fn pair() -> TestCands {
    cands(&names(&["a", "b"]), &[40, 75])
}

const SITES: [&str; 4] = ["x.org", "y.org", "z.org", "usual.org"];

mod dials {
    use super::*;

    fn warm(run: &mut Run<'_>, ms: u64) {
        for site in SITES {
            run.dial(site, ms);
        }
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn slow_dials_on_two_sites_count_through_a_usual_one() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 600);
        run.dial("usual.org", 45);
        assert_eq!(run.new_site(), A);
        run.dial("y.org", 600);
        run.dial("usual.org", 45);
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn only_a_slow_sample_allocates_the_record() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.reply("x.org", 60);
        run.reply("x.org", 60);
        let holds = |run: &Run<'_>| {
            let book = concord_common::sync::lock(&run.state.book);
            book.nodes.get("a").unwrap().tails.holds_spikes()
        };
        assert!(!holds(&run));
        run.dial("x.org", 600);
        assert!(holds(&run));
    }

    #[test]
    fn slow_dials_on_one_site_say_nothing_about_the_member() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        for _ in 0..3 {
            run.dial("x.org", 600);
            run.dial("x.org", 45);
        }
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn the_milder_of_the_two_is_what_the_member_is_ranked_by() {
        let members = cands(&names(&["a", "b"]), &[40, 200]);
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 900);
        run.dial("usual.org", 45);
        run.dial("y.org", 150);
        assert_eq!(run.new_site(), A);
        run.dial("usual.org", 45);
        run.dial("z.org", 900);
        assert_eq!(run.new_site(), A);
        run.dial("x.org", 900);
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn a_far_site_is_not_slow_for_being_far() {
        let members = pair();
        let mut run = Run::new(members.view());
        for ms in [400, 450] {
            for site in ["x.org", "y.org"] {
                run.dial(site, ms);
                run.dial("usual.org", 45);
            }
        }
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn a_dial_within_three_times_the_tests_is_not_slow() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 10);
        run.dial("x.org", 120);
        run.dial("usual.org", 10);
        run.dial("y.org", 120);
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn a_slow_dial_leaves_the_window_after_ten_dials() {
        for (between, expected) in [(9, B), (10, A)] {
            let members = pair();
            let mut run = Run::new(members.view());
            warm(&mut run, 45);
            run.dial("x.org", 600);
            for _ in 1..between {
                run.dial("usual.org", 45);
            }
            run.dial("y.org", 600);
            assert_eq!(run.new_site(), expected, "{between}");
        }
    }

    #[test]
    fn a_confirmed_tail_leaves_with_its_window() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 600);
        run.dial("usual.org", 45);
        run.dial("y.org", 600);
        for _ in 0..7 {
            run.dial("usual.org", 45);
        }
        assert_eq!(run.new_site(), B);
        run.dial("usual.org", 45);
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn dials_under_a_pin_move_the_window_on() {
        for (pinned, expected) in [(7, B), (8, A)] {
            let members = pair();
            let mut run = Run::new(members.view());
            warm(&mut run, 45);
            run.dial("x.org", 600);
            run.dial("usual.org", 45);
            run.dial("y.org", 600);
            assert_eq!(run.new_site(), B);
            for n in 0..pinned {
                let site = format!("pinned{n}.org");
                run.pinned(&site);
                let node = run.view.name(A).unwrap().clone();
                run.state
                    .flow(node, Arc::from(site.as_str()), false)
                    .dial_succeeded(run.now, Duration::from_millis(45));
            }
            assert_eq!(run.new_site(), expected, "{pinned}");
        }
    }

    #[test]
    fn dials_from_before_the_network_changed_leave_the_window_alone() {
        let members = pair();
        let mut run = Run::new(members.view());
        let node = run.view.name(A).unwrap().clone();
        let old: Vec<_> = (0..10)
            .map(|_| run.state.flow(node.clone(), Arc::from("old.org"), false))
            .collect();
        run.state.reset_network(run.now);
        warm(&mut run, 45);
        run.dial("x.org", 600);
        run.dial("usual.org", 45);
        run.dial("y.org", 600);
        assert_eq!(run.new_site(), B);
        for tap in &old {
            tap.dial_succeeded(run.now, Duration::from_millis(45));
        }
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn a_tail_lasts_one_interval_from_its_older_dial() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 600);
        let first = run.now;
        run.dial("usual.org", 45);
        run.now = at(run.now, 100);
        run.dial("y.org", 600);
        run.now = at(first, 298);
        assert_eq!(run.new_site(), B);
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn ejection_forgets_the_tail() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 600);
        run.dial("usual.org", 45);
        run.dial("y.org", 600);
        assert_eq!(run.new_site(), B);
        let node = run.view.name(A).unwrap().clone();
        eject(&run.state, run.now, &node);
        run.now = at(run.now, 61);
        run.state.probe_round(run.now, &[(node, true)]);
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn a_tail_belongs_to_the_members_it_was_measured_among() {
        let members = pair();
        let reloaded = pair();
        let mut run = Run::new(members.view());
        warm(&mut run, 45);
        run.dial("x.org", 600);
        run.dial("usual.org", 45);
        run.dial("y.org", 600);
        assert_eq!(run.new_site(), B);
        run.view = reloaded.view();
        assert_eq!(run.new_site(), A);
    }
}

mod replies {
    use super::*;

    fn warm(run: &mut Run<'_>) {
        for site in SITES {
            run.reply(site, 60);
        }
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn slow_first_replies_on_three_sites_rank_the_member_by_them() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run);
        run.reply("x.org", 700);
        run.reply("usual.org", 60);
        run.reply("y.org", 700);
        run.reply("usual.org", 60);
        assert_eq!(run.new_site(), A);
        run.reply("z.org", 700);
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn replies_far_from_every_site_alike_are_not_slow() {
        let members = pair();
        let mut run = Run::new(members.view());
        for site in SITES {
            run.reply(site, 500);
        }
        for site in ["x.org", "y.org", "z.org"] {
            run.reply(site, 600);
            run.reply("usual.org", 500);
        }
        assert_eq!(run.new_site(), A);
    }

    #[test]
    fn first_replies_under_a_pin_move_the_window_on() {
        for (pinned, expected) in [(4, B), (5, A)] {
            let members = pair();
            let mut run = Run::new(members.view());
            warm(&mut run);
            for site in ["x.org", "y.org", "z.org"] {
                run.reply(site, 700);
                run.reply("usual.org", 60);
            }
            assert_eq!(run.new_site(), B);
            for n in 0..pinned {
                let site = format!("pinned{n}.org");
                run.pinned(&site);
                let id = run.state.flows.fetch_add(1, Ordering::Relaxed);
                run.answer(id, &site, 60);
            }
            assert_eq!(run.new_site(), expected, "{pinned}");
        }
    }

    #[test]
    fn first_replies_from_before_the_network_changed_leave_the_window_alone() {
        let members = pair();
        let mut run = Run::new(members.view());
        let old = run.state.flows.fetch_add(10, Ordering::Relaxed);
        run.state.reset_network(run.now);
        warm(&mut run);
        for site in ["x.org", "y.org", "z.org"] {
            run.reply(site, 700);
            run.reply("usual.org", 60);
        }
        assert_eq!(run.new_site(), B);
        for id in old..old + 10 {
            run.answer(id, "old.org", 60);
        }
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn a_reply_tail_leaves_with_its_window() {
        let members = pair();
        let mut run = Run::new(members.view());
        warm(&mut run);
        for site in ["x.org", "y.org", "z.org"] {
            run.reply(site, 700);
            run.reply("usual.org", 60);
        }
        for _ in 0..4 {
            run.reply("usual.org", 60);
        }
        assert_eq!(run.new_site(), B);
        run.reply("usual.org", 60);
        assert_eq!(run.new_site(), A);
    }
}

mod tests_history {
    use super::*;

    fn health(url: &TestUrl, delays: &[u16]) -> NodeHealth {
        let health = NodeHealth::default();
        for &delay in delays {
            health.record(
                History::Configured,
                url,
                ProbeResult::Completed {
                    delay,
                    matched: true,
                },
            );
        }
        health
    }

    fn with_slow(count: usize, slow: u16) -> Vec<u16> {
        let mut delays = vec![40; 10];
        delays[10 - count..].fill(slow);
        delays
    }

    fn with_run(delays: &[u16], tolerance: u16, body: impl FnOnce(Run<'_>)) {
        let url = TestUrl::new("http://probe.test/").unwrap();
        let members = Members::for_test(&names(&["a", "b"]), &[1.0; 2]);
        let health = [health(&url, delays), health(&url, &[75; 10])];
        body(Run::new(CandidateView::from_health_within(
            &members, &health, &url, tolerance,
        )));
    }

    /// The member a new site takes once ten usual dials have outweighed the slow tests of `a` and `dial`
    /// has then reported one more, 450 ms long, through `a`.
    fn choice_after(dial: impl FnOnce(&Run<'_>, &Arc<str>)) -> usize {
        let mut choice = usize::MAX;
        with_run(&with_slow(3, 900), 0, |mut run| {
            assert_eq!(run.new_site(), B);
            let node = run.view.name(A).unwrap().clone();
            let site: Arc<str> = Arc::from("own.org");
            bind(&run, &site, &node, Some(40));
            for _ in 0..10 {
                report(&run, &node, "own.org", 45);
            }
            assert_eq!(run.new_site(), A);
            dial(&run, &node);
            choice = run.new_site();
        });
        choice
    }

    fn bind(run: &Run<'_>, site: &str, node: &Arc<str>, tests: Option<u16>) {
        concord_common::sync::lock(&run.state.book)
            .sites
            .insert(site, node, run.now)
            .select(node, run.view.learning_id(A), tests, None, 0);
    }

    fn report(run: &Run<'_>, node: &Arc<str>, site: &str, ms: u64) {
        run.state
            .flow(node.clone(), Arc::from(site), false)
            .dial_succeeded(run.now, Duration::from_millis(ms));
    }

    #[test]
    fn a_dial_under_a_pin_ends_the_run_of_usual_dials() {
        let choice = choice_after(|run, node| {
            let pin = Some(&**node);
            run.state
                .pick(run.now, Some("pinned.org"), &run.view, pin, true);
            report(run, node, "pinned.org", 450);
        });
        assert_eq!(choice, B);
    }

    #[test]
    fn a_dial_to_a_site_with_no_binding_ends_the_run_of_usual_dials() {
        let choice = choice_after(|run, node| report(run, node, "unseen.org", 450));
        assert_eq!(choice, B);
    }

    #[test]
    fn a_redial_through_a_member_the_site_is_not_bound_to_ends_the_run_of_usual_dials() {
        let choice = choice_after(|run, node| {
            bind(run, "other.org", run.view.name(B).unwrap(), Some(75));
            report(run, node, "other.org", 450);
        });
        assert_eq!(choice, B);
    }

    #[test]
    fn a_bound_dial_with_no_test_to_compare_ends_the_run_of_usual_dials() {
        let choice = choice_after(|run, node| {
            bind(run, "bare.org", node, None);
            report(run, node, "bare.org", 450);
        });
        assert_eq!(choice, B);
    }

    #[test]
    fn another_usual_dial_keeps_the_run() {
        let choice = choice_after(|run, node| report(run, node, "own.org", 45));
        assert_eq!(choice, A);
    }

    #[test]
    fn dials_from_before_the_first_test_do_not_outweigh_slow_tests() {
        let url = TestUrl::new("http://probe.test/").unwrap();
        let members = Members::for_test(&names(&["a", "b"]), &[1.0; 2]);
        let untested = [NodeHealth::default(), health(&url, &[75; 10])];
        let mut run = Run::new(CandidateView::from_health_within(
            &members, &untested, &url, 0,
        ));
        assert_eq!(run.new_site(), B);
        let node = run.view.name(A).unwrap().clone();
        let site: Arc<str> = Arc::from("early.org");
        concord_common::sync::lock(&run.state.book)
            .sites
            .insert(&site, &node, run.now)
            .select(&node, run.view.learning_id(A), None, None, 0);
        for _ in 0..10 {
            run.state
                .flow(node.clone(), site.clone(), false)
                .dial_succeeded(run.now, Duration::from_millis(450));
        }
        let tested = [health(&url, &with_slow(3, 900)), health(&url, &[75; 10])];
        run.view = CandidateView::from_health_within(&members, &tested, &url, 0);
        assert_eq!(run.new_site(), B);
    }

    fn choice(delays: &[u16], tolerance: u16) -> usize {
        let mut choice = usize::MAX;
        with_run(delays, tolerance, |mut run| choice = run.new_site());
        choice
    }

    #[test]
    fn two_slow_tests_in_ten_leave_the_median() {
        for count in 0..=2 {
            assert_eq!(choice(&with_slow(count, 900), 0), A, "{count}");
        }
    }

    #[test]
    fn three_slow_tests_in_ten_rank_the_member_by_them() {
        for count in 3..=5 {
            assert_eq!(choice(&with_slow(count, 900), 0), B, "{count}");
        }
    }

    #[test]
    fn a_member_slow_more_often_than_not_is_not_ranked_better() {
        for count in 6..=10 {
            assert_eq!(choice(&with_slow(count, 900), 0), B, "{count}");
        }
    }

    #[test]
    fn a_tail_within_three_times_the_usual_delay_leaves_the_median() {
        assert_eq!(choice(&with_slow(4, 120), 0), A);
        assert_eq!(choice(&with_slow(4, 121), 0), B);
    }

    #[test]
    fn a_tail_within_the_tolerance_leaves_the_median() {
        assert_eq!(choice(&with_slow(4, 200), 200), A);
    }

    #[test]
    fn failed_tests_are_no_part_of_the_tail() {
        assert_eq!(choice(&[40, 40, 40, 40, 40, 40, 40, 0, 0, 0], 0), A);
    }

    #[test]
    fn ten_usual_dials_outweigh_slow_tests() {
        with_run(&with_slow(3, 900), 0, |mut run| {
            let node = run.view.name(A).unwrap().clone();
            let site: Arc<str> = Arc::from("own.org");
            {
                let mut book = concord_common::sync::lock(&run.state.book);
                let members = run.view.learning_id(A);
                book.sites
                    .insert(&site, &node, run.now)
                    .select(&node, members, Some(40), None, 0);
            }
            for dials in 1..=10 {
                assert_eq!(run.new_site(), B, "{dials}");
                run.state
                    .flow(node.clone(), site.clone(), false)
                    .dial_succeeded(run.now, Duration::from_millis(45));
            }
            assert_eq!(run.new_site(), A);
            run.state
                .flow(node, site, false)
                .dial_succeeded(run.now, Duration::from_millis(600));
            assert_eq!(run.new_site(), B);
        });
    }
}

mod trials {
    use super::super::latency::Trial;
    use super::*;

    const SLOW: u64 = 300;

    fn members() -> TestCands {
        cands(&names(&["a", "b"]), &[200, 75])
    }

    fn on_trial(run: &Run<'_>, site: &str, trial: Trial) {
        let node = run.view.name(B).unwrap().clone();
        concord_common::sync::lock(&run.state.book)
            .sites
            .insert(site, &node, run.now)
            .select(&node, run.view.learning_id(B), Some(75), Some(trial), 0);
    }

    fn dial(run: &Run<'_>, site: &str, ms: u64) {
        let node = run.view.name(B).unwrap().clone();
        run.state
            .flow(node, Arc::from(site), false)
            .dial_succeeded(run.now, Duration::from_millis(ms));
    }

    fn reply(run: &Run<'_>, site: &str, ms: u64) {
        let node = run.view.name(B).unwrap().clone();
        let site: Arc<str> = Arc::from(site);
        let elapsed = Duration::from_millis(ms);
        let flow = FlowRef {
            id: run.state.flows.fetch_add(1, Ordering::Relaxed),
            node: &node,
            site: &site,
            tls: true,
            upload_at: Some(run.now),
        };
        run.state.flow_uploaded(&flow, run.now);
        run.state
            .flow_answered(&flow, run.now.after(elapsed), Some(elapsed));
    }

    #[test]
    fn dials_slow_against_the_member_a_trial_left_say_nothing_about_the_one_on_trial() {
        let members = members();
        let mut run = Run::new(members.view());
        assert_eq!(run.new_site(), B);
        let trial = Trial::from_slow_dials(Duration::from_millis(50));
        for site in ["x.org", "y.org"] {
            on_trial(&run, site, trial);
        }
        run.pick("usual.org");
        dial(&run, "x.org", SLOW);
        dial(&run, "usual.org", 80);
        dial(&run, "y.org", SLOW);
        dial(&run, "usual.org", 80);
        assert_eq!(run.new_site(), B);
    }

    #[test]
    fn replies_slow_against_the_member_a_trial_left_say_nothing_about_the_one_on_trial() {
        let members = members();
        let mut run = Run::new(members.view());
        assert_eq!(run.new_site(), B);
        let trial = Trial::from_slow_replies(Duration::from_millis(50));
        for site in ["x.org", "y.org", "z.org"] {
            on_trial(&run, site, trial);
            reply(&run, site, SLOW);
        }
        assert_eq!(run.new_site(), B);
    }
}
