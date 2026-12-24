use std::time::Duration;

use concord_common::sync::lock;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::{ProviderError, VehicleType};

const FILE_PROVIDER: &str = "proxy-providers:
  p:
    type: file
    path: p.yaml
proxy-groups:
  - {name: g, type: select, use: [p]}
";

const HTTP_PROVIDER: &str = "proxy-providers:
  p:
    type: http
    url: http://sub.test/list
    path: sub.yaml
    interval: 3600
proxy-groups:
  - {name: g, type: select, use: [p]}
";

fn list(names: &[&str]) -> String {
    let mut text = String::from("proxies:\n");
    for name in names {
        text.push_str(&format!("  - {{name: {name}, type: direct}}\n"));
    }
    text
}

fn names(rig: &Rig, group: &str) -> Vec<String> {
    rig.out
        .group(group)
        .unwrap()
        .members()
        .nodes()
        .iter()
        .map(|node| node.name().to_string())
        .collect()
}

fn write_file(rig: &Rig, text: &str) {
    std::fs::write(rig.out.provider("p").unwrap().path(), text).unwrap();
}

#[tokio::test]
async fn restoring_a_file_member_waits_for_the_provider_and_yields_to_a_new_pick() {
    for (saved, override_pick, expected) in [
        ("n2", false, "n2"),
        ("gone", false, "n1"),
        ("n2", true, "n1"),
    ] {
        let rig = Rig::new(FILE_PROVIDER);
        rig.out.restore_selections([("g".into(), saved.into())]);
        assert!(rig.out.selections().is_empty());
        if override_pick {
            rig.out.select("g", "").await.unwrap();
        }
        write_file(&rig, &list(&["n1", "n2"]));
        let provider = rig.out.provider("p").unwrap();
        provider.initial().await.unwrap();
        let _members = names(&rig, "g");
        assert_eq!(rig.leaf("g"), expected);
        if override_pick {
            assert!(rig.out.selections().is_empty());
        }
        if saved == "gone" {
            write_file(&rig, &list(&["n1", "gone"]));
            provider.update().await.unwrap();
            assert_eq!(rig.leaf("g"), "n1");
        }
    }
}

#[tokio::test]
async fn a_file_provider_loads_from_the_home_directory() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1", "n2"]));
    let provider = rig.out.provider("p").unwrap();
    assert_eq!(provider.vehicle_type(), VehicleType::File);
    assert!(provider.initial().await.is_ok());
    assert_eq!(names(&rig, "g"), ["n1", "n2"]);
    assert_eq!(provider.view().count, 2);
    assert_eq!(rig.leaf("g"), "n1");
}

#[tokio::test]
async fn a_path_outside_the_home_directory_is_refused() {
    let escaped = FILE_PROVIDER.replace("p.yaml", "../p.yaml");
    let built = Rig::try_with(&profile(&escaped), Arc::new(SelectionStore::new()), None);
    let message = built.err().unwrap().to_string();
    assert!(
        message.starts_with("parse proxy provider p error: path ")
            && message.ends_with(": ../p.yaml"),
        "{message}"
    );
}

fn answered() -> CancellationToken {
    let token = CancellationToken::new();
    token.cancel();
    token
}

fn phases(rig: &Rig) -> Vec<ResourcePhase> {
    rig.events
        .resources()
        .into_iter()
        .map(|(name, phase)| {
            assert_eq!(name, "p");
            phase
        })
        .collect()
}

async fn until_phases(rig: &Rig, count: usize) -> Vec<ResourcePhase> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let seen = phases(rig);
        if seen.len() >= count {
            return seen;
        }
        assert!(tokio::time::Instant::now() < deadline, "only {seen:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_first_load_reports_every_step_once_the_apply_has_answered() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1"]));
    let (stop, answered) = (CancellationToken::new(), CancellationToken::new());
    rig.out.start_background(stop.clone(), answered.clone());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(names(&rig, "g"), ["n1"]);
    assert_eq!(phases(&rig), []);
    answered.cancel();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        phases(&rig),
        [ResourcePhase::Updating, ResourcePhase::Updated]
    );
    stop.cancel();
}

#[tokio::test]
async fn a_file_provider_reloads_when_its_file_is_rewritten() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1"]));
    let stop = CancellationToken::new();
    rig.out.start_background(stop.clone(), answered());
    until_phases(&rig, 2).await;
    assert_eq!(names(&rig, "g"), ["n1"]);

    write_file(&rig, &list(&["n1", "n2", "n3"]));
    let seen = until_phases(&rig, 4).await;
    assert_eq!(seen[2..], [ResourcePhase::Updating, ResourcePhase::Updated]);
    assert_eq!(names(&rig, "g").len(), 3);
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_provider_that_fails_to_load_reports_the_failure() {
    let rig = Rig::new(FILE_PROVIDER);
    let stop = CancellationToken::new();
    rig.out.start_background(stop.clone(), answered());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(matches!(
        phases(&rig).as_slice(),
        [ResourcePhase::Updating, ResourcePhase::Failed(_)]
    ));
    stop.cancel();
}

#[tokio::test(start_paused = true)]
async fn an_http_provider_reports_every_fetch_whatever_started_it() {
    let rig = Rig::new(HTTP_PROVIDER);
    let stop = CancellationToken::new();
    rig.out.start_background(stop.clone(), answered());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(matches!(
        phases(&rig).as_slice(),
        [ResourcePhase::Updating, ResourcePhase::Failed(_)]
    ));

    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["n1"]));
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert_eq!(
        phases(&rig)[2..],
        [ResourcePhase::Updating, ResourcePhase::Updated]
    );
    assert_eq!(names(&rig, "g"), ["n1"]);

    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(
        phases(&rig)[4..],
        [ResourcePhase::Updating, ResourcePhase::Unchanged]
    );

    let provider = rig.out.provider("p").unwrap();
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["n2"]));
    provider.update().await.unwrap();
    assert_eq!(
        phases(&rig)[6..],
        [ResourcePhase::Updating, ResourcePhase::Updated]
    );
    provider.side_load(list(&["n2"]).as_bytes()).await.unwrap();
    assert_eq!(
        phases(&rig)[8..],
        [ResourcePhase::Updating, ResourcePhase::Unchanged]
    );
    stop.cancel();
}

#[tokio::test]
async fn an_unchanged_body_rewrites_a_cache_that_differs_from_what_is_published() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    write_file(&rig, &list(&["stale"]));
    provider.update().await.unwrap();
    assert_eq!(
        std::fs::read_to_string(provider.path()).unwrap(),
        list(&["n1"])
    );
}

#[tokio::test]
async fn a_node_that_fails_to_parse_reports_its_field_and_reason() {
    concord_test_support::in_test_process(
        "tests::providers::a_node_that_fails_to_parse_reports_its_field_and_reason",
        exercise_node_parse_error(),
    )
    .await;
}

async fn exercise_node_parse_error() {
    let warns = WarnCapture::default();
    tracing::subscriber::set_global_default(warns.clone()).unwrap();
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher.serve_with(
        "http://sub.test/list",
        200,
        &[],
        "proxies:\n  - {name: n, type: ss, server: a.test, port: 1, cipher: aes-128-gcm, \
         password: pw, plugin: obfs, plugin-opts: {mode: bogus}}\n",
    );
    let provider = rig.out.provider("p").unwrap();
    let api = provider.update().await.unwrap_err().to_string();
    provider.update_with_log().await;
    let event = phases(&rig)
        .into_iter()
        .find_map(|phase| match phase {
            ResourcePhase::Failed(message) => Some(message.to_string()),
            _ => None,
        })
        .expect("a failed phase");
    let log = warns
        .messages()
        .into_iter()
        .find(|message| message.contains("pull error"))
        .expect("a logged pull error");
    for text in [api, event, log] {
        assert!(
            text.contains("proxy 0") && text.contains("'plugin-opts.mode': obfs mode error"),
            "{text}"
        );
    }
}

#[tokio::test]
async fn an_inline_provider_is_ready_at_build_and_takes_no_side_load() {
    let rig = Rig::new(
        "proxy-providers:
  p:
    type: inline
    payload:
      - {name: n1, type: direct}
proxy-groups:
  - {name: g, type: select, use: [p]}
",
    );
    assert_eq!(names(&rig, "g"), ["n1"]);
    let provider = rig.out.provider("p").unwrap();
    assert!(matches!(
        provider.side_load(b"proxies: []").await,
        Err(ProviderError::Io(_))
    ));
    assert_eq!(provider.vehicle_type(), VehicleType::Inline);
}

#[tokio::test]
async fn an_update_swaps_the_members_the_pick_and_the_exit() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1", "n2"]));
    let provider = rig.out.provider("p").unwrap();
    provider.initial().await.unwrap();
    rig.out.select("g", "n2").await.unwrap();
    assert_eq!(rig.leaf("g"), "n2");
    let before = rig.out.exit_identity(&rig.resolve("g")).unwrap();
    let moved = rig.moved.count();

    provider
        .side_load(list(&["n1", "n3"]).as_bytes())
        .await
        .unwrap();

    assert_eq!(names(&rig, "g"), ["n1", "n3"]);
    assert_eq!(rig.leaf("g"), "n1");
    assert!(rig.moved.count() > moved);
    let after = rig.out.exit_identity(&rig.resolve("g")).unwrap();
    assert_ne!(before, after);
    assert!(after.starts_with("\"n1\""), "{after}");
    assert_eq!(
        std::fs::read_to_string(provider.path()).unwrap(),
        list(&["n1", "n3"])
    );
}

#[tokio::test]
async fn a_second_update_while_one_runs_is_told_it_is_updating() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.initial().await.unwrap();
    let first = list(&["n1", "n2"]);
    let second = list(&["n1", "n3"]);
    let (one, two) = tokio::join!(
        provider.side_load(first.as_bytes()),
        provider.side_load(second.as_bytes())
    );
    assert!(one.is_ok());
    assert!(matches!(two, Err(ProviderError::Updating)));
}

#[tokio::test]
async fn bad_content_is_refused_and_the_old_nodes_stay() {
    let rig = Rig::new(FILE_PROVIDER);
    write_file(&rig, &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.initial().await.unwrap();
    let err = provider.side_load(b"proxies: []").await.unwrap_err();
    assert!(matches!(err, ProviderError::Content(_)), "{err}");
    assert_eq!(names(&rig, "g"), ["n1"]);
    assert_eq!(
        std::fs::read_to_string(provider.path()).unwrap(),
        list(&["n1"])
    );
}

#[tokio::test]
async fn an_http_provider_keeps_the_subscription_info_and_the_file() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher.serve_with(
        "http://sub.test/list",
        200,
        &[(
            "Subscription-Userinfo",
            "upload=1; download=2; total=10; expire=7",
        )],
        &list(&["n1"]),
    );
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();
    assert_eq!(names(&rig, "g"), ["n1"]);
    let info = provider.subscription_info().unwrap();
    assert_eq!(
        (info.upload, info.download, info.total, info.expire),
        (1, 2, 10, 7)
    );
    assert!(provider.updated_at().is_some());
    assert!(std::fs::metadata(provider.path()).is_ok());
    assert!(std::fs::metadata(format!("{}.subscription-info", provider.path())).is_ok());
    assert_eq!(lock(&rig.fetcher.requests).len(), 1);
}

fn easytier_pair(second_dir: &str) -> String {
    let node = |name: &str, dir: &str| {
        format!(
            "  - {{name: {name}, type: easytier, network-name: n, peers: ['tcp://192.0.2.1:11010'], state-dir: {dir}}}\n"
        )
    };
    format!("proxies:\n{}{}", node("a", "et/one"), node("b", second_dir))
}

#[test]
fn a_profile_with_two_nodes_on_one_state_dir_is_refused() {
    let load = |dir: &str| {
        let profile = profile(&easytier_pair(dir));
        Rig::try_with(&profile, Arc::new(SelectionStore::new()), None).map(drop)
    };
    load("et/two").unwrap();
    for same in ["./et/two/../one", "ET/One"] {
        let refused = load(same).unwrap_err().to_string();
        assert!(refused.contains("use the same state-dir"), "{refused}");
    }
}

#[tokio::test]
async fn a_subscription_with_two_nodes_on_one_state_dir_leaves_the_cache_alone() {
    let rig = Rig::new(HTTP_PROVIDER);
    let url = "http://sub.test/list";
    rig.fetcher.serve_with(url, 200, &[], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap();
    provider.update().await.unwrap();

    for same in ["et/one", "ET/One"] {
        rig.fetcher.serve_with(url, 200, &[], &easytier_pair(same));
        let refused = provider.update().await.unwrap_err().to_string();
        assert!(refused.contains("use the same state-dir"), "{refused}");
        assert_eq!(names(&rig, "g"), ["n1"]);
        assert_eq!(
            std::fs::read_to_string(provider.path()).unwrap(),
            list(&["n1"])
        );
    }
}

#[tokio::test]
async fn a_restart_reads_the_cached_file_and_info_without_the_network() {
    let first = Rig::new(HTTP_PROVIDER);
    first.fetcher.serve_with(
        "http://sub.test/list",
        200,
        &[("subscription-userinfo", "total=99")],
        &list(&["n1"]),
    );
    first.out.provider("p").unwrap().update().await.unwrap();
    let path = first.out.provider("p").unwrap().path();

    let second = Rig::new(HTTP_PROVIDER);
    let again = second.out.provider("p").unwrap();
    std::fs::copy(&path, again.path()).unwrap();
    std::fs::copy(
        format!("{path}.subscription-info"),
        format!("{}.subscription-info", again.path()),
    )
    .unwrap();
    again.initial().await.unwrap();
    assert_eq!(names(&second, "g"), ["n1"]);
    assert_eq!(again.subscription_info().unwrap().total, 99);
    assert!(lock(&second.fetcher.requests).is_empty());
}

#[test]
fn cancelled_proxy_replace_repairs_the_cache_when_the_live_body_is_retried() {
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let rig = Rig::new(HTTP_PROVIDER);
            let provider = rig.out.provider("p").unwrap();
            let path = provider.path();
            let a = list(&["published"]);
            let b = list(&["interrupted"]);
            provider.side_load(a.as_bytes()).await.unwrap();
            let version = provider.version();
            let mut replace = Box::pin(provider.side_load(b.as_bytes()));
            concord_test_support::finish_blocking_steps(replace.as_mut(), 2).await;
            assert_eq!(std::fs::read_to_string(&path).unwrap(), b);
            assert_eq!(names(&rig, "g"), ["published"]);
            drop(replace);

            // A late initial load must not publish what the cancelled write left behind.
            provider.initial().await.unwrap();
            assert_eq!(names(&rig, "g"), ["published"]);
            provider.side_load(a.as_bytes()).await.unwrap();
            assert!(provider.version() <= version + 1);
            assert_eq!(names(&rig, "g"), ["published"]);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), a);
            let fresh = Rig::new(HTTP_PROVIDER);
            let reloaded = fresh.out.provider("p").unwrap();
            std::fs::copy(&path, reloaded.path()).unwrap();
            reloaded.initial().await.unwrap();
            assert_eq!(names(&fresh, "g"), ["published"]);
            assert!(lock(&fresh.fetcher.requests).is_empty());
        });
}

#[tokio::test]
async fn a_late_first_download_does_not_replace_a_side_load() {
    let rig = Rig::new(HTTP_PROVIDER);
    let held = rig
        .fetcher
        .serve_held("http://sub.test/list", &list(&["downloaded"]));
    let provider = rig.out.provider("p").unwrap().clone();
    let first = tokio::spawn({
        let provider = provider.clone();
        async move { provider.initial().await }
    });
    held.entered.notified().await;
    let loaded = list(&["loaded"]);
    provider.side_load(loaded.as_bytes()).await.unwrap();
    held.release.notify_one();
    first.await.unwrap().unwrap();
    assert_eq!(names(&rig, "g"), ["loaded"]);
    assert_eq!(std::fs::read_to_string(provider.path()).unwrap(), loaded);
}

#[tokio::test]
async fn an_http_error_status_carries_its_code() {
    let rig = Rig::new(HTTP_PROVIDER);
    rig.fetcher.serve_with("http://sub.test/list", 404, &[], "");
    let err = rig.out.provider("p").unwrap().update().await.unwrap_err();
    assert_eq!(err.to_string(), "404 Not Found");
}

#[tokio::test]
async fn a_providers_payload_stands_in_until_a_load_succeeds() {
    let text = HTTP_PROVIDER.replace(
        "    interval: 3600\n",
        "    interval: 3600\n    payload:\n      - {name: spare, type: direct}\n",
    );
    let rig = Rig::new(&text);
    let provider = rig.out.provider("p").unwrap();
    assert_eq!(names(&rig, "g"), ["spare"]);
    assert!(provider.initial().await.is_err());
    assert_eq!(names(&rig, "g"), ["spare"]);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["n1"]));
    provider.update().await.unwrap();
    assert_eq!(names(&rig, "g"), ["n1"]);
}

#[tokio::test]
async fn a_network_error_is_a_fetch_error() {
    let rig = Rig::new(HTTP_PROVIDER);
    let err = rig.out.provider("p").unwrap().update().await.unwrap_err();
    assert!(matches!(err, ProviderError::Fetch(_)), "{err}");
}

#[tokio::test]
async fn definition_returns_the_mapping_of_a_provider_node_only() {
    let rig = Rig::new(
        "proxies:
  - {name: own, type: direct}
proxy-providers:
  p:
    type: inline
    payload:
      - {name: n1, type: direct}
proxy-groups:
  - {name: g, type: select, use: [p]}
",
    );
    let map = rig.out.definition("n1").await.unwrap().unwrap();
    assert_eq!(map.get("name").and_then(|name| name.as_str()), Some("n1"));
    assert!(rig.out.definition("own").await.is_none());
    assert!(rig.out.definition("g").await.is_none());
}

#[tokio::test]
async fn an_unsupported_node_in_a_provider_is_listed_nowhere_but_still_named() {
    let rig = Rig::new(
        "proxy-providers:
  p:
    type: inline
    payload:
      - {name: ok, type: direct}
      - {name: ghost, type: zerotier}
proxy-groups:
  - {name: g, type: select, use: [p]}
",
    );
    assert_eq!(names(&rig, "g"), ["ok"]);
    let group = rig.out.group("g").unwrap();
    assert_eq!(group.members().ghosts().len(), 1);
    assert!(matches!(rig.resolve("ghost"), Resolved::Rejected(_)));
}

fn extra_interval(group: &str) -> Duration {
    let rig = Rig::new(&format!(
        "proxy-providers:
  p:
    type: file
    path: p.yaml
proxy-groups:
  - {{name: g, type: url-test, proxies: [DIRECT], use: [p], url: 'http://extra.test/', {group}}}
"
    ));
    rig.out.provider("p").unwrap().check().interval()
}

#[test]
fn an_explicit_zero_interval_registers_zero_on_the_provider() {
    assert_eq!(extra_interval("interval: 0"), Duration::ZERO);
    assert_eq!(extra_interval("other: 1"), Duration::ZERO);
    assert_eq!(extra_interval("interval: 90"), Duration::from_secs(90));
}

#[tokio::test]
async fn a_provider_s_task_ends_when_the_engine_stops() {
    let (tasks, tracker, engine_stop) = tracked();
    let rig = Rig::tracked(FILE_PROVIDER, tasks);
    write_file(&rig, &list(&["n1"]));
    rig.out
        .start_background(CancellationToken::new(), answered());
    until_phases(&rig, 2).await;
    assert!(!tracker.is_empty());
    engine_stop.cancel();
    assert!(ended_within(&tracker, Duration::from_secs(1)).await);
}

#[tokio::test(start_paused = true)]
async fn a_file_written_as_initial_load_reports_failure_is_still_noticed() {
    let rig = Rig::new(FILE_PROVIDER);
    let path = rig.out.provider("p").unwrap().path();
    let content = list(&["n1"]);
    rig.events.on_publish(move |event| {
        if matches!(
            event,
            CoreEvent::Resource(update) if matches!(update.phase, ResourcePhase::Failed(_))
        ) {
            let _ = std::fs::write(&path, &content);
        }
    });
    let stop = CancellationToken::new();
    rig.out.start_background(stop.clone(), answered());
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(names(&rig, "g"), ["n1"]);
    assert!(
        phases(&rig).contains(&ResourcePhase::Updated),
        "phases: {:?}",
        phases(&rig)
    );
    stop.cancel();
}

fn find_budget_exceeded(
    err: &(dyn std::error::Error + 'static),
) -> Option<concord_common::budget::BudgetExceeded> {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(e) = cur {
        if let Some(exceeded) = e.downcast_ref::<concord_common::budget::BudgetExceeded>() {
            return Some(*exceeded);
        }
        cur = e.source();
    }
    None
}

#[tokio::test]
async fn oversized_proxy_provider_update_and_side_load_fail_with_limit_and_keep_old_nodes() {
    let text = HTTP_PROVIDER.replace(
        "    interval: 3600\n",
        "    interval: 3600\n    size-limit: 128\n",
    );
    let rig = Rig::new(&text);
    let provider = rig.out.provider("p").unwrap();
    let initial = list(&["kept"]);
    assert!(initial.len() <= 128);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &initial);
    provider.update().await.unwrap();
    assert_eq!(names(&rig, "g"), ["kept"]);

    let oversized = list(&["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"]);
    assert!(oversized.len() > 128);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &oversized);
    let err = provider.update().await.unwrap_err();
    assert!(
        err.to_string().contains("length limit exceeded") && err.to_string().contains("128"),
        "{err}"
    );
    assert_eq!(find_budget_exceeded(&err).map(|b| b.limit), Some(128));
    assert_eq!(names(&rig, "g"), ["kept"]);

    let side_err = provider.side_load(oversized.as_bytes()).await.unwrap_err();
    assert!(
        side_err.to_string().contains("length limit exceeded")
            && side_err.to_string().contains("128"),
        "{side_err}"
    );
    assert_eq!(find_budget_exceeded(&side_err).map(|b| b.limit), Some(128));
    assert_eq!(names(&rig, "g"), ["kept"]);
    assert!(
        phases(&rig)
            .iter()
            .filter(|p| matches!(p, ResourcePhase::Failed(msg) if msg.contains("128")))
            .count()
            >= 2,
        "expected Failed events for both update and side_load, got {:?}",
        phases(&rig)
    );
}

#[tokio::test]
async fn unconfigured_proxy_provider_enforces_default_64_mib_keeps_disk_emits_failed_and_cleans_temps()
 {
    use concord_common::budget::DEFAULT_RESOURCE_LIMIT;

    let rig = Rig::new(HTTP_PROVIDER);
    let provider = rig.out.provider("p").unwrap();
    let initial = list(&["kept"]);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &initial);
    provider.update().await.unwrap();
    assert_eq!(names(&rig, "g"), ["kept"]);
    let disk_path = provider.path();
    let disk_before = std::fs::read(&disk_path).unwrap();

    rig.fetcher.serve_repeated(
        "http://sub.test/list",
        200,
        b'a',
        DEFAULT_RESOURCE_LIMIT + 1,
    );
    let err = provider.update().await.unwrap_err();
    assert!(
        err.to_string().contains("length limit exceeded")
            && err
                .to_string()
                .contains(&DEFAULT_RESOURCE_LIMIT.to_string()),
        "{err}"
    );
    assert_eq!(names(&rig, "g"), ["kept"]);
    assert_eq!(std::fs::read(&disk_path).unwrap(), disk_before);
    assert!(
        phases(&rig)
            .iter()
            .any(|p| matches!(p, ResourcePhase::Failed(msg) if msg.contains(&DEFAULT_RESOURCE_LIMIT.to_string()))),
        "expected Failed event with limit, got {:?}",
        phases(&rig)
    );
    let temp_leftovers: Vec<_> = std::fs::read_dir(rig._dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        temp_leftovers.is_empty(),
        "leftover temps: {temp_leftovers:?}"
    );
}

#[derive(Clone, Default)]
pub(super) struct WarnCapture(std::sync::Arc<std::sync::Mutex<Vec<String>>>);

impl WarnCapture {
    pub(super) fn messages(&self) -> Vec<String> {
        lock(&self.0).clone()
    }
}

impl tracing::Subscriber for WarnCapture {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Msg(String);
        impl tracing::field::Visit for Msg {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }
        let mut msg = Msg(String::new());
        event.record(&mut msg);
        if !msg.0.is_empty() {
            lock(&self.0).push(msg.0);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn oversized_subscription_userinfo_is_neither_published_nor_written_to_sidecar() {
    use tracing::instrument::WithSubscriber as _;

    let rig = Rig::new(HTTP_PROVIDER);
    let provider = rig.out.provider("p").unwrap();
    let initial_info = "upload=10; download=20; total=100; expire=200";
    rig.fetcher.serve_with(
        "http://sub.test/list",
        200,
        &[("subscription-userinfo", initial_info)],
        &list(&["n1"]),
    );
    provider.update().await.unwrap();
    let sidecar = format!("{}.subscription-info", provider.path());
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), initial_info);
    assert_eq!(provider.view().subscription.as_ref().unwrap().total, 100);

    let huge_userinfo = format!(
        "upload=1; download=2; total=3; expire=4; {}",
        "x".repeat(5000)
    );
    rig.fetcher.serve_with(
        "http://sub.test/list",
        200,
        &[("subscription-userinfo", &huge_userinfo)],
        &list(&["n2"]),
    );
    let warns = WarnCapture::default();
    provider
        .update()
        .with_subscriber(warns.clone())
        .await
        .unwrap();
    assert_eq!(names(&rig, "g"), ["n2"]);
    assert_eq!(provider.view().subscription.as_ref().unwrap().total, 100);
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), initial_info);
    assert!(
        !phases(&rig)
            .iter()
            .any(|p| matches!(p, ResourcePhase::Failed(_))),
        "oversized subscription-userinfo must not fail update: {:?}",
        phases(&rig)
    );
    assert!(
        warns
            .messages()
            .iter()
            .any(|m| m.contains("subscription-userinfo") && m.contains("4096")),
        "expected warning log for oversized subscription-userinfo, got {:?}",
        warns.messages()
    );
}

#[tokio::test]
async fn http_provider_initial_warns_on_oversized_cache_and_falls_back_to_network() {
    concord_test_support::in_test_process(
        "tests::providers::http_provider_initial_warns_on_oversized_cache_and_falls_back_to_network",
        exercise_oversized_cache_warning(),
    )
    .await;
}

async fn exercise_oversized_cache_warning() {
    use concord_common::budget::DEFAULT_RESOURCE_LIMIT;
    let warns = WarnCapture::default();
    tracing::subscriber::set_global_default(warns.clone()).unwrap();
    let rig = Rig::new(HTTP_PROVIDER);
    let provider = rig.out.provider("p").unwrap();
    let path = provider.path();
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(DEFAULT_RESOURCE_LIMIT + 1).unwrap();
    drop(file);

    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["from-http"]));
    provider.initial().await.unwrap();
    assert_eq!(names(&rig, "g"), ["from-http"]);
    assert!(
        warns.messages().iter().any(|m| {
            m.contains("local cache unusable") && m.contains(&DEFAULT_RESOURCE_LIMIT.to_string())
        }),
        "expected oversized cache warning, got {:?}",
        warns.messages()
    );
}

#[tokio::test]
async fn http_provider_initial_warns_on_bad_cache_and_falls_back_to_network() {
    concord_test_support::in_test_process(
        "tests::providers::http_provider_initial_warns_on_bad_cache_and_falls_back_to_network",
        exercise_bad_cache_warning(),
    )
    .await;
}

async fn exercise_bad_cache_warning() {
    let warns = WarnCapture::default();
    tracing::subscriber::set_global_default(warns.clone()).unwrap();
    let rig = Rig::new(HTTP_PROVIDER);
    write_file(&rig, "proxies: [");
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["from-http"]));
    rig.out.provider("p").unwrap().initial().await.unwrap();
    assert_eq!(names(&rig, "g"), ["from-http"]);
    assert_eq!(
        warns
            .messages()
            .iter()
            .filter(|m| m.contains("[Provider] p local cache unusable"))
            .count(),
        1,
        "{:?}",
        warns.messages(),
    );
}

#[tokio::test]
async fn oversized_file_provider_cache_is_rejected_with_default_64_mib_limit() {
    use concord_common::budget::DEFAULT_RESOURCE_LIMIT;

    let rig = Rig::new(FILE_PROVIDER);
    let provider = rig.out.provider("p").unwrap();
    let path = provider.path();
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(DEFAULT_RESOURCE_LIMIT + 1).unwrap();
    drop(file);
    let err = provider.update().await.unwrap_err();
    assert!(
        err.to_string().contains("length limit exceeded")
            && err
                .to_string()
                .contains(&DEFAULT_RESOURCE_LIMIT.to_string()),
        "{err}"
    );
    assert_eq!(
        find_budget_exceeded(&err).map(|b| b.limit),
        Some(DEFAULT_RESOURCE_LIMIT)
    );
}

#[tokio::test]
async fn proxy_provider_side_load_admits_length_before_copying_body() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct GuardedPayload<'a>(&'a [u8], &'a AtomicBool);

    impl AsRef<[u8]> for GuardedPayload<'_> {
        fn as_ref(&self) -> &[u8] {
            self.0
        }
    }

    impl From<GuardedPayload<'_>> for Vec<u8> {
        fn from(value: GuardedPayload<'_>) -> Self {
            value.1.store(true, Ordering::SeqCst);
            value.0.to_vec()
        }
    }

    let yaml = "proxy-providers:\n  p:\n    type: http\n    url: http://sub.test/list\n    size-limit: 128\nproxy-groups:\n  - {name: g, type: select, use: [p]}\n";
    let rig = Rig::new(yaml);
    let provider = rig.out.provider("p").unwrap();
    let oversized = list(&["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"]);
    assert!(oversized.len() > 128);

    let copied = AtomicBool::new(false);
    let err = provider
        .side_load(GuardedPayload(oversized.as_bytes(), &copied))
        .await
        .unwrap_err();
    assert_eq!(find_budget_exceeded(&err).map(|b| b.limit), Some(128));
    assert!(
        !copied.load(Ordering::SeqCst),
        "oversized side_load must reject before copying or materializing body"
    );

    provider
        .side_load(list(&["ok"]).into_bytes())
        .await
        .unwrap();
    assert_eq!(names(&rig, "g"), ["ok"]);
}

#[cfg(unix)]
#[tokio::test]
async fn proxy_provider_commit_kept_and_unsynced_preserve_consistency_and_report_warning() {
    use std::os::unix::fs::PermissionsExt as _;
    use tracing::instrument::WithSubscriber as _;

    // Keep the cache file in a subdirectory so `home.root()` stays writable for download spills
    // while the target's parent directory is switched to 0o555 / 0o300 to test commit failures.
    let yaml = "proxy-providers:
  p:
    type: http
    url: http://sub.test/list
    path: proxies/sub.yaml
    interval: 3600
proxy-groups:
  - {name: g, type: select, use: [p]}
";
    let rig = Rig::new(yaml);
    let provider = rig.out.provider("p").unwrap();
    let initial_body = list(&["kept"]);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &initial_body);
    provider.update().await.unwrap();
    let target = std::path::PathBuf::from(provider.path());
    let parent = target.parent().unwrap();
    assert_ne!(
        parent,
        rig._dir.path(),
        "target parent must be distinct from the spill root"
    );
    let initial_version = provider.version();
    assert_eq!(names(&rig, "g"), ["kept"]);
    assert_eq!(std::fs::read(&target).unwrap(), initial_body.as_bytes());

    // 1. Pre-rename failure while the old file stays on disk: make target parent read-only (0o555)
    //    so download and parse succeed and failure happens at commit (`ReplaceError::Kept`).
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
    let blocked_probe = std::fs::File::create(parent.join(".perm-probe"));
    if blocked_probe.is_err() {
        let next_body = list(&["replaced"]);
        rig.fetcher
            .serve_with("http://sub.test/list", 200, &[], &next_body);
        let err = provider.update().await.unwrap_err();
        assert!(
            matches!(err, ProviderError::Read(_)),
            "Kept failure must reach commit rather than failing during download: {err:?}"
        );
        assert_eq!(names(&rig, "g"), ["kept"]);
        assert_eq!(provider.version(), initial_version);
        assert_eq!(std::fs::read(&target).unwrap(), initial_body.as_bytes());

        // 2. Post-rename parent-dir sync failure: mode 0o300 allows temp create + rename
        //    over target while File::open(parent) in sync_parent_dir fails with EACCES.
        //    Re-send the identical rejected body to prove Kept did not poison the cached digest.
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o300)).unwrap();
        let warns = WarnCapture::default();
        provider
            .update()
            .with_subscriber(warns.clone())
            .await
            .unwrap();
        assert_eq!(names(&rig, "g"), ["replaced"]);
        assert_eq!(provider.version(), initial_version + 1);
        assert_eq!(std::fs::read(&target).unwrap(), next_body.as_bytes());
        let persist_warns: Vec<_> = warns
            .messages()
            .into_iter()
            .filter(|m| m.contains("[Provider] p ") && m.contains("directory sync failed"))
            .collect();
        assert_eq!(
            persist_warns.len(),
            1,
            "expected exactly 1 directory sync persistence warning, got {:?}",
            warns.messages()
        );

        // 3. Re-sending the identical body again must see the recorded digest and not republish.
        provider.update().await.unwrap();
        assert_eq!(provider.version(), initial_version + 1);
    } else {
        let _ = std::fs::remove_file(parent.join(".perm-probe"));
    }
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
}

struct PauseFactory {
    inner: FakeFactory,
    pause_name: &'static str,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl NodeFactory for PauseFactory {
    fn builtin(&self, which: Builtin) -> Arc<dyn Outbound> {
        self.inner.builtin(which)
    }

    fn build_def(
        &self,
        def: &concord_config::proxy::ProxyDef,
    ) -> Result<Arc<dyn Outbound>, BuildFailure> {
        self.inner.build_def(def)
    }

    fn build_map(
        &self,
        map: &serde_json::Map<String, serde_json::Value>,
        parsed: &mut dyn FnMut(&mut concord_config::proxy::ProxyDef),
    ) -> Result<Built, String> {
        if map.get("name").and_then(serde_json::Value::as_str) == Some(self.pause_name) {
            self.entered.notify_one();
            let mut open = lock(&self.release.0);
            while !*open {
                open = self.release.1.wait(open).unwrap_or_else(|e| e.into_inner());
            }
        }
        self.inner.build_map(map, parsed)
    }
}

struct NotifyWaker(Arc<tokio::sync::Notify>);

impl std::task::Wake for NotifyWaker {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.notify_one();
    }
}

#[test]
fn proxy_provider_file_and_initial_reads_do_not_regress_concurrent_side_load() {
    use std::future::Future as _;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};

    // Run both `initial()` and File `pull()` (`update_with_log`) concurrently against `side_load(B)`
    // using an explicit manual-poll + waker handshake (independent of blocking queue order/sharding):
    // while `side_load(B)` occupies the sole blocking thread inside `build_map` (holding `gate`),
    // polling `file_fut` once spawns a second blocking thread iff a pre-gate file read ran; in that
    // case we wait via waker handshake for the read of A to finish and advance `file_fut` onto `gate`
    // before releasing `side_load(B)`.
    for is_initial in [true, false] {
        let spawned = Arc::new(AtomicUsize::new(0));
        let spawned_cb = spawned.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .thread_name_fn(move || {
                let n = spawned_cb.fetch_add(1, Ordering::SeqCst) + 1;
                format!("prov-proxy-test-{n}")
            })
            .build()
            .unwrap();

        rt.block_on(async move {
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new((Mutex::new(false), Condvar::new()));
            let entered_f = entered.clone();
            let release_f = release.clone();
            let rig = Rig::with_factory(FILE_PROVIDER, move |book| {
                Arc::new(PauseFactory {
                    inner: FakeFactory { book },
                    pause_name: "new-b",
                    entered: entered_f,
                    release: release_f,
                })
            });
            let body_a = list(&["old-a"]);
            let body_b = list(&["new-b"]);
            write_file(&rig, &body_a);
            let provider = rig.out.provider("p").unwrap();

            let p_side = provider.clone();
            let b_bytes = body_b.clone().into_bytes();
            let side_task = tokio::spawn(async move { p_side.side_load(b_bytes).await });
            entered.notified().await;

            let p_file = provider.clone();
            let file_fut = async move {
                if is_initial {
                    p_file.initial().await.unwrap();
                } else {
                    p_file.update_with_log().await;
                }
            };
            tokio::pin!(file_fut);

            let woken = Arc::new(tokio::sync::Notify::new());
            let waker = std::task::Waker::from(Arc::new(NotifyWaker(woken.clone())));
            let mut cx = std::task::Context::from_waker(&waker);
            let before_poll = spawned.load(Ordering::SeqCst);
            assert!(file_fut.as_mut().poll(&mut cx).is_pending());
            if spawned.load(Ordering::SeqCst) > before_poll {
                woken.notified().await;
                assert!(file_fut.as_mut().poll(&mut cx).is_pending());
            }

            *lock(&release.0) = true;
            release.1.notify_all();

            side_task.await.unwrap().unwrap();
            file_fut.await;

            assert_eq!(
                std::fs::read(provider.path()).unwrap(),
                body_b.as_bytes(),
                "is_initial={is_initial}: disk must hold B"
            );
            assert_eq!(
                names(&rig, "g"),
                ["new-b"],
                "is_initial={is_initial}: live nodes must stay B and not regress to A"
            );
            let ver = provider.version();
            provider.side_load(body_b.into_bytes()).await.unwrap();
            assert_eq!(
                provider.version(),
                ver,
                "is_initial={is_initial}: cached digest must remain B's"
            );
        });
    }
}

#[tokio::test]
async fn a_scheduled_pull_is_left_out_while_a_manual_update_runs() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let (entered_f, release_f) = (entered.clone(), release.clone());
    let rig = Rig::with_factory(HTTP_PROVIDER, move |book| {
        Arc::new(PauseFactory {
            inner: FakeFactory { book },
            pause_name: "n1",
            entered: entered_f,
            release: release_f,
        })
    });
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &list(&["n1"]));
    let provider = rig.out.provider("p").unwrap().clone();
    let manual = tokio::spawn({
        let provider = provider.clone();
        async move { provider.update().await }
    });
    entered.notified().await;

    let scheduled = tokio::time::timeout(Duration::from_secs(5), provider.scheduled_pull()).await;
    // Released before asserting: a failure would otherwise wait on the paused build for ever.
    *lock(&release.0) = true;
    release.1.notify_all();
    manual.await.unwrap().unwrap();
    assert!(matches!(scheduled, Ok(false)), "{scheduled:?}");
    assert_eq!(lock(&rig.fetcher.requests).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_cache_dated_ahead_of_the_clock_is_refreshed_an_interval_later() {
    let rig = Rig::new(HTTP_PROVIDER);
    let body = list(&["n1"]);
    rig.fetcher
        .serve_with("http://sub.test/list", 200, &[], &body);
    write_file(&rig, &body);
    let ahead = std::time::SystemTime::now() + Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(rig.out.provider("p").unwrap().path())
        .unwrap()
        .set_modified(ahead)
        .unwrap();
    let (stop, answered) = (CancellationToken::new(), CancellationToken::new());
    answered.cancel();
    rig.out.start_background(stop.clone(), answered);
    tokio::time::sleep(Duration::from_secs(3599)).await;
    assert!(lock(&rig.fetcher.requests).is_empty());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(lock(&rig.fetcher.requests).len(), 1);
    stop.cancel();
}

#[tokio::test]
async fn proxy_provider_initial_skips_cache_and_network_when_already_published() {
    for yaml in [HTTP_PROVIDER, FILE_PROVIDER] {
        let rig = Rig::new(yaml);
        let provider = rig.out.provider("p").unwrap();
        let body_b = list(&["new-b"]);
        provider
            .side_load(body_b.clone().into_bytes())
            .await
            .unwrap();
        let updated_at_b = provider.updated_at();
        let version_b = provider.version();

        std::fs::remove_file(provider.path()).unwrap();
        rig.fetcher
            .serve_with("http://sub.test/list", 200, &[], &list(&["stale-a"]));

        let stale = provider.initial().await.unwrap();
        assert!(!stale, "already-published initial must return Ok(false)");
        assert!(
            lock(&rig.fetcher.requests).is_empty(),
            "already-published initial must not issue HTTP requests"
        );
        assert_eq!(names(&rig, "g"), ["new-b"]);
        assert_eq!(provider.version(), version_b);
        assert_eq!(provider.updated_at(), updated_at_b);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn proxy_provider_fifo_read_fails_fast_and_releases_gate() {
    let rig = Rig::new(FILE_PROVIDER);
    let provider = rig.out.provider("p").unwrap();
    let target = std::path::PathBuf::from(provider.path());
    let status = std::process::Command::new("mkfifo")
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success(), "mkfifo failed: {status}");

    let err = tokio::time::timeout(Duration::from_secs(2), provider.initial())
        .await
        .expect("FIFO read must fail fast without hanging")
        .unwrap_err();
    assert!(matches!(err, ProviderError::Read(_)), "{err:?}");

    let body_b = list(&["after-fifo"]);
    tokio::time::timeout(
        Duration::from_secs(2),
        provider.side_load(body_b.clone().into_bytes()),
    )
    .await
    .expect("gate must remain available after FIFO rejection")
    .unwrap();
    assert_eq!(names(&rig, "g"), ["after-fifo"]);
    assert_eq!(std::fs::read(&target).unwrap(), body_b.as_bytes());
}

#[test]
fn proxy_provider_failure_count_settles_once_per_attempt() {
    use std::sync::{Condvar, Mutex};

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    rt.block_on(async {
        let yaml = "proxy-providers:
  p:
    type: http
    url: http://sub.test/list
    path: proxies/sub.yaml
    interval: 3600
    size-limit: 128
proxy-groups:
  - {name: g, type: select, use: [p]}
";
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_f = entered.clone();
        let release_f = release.clone();
        let rig = Rig::with_factory(yaml, move |book| {
            Arc::new(PauseFactory {
                inner: FakeFactory { book },
                pause_name: "paused",
                entered: entered_f,
                release: release_f,
            })
        });
        let provider = rig.out.provider("p").unwrap();

        // 1. Corrupt local cache + failed HTTP fetch during `initial()` must count as 1 failure, not 2.
        let target = std::path::PathBuf::from(provider.path());
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"proxies: [not-a-valid-map").unwrap();
        rig.fetcher.serve_with("http://sub.test/list", 500, &[], "");
        assert!(provider.initial().await.is_err());
        assert_eq!(
            provider.failure_count(),
            1,
            "initial() with bad local cache + failed HTTP pull must settle as 1 failure"
        );

        // 2. Oversized `side_load()` after acquiring claim must increment failure count by 1.
        let oversized = list(&["n1", "n2", "n3", "n4", "n5", "n6", "n7", "n8"]);
        assert!(oversized.len() > 128);
        assert!(matches!(
            provider.side_load(oversized.into_bytes()).await,
            Err(ProviderError::Budget(_))
        ));
        assert_eq!(
            provider.failure_count(),
            2,
            "side_load() budget failure after claim must increment failures"
        );

        // 3. Claim conflict (`Updating`) must not increment failures; subsequent `Updated` clears to 0.
        let body_paused = list(&["paused"]);
        let p_side = provider.clone();
        let side_task =
            tokio::spawn(async move { p_side.side_load(body_paused.into_bytes()).await });
        entered.notified().await;
        assert!(matches!(
            provider.update().await,
            Err(ProviderError::Updating)
        ));
        assert!(matches!(
            provider.side_load(list(&["other"]).into_bytes()).await,
            Err(ProviderError::Updating)
        ));
        assert_eq!(
            provider.failure_count(),
            2,
            "claim conflict must not alter failure count"
        );
        *lock(&release.0) = true;
        release.1.notify_all();
        side_task.await.unwrap().unwrap();
        assert_eq!(provider.failure_count(), 0, "Updated must clear failures");

        // 4. Fail once, then succeed with `Unchanged` -> must also clear failures to 0.
        rig.fetcher.serve_with("http://sub.test/list", 503, &[], "");
        assert!(provider.update().await.is_err());
        assert_eq!(provider.failure_count(), 1);
        provider
            .side_load(list(&["paused"]).into_bytes())
            .await
            .unwrap();
        assert_eq!(provider.failure_count(), 0, "Unchanged must clear failures");
    });
}

#[tokio::test]
async fn an_inline_definition_applies_the_same_selection_as_the_initial_nodes() {
    let profile = profile(
        "proxy-providers:
  p:
    type: inline
    filter: '^keep'
    override: {additional-prefix: 'edge-'}
    payload:
      - {name: skip, type: direct}
      - {name: keep, type: direct}
proxy-groups:
  - {name: g, type: select, use: [p]}
",
    );
    let def = &profile.proxy_providers[0];
    let concord_config::provider::ProxySource::Inline { payload } = &def.source else {
        panic!("expected inline source");
    };
    let expected = def.select_proxies(payload.clone()).unwrap();
    let rig = Rig::with(&profile, Arc::new(SelectionStore::new()), None);
    drop(profile);
    let provider = rig.out.provider("p").unwrap();
    assert_eq!(names(&rig, "g"), ["edge-keep"]);
    assert_eq!(
        provider.definition("edge-keep").await.unwrap().as_ref(),
        expected.first()
    );
    assert_eq!(provider.definition("edge-skip").await.unwrap(), None);
}

#[tokio::test]
async fn provider_restores_pending_selection_before_moved() {
    let rig = Rig::new(FILE_PROVIDER);
    let group = rig.out.group("g").unwrap();
    assert!(!group.restore_pick("n2"));
    let store = rig.store.clone();
    *lock(&rig.moved.1) = Some(Box::new(move || {
        assert!(group.current_members_id_if_fresh().is_some());
        assert_eq!(store.get("g").as_deref(), Some("n2"));
    }));
    write_file(&rig, &list(&["n1", "n2"]));
    rig.out.provider("p").unwrap().initial().await.unwrap();
    assert_eq!(rig.leaf("g"), "n2");
}
