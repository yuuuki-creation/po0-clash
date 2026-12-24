use tokio_util::sync::CancellationToken;

use super::*;

fn config(group: &str) -> String {
    format!(
        "proxies:
  - {{name: a, type: direct}}
  - {{name: b, type: direct}}
proxy-groups:
{group}"
    )
}

fn smart(extra: &str) -> String {
    config(&format!(
        "  - {{name: s, type: smart, proxies: [a, b], url: '{TEST_URL}', interval: 300{extra}}}\n"
    ))
}

/// Starts the background tasks after each node answers its test in `delays`, so the first round records them.
async fn started(yaml: &str, delays: &[(&str, u64)]) -> (Rig, CancellationToken) {
    let rig = Rig::new(yaml);
    for (name, millis) in delays {
        rig.book.get(name).set_delay(*millis);
    }
    let stop = CancellationToken::new();
    let answered = CancellationToken::new();
    answered.cancel();
    rig.out.start_background(stop.clone(), answered);
    tokio::time::sleep(Duration::from_secs(1)).await;
    (rig, stop)
}

fn now(rig: &Rig, group: &str) -> String {
    rig.out.group(group).unwrap().now(&Rig::flow("example.com"))
}

fn fail(rig: &Rig, node: &str, times: usize, elapsed: Duration) {
    let chain: Vec<Arc<str>> = vec![Arc::from(node), Arc::from("s")];
    let err = io::Error::new(io::ErrorKind::TimedOut, "i/o timeout");
    for _ in 0..times {
        rig.out
            .smart_dial_failed(rig.out.network_epoch(), &chain, None, &err, elapsed, true);
    }
}

async fn wait(secs: f64) {
    tokio::time::sleep(Duration::from_secs_f64(secs)).await;
}

#[tokio::test(start_paused = true)]
async fn a_penalty_decaying_with_no_traffic_moves_the_pick_back_once() {
    let (rig, stop) = started(&smart(""), &[("a", 100), ("b", 200)]).await;
    assert_eq!(now(&rig, "s"), "a");
    let before = rig.moved.count();
    fail(&rig, "a", 3, Duration::from_secs(1));
    wait(0.001).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    // 300 s * log2(29): 3 failures of 1 s against one success fall to the 100 ms gap.
    wait(1450.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    wait(15.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 2)
    );
    wait(3000.0).await;
    assert_eq!(rig.moved.count(), before + 2);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn an_ejection_ending_with_no_traffic_moves_the_pick_back_once() {
    let (rig, stop) = started(&smart(", max-failed-times: 2"), &[("a", 100), ("b", 200)]).await;
    let before = rig.moved.count();
    fail(&rig, "a", 2, Duration::from_millis(1));
    wait(1.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    wait(28.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    wait(2.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 2)
    );
    wait(600.0).await;
    assert_eq!(rig.moved.count(), before + 2);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_decay_that_cannot_change_the_pick_arms_no_timer_and_moves_nothing() {
    let (rig, stop) = started(&smart(""), &[("a", 100), ("b", 200)]).await;
    let before = rig.moved.count();
    fail(&rig, "b", 3, Duration::from_secs(1));
    assert_eq!(rig.out.smart_due(), None);
    wait(3000.0).await;
    assert_eq!((now(&rig, "s"), rig.moved.count()), ("a".into(), before));
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn outbounds_without_a_smart_group_arm_no_timer() {
    let yaml = config(&format!(
        "  - {{name: u, type: url-test, proxies: [a, b], url: '{TEST_URL}', interval: 300}}\n"
    ));
    let (rig, stop) = started(&yaml, &[("a", 100), ("b", 200)]).await;
    rig.book.get("a").set_delay(300);
    rig.test("a").await;
    assert_eq!(rig.out.smart_due(), None);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn clearing_a_pin_lets_a_later_crossing_move_the_pick_once() {
    let (rig, stop) = started(&smart(""), &[("a", 100), ("b", 200)]).await;
    rig.out.select("s", "b").await.unwrap();
    fail(&rig, "a", 3, Duration::from_secs(1));
    wait(0.001).await;
    rig.out.select("s", "").await.unwrap();
    wait(0.001).await;
    let before = rig.moved.count();
    assert_eq!(now(&rig, "s"), "b");
    wait(1450.0).await;
    assert_eq!(rig.moved.count(), before);
    wait(15.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 1)
    );
    wait(3000.0).await;
    assert_eq!(rig.moved.count(), before + 1);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_pin_cleared_by_a_request_dropped_before_it_settles_still_lets_the_crossing_through() {
    let (rig, stop) = started(&smart(""), &[("a", 100), ("b", 200)]).await;
    rig.out.select("s", "b").await.unwrap();
    fail(&rig, "a", 3, Duration::from_secs(1));
    wait(0.001).await;
    drop(rig.out.stage_selection("s", "").unwrap());
    wait(0.001).await;
    let before = rig.moved.count();
    wait(1450.0).await;
    assert_eq!(rig.moved.count(), before);
    wait(15.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 1)
    );
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_first_byte_on_a_long_flow_brings_the_crossing_forward() {
    let (rig, stop) = started(&smart(""), &[("a", 100), ("b", 200)]).await;
    let before = rig.moved.count();
    fail(&rig, "a", 3, Duration::from_secs(1));
    wait(0.001).await;
    assert_eq!(rig.moved.count(), before + 1);
    let chain: Vec<Arc<str>> = vec![Arc::from("a"), Arc::from("s")];
    let flow = rig.out.smart_flow(&chain, &Arc::from("x.org")).unwrap();
    flow.on_download();
    // Two successes against three failures of 1 s: 300 s * log2(28), not log2(29) with one.
    wait(1438.0).await;
    assert_eq!(rig.moved.count(), before + 1);
    wait(8.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 2)
    );
    drop(flow);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_confirmed_slow_dial_moves_the_default_once_in_each_direction_without_more_flows() {
    let (rig, stop) = started(&smart(""), &[("a", 20), ("b", 60)]).await;
    let before = rig.moved.count();
    for host in ["x.org", "y.org"] {
        let Resolved::Route { chain, .. } =
            rig.out.resolve("s", &Rig::flow(host), None, Touch::Yes)
        else {
            panic!("no route");
        };
        assert_eq!(&*chain[0], "a");
        let tap = rig.out.smart_flow(&chain, &Arc::from(host)).unwrap();
        wait(0.6).await;
        rig.out
            .smart_dial_succeeded(&chain, Some(&tap), Duration::from_millis(600));
    }
    wait(0.01).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    wait(299.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("b".into(), before + 1)
    );
    wait(2.0).await;
    assert_eq!(
        (now(&rig, "s"), rig.moved.count()),
        ("a".into(), before + 2)
    );
    wait(600.0).await;
    assert_eq!(rig.moved.count(), before + 2);
    stop.cancel();
}
