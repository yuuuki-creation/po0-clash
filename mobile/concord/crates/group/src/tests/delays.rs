use super::key;
use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::*;
use crate::{DelayTarget, StatusRanges};

const CONFIG: &str = "proxies:
  - {name: a, type: direct}
  - {name: b, type: direct}
";

fn url_test(extra: &str) -> String {
    format!(
        "{CONFIG}proxy-groups:\n  - {{name: u, type: url-test, proxies: [a, b], url: '{TEST_URL}', interval: 60{extra}}}\n"
    )
}

fn connects(rig: &Rig, name: &str) -> usize {
    rig.book.get(name).connects.load(Ordering::SeqCst)
}

#[tokio::test(start_paused = true)]
async fn a_delay_is_the_virtual_time_the_node_took_and_goes_out_as_an_event() {
    let rig = Rig::new(CONFIG);
    rig.book.get("a").set_delay(120);
    assert_eq!(rig.test("a").await, 120);
    assert_eq!(
        rig.events.delays(),
        [("a".to_string(), TEST_URL.to_string(), 120)]
    );
    let node = rig.out.node("a").unwrap();
    assert_eq!(node.health().last_delay_for(&key(TEST_URL)), 120);
}

#[tokio::test(start_paused = true)]
async fn an_instant_answer_counts_as_one_millisecond() {
    let rig = Rig::new(CONFIG);
    rig.book.get("a").set_delay(0);
    assert_eq!(rig.test("a").await, 1);
}

#[tokio::test(start_paused = true)]
async fn a_timeout_is_minus_one_and_a_failure_minus_two() {
    let rig = Rig::new(CONFIG);
    rig.book.get("a").set_delay(10_000);
    let slow = rig
        .out
        .test_delay("a", key(TEST_URL), Duration::from_secs(2))
        .await;
    assert_eq!(slow.value, -1);
    rig.book.get("b").fail.store(true, Ordering::SeqCst);
    assert_eq!(rig.test("b").await, -2);
    assert!(
        !rig.out
            .node("b")
            .unwrap()
            .health()
            .alive_for(&key(TEST_URL))
    );
}

#[tokio::test(start_paused = true)]
async fn a_dial_error_at_the_probe_deadline_is_a_timeout() {
    let rig = Rig::new(CONFIG);
    let node = rig.book.get("a");
    node.fail.store(true, Ordering::SeqCst);
    node.set_delay(500);
    for (budget, expected) in [(8000, -2), (500, -1)] {
        let result = rig
            .out
            .test_delay("a", key(TEST_URL), Duration::from_millis(budget))
            .await;
        assert_eq!(result.value, expected);
        assert_eq!(rig.events.delays().last().unwrap().2, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unknown_node_fails_at_once_with_no_event() {
    let rig = Rig::new(CONFIG);
    let result = rig
        .out
        .test_delay("nope", key(TEST_URL), Duration::from_secs(5))
        .await;
    assert_eq!(result.value, -2);
    assert_eq!(result.url, TEST_URL);
    assert!(rig.events.delays().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_longest_configured_timeout_beats_the_requested_one() {
    let rig = Rig::new(&url_test(", timeout: 8000"));
    rig.book.get("a").set_delay(6_000);
    let result = rig
        .out
        .test_delay("a", key(TEST_URL), Duration::from_secs(2))
        .await;
    assert_eq!(result.value, 6_000);
}

#[tokio::test(start_paused = true)]
async fn the_probe_carries_gos_default_headers() {
    let rig = Rig::new(CONFIG);
    rig.test("a").await;
    let request = lock(&rig.book.get("a").last_request).to_lowercase();
    assert!(request.starts_with("head "), "{request}");
    assert!(
        request.contains("\r\nuser-agent: go-http-client/1.1\r\n"),
        "{request}"
    );
    assert!(!request.contains("accept-encoding"), "{request}");
}

#[tokio::test(start_paused = true)]
async fn unified_delay_times_the_second_request_on_the_same_connection() {
    let rig = Rig::new(CONFIG);
    rig.test("a").await;
    assert_eq!(rig.book.get("a").requests.load(Ordering::SeqCst), 1);
    rig.defaults.unified.store(true, Ordering::SeqCst);
    rig.test("a").await;
    assert_eq!(rig.book.get("a").requests.load(Ordering::SeqCst), 3);
    assert_eq!(connects(&rig, "a"), 2);
}

#[tokio::test(start_paused = true)]
async fn a_failed_second_probe_reports_the_configured_url() {
    use tracing::instrument::WithSubscriber as _;

    let url = "http://user:secret@probe.test:8080/token?key=value#fragment";
    let rig = Rig::new(&url_test("").replace(TEST_URL, url));
    rig.defaults.unified.store(true, Ordering::SeqCst);
    // Switching protocols ends HTTP on this connection after the first response.
    rig.book.get("a").status.store(101, Ordering::SeqCst);
    let configured = rig.out.group("u").unwrap().url().clone();
    let warnings = super::providers::WarnCapture::default();
    let result = rig
        .out
        .test_delay("a", configured, Duration::from_secs(5))
        .with_subscriber(warnings.clone())
        .await;
    assert_eq!(result.url, url);
    assert!(result.value > 0);
    let log = warnings.messages().join("\n");
    assert!(
        log.contains(&format!("second response from {url}:")),
        "{log}"
    );
}

#[tokio::test(start_paused = true)]
async fn an_unexpected_status_leaves_the_node_dead_for_that_url_only() {
    let rig = Rig::new(CONFIG);
    rig.book.get("a").status.store(500, Ordering::SeqCst);
    let node = rig.out.node("a").unwrap();
    let expected = StatusRanges::parse("200-299").unwrap();
    rig.out
        .url_test_node(
            &node,
            &crate::TestUrl::new(TEST_URL).unwrap(),
            &expected,
            Duration::from_secs(5),
            crate::health::History::Configured,
        )
        .await;
    assert!(!node.health().alive_for(&key(TEST_URL)));
    assert!(node.health().alive_for(&key("http://other.test/")));
}

#[tokio::test(start_paused = true)]
async fn single_tests_are_not_queued_behind_each_other() {
    let rig = Rig::new(CONFIG);
    rig.book.get("a").set_delay(3_000);
    let handles: Vec<_> = (0..64)
        .map(|_| {
            let out = rig.out.clone();
            tokio::spawn(async move {
                out.test_delay("a", key(TEST_URL), Duration::from_secs(10))
                    .await
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(connects(&rig, "a"), 64);
    for handle in handles {
        assert_eq!(handle.await.unwrap().value, 3_000);
    }
}

#[tokio::test(start_paused = true)]
async fn a_round_tests_every_member_and_shares_the_result_for_a_second() {
    let rig = Rig::new(&url_test(""));
    let group = rig.out.group("u").unwrap();
    let check = group.checks().next().unwrap().clone();
    check.check(&rig.out).await;
    assert_eq!((connects(&rig, "a"), connects(&rig, "b")), (1, 1));
    check.check(&rig.out).await;
    assert_eq!(connects(&rig, "a"), 1);
    tokio::time::sleep(Duration::from_secs(2)).await;
    check.check(&rig.out).await;
    assert_eq!(connects(&rig, "a"), 2);
}

#[tokio::test(start_paused = true)]
async fn a_lazy_schedule_sleeps_until_a_flow_touches_it() {
    let rig = Rig::new(&url_test(", lazy: true"));
    let (stop, answered) = (CancellationToken::new(), CancellationToken::new());
    answered.cancel();
    rig.out.start_background(stop.clone(), answered);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(connects(&rig, "a"), 1);
    let flow = Rig::flow("example.com");
    rig.out.resolve("u", &flow, None, Touch::No);
    tokio::time::sleep(Duration::from_secs(121)).await;
    assert_eq!(connects(&rig, "a"), 1);
    rig.out.resolve("u", &flow, None, Touch::Yes);
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert_eq!(connects(&rig, "a"), 2);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_schedule_s_task_ends_when_the_config_or_the_engine_stops() {
    for engine_stops in [false, true] {
        let (tasks, tracker, engine_stop) = tracked();
        let rig = Rig::tracked(&url_test(""), tasks);
        let (stop, answered) = (CancellationToken::new(), CancellationToken::new());
        answered.cancel();
        rig.out.start_background(stop.clone(), answered);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(connects(&rig, "a"), 1);
        assert!(!tracker.is_empty());
        if engine_stops {
            engine_stop.cancel();
        } else {
            stop.cancel();
        }
        assert!(
            ended_within(&tracker, Duration::from_secs(1)).await,
            "{engine_stops}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn groups_sharing_an_extra_url_keep_their_own_capture_numbers() {
    let extra = "http://extra-captures.test/204";
    let rig = Rig::new(&format!(
        "proxy-providers:\n  p:\n    type: inline\n    payload:\n\
         \x20     - {{name: aa, type: direct}}\n\
         \x20     - {{name: bb, type: direct}}\n\
         \x20     - {{name: ab, type: direct}}\n\
         proxy-groups:\n\
         \x20 - {{name: ga, type: url-test, use: [p], url: '{extra}', filter: '^(a)\\1$'}}\n\
         \x20 - {{name: gb, type: url-test, use: [p], url: '{extra}', filter: '^(b)\\1$'}}\n"
    ));
    let check = rig.out.provider("p").unwrap().check().clone();
    check.check(&rig.out).await;
    let mut probed: Vec<String> = rig
        .events
        .delays()
        .into_iter()
        .filter(|(_, url, _)| url == extra)
        .map(|(name, _, _)| name)
        .collect();
    probed.sort_unstable();
    assert_eq!(probed, ["aa", "bb"]);
}

#[tokio::test(start_paused = true)]
async fn extra_url_round_isolates_group_filters_without_flag_leak() {
    let yaml = format!(
        "proxies:\n\
         \x20 - {{name: HK-1, type: direct}}\n\
         \x20 - {{name: JP-1, type: direct}}\n\
         \x20 - {{name: jp-2, type: direct}}\n\
         \x20 - {{name: US-1, type: direct}}\n\
         proxy-groups:\n\
         \x20 - {{name: u, type: url-test, proxies: [HK-1, JP-1, jp-2, US-1], url: '{TEST_URL}', interval: 60}}\n"
    );
    let rig = Rig::new(&yaml);
    let check = rig.out.group("u").unwrap().checks().next().unwrap().clone();
    let extra_url = "http://extra-flags.test/204";
    check.register_extra(&key(extra_url), &StatusRanges::default(), "(?i)hk", 60);
    check.register_extra(&key(extra_url), &StatusRanges::default(), "JP", 60);
    check.check(&rig.out).await;
    let probed: Vec<String> = rig
        .events
        .delays()
        .into_iter()
        .filter(|(_, url, _)| url == extra_url)
        .map(|(name, _, _)| name)
        .collect();
    assert!(
        probed.iter().any(|n| n == "HK-1") && probed.iter().any(|n| n == "JP-1"),
        "{probed:?}"
    );
    assert!(
        !probed.iter().any(|n| n == "jp-2") && !probed.iter().any(|n| n == "US-1"),
        "inline (?i) must not leak into sibling group filter: {probed:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_callers_timeout_gives_way_only_to_the_config_of_the_node_itself() {
    let rig = Rig::new(
        "proxy-providers:
  a: {type: inline, payload: [{name: n, type: direct}]}
  b:
    type: inline
    health-check: {enable: true, url: 'http://probe.test/generate_204', timeout: 9000}
    payload: [{name: n, type: direct}, {name: only, type: direct}]
proxy-groups:
  - {name: A, type: select, use: [a]}
  - {name: B, type: select, use: [b]}
",
    );
    rig.book.get("n").set_delay(3000);
    let expected = StatusRanges::default();
    rig.book.get("only").set_delay(3000);
    let member = |group: &str| rig.out.group_targets(group).remove(0).1;
    let of_b = rig.out.provider_target("b", "n").unwrap();
    for (case, target, name, answered) in [
        ("member of a", member("A"), "n", false),
        ("provider b", of_b, "n", false),
        ("named", DelayTarget::Named, "n", false),
        ("member of b", member("B"), "n", true),
        (
            "named with its own config",
            DelayTarget::Named,
            "only",
            true,
        ),
        ("direct", DelayTarget::Direct, "only", false),
    ] {
        let tested = crate::DelayTest::new(
            Some(rig.out.clone()),
            key(TEST_URL),
            expected.clone(),
            Duration::from_secs(2),
        )
        .run(&target, name)
        .await;
        assert_eq!(tested.value > 0, answered, "{case}: {tested:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_checked_url_tested_by_hand_first_outlives_asked_ones() {
    let rig = Rig::new(
        "proxy-providers:
  a:
    type: inline
    health-check: {enable: true, url: 'http://probe.test/generate_204'}
    payload: [{name: n, type: direct}]
",
    );
    for i in 0..20 {
        let url = if i == 0 {
            TEST_URL.to_string()
        } else {
            format!("http://asked{i}.test/")
        };
        rig.out
            .test_delay("n", key(&url), Duration::from_secs(2))
            .await;
    }
    let node = rig.out.node("n").unwrap();
    assert!(
        node.health()
            .snapshot()
            .extra
            .iter()
            .any(|entry| entry.url == TEST_URL && !entry.history.is_empty())
    );
}

#[tokio::test(start_paused = true)]
async fn spellings_of_a_url_share_the_history_the_group_reads() {
    let rig = Rig::new(&format!(
        "{CONFIG}proxy-groups:
  - {{name: G, type: url-test, proxies: [a, b], url: '  {TEST_URL}  ', lazy: true}}
"
    ));
    rig.book.get("a").set_delay(120);
    rig.book.get("b").set_delay(20);
    let group = rig.out.group("G").unwrap();
    assert_eq!(&**group.url(), TEST_URL);
    for name in ["a", "b"] {
        for url in [TEST_URL, &format!(" {TEST_URL}\t")] {
            assert!(
                rig.out
                    .test_delay(name, key(url), Duration::from_secs(2))
                    .await
                    .value
                    > 0
            );
        }
    }
    assert_eq!(group.now(&Rig::flow("example.com")), "b");
    let node = rig.out.node("b").unwrap();
    let keys = node.health().snapshot().extra;
    let keys: Vec<_> = keys
        .iter()
        .map(|key| (key.url.as_str(), key.history.len()))
        .collect();
    assert_eq!(keys, [(TEST_URL, 2)]);
}

#[tokio::test(start_paused = true)]
async fn blank_group_url_inherits_the_provider_history_like_an_omitted_url() {
    let rig = Rig::new(&format!(
        "proxy-providers:
  p:
    type: inline
    health-check: {{enable: true, url: '  {TEST_URL}  '}}
    payload: [{{name: a, type: direct}}, {{name: b, type: direct}}]
proxy-groups:
  - {{name: omitted, type: url-test, use: [p]}}
  - {{name: blank, type: url-test, use: [p], url: '   '}}
"
    ));
    rig.book.get("a").set_delay(120);
    rig.book.get("b").set_delay(20);
    rig.out.provider("p").unwrap().health_check(&rig.out).await;
    for name in ["omitted", "blank"] {
        let group = rig.out.group(name).unwrap();
        assert_eq!(&**group.url(), TEST_URL, "{name}");
        assert_eq!(group.now(&Rig::flow("example.com")), "b", "{name}");
    }
    let node = rig.out.node("b").unwrap();
    let keys = node.health().snapshot().extra;
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].url, TEST_URL);
    assert_eq!(keys[0].history.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_node_an_extra_url_filters_out_keeps_it_as_an_asked_one() {
    let rig = Rig::new(
        "proxy-providers:
  a:
    type: inline
    health-check: {enable: true, url: 'http://probe.test/generate_204'}
    payload: [{name: in, type: direct}, {name: out, type: direct}]
proxy-groups:
  - {name: G, type: url-test, use: [a], filter: '^in$', url: 'http://extra.test/', lazy: true}
",
    );
    for (name, kept) in [("in", true), ("out", false)] {
        for i in 0..20 {
            let url = match i {
                0 => "http://extra.test/".to_string(),
                _ => format!("http://asked{i}.test/"),
            };
            rig.out
                .test_delay(name, key(&url), Duration::from_secs(2))
                .await;
        }
        let node = rig.out.node(name).unwrap();
        let snapshot = node.health().snapshot();
        let history = snapshot
            .extra
            .iter()
            .find(|entry| entry.url == "http://extra.test/")
            .map(|entry| entry.history.as_slice())
            .unwrap_or_default();
        assert_eq!(!history.is_empty(), kept, "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn delay_tests_of_ever_new_urls_do_not_grow_a_node() {
    let rig = Rig::new(CONFIG);
    for i in 0..40 {
        let url = format!("http://asked{i}.test/");
        rig.out
            .test_delay("a", key(&url), Duration::from_secs(2))
            .await;
    }
    let node = rig.out.node("a").unwrap();
    assert!(node.health().snapshot().extra.len() < 20);
}
