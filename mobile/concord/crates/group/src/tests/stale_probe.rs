use std::future::Future;
use std::sync::atomic::Ordering;

use super::*;
use crate::smart::{Actions, Arbitrate, run};

const OLD: u64 = 400;
const NEW: u64 = 20;

fn group(kind: &str) -> String {
    format!(
        "proxies:
  - {{name: a, type: direct}}
  - {{name: b, type: direct}}
proxy-groups:
  - {{name: g, type: {kind}, proxies: [a, b], url: '{TEST_URL}', interval: 300}}
"
    )
}

fn history(rig: &Rig, node: &str) -> Vec<u16> {
    let snapshot = rig.out.node(node).unwrap().health().snapshot();
    snapshot
        .extra
        .iter()
        .filter(|url| url.url == TEST_URL)
        .flat_map(|url| url.history.iter().map(|record| record.delay))
        .collect()
}

fn delay_events(rig: &Rig, node: &str) -> Vec<i32> {
    let events = rig.events.delays().into_iter();
    events
        .filter(|(name, ..)| name == node)
        .map(|(.., value)| value)
        .collect()
}

/// Lets `a`'s next probe get under way at `OLD`, then changes the network and makes `a` answer at `NEW`.
async fn change_network_mid_probe(rig: &Rig) {
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(rig.book.get("a").connects.load(Ordering::SeqCst), 1);
    rig.book.get("a").set_delay(NEW);
    rig.out.network_changed();
}

fn slow_rig(config: &str) -> Rig {
    let rig = Rig::new(config);
    rig.book.get("a").set_delay(OLD);
    rig.book.get("b").set_delay(100);
    rig
}

async fn outlast_old_probe() {
    tokio::time::sleep(Duration::from_millis(2 * OLD)).await;
}

#[tokio::test(start_paused = true)]
async fn a_manual_test_that_outlives_a_network_change_does_not_bind_a_site_elsewhere() {
    let rig = slow_rig(&group("smart"));
    let out = rig.out.clone();
    let old = tokio::spawn(async move {
        out.test_delay("a", key(TEST_URL), Duration::from_secs(5))
            .await
    });
    change_network_mid_probe(&rig).await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        history(&rig, "a"),
        [20],
        "the new network's round ran first"
    );
    assert_eq!(history(&rig, "b"), [100]);

    assert_eq!(old.await.unwrap().value, -2);
    assert_eq!(history(&rig, "a"), [20]);
    assert_eq!(delay_events(&rig, "a"), [20]);
    let median = rig
        .out
        .node("a")
        .unwrap()
        .health()
        .delays_for(&key(TEST_URL))
        .map(|delays| delays.median);
    assert_eq!(median, Some(20));
    assert_eq!(rig.leaf_at("g", "new.org"), "a");

    rig.test("a").await;
    assert_eq!(rig.leaf_at("g", "other.org"), "a");
    assert_eq!(rig.leaf_at("g", "new.org"), "a");
}

#[tokio::test(start_paused = true)]
async fn a_manual_test_that_outlives_a_network_change_does_not_report_a_timeout() {
    let rig = slow_rig(&group("url-test"));
    let out = rig.out.clone();
    rig.book.get("a").set_delay(10_000);
    let old = tokio::spawn(async move {
        out.test_delay("a", key(TEST_URL), Duration::from_secs(2))
            .await
    });
    change_network_mid_probe(&rig).await;
    assert_eq!(old.await.unwrap().value, -2);
    assert!(history(&rig, "a").is_empty());
    assert!(delay_events(&rig, "a").is_empty());
    assert!(
        rig.out
            .node("a")
            .unwrap()
            .health()
            .alive_for(&key(TEST_URL))
    );
}

#[tokio::test(start_paused = true)]
async fn a_group_round_that_outlives_a_network_change_is_replaced_by_a_new_one() {
    let rig = slow_rig(&group("url-test"));
    let check = rig.out.group("g").unwrap().checks().next().unwrap().clone();
    let (out, first) = (rig.out.clone(), check.clone());
    let old = tokio::spawn(async move { first.check(&out).await });
    change_network_mid_probe(&rig).await;
    check.check(&rig.out).await;
    old.await.unwrap();
    assert_eq!(history(&rig, "a"), [20]);
    assert_eq!(delay_events(&rig, "a"), [20]);
}

#[tokio::test(start_paused = true)]
async fn a_provider_round_that_outlives_a_network_change_is_replaced_by_a_new_one() {
    let rig = slow_rig(&format!(
        "proxy-providers:
  p:
    type: inline
    health-check: {{enable: true, url: '{TEST_URL}'}}
    payload: [{{name: a, type: direct}}]
"
    ));
    let provider = rig.out.provider("p").unwrap();
    let (out, first) = (rig.out.clone(), provider.clone());
    let old = tokio::spawn(async move { first.health_check(&out).await });
    change_network_mid_probe(&rig).await;
    provider.health_check(&rig.out).await;
    old.await.unwrap();
    let delays: Vec<_> = rig.events.delays().into_iter().map(|(.., ms)| ms).collect();
    assert_eq!(delays, [20]);
}

async fn smart_probe_outlives_a_network_change(actions: Actions) {
    let rig = slow_rig(&group("smart"));
    let group = rig.out.group("g").unwrap();
    group.members();
    run(&group, actions);
    change_network_mid_probe(&rig).await;
    outlast_old_probe().await;
    assert_eq!(history(&rig, "a"), [20]);
    assert_eq!(delay_events(&rig, "a"), [20]);
}

#[tokio::test(start_paused = true)]
async fn an_ejection_retest_that_outlives_a_network_change_publishes_nothing() {
    smart_probe_outlives_a_network_change(Actions {
        probe: vec![Arc::from("a")],
        ..Actions::default()
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn an_arbitration_probe_that_outlives_a_network_change_publishes_nothing() {
    smart_probe_outlives_a_network_change(Actions {
        arbitrate: Some(Arbitrate {
            suspect: Arc::from("a"),
            witness: None,
            token: u64::MAX,
        }),
        ..Actions::default()
    })
    .await;
}

fn spawned<F: Future<Output = ()> + Send + 'static>(future: F) -> tokio::task::JoinHandle<()> {
    tokio::spawn(future)
}

#[tokio::test(start_paused = true)]
async fn a_selection_probe_that_outlives_a_network_change_publishes_nothing() {
    let rig = slow_rig(&group("fallback"));
    let node = rig.out.node("a").unwrap();
    node.health().record(
        crate::health::History::Configured,
        &key(TEST_URL),
        crate::health::ProbeResult::Failed,
    );
    let staged = rig.out.stage_selection("g", "a").unwrap();
    let out = rig.out.clone();
    let old = spawned(async move { out.probe_selection(&staged).await });
    change_network_mid_probe(&rig).await;
    old.await.unwrap();
    assert_eq!(history(&rig, "a"), [0]);
    assert!(delay_events(&rig, "a").is_empty());
}

#[tokio::test(start_paused = true)]
async fn an_ejection_retest_finished_in_part_before_a_network_change_books_nothing() {
    let rig = Rig::new(&group("smart"));
    let (a, b) = (rig.book.get("a"), rig.book.get("b"));
    a.fail.store(true, Ordering::SeqCst);
    b.set_delay(OLD);
    let group = rig.out.group("g").unwrap();
    group.members();
    run(
        &group,
        Actions {
            probe: vec![Arc::from("a"), Arc::from("b")],
            ..Actions::default()
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(history(&rig, "a"), [0]);
    a.fail.store(false, Ordering::SeqCst);
    b.set_delay(NEW);
    rig.out.network_changed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Keeps the arbitration a wrongly booked failure would start from settling before the assert.
    a.set_delay(4_000);
    b.set_delay(4_000);
    tokio::time::sleep(Duration::from_millis(OLD)).await;
    assert_eq!(group.smart().unwrap().state().held().0, 0);
}

#[test]
fn a_delay_receiver_may_report_a_network_change() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let rig = Rig::new(&group("url-test"));
            let out = Arc::downgrade(&rig.out);
            rig.events.on_publish(move |event| {
                if matches!(event, CoreEvent::Delay(_)) {
                    out.upgrade().unwrap().network_changed();
                }
            });
            done.send(rig.test("a").await).unwrap();
        });
    });
    let value = finished
        .recv_timeout(Duration::from_secs(20))
        .expect("the receiver ran under the network epoch's lock");
    assert!(value > 0);
}

#[tokio::test(start_paused = true)]
async fn a_delay_is_queued_under_the_epoch_and_delivered_outside_it() {
    let rig = Rig::new(&group("url-test"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let watch = |stage: &'static str| {
        let (out, seen) = (Arc::downgrade(&rig.out), seen.clone());
        move |event: &CoreEvent| {
            if matches!(event, CoreEvent::Delay(_)) {
                let held = out.upgrade().unwrap().shared.network.is_held();
                lock(&seen).push((stage, held));
            }
        }
    };
    rig.events.on_enqueue(watch("queued"));
    rig.events.on_publish(watch("delivered"));
    rig.test("a").await;
    assert_eq!(*lock(&seen), [("queued", true), ("delivered", false)]);
}

#[tokio::test(start_paused = true)]
async fn a_round_is_shared_on_the_network_it_ran_on() {
    let rig = Rig::new(&format!(
        "proxies:
  - {{name: a, type: direct}}
proxy-groups:
  - {{name: g, type: url-test, proxies: [a], url: '{TEST_URL}', interval: 300}}
"
    ));
    let check = rig.out.group("g").unwrap().checks().next().unwrap().clone();
    let out = Arc::downgrade(&rig.out);
    rig.defaults
        .once_on_delay_timeout(move || out.upgrade().unwrap().network_changed());
    check.check(&rig.out).await;
    assert_eq!(rig.out.shared.network.current(), 1);
    check.check(&rig.out).await;
    assert_eq!(rig.book.get("a").connects.load(Ordering::SeqCst), 1);
    assert_eq!(delay_events(&rig, "a").len(), 1);
}
