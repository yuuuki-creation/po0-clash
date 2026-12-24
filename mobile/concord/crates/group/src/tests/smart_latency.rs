use super::*;
use crate::FlowEnd;
use crate::health::History;
use tokio::time::advance;

fn group(options: &str) -> Rig {
    let rig = Rig::new(&format!(
        "proxies:
  - {{name: a, type: direct}}
  - {{name: b, type: direct}}
  - {{name: c, type: direct}}
proxy-groups:
  - {{name: s, type: smart, proxies: [a, b, c], url: '{TEST_URL}'{options}}}"
    ));
    probes(&rig, [20, 60, 100]);
    rig
}

fn probes(rig: &Rig, delays: [u16; 3]) {
    for (name, delay) in ["a", "b", "c"].into_iter().zip(delays) {
        rig.out.node(name).unwrap().health().record(
            History::Configured,
            &key(TEST_URL),
            completed(delay),
        );
    }
}

fn route(rig: &Rig, site: &str) -> Box<[Arc<str>]> {
    let Resolved::Route { chain, .. } = rig.out.resolve("s", &Rig::flow(site), None, Touch::Yes)
    else {
        panic!("no route");
    };
    chain
}

fn preview(rig: &Rig, site: &str) -> String {
    rig.out.group("s").unwrap().now(&Rig::flow(site))
}

async fn dial(rig: &Rig, site: &str, ms: u64) -> Box<[Arc<str>]> {
    let chain = route(rig, site);
    let tap = rig.out.smart_flow(&chain, &Arc::from(site)).unwrap();
    let elapsed = Duration::from_millis(ms);
    advance(elapsed).await;
    rig.out.smart_dial_succeeded(&chain, Some(&tap), elapsed);
    chain
}

async fn reply(rig: &Rig, site: &str, ms: u64) -> String {
    let chain = route(rig, site);
    let flow = rig
        .out
        .smart_flow(&chain, &Arc::from(site))
        .unwrap()
        .with_tls(true);
    flow.on_upload();
    advance(Duration::from_millis(ms)).await;
    flow.on_download();
    flow.finish(FlowEnd {
        download: 1,
        remote_first: None,
        cancelled: false,
        remote_failed: None,
    });
    chain[0].to_string()
}

#[tokio::test(start_paused = true)]
async fn slow_dials_need_two_sites_and_expire_after_an_interval() {
    let rig = group(", interval: 30");
    for ms in [600, 600, 600] {
        dial(&rig, "x.org", ms).await;
        assert_eq!(preview(&rig, "fresh.org"), "a");
    }
    let chain = dial(&rig, "y.org", 400).await;
    assert_eq!(preview(&rig, "fresh.org"), "b");
    assert_eq!(rig.leaf_at("s", "fresh.org"), "b");
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    let meta = Rig::flow("other.org");
    let (_, member) = rig
        .out
        .smart_retry(&chain, &meta, None, &[Arc::from("b")])
        .unwrap();
    assert_eq!(&*member, "c");
    advance(Duration::from_secs(29)).await;
    assert_eq!(rig.out.smart_due(), Some(Duration::from_secs(1)));
    advance(Duration::from_millis(999)).await;
    assert_eq!(preview(&rig, "another.org"), "b");
    advance(Duration::from_millis(1)).await;
    assert_eq!(preview(&rig, "another.org"), "a");
    assert_eq!(rig.out.smart_due(), None);
}

#[tokio::test(start_paused = true)]
async fn a_normal_dial_clears_the_correction_without_clearing_the_budget() {
    let rig = group("");
    dial(&rig, "x.org", 600).await;
    dial(&rig, "y.org", 600).await;
    assert_eq!(rig.leaf_at("s", "fresh.org"), "b");
    let on_a = dial(&rig, "x.org", 20).await;
    assert_eq!(&*on_a[0], "a");
    assert_eq!(rig.leaf_at("s", "another.org"), "a");
    assert!(
        rig.out
            .smart_attempt_budget(&on_a, &Rig::flow("x.org"), None, &on_a[..1])
            .is_some()
    );
}

#[tokio::test(start_paused = true)]
async fn a_site_moves_only_on_repeated_slow_replies_and_stops_if_both_are_slow() {
    let rig = group("");
    assert_eq!(reply(&rig, "x.org", 50).await, "a");
    for ms in [900, 50, 100, 100, 150, 150, 900] {
        assert_eq!(reply(&rig, "x.org", ms).await, "a");
        assert_eq!(preview(&rig, "x.org"), "a");
    }
    assert_eq!(reply(&rig, "x.org", 900).await, "a");
    for _ in 0..3 {
        assert_eq!(preview(&rig, "x.org"), "b");
    }
    assert_eq!(preview(&rig, "y.org"), "a");
    assert_eq!(reply(&rig, "x.org", 200).await, "b");
    for _ in 0..120 {
        advance(Duration::from_secs(60)).await;
        assert_eq!(reply(&rig, "x.org", 900).await, "b");
        assert_eq!(rig.leaf_at("s", "y.org"), "a");
    }
}

#[tokio::test(start_paused = true)]
async fn a_site_can_leave_a_slow_dial_without_moving_the_group() {
    let rig = group("");
    for ms in [50, 600, 600] {
        assert_eq!(&*dial(&rig, "x.org", ms).await[0], "a");
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
    assert_eq!(rig.leaf_at("s", "y.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn an_override_wins_even_when_the_site_and_default_would_leave_it() {
    let rig = group("");
    for ms in [50, 900, 900] {
        reply(&rig, "x.org", ms).await;
    }
    dial(&rig, "y.org", 600).await;
    dial(&rig, "z.org", 600).await;
    rig.out.select("s", "a").await.unwrap();
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    assert_eq!(rig.leaf_at("s", "fresh.org"), "a");
    assert_eq!(rig.out.smart_due(), None);
    rig.out.select("s", "").await.unwrap();
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
    assert_eq!(rig.leaf_at("s", "fresh.org"), "b");
}

#[tokio::test(start_paused = true)]
async fn slow_dials_are_consecutive_within_one_round_and_use_the_lower_time() {
    let rig = group(", interval: 5, policy-priority: '^a$:2'");
    for (site, ms) in [
        ("x.org", 600),
        ("y.org", 60),
        ("z.org", 600),
        ("z.org", 600),
        ("y.org", 120),
        ("x.org", 600),
    ] {
        dial(&rig, site, ms).await;
        assert_eq!(preview(&rig, "fresh.org"), "a");
    }
    advance(Duration::from_secs(5)).await;
    dial(&rig, "z.org", 600).await;
    assert_eq!(preview(&rig, "fresh.org"), "a");
    dial(&rig, "x.org", 600).await;
    assert_eq!(preview(&rig, "fresh.org"), "b");
    advance(Duration::from_secs(3)).await;
    dial(&rig, "x.org", 600).await;
    advance(Duration::from_millis(1400)).await;
    assert_eq!(preview(&rig, "fresh.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn tolerance_applies_to_the_reference_and_to_the_competing_score() {
    let rig = group(", tolerance: 80");
    for (site, ms) in [("x.org", 800), ("y.org", 100), ("z.org", 800)] {
        dial(&rig, site, ms).await;
        assert_eq!(preview(&rig, "fresh.org"), "a");
        assert_eq!(rig.out.smart_due(), None);
    }
    for ms in [10, 90, 90, 140, 140, 141] {
        reply(&rig, "tls.org", ms).await;
        assert_eq!(preview(&rig, "tls.org"), "a");
    }
    reply(&rig, "tls.org", 141).await;
    assert_eq!(rig.leaf_at("s", "tls.org"), "b");
    dial(&rig, "x.org", 800).await;
    assert_eq!(preview(&rig, "fresh.org"), "b");
}

#[tokio::test(start_paused = true)]
async fn a_trial_must_beat_the_shorter_slow_time_after_applying_priority() {
    let rig = group(", policy-priority: '^a$:3'");
    for ms in [50, 180, 180, 181] {
        reply(&rig, "x.org", ms).await;
        assert_eq!(preview(&rig, "x.org"), "a");
    }
    reply(&rig, "x.org", 181).await;
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
}

#[tokio::test(start_paused = true)]
async fn a_preview_does_not_commit_a_trial_and_a_fast_trial_can_learn_again() {
    let rig = group("");
    let chain = route(&rig, "x.org");
    for ms in [50, 900, 900] {
        reply(&rig, "x.org", ms).await;
    }
    assert_eq!(preview(&rig, "x.org"), "b");
    let tap = rig
        .out
        .smart_flow(&chain, &Arc::from("x.org"))
        .unwrap()
        .with_tls(true);
    tap.on_upload();
    advance(Duration::from_millis(50)).await;
    tap.on_download();
    for ms in [900, 900] {
        assert_eq!(reply(&rig, "x.org", ms).await, "a");
    }
    for ms in [900, 900, 80, 900, 900] {
        dial(&rig, "x.org", 20).await;
        assert_eq!(reply(&rig, "x.org", ms).await, "b");
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn no_third_choice_or_unscored_trial_and_a_hard_failure_can_end_a_trial() {
    let rig = group("");
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    let refused = io::Error::from(concord_common::CoreError::TargetRefused("refused".into()));
    rig.out.smart_dial_failed(
        rig.out.network_epoch(),
        &[Arc::from("b"), Arc::from("s")],
        Some("x.org"),
        &refused,
        Duration::from_millis(1),
        true,
    );
    for site in ["x.org", "y.org"] {
        for ms in [50, 900, 900] {
            reply(&rig, site, ms).await;
        }
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    let chain = route(&rig, "y.org");
    assert_eq!(&*chain[0], "b");
    rig.out.smart_dial_failed(
        rig.out.network_epoch(),
        &chain,
        Some("y.org"),
        &refused,
        Duration::from_millis(1),
        true,
    );
    assert_eq!(rig.leaf_at("s", "y.org"), "a");

    let unknown = Rig::new(
        "proxies: [{name: a, type: direct}, {name: b, type: direct}]
proxy-groups: [{name: s, type: smart, proxies: [a, b]}]",
    );
    for ms in [20, 600, 600] {
        reply(&unknown, "x.org", ms).await;
    }
    assert_eq!(unknown.leaf_at("s", "x.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn udp_uses_the_corrected_default_without_a_site_or_a_reply_sample() {
    let rig = group("");
    let mut udp = Rig::flow("x.org");
    udp.network = Network::Udp;
    let winner = || rig.out.group("s").unwrap().now(&udp);
    for ms in [50, 900, 900] {
        reply(&rig, "x.org", ms).await;
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
    assert_eq!(winner(), "a");
    dial(&rig, "y.org", 600).await;
    dial(&rig, "z.org", 600).await;
    assert_eq!(winner(), "b");
    assert_eq!(rig.leaf_at("s", "y.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn only_a_measured_tls_first_byte_counts_regardless_of_transfer_size() {
    let rig = group("");
    reply(&rig, "x.org", 50).await;
    for (tls, upload, download, bytes) in [
        (true, true, true, 1),
        (true, true, true, 1_000_000),
        (true, false, true, 100),
        (true, true, false, 100),
        (false, true, true, 1_000_000),
        (true, true, false, 0),
    ] {
        for _ in 0..2 {
            let chain = route(&rig, "x.org");
            let tap = rig
                .out
                .smart_flow(&chain, &Arc::from("x.org"))
                .unwrap()
                .with_tls(tls);
            if upload {
                tap.on_upload();
            }
            let slow_transfer = tls && upload && download;
            advance(Duration::from_millis(if slow_transfer { 50 } else { 900 })).await;
            if download {
                tap.on_download();
            }
            if slow_transfer {
                advance(Duration::from_millis(if bytes == 1 { 200 } else { 8000 })).await;
                tap.on_download();
            }
            tap.finish(FlowEnd {
                download: bytes,
                remote_first: None,
                cancelled: bytes == 0,
                remote_failed: None,
            });
            assert_eq!(rig.leaf_at("s", "x.org"), "a");
        }
    }
    for _ in 0..2 {
        reply(&rig, "x.org", 900).await;
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
}

#[tokio::test(start_paused = true)]
async fn replacing_a_namesake_discards_slow_dials_and_late_answers() {
    let rig = Rig::new(&format!(
        "proxy-providers:
  p:
    type: http
    url: 'http://provider.test/p.yaml'
    path: 'p.yaml'
    payload:
      - {{name: a, type: direct}}
      - {{name: b, type: direct}}
      - {{name: c, type: direct}}
proxy-groups:
  - {{name: s, type: smart, use: [p], url: '{TEST_URL}'}}"
    ));
    probes(&rig, [20, 60, 100]);
    let old = route(&rig, "x.org");
    let site = Arc::from("x.org");
    let late = rig.out.smart_flow(&old, &site).unwrap().with_tls(true);
    for ms in [50, 900, 900] {
        reply(&rig, "x.org", ms).await;
    }
    late.on_upload();
    dial(&rig, "y.org", 600).await;
    dial(&rig, "z.org", 600).await;
    assert_eq!(preview(&rig, "new.org"), "b");
    assert_eq!(preview(&rig, "x.org"), "b");
    let provider = rig.out.provider("p").unwrap();
    provider
        .side_load(
            b"proxies:
  - {name: b, type: direct}
  - {name: a, type: socks5, server: 192.0.2.1, port: 1080}
  - {name: c, type: direct}",
        )
        .await
        .unwrap();
    probes(&rig, [20, 60, 100]);
    assert_eq!(preview(&rig, "new.org"), "a");
    assert_eq!(preview(&rig, "x.org"), "a");
    let new = route(&rig, "x.org");
    assert!(!Arc::ptr_eq(&old[0], &new[0]));
    reply(&rig, "x.org", 50).await;
    late.on_download();
    reply(&rig, "x.org", 900).await;
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    let old_chain = rig.out.smart_flow(&old, &site).unwrap();
    rig.out
        .smart_dial_succeeded(&old, Some(&old_chain), Duration::from_millis(600));
    dial(&rig, "y.org", 600).await;
    assert_eq!(preview(&rig, "new.org"), "a");
    provider
        .side_load(
            b"proxies:
  - {name: c, type: direct}
  - {name: b, type: direct}",
        )
        .await
        .unwrap();
    for (name, ms) in [("b", 60), ("c", 40)] {
        rig.out.node(name).unwrap().health().record(
            History::Configured,
            &key(TEST_URL),
            completed(ms),
        );
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "c");
}

#[tokio::test(start_paused = true)]
async fn a_trial_has_no_memory_past_the_original_window_even_if_the_site_is_renewed() {
    let rig = group("");
    reply(&rig, "x.org", 50).await;
    advance(Duration::from_secs(3597)).await;
    reply(&rig, "x.org", 900).await;
    advance(Duration::from_secs(3)).await;
    reply(&rig, "x.org", 900).await;
    assert_eq!(rig.leaf_at("s", "x.org"), "a");
    for ms in [50, 900, 900] {
        reply(&rig, "x.org", ms).await;
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
}

#[tokio::test(start_paused = true)]
async fn namesakes_in_two_providers_do_not_disable_learning_on_other_members() {
    let rig = Rig::new(&format!(
        "proxy-providers:
  east:
    type: inline
    payload: [{{name: a, type: direct}}, {{name: shared, type: direct}}]
  west:
    type: inline
    payload: [{{name: b, type: direct}}, {{name: shared, type: direct}}]
proxy-groups:
  - {{name: s, type: smart, use: [east, west], url: '{TEST_URL}'}}"
    ));
    let members = rig.out.group("s").unwrap().members();
    assert_eq!(members.nodes().len(), 4);
    assert!(!members.has_unique_names());
    for (node, ms) in members.nodes().iter().zip([20, 230, 60, 240]) {
        node.health()
            .record(History::Configured, &key(TEST_URL), completed(ms));
    }
    for ms in [50, 900, 900] {
        assert_eq!(reply(&rig, "x.org", ms).await, "a");
    }
    assert_eq!(rig.leaf_at("s", "x.org"), "b");
    dial(&rig, "y.org", 600).await;
    dial(&rig, "z.org", 600).await;
    assert_eq!(rig.leaf_at("s", "fresh.org"), "b");

    for (node, ms) in members.nodes().iter().zip([120, 10, 60, 200]) {
        for _ in 0..10 {
            node.health()
                .record(History::Configured, &key(TEST_URL), completed(ms));
        }
    }
    for ms in [50, 900, 900] {
        assert_eq!(reply(&rig, "pair.org", ms).await, "shared");
    }
    assert_eq!(rig.leaf_at("s", "pair.org"), "shared");
}
