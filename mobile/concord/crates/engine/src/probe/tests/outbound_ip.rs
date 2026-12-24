use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use concord_common::sync::lock;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;

use crate::probe::outbound_ip::mentions_ip;
use crate::probe::testing::{FakeEnv, Resp, Server, handler, serve, serve_fn};
use crate::probe::{OutboundIpResult, Prober};

fn urls(servers: &[&Server]) -> Vec<String> {
    servers.iter().map(|server| server.url("")).collect()
}

async fn lookup(prober: &Prober, proxy: &str, urls: &[String], timeout: i64) -> OutboundIpResult {
    prober.outbound_ip(proxy, urls, timeout, None).await
}

#[tokio::test]
async fn takes_the_first_usable_answer() {
    let env = FakeEnv::new(&["node-a"]);
    let slow = serve_fn(|_| Resp::ok("slow").delayed(Duration::from_millis(400))).await;
    let empty = serve_fn(|_| Resp::status(204)).await;
    let quick = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;
    for (server, node) in [(&slow, "slow"), (&empty, "empty"), (&quick, "quick")] {
        lock(&env.routes).insert(server.addr.to_string(), vec![node.to_string()]);
    }

    let answer = lookup(
        &env.prober(),
        "node-a",
        &urls(&[&slow, &empty, &quick]),
        4000,
    )
    .await;

    assert_eq!(answer.error, None, "{answer:?}");
    assert_eq!(answer.body, "ip=203.0.113.7");
    assert_eq!(answer.url, quick.url(""));
    assert_eq!(answer.chains, ["quick"]);
}

#[tokio::test]
async fn skips_an_answer_without_an_address() {
    let env = FakeEnv::new(&["node-a"]);
    let limited = serve_fn(|_| Resp::ok(r#"{"error":"rate limited"}"#)).await;
    let later = serve_fn(|_| {
        Resp::ok(r#"{"ip":"2001:db8::7","country":"JP"}"#).delayed(Duration::from_millis(200))
    })
    .await;

    let answer = lookup(&env.prober(), "node-a", &urls(&[&limited, &later]), 4000).await;

    assert_eq!(answer.url, later.url(""));
}

#[tokio::test]
async fn an_answer_reached_through_a_redirect_offers_nothing_to_reuse() {
    let env = FakeEnv::new(&["node-a"]);
    let end = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;
    let location = end.url("/");
    let start = serve_fn(move |_| Resp::status(302).header("Location", &location)).await;
    let prober = env.prober();

    let direct = lookup(&prober, "node-a", &urls(&[&end]), 4000).await;
    assert!(direct.route.is_some(), "{direct:?}");
    let followed = lookup(&prober, "node-a", &urls(&[&start]), 4000).await;
    assert_eq!(followed.body, "ip=203.0.113.7", "{followed:?}");
    assert_eq!(followed.route, None);
}

#[tokio::test]
async fn an_answer_stands_only_for_its_epoch_and_a_source_still_asked() {
    let env = FakeEnv::new(&["node-a"]);
    let server = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;
    let other = serve_fn(|_| Resp::ok("ip=203.0.113.8")).await;
    let prober = env.prober();
    env.set_stamp(1, 1);
    let first = lookup(&prober, "node-a", &urls(&[&server]), 4000).await;
    let token = first.route.as_deref();

    env.set_stamp(1, 2);
    let kept = prober
        .outbound_ip("node-a", &urls(&[&server]), 4000, token)
        .await;
    assert!(kept.reused, "{kept:?}");
    assert_eq!((kept.core_epoch, kept.route_version), (1, 2));

    let elsewhere = prober
        .outbound_ip("node-a", &urls(&[&other]), 4000, token)
        .await;
    assert!(!elsewhere.reused, "{elsewhere:?}");
    assert_eq!(elsewhere.body, "ip=203.0.113.8");

    let garbled = prober
        .outbound_ip("node-a", &urls(&[&server]), 4000, Some("{"))
        .await;
    assert_eq!(garbled.body, "ip=203.0.113.7", "{garbled:?}");

    env.set_stamp(2, 3);
    let reset = prober
        .outbound_ip("node-a", &urls(&[&server]), 4000, token)
        .await;
    assert!(!reset.reused, "{reset:?}");
    assert_eq!(lock(&server.requests).len(), 3);
}

async fn pass(minutes: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(minutes * 60)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_wall_clock_set_back_does_not_extend_an_answer() {
    let env = FakeEnv::new(&["node-a"]);
    let server = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;
    let urls = urls(&[&server]);
    let prober = env.prober();
    let first = lookup(&prober, "node-a", &urls, 4000).await;
    let token = first.route.as_deref();

    pass(29).await;
    let kept = prober.outbound_ip("node-a", &urls, 4000, token).await;
    assert!(kept.reused, "{kept:?}");

    pass(2).await;
    let aged = prober.outbound_ip("node-a", &urls, 4000, token).await;
    assert!(!aged.reused, "{aged:?}");
}

#[tokio::test]
async fn an_answer_from_before_a_long_sleep_is_asked_again() {
    let env = FakeEnv::new(&["node-a"]);
    let server = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;
    let urls = urls(&[&server]);
    let prober = env.prober();
    let first = lookup(&prober, "node-a", &urls, 4000).await;
    let mut token: serde_json::Value =
        serde_json::from_str(first.route.as_deref().unwrap()).unwrap();
    token[3] = (token[3].as_u64().unwrap() - 31 * 60).into();

    let token = token.to_string();
    let aged = prober
        .outbound_ip("node-a", &urls, 4000, Some(&token))
        .await;
    assert!(!aged.reused, "{aged:?}");
}

#[test]
fn an_address_has_to_be_whole() {
    let cases = [
        ("fl=12f\nip=203.0.113.7\nts=1700000000.1", true),
        (r#"{"ip":"2001:db8::7","country":"JP"}"#, true),
        (r#"{"ip":"::ffff:203.0.113.7"}"#, true),
        (r#"a::after{content:""}"#, false),
        ("div::before,li::marker{color:#fff}", false),
        ("::-webkit-scrollbar{width:0}", false),
        (r#"<a href="http://127.0.0.1/login">"#, false),
    ];
    for (body, want) in cases {
        assert_eq!(mentions_ip(body), want, "mentions_ip({body:?})");
    }
}

#[test]
fn local_addresses_do_not_count() {
    for body in [
        "ip=192.168.1.1",
        r#"{"ip":"10.20.30.40"}"#,
        "ip=172.16.0.9",
        "ip=100.64.12.34",
        "ip=100.127.255.254",
        r#"{"ip":"fd00::1"}"#,
        r#"{"ip":"::ffff:192.168.1.1"}"#,
        "ip=169.254.1.1",
        "ip=0.0.0.0",
        "ip=255.255.255.255",
    ] {
        assert!(!mentions_ip(body), "mentions_ip({body:?})");
    }
    assert!(mentions_ip("ip=100.128.0.1"));
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "loopback test server")]
async fn drops_the_losers_once_the_race_is_won() {
    let env = FakeEnv::new(&["node-a"]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let losing = listener.local_addr().unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let seen_closed = closed.clone();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buffer = [0u8; 1024];
        while stream.read(&mut buffer).await.unwrap_or(0) > 0 {}
        seen_closed.store(true, Ordering::SeqCst);
    });
    let winning = serve_fn(|_| Resp::ok("ip=203.0.113.9")).await;
    let sources = vec![format!("http://{losing}"), winning.url("")];

    let answer = lookup(&env.prober(), "node-a", &sources, 5000).await;

    assert_eq!(answer.body, "ip=203.0.113.9");
    tokio::time::timeout(Duration::from_secs(2), async {
        while !closed.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the losing request kept running");
}

#[tokio::test]
async fn a_lookup_from_an_older_epoch_is_cancelled() {
    let env = FakeEnv::new(&["node-a"]);
    let (reached_tx, mut reached) = tokio::sync::mpsc::unbounded_channel();
    let hanging = serve(handler(move |_| {
        let _ = reached_tx.send(());
        Resp::ok("").delayed(Duration::from_secs(3))
    }))
    .await;
    let winning = serve_fn(|_| Resp::ok("ip=203.0.113.9")).await;
    let prober = Arc::new(env.prober());

    env.set_stamp(1, 0);
    let older = {
        let prober = prober.clone();
        let sources = urls(&[&hanging]);
        tokio::spawn(async move { prober.outbound_ip("node-a", &sources, 5000, None).await })
    };
    reached.recv().await.unwrap();
    env.set_stamp(2, 0);
    lookup(&prober, "node-a", &urls(&[&winning]), 5000).await;

    let answer = tokio::time::timeout(Duration::from_secs(2), older)
        .await
        .expect("the lookup from the older epoch kept running")
        .unwrap();
    assert_eq!(answer.error, Some("failed"));
    assert_eq!(answer.core_epoch, 1);
}

#[tokio::test]
async fn a_lookup_from_the_same_epoch_is_left_alone() {
    let env = FakeEnv::new(&["node-a"]);
    let (reached_tx, mut reached) = tokio::sync::mpsc::unbounded_channel();
    let slow = serve(handler(move |_| {
        let _ = reached_tx.send(());
        Resp::ok("ip=203.0.113.7").delayed(Duration::from_millis(300))
    }))
    .await;
    let fast = serve_fn(|_| Resp::ok("ip=203.0.113.9")).await;
    let prober = Arc::new(env.prober());

    env.set_stamp(1, 0);
    let first = {
        let prober = prober.clone();
        let sources = urls(&[&slow]);
        tokio::spawn(async move { prober.outbound_ip("node-a", &sources, 5000, None).await })
    };
    reached.recv().await.unwrap();
    lookup(&prober, "node-a", &urls(&[&fast]), 5000).await;

    assert_eq!(first.await.unwrap().body, "ip=203.0.113.7");
}

#[tokio::test]
async fn reports_failure_when_every_source_fails() {
    let env = FakeEnv::new(&["node-a"]);
    let broken = serve_fn(|_| Resp::status(500)).await;

    let answer = lookup(&env.prober(), "node-a", &urls(&[&broken, &broken]), 3000).await;

    assert_eq!(answer.error, Some("failed"));
}

#[tokio::test]
async fn a_sweep_that_runs_out_of_time_reports_a_timeout() {
    let env = FakeEnv::new(&["node-a"]);
    let stuck = serve_fn(|_| Resp::ok("ip=203.0.113.9").delayed(Duration::from_secs(3))).await;

    let answer = lookup(&env.prober(), "node-a", &urls(&[&stuck]), 200).await;

    assert_eq!(answer.error, Some("timeout"));
}

#[tokio::test]
async fn an_empty_source_list_is_a_failure_with_the_stamp() {
    let env = FakeEnv::new(&["node-a"]);
    env.set_stamp(7, 42);

    let answer = lookup(&env.prober(), "node-a", &[], 1000).await;

    let OutboundIpResult {
        url,
        body,
        delay,
        chains,
        error,
        core_epoch,
        route_version,
        route,
        reused,
    } = answer;
    assert_eq!((route, reused), (None, false));
    assert_eq!((url, body, delay), (String::new(), String::new(), 0));
    assert!(chains.is_empty());
    assert_eq!(error, Some("failed"));
    assert_eq!((core_epoch, route_version), (7, 42));
}

#[tokio::test]
async fn the_answer_carries_the_stamp() {
    let env = FakeEnv::new(&["node-a", "DIRECT"]);
    env.set_stamp(7, 42);
    let server = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;

    let routed = lookup(&env.prober(), "", &urls(&[&server]), 4000).await;
    assert_eq!((routed.core_epoch, routed.route_version), (7, 42));
}

#[tokio::test]
async fn a_refused_or_unknown_node_is_a_failure() {
    let env = FakeEnv::new(&["node-a"]);
    let dead = serve_fn(|_| Resp::ok("")).await;
    let sources = urls(&[&dead]);
    env.refuse.store(true, Ordering::SeqCst);

    let failed = lookup(&env.prober(), "node-a", &sources, 2000).await;
    assert_eq!(failed.error, Some("failed"));

    let missing = lookup(&env.prober(), "gone", &sources, 2000).await;
    assert_eq!(missing.error, Some("failed"));
}

#[tokio::test]
async fn the_chains_name_the_node_under_a_group() {
    let env = FakeEnv::new(&["group-x", "node-of-group-x"]);
    let server = serve_fn(|_| Resp::ok("ip=203.0.113.7")).await;

    let answer = lookup(&env.prober(), "group-x", &urls(&[&server]), 4000).await;

    assert_eq!(answer.chains, ["node-of-group-x", "group-x"]);
}
