#![cfg(target_os = "linux")]

mod support;

use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::Tasks;
use concord_common::sync::lock;
use concord_tun::{
    Congestion, DeviceSource, Finished, Prefix, SelfExclusion, StartError, StartStep, Starting,
    TunDeps, TunOptions, TunRunner,
};
use support::channel_sink;
use tokio::time::timeout;

const NAME: &str = "concord-down";
const RULES: std::ops::RangeInclusive<u32> = 9000..=9010;

#[derive(Default)]
struct Exclusions(Mutex<Vec<&'static str>>);

impl SelfExclusion for Exclusions {
    fn exclude(&self, device: &str, _output_mark: Option<u32>) {
        assert_eq!(device, NAME);
        lock(&self.0).push("exclude");
    }

    fn release(&self) {
        lock(&self.0).push("release");
    }
}

fn options() -> TunOptions {
    TunOptions {
        device: Some(NAME.to_owned()),
        auto_route: true,
        inet4_address: vec![Prefix::parse("198.18.0.1/30").unwrap()],
        inet6_address: vec![Prefix::parse("fdfe:dcba:9876::1/126").unwrap()],
        ..TunOptions::default()
    }
}

fn start(options: &TunOptions) -> (Starting, Arc<Exclusions>) {
    let (sink, _tcp, _udp) = channel_sink();
    let exclusions = Arc::new(Exclusions::default());
    let deps = TunDeps {
        sink,
        dns: None,
        congestion: Congestion::Cubic,
        exclusion: Some(Arc::clone(&exclusions) as Arc<dyn SelfExclusion>),
        address_sets: None,
        tasks: Tasks::current(Default::default(), Default::default()),
    };
    (
        TunRunner::start(options, DeviceSource::Create, deps),
        exclusions,
    )
}

fn ip(args: &[&str]) -> (bool, String) {
    let out = Command::new("ip").args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn interface_exists() -> bool {
    ip(&["link", "show", "dev", NAME]).0
}

/// What the host still holds of a generation: rules in Concord's range, routes in its table,
/// the interface.
fn left_over() -> Vec<String> {
    let mut left = Vec::new();
    // Naming a table nothing has created fails the command, so every table is listed.
    let listed = |args: &[&str]| {
        let (ok, out) = ip(args);
        assert!(ok, "ip {args:?} failed");
        out
    };
    for family in ["-4", "-6"] {
        for line in listed(&[family, "rule", "show"]).lines() {
            let priority = line.split(':').next().and_then(|p| p.trim().parse().ok());
            if priority.is_some_and(|p| RULES.contains(&p)) {
                left.push(format!("rule {line}"));
            }
        }
        for line in listed(&[family, "route", "show", "table", "all"]).lines() {
            if line.contains("table 2022 ") {
                left.push(format!("route {line}"));
            }
        }
    }
    if interface_exists() {
        left.push(format!("interface {NAME}"));
    }
    left
}

async fn ended(finished: Finished) {
    timeout(Duration::from_secs(10), finished.wait())
        .await
        .expect("the generation did not end");
}

fn closed_clean(exclusions: &Exclusions, what: &str) {
    assert_eq!(left_over(), Vec::<String>::new(), "{what}");
    assert_eq!(*lock(&exclusions.0), ["exclude", "release"], "{what}");
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_start_dropped_at_once_leaves_nothing() {
    let (starting, exclusions) = start(&options());
    let finished = starting.finished();
    drop(starting);
    ended(finished).await;
    closed_clean(&exclusions, "start dropped");
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_stop_dropped_at_once_still_undoes_everything() {
    let (starting, exclusions) = start(&options());
    let finished = starting.finished();
    let runner = starting.wait().await.unwrap();
    drop(runner.stop());
    ended(finished).await;
    closed_clean(&exclusions, "stop dropped");
}

/// A persistent interface outlives the generation, so its routes go only by being deleted.
#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_stop_deletes_the_routes_of_an_interface_that_stays() {
    assert!(ip(&["tuntap", "add", "dev", NAME, "mode", "tun"]).0);
    let (starting, exclusions) = start(&options());
    let finished = starting.finished();
    let runner = match starting.wait().await {
        Ok(runner) => runner,
        Err(StartError { detail, .. }) => panic!("{detail}"),
    };
    let held = left_over();
    assert!(
        held.iter().any(|line| line.starts_with("route ")),
        "{held:?}"
    );
    runner.stop().await;
    ended(finished).await;
    assert_eq!(left_over(), [format!("interface {NAME}")]);
    assert_eq!(*lock(&exclusions.0), ["exclude", "release"]);
    assert!(ip(&["tuntap", "del", "dev", NAME, "mode", "tun"]).0);
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_rule_left_in_concords_range_is_swept() {
    let (ok, _) = ip(&[
        "rule",
        "add",
        "priority",
        "9010",
        "from",
        "10.99.0.0/16",
        "lookup",
        "2022",
    ]);
    assert!(ok);
    let (starting, exclusions) = start(&options());
    let finished = starting.finished();
    let runner = match starting.wait().await {
        Ok(runner) => runner,
        Err(StartError { detail, .. }) => panic!("{detail}"),
    };
    let rules = ip(&["rule", "show"]).1;
    assert!(!rules.contains("10.99.0.0/16"));
    assert!(
        rules.lines().any(|line| line.starts_with("9000:")),
        "{rules}"
    );
    runner.stop().await;
    ended(finished).await;
    closed_clean(&exclusions, "after the sweep");
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn without_auto_route_a_stale_copy_of_the_rule_is_replaced_and_others_stay() {
    let without = TunOptions {
        auto_route: false,
        iproute2_rule_index: 9100,
        ..options()
    };
    let held = |family: &str, oif: &str| -> Vec<String> {
        ip(&[family, "rule", "show"])
            .1
            .lines()
            .filter(|line| line.contains(&format!("oif {oif} ")))
            .filter_map(|line| line.split(':').next().map(|p| p.trim().to_owned()))
            .collect()
    };
    for args in [
        &[
            "-6", "rule", "add", "priority", "100", "oif", NAME, "lookup", "2022",
        ][..],
        &[
            "-6", "rule", "add", "priority", "500", "oif", "lo", "lookup", "2023",
        ][..],
        &[
            "-4", "rule", "add", "priority", "50", "oif", "lo", "lookup", "2023",
        ][..],
    ] {
        assert!(ip(args).0, "failed to add rule: {args:?}");
    }
    let (starting, exclusions) = start(&without);
    let finished = starting.finished();
    let runner = match starting.wait().await {
        Ok(runner) => runner,
        Err(StartError { detail, .. }) => panic!("{detail}"),
    };
    assert_eq!(
        (held("-6", NAME), held("-6", "lo"), held("-4", "lo")),
        (vec!["499".into()], vec!["500".into()], vec!["50".into()])
    );
    assert!(
        ip(&["-6", "route", "show", "table", "2022"])
            .1
            .contains("default"),
        "without auto_route an IPv6 tun installs ::/0 in its private table"
    );
    runner.stop().await;
    ended(finished).await;
    assert_eq!(
        (held("-6", NAME), held("-6", "lo"), held("-4", "lo")),
        (vec![], vec!["500".into()], vec!["50".into()])
    );
    for args in [
        &[
            "-6", "rule", "del", "priority", "500", "oif", "lo", "lookup", "2023",
        ][..],
        &[
            "-4", "rule", "del", "priority", "50", "oif", "lo", "lookup", "2023",
        ][..],
    ] {
        assert!(ip(args).0, "failed to delete rule: {args:?}");
    }
    closed_clean(&exclusions, "after a start without auto_route");
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn without_auto_route_explicit_route_address_is_installed_and_removed() {
    let mut without = options();
    without.auto_route = false;
    without.inet6_address.clear();
    without.route_address = vec![Prefix::parse("10.99.0.0/16").unwrap()];
    let (starting, exclusions) = start(&without);
    let finished = starting.finished();
    let runner = match starting.wait().await {
        Ok(runner) => runner,
        Err(StartError { detail, .. }) => panic!("{detail}"),
    };
    assert!(
        ip(&["-4", "route", "show", "table", "2022"])
            .1
            .contains("10.99.0.0/16")
    );
    runner.stop().await;
    ended(finished).await;
    closed_clean(
        &exclusions,
        "after explicit route_address without auto_route",
    );
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_conflicting_route_in_the_private_table_fails_start_and_stays_intact() {
    let (ok, _) = ip(&["link", "set", "lo", "up"]);
    assert!(ok);
    let (ok, _) = ip(&[
        "-4", "route", "add", "default", "dev", "lo", "table", "2022",
    ]);
    assert!(ok);
    let (starting, exclusions) = start(&options());
    let finished = starting.finished();
    let err = starting
        .wait()
        .await
        .err()
        .expect("route conflict must fail start");
    assert_eq!(err.step, StartStep::Routes);
    assert_eq!(err.kind, std::io::ErrorKind::AlreadyExists);
    assert!(
        err.detail.contains("File exists") || err.detail.contains("os error 17"),
        "unexpected route conflict detail: {}",
        err.detail
    );
    ended(finished).await;
    assert!(
        ip(&["-4", "route", "show", "table", "2022"])
            .1
            .contains("default dev lo"),
        "existing route must survive conflict and rollback"
    );
    let (ok, _) = ip(&[
        "-4", "route", "del", "default", "dev", "lo", "table", "2022",
    ]);
    assert!(ok);
    closed_clean(&exclusions, "after route conflict rollback");
}
