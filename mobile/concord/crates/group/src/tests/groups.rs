use super::key;
use crate::health::History;
use crate::health::ProbeResult;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::*;
use crate::node::Node;
use crate::{GroupError, Policy, SelectError};

const NODES: &str = "proxies:
  - {name: a, type: direct}
  - {name: b, type: direct}
  - {name: c, type: direct}
";

fn config(groups: &str) -> String {
    format!("{NODES}proxy-groups:\n{groups}")
}

fn members(rig: &Rig, group: &str) -> Vec<String> {
    let group = rig.out.group(group).expect("group");
    group
        .members()
        .nodes()
        .iter()
        .map(|node| node.name().to_string())
        .collect()
}

const PROVIDER: &str = "proxy-providers:
  p:
    type: inline
    payload:
      - {name: HK-01, type: direct}
      - {name: HK-02, type: direct}
      - {name: US-01, type: direct}
      - {name: JP-01, type: direct}
";

fn with_provider(groups: &str) -> String {
    format!("{PROVIDER}proxy-groups:\n{groups}")
}

#[tokio::test]
async fn a_selector_starts_on_its_first_member_and_follows_select() {
    let rig = Rig::new(&config("  - {name: g, type: select, proxies: [a, b, c]}\n"));
    assert_eq!(rig.leaf("g"), "a");
    assert_eq!(rig.out.select("g", "c").await, Ok(true));
    assert_eq!(rig.leaf("g"), "c");
    assert_eq!(rig.store.get("g").as_deref(), Some("c"));
}

#[tokio::test]
async fn select_refuses_a_missing_group_or_proxy_and_a_group_without_picks() {
    let rig = Rig::new(&config(
        "  - {name: g, type: select, proxies: [a, b]}\n  - {name: lb, type: load-balance, proxies: [a, b]}\n",
    ));
    assert_eq!(rig.out.select("g", "zzz").await, Err(SelectError::NoProxy));
    assert_eq!(rig.out.select("nope", "a").await, Err(SelectError::NoGroup));
    assert_eq!(
        rig.out.select("lb", "a").await,
        Err(SelectError::NotSelectable)
    );
    assert_eq!(
        rig.out.select("a", "a").await,
        Err(SelectError::NotSelectable)
    );
    assert_eq!(rig.store.get("g"), None);
}

#[tokio::test]
async fn clearing_a_selector_stores_an_empty_pick_and_lands_on_the_first_member() {
    let rig = Rig::new(&config("  - {name: g, type: select, proxies: [a, b]}\n"));
    rig.out.select("g", "b").await.unwrap();
    assert_eq!(rig.out.select("g", "").await, Ok(true));
    assert_eq!(rig.store.get("g").as_deref(), Some(""));
    assert_eq!(rig.leaf("g"), "a");
}

#[tokio::test]
async fn select_moves_the_route_once_per_change() {
    let rig = Rig::new(&config("  - {name: g, type: select, proxies: [a, b]}\n"));
    rig.out.select("g", "b").await.unwrap();
    let after_first = rig.moved.count();
    assert!(after_first >= 1);
    rig.out.select("g", "b").await.unwrap();
    assert_eq!(rig.moved.count(), after_first);
}

#[tokio::test]
async fn a_stored_pick_of_a_removed_member_falls_back_to_the_first() {
    let rig = Rig::new(&config("  - {name: g, type: select, proxies: [a, b]}\n"));
    rig.store.set("g", "gone");
    assert_eq!(rig.leaf("g"), "a");
}

#[tokio::test]
async fn nested_groups_resolve_to_a_leaf_with_the_chain() {
    let rig = Rig::new(&config(
        "  - {name: inner, type: select, proxies: [b, c]}\n  - {name: outer, type: select, proxies: [inner, a]}\n",
    ));
    assert_eq!(rig.leaf("outer"), "b");
    assert_eq!(rig.chain("outer"), ["b", "inner", "outer"]);
}

#[tokio::test]
async fn a_cycle_is_refused_at_build() {
    let mut profile = profile(&config(
        "  - {name: g1, type: select, proxies: [a]}\n  - {name: g2, type: select, proxies: [a]}\n",
    ));
    for def in &mut profile.groups {
        match def.name.as_str() {
            "g1" => def.proxies = vec!["g2".into()],
            "g2" => def.proxies = vec!["g1".into()],
            _ => {}
        }
    }
    let built = Rig::try_with(&profile, Arc::new(SelectionStore::new()), None);
    assert!(matches!(built, Err(GroupError::Cycle(_))));
}

#[tokio::test]
async fn a_fallback_takes_the_first_alive_member() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: f, type: fallback, proxies: [a, b, c], url: '{TEST_URL}'}}\n"
    )));
    assert_eq!(rig.leaf("f"), "a");
    rig.book.get("a").fail.store(true, Ordering::SeqCst);
    assert_eq!(rig.test("a").await, -2);
    assert_eq!(rig.leaf("f"), "b");
    rig.book.get("b").fail.store(true, Ordering::SeqCst);
    rig.test("b").await;
    assert_eq!(rig.leaf("f"), "c");
}

#[tokio::test]
async fn a_pinned_fallback_member_is_dropped_once_it_dies() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: f, type: fallback, proxies: [a, b], url: '{TEST_URL}'}}\n"
    )));
    rig.out.select("f", "b").await.unwrap();
    assert_eq!(rig.leaf("f"), "b");
    rig.book.get("b").fail.store(true, Ordering::SeqCst);
    rig.test("b").await;
    let before = rig.moved.count();
    assert_eq!(rig.leaf("f"), "a");
    assert_eq!(rig.store.get("f"), None);
    assert!(rig.moved.count() > before);
}

struct Carried(concord_common::OutboundInfo, &'static str);

#[async_trait::async_trait]
impl Outbound for Carried {
    fn info(&self) -> &OutboundInfo {
        &self.0
    }

    fn underlay(&self) -> concord_common::Underlay<'_> {
        concord_common::Underlay::Policy(self.1)
    }

    async fn connect(&self, _: &DialCx<'_>, _: &Address) -> std::io::Result<BoxStream> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn associate(
        &self,
        _: &DialCx<'_>,
        _: &Address,
    ) -> std::io::Result<Arc<dyn PacketSession>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

fn counts_direct(rig: &Rig, policy: &'static str) -> bool {
    let Some(Node::Leaf(leaf)) = rig.out.node("DIRECT") else {
        panic!("DIRECT is a node");
    };
    rig.out.counts_direct(&Carried(leaf.info().clone(), policy))
}

#[tokio::test]
async fn an_underlay_group_is_direct_only_when_no_member_can_lead_elsewhere() {
    let yaml = "proxies:
  - {name: p, type: socks5, server: p.test, port: 1080}
proxy-providers:
  sub:
    type: inline
    payload:
      - {name: HK-01, type: direct}
proxy-groups:
  - {name: device, type: select, proxies: [DIRECT, COMPATIBLE]}
  - {name: nested, type: url-test, proxies: [device, DIRECT]}
  - {name: mixed, type: select, proxies: [DIRECT, p]}
  - {name: nested-mixed, type: select, proxies: [device, mixed]}
  - {name: fallback, type: fallback, proxies: [DIRECT, p]}
  - {name: fastest, type: url-test, proxies: [DIRECT, p]}
  - {name: smart, type: smart, proxies: [DIRECT, p]}
  - {name: rotating, type: load-balance, strategy: round-robin, proxies: [DIRECT, p]}
  - {name: hashed, type: load-balance, strategy: consistent-hashing, proxies: [DIRECT, p]}
  - {name: sticky, type: load-balance, strategy: sticky-sessions, proxies: [DIRECT, p]}
  - {name: provided, type: select, proxies: [DIRECT], use: [sub]}
  - {name: unused-fallback, type: select, proxies: [DIRECT], empty-fallback: p}
  - {name: filtered, type: select, proxies: [DIRECT, p], exclude-filter: '^p$'}
  - {name: by-type, type: select, proxies: [DIRECT, REJECT], exclude-type: Reject}
  - {name: emptied, type: select, proxies: [p], exclude-filter: '^p$'}
  - {name: emptied-to-device, type: select, proxies: [p], exclude-filter: '^p$', empty-fallback: DIRECT}
  - {name: emptied-to-refusal, type: select, proxies: [DIRECT], exclude-filter: DIRECT, empty-fallback: REJECT}
  - {name: over-filtered, type: select, proxies: [filtered, emptied]}
  - {name: refusing, type: select, proxies: [DIRECT, REJECT]}
";
    let rig = Rig::new(yaml);
    for (policy, leaf) in [
        ("DIRECT", "DIRECT"),
        ("device", "DIRECT"),
        ("nested", "DIRECT"),
        ("unused-fallback", "DIRECT"),
        ("filtered", "DIRECT"),
        ("by-type", "DIRECT"),
        ("emptied", "COMPATIBLE"),
        ("emptied-to-device", "DIRECT"),
        ("over-filtered", "DIRECT"),
    ] {
        assert_eq!(rig.leaf(policy), leaf, "{policy}");
        assert!(counts_direct(&rig, policy), "{policy}");
    }
    for policy in [
        "p",
        "missing",
        "REJECT",
        "mixed",
        "nested-mixed",
        "fallback",
        "fastest",
        "smart",
        "rotating",
        "hashed",
        "sticky",
        "provided",
        "emptied-to-refusal",
        "refusing",
    ] {
        assert!(!counts_direct(&rig, policy), "{policy}");
    }
}

#[tokio::test]
async fn counting_leaves_a_fallback_pick_alone() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: f, type: fallback, proxies: [a, b], url: '{TEST_URL}'}}\n"
    )));
    rig.out.select("f", "b").await.unwrap();
    rig.book.get("b").fail.store(true, Ordering::SeqCst);
    rig.test("b").await;
    let before = rig.moved.count();
    counts_direct(&rig, "f");
    assert_eq!(rig.store.get("f").as_deref(), Some("b"));
    assert_eq!(rig.moved.count(), before);
}

#[tokio::test]
async fn counting_leaves_a_sticky_cache_alone() {
    let rig = Rig::new(&config(
        "  - {name: s, type: load-balance, strategy: sticky-sessions, proxies: [a, b]}\n",
    ));
    let group = rig.out.group("s").unwrap();
    let Policy::LoadBalance(crate::strategy::Strategy::StickySessions { cache, .. }) =
        group.policy()
    else {
        panic!("s keeps sticky sessions");
    };
    counts_direct(&rig, "s");
    assert!(lock(cache).entries.is_empty());
}

#[tokio::test(start_paused = true)]
async fn selecting_a_dead_fallback_member_probes_it_first() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: f, type: fallback, proxies: [a, b], url: '{TEST_URL}'}}\n"
    )));
    rig.book.get("b").fail.store(true, Ordering::SeqCst);
    let node = rig.out.node("b").unwrap();
    node.health()
        .record(History::Configured, &key(TEST_URL), ProbeResult::Failed);
    rig.out.select("f", "b").await.unwrap();
    assert_eq!(rig.book.get("b").connects.load(Ordering::SeqCst), 1);
    assert_eq!(rig.leaf("f"), "a");
}

#[tokio::test(start_paused = true)]
async fn routing_before_the_probe_of_a_dead_pick_leaves_the_pick_to_the_probe() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: f, type: fallback, proxies: [a, b], url: '{TEST_URL}'}}\n"
    )));
    let node = rig.out.node("b").unwrap();
    node.health()
        .record(History::Configured, &key(TEST_URL), ProbeResult::Failed);
    let staged = rig.out.stage_selection("f", "b").unwrap();
    assert_eq!(rig.leaf("f"), "a");
    rig.out.probe_selection(&staged).await;
    assert!(rig.out.settle_selection(staged));
    assert_eq!(rig.leaf("f"), "b");
    assert_eq!(rig.store.get("f").as_deref(), Some("b"));
}

#[tokio::test(start_paused = true)]
async fn a_url_test_group_picks_the_fastest_and_keeps_it_within_tolerance() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: wide, type: url-test, proxies: [a, b], url: '{TEST_URL}', tolerance: 100}}\n  - {{name: tight, type: url-test, proxies: [a, b], url: '{TEST_URL}', tolerance: 10}}\n"
    )));
    assert_eq!(
        (rig.leaf("wide").as_str(), rig.leaf("tight").as_str()),
        ("a", "a")
    );
    rig.book.get("a").set_delay(100);
    rig.book.get("b").set_delay(50);
    rig.test("a").await;
    rig.test("b").await;
    assert_eq!(
        (rig.leaf("wide").as_str(), rig.leaf("tight").as_str()),
        ("a", "b")
    );
    rig.book.get("a").set_delay(300);
    rig.test("a").await;
    assert_eq!(
        (rig.leaf("wide").as_str(), rig.leaf("tight").as_str()),
        ("b", "b")
    );
    rig.book.get("a").set_delay(20);
    rig.test("a").await;
    assert_eq!(
        (rig.leaf("wide").as_str(), rig.leaf("tight").as_str()),
        ("b", "a")
    );
}

#[tokio::test(start_paused = true)]
async fn a_url_test_group_skips_dead_members_and_honors_a_pin() {
    let rig = Rig::new(&config(&format!(
        "  - {{name: u, type: url-test, proxies: [a, b, c], url: '{TEST_URL}'}}\n"
    )));
    rig.book.get("a").fail.store(true, Ordering::SeqCst);
    rig.book.get("b").set_delay(80);
    rig.book.get("c").set_delay(30);
    for name in ["a", "b", "c"] {
        rig.test(name).await;
    }
    assert_eq!(rig.leaf("u"), "c");
    rig.out.select("u", "b").await.unwrap();
    assert_eq!(rig.leaf("u"), "b");
    assert_eq!(rig.out.group("u").unwrap().fixed(), "b");
}

#[tokio::test]
async fn round_robin_alternates_between_members() {
    let rig = Rig::new(&config(
        "  - {name: lb, type: load-balance, strategy: round-robin, proxies: [a, b]}\n",
    ));
    let picks: Vec<String> = (0..4).map(|_| rig.leaf("lb")).collect();
    assert_ne!(picks[0], picks[1]);
    assert_eq!(picks[0], picks[2]);
    assert_eq!(picks[1], picks[3]);
}

#[tokio::test]
async fn consistent_hashing_sticks_to_the_host_and_prefers_the_override() {
    let rig = Rig::new(&config(
        "  - {name: lb, type: load-balance, strategy: consistent-hashing, proxies: [a, b, c]}\n",
    ));
    let at = |dst: &str, host: Option<&str>| match rig.out.resolve(
        "lb",
        &Rig::flow(dst),
        host,
        Touch::Yes,
    ) {
        Resolved::Route { leaf, .. } => leaf.info().name.to_string(),
        _ => String::new(),
    };
    let first = at("www.example.com", None);
    for _ in 0..5 {
        assert_eq!(at("www.example.com", None), first);
    }
    let by_host = at("www.example.com", Some("www.example.com"));
    assert_eq!(by_host, first);
    assert_eq!(at("198.18.0.7", Some("www.example.com")), first);
}

#[tokio::test]
async fn a_load_balancer_is_its_own_exit_identity_and_stops_udp_consulting() {
    let rig = Rig::new(&config(
        "  - {name: lb, type: load-balance, proxies: [a, b]}\n  - {name: s, type: select, proxies: [lb]}\n",
    ));
    let resolved = rig.resolve("s");
    let Resolved::Route {
        exit_group, udp, ..
    } = &resolved
    else {
        panic!("route");
    };
    assert_eq!(exit_group.as_deref(), Some("lb"));
    assert!(*udp);
    assert_eq!(
        rig.out.exit_identity(&resolved).as_deref(),
        Some("\"lb\" LoadBalance ")
    );
}

#[tokio::test]
async fn disable_udp_on_a_group_blocks_udp_below_it() {
    let rig = Rig::new(&config(
        "  - {name: g, type: select, disable-udp: true, proxies: [a]}\n  - {name: h, type: select, proxies: [a]}\n",
    ));
    let udp = |name: &str| matches!(rig.resolve(name), Resolved::Route { udp: true, .. });
    assert!(!udp("g"));
    assert!(udp("h"));
}

#[tokio::test]
async fn udp_support_stops_at_a_load_balancer_and_follows_the_pick_elsewhere() {
    let rig = Rig::new(&config(
        "  - {name: off, type: select, disable-udp: true, proxies: [a]}\n  - {name: lb, type: load-balance, proxies: [off]}\n  - {name: lbo, type: load-balance, disable-udp: true, proxies: [a]}\n  - {name: top, type: select, proxies: [lb]}\n  - {name: fb, type: fallback, proxies: [off], url: 'http://t.test/'}\n",
    ));
    let udp = |name: &str| matches!(rig.resolve(name), Resolved::Route { udp: true, .. });
    assert!(udp("lb"));
    assert!(udp("top"));
    assert!(!udp("lbo"));
    assert!(!udp("fb"));
}

#[tokio::test]
async fn provider_filters_choose_group_members() {
    let rig = Rig::new(&with_provider(
        "  - {name: hk, type: select, use: [p], filter: HK}\n  - {name: look, type: select, use: [p], filter: '(?i)^(?!.*02).*HK'}\n  - {name: nous, type: select, use: [p], exclude-filter: 'US|JP'}\n  - {name: notype, type: select, use: [p], exclude-type: direct}\n",
    ));
    assert_eq!(members(&rig, "hk"), ["HK-01", "HK-02"]);
    assert_eq!(members(&rig, "look"), ["HK-01"]);
    assert_eq!(members(&rig, "nous"), ["HK-01", "HK-02"]);
}

#[tokio::test]
async fn an_emptied_group_falls_back_to_compatible() {
    let rig = Rig::new(&with_provider(
        "  - {name: none, type: select, use: [p], filter: zzz}\n",
    ));
    assert_eq!(rig.leaf("none"), "COMPATIBLE");
}

#[tokio::test]
async fn use_position_orders_provider_nodes_among_the_group_proxies() {
    let rig = Rig::new(&format!(
        "{NODES}{PROVIDER}proxy-groups:\n  - {{name: g, type: select, proxies: [a, b], use: [p], filter: HK, use-position: {{p: 1}}}}\n"
    ));
    assert_eq!(members(&rig, "g"), ["a", "HK-01", "HK-02", "b"]);
}

#[tokio::test]
async fn a_quarantined_provider_node_is_rejected_when_selected() {
    let rig = Rig::new(
        "proxy-providers:
  p:
    type: inline
    payload:
      - {name: good, type: direct}
      - {name: ts, type: zerotier}
proxy-groups:
  - {name: g, type: select, use: [p]}
",
    );
    assert_eq!(members(&rig, "g"), ["good"]);
    assert_eq!(rig.leaf("ts"), "<rejected>");
    rig.store.set("g", "ts");
    assert_eq!(rig.leaf("g"), "<rejected>");
}

#[tokio::test]
async fn a_selector_pinned_on_a_node_the_config_dropped_is_rejected() {
    let rig = Rig::new(
        "proxies:
  - {name: a, type: direct}
  - {name: ts, type: zerotier}
proxy-groups:
  - {name: g, type: select, proxies: [a, ts]}
",
    );
    assert_eq!(rig.leaf("g"), "a");
    rig.store.set("g", "ts");
    assert_eq!(rig.leaf("g"), "<rejected>");
}

#[tokio::test]
async fn a_group_whose_only_members_are_quarantined_is_rejected_unless_it_says_otherwise() {
    let payload = "proxy-providers:
  p:
    type: inline
    payload:
      - {name: ts, type: zerotier}
";
    let rig = Rig::new(&format!(
        "{payload}proxy-groups:\n  - {{name: g, type: select, use: [p]}}\n  - {{name: kept, type: select, use: [p], empty-fallback: DIRECT}}\n"
    ));
    assert_eq!(rig.leaf("g"), "<rejected>");
    assert_eq!(rig.leaf("kept"), "DIRECT");
}

#[tokio::test]
async fn the_policy_names_match_the_wire_types() {
    let rig = Rig::new(&config(
        "  - {name: s, type: select, proxies: [a]}\n  - {name: u, type: url-test, proxies: [a]}\n  - {name: f, type: fallback, proxies: [a]}\n  - {name: l, type: load-balance, proxies: [a]}\n",
    ));
    let kinds: Vec<&str> = ["s", "u", "f", "l"]
        .iter()
        .map(|name| rig.out.group(name).unwrap().type_name())
        .collect();
    assert_eq!(kinds, ["Selector", "URLTest", "Fallback", "LoadBalance"]);
    assert!(matches!(
        rig.out.group("s").unwrap().policy(),
        Policy::Select { .. }
    ));
}

#[tokio::test]
async fn pass_and_pass_rule_resolve_to_their_own_variants_through_a_group() {
    let rig = Rig::new(&config(
        "  - {name: g, type: select, proxies: [PASS, PASS-RULE, a]}\n",
    ));
    assert!(matches!(rig.resolve("PASS"), Resolved::Pass));
    assert!(matches!(rig.resolve("PASS-RULE"), Resolved::PassRule));
    assert!(matches!(rig.resolve("g"), Resolved::Pass));
    rig.out.select("g", "PASS-RULE").await.unwrap();
    assert!(matches!(rig.resolve("g"), Resolved::PassRule));
}

#[tokio::test]
async fn an_exclude_filter_narrows_the_members_and_not_what_the_group_tests() {
    let rig = Rig::new(&config(
        "  - {name: g, type: select, proxies: [a, b], exclude-filter: '^b$'}\n",
    ));
    assert_eq!(members(&rig, "g"), ["a"]);
    let group = rig.out.group("g").expect("group");
    let (_, tested) = group.own_check().expect("check").nodes();
    let tested: Vec<_> = tested.iter().map(|node| node.name().as_ref()).collect();
    assert_eq!(tested, ["a", "b"]);
}

#[tokio::test]
async fn a_group_keeps_its_own_proxies_when_its_provider_is_replaced() {
    let rig = Rig::new(&format!(
        "{NODES}proxy-providers:\n  p:\n    type: file\n    path: p.yaml\nproxy-groups:\n  - {{name: g, type: select, proxies: [a], use: [p]}}\n"
    ));
    let provider = rig.out.provider("p").expect("provider");
    for node in ["n1", "n2"] {
        let list = format!("proxies:\n  - {{name: {node}, type: direct}}\n");
        provider.side_load(list.as_bytes()).await.expect("loads");
        assert_eq!(members(&rig, "g"), ["a", node]);
    }
}

#[tokio::test]
async fn a_provider_node_replaces_an_excluded_proxy_of_the_group() {
    let rig = Rig::new(&format!(
        "{NODES}proxy-providers:\n  p:\n    type: file\n    path: p.yaml\nproxy-groups:\n  - {{name: g, type: select, proxies: [a], use: [p], exclude-filter: '^a$'}}\n"
    ));
    let provider = rig.out.provider("p").expect("provider");
    let list = "proxies:\n  - {name: n1, type: direct}\n";
    provider.side_load(list.as_bytes()).await.expect("loads");
    assert_eq!(members(&rig, "g"), ["n1"]);
}

#[tokio::test]
async fn udp_state_and_smart_retry_follow_the_outermost_udp_decision() {
    let rig = Rig::new(&config(
        "  - {name: s, type: smart, disable-udp: true, proxies: [a, b], url: 'http://t.test/'}
  - {name: lb, type: load-balance, proxies: [s]}
  - {name: off, type: select, disable-udp: true, proxies: [lb]}
  - {name: top, type: select, proxies: [lb]}
  - {name: muted, type: select, disable-udp: true, proxies: [DIRECT]}
",
    ));
    assert!(!rig.out.node_states(Some(&["muted".into()]))[0].udp);
    for (name, expected) in [("off", false), ("lb", true), ("top", true), ("s", false)] {
        let states = rig.out.node_states(Some(&[name.to_string()]));
        assert_eq!(states[0].udp, expected, "{name}");
        let Resolved::Route { chain, udp, .. } = rig.resolve(name) else {
            panic!("no route through {name}");
        };
        assert_eq!(udp, expected, "{name}");
        let member = rig.out.smart_member(&chain).unwrap();
        let (retry, _) = rig
            .out
            .smart_retry(&chain, &Rig::flow("example.com"), None, &[member])
            .unwrap();
        assert!(
            matches!(retry, Resolved::Route { udp, .. } if udp == expected),
            "{name}"
        );
    }
}

#[tokio::test]
async fn smart_retry_keeps_the_outer_group_when_a_provider_shadows_it() {
    let rig = Rig::new(&format!(
        "{NODES}proxy-providers:
  p: {{type: file, path: p.yaml}}
proxy-groups:
  - {{name: s, type: smart, disable-udp: true, proxies: [a, b], url: 'http://t.test/'}}
  - {{name: lb, type: load-balance, proxies: [s]}}
"
    ));
    let first = rig.resolve("lb");
    let expected_exit = rig.out.exit_identity(&first).unwrap();
    let Resolved::Route {
        chain, udp: true, ..
    } = first
    else {
        panic!("expected a UDP-capable route");
    };
    let member = rig.out.smart_member(&chain).unwrap();
    let provider = rig.out.provider("p").unwrap();
    for kind in ["direct", "zerotier"] {
        let body = format!("proxies: [{{name: lb, type: {kind}}}]");
        provider.side_load(body.into_bytes()).await.unwrap();
        assert!(rig.out.group("lb").is_none());
        let (retry, _) = rig
            .out
            .smart_retry(
                &chain,
                &Rig::flow("example.com"),
                None,
                std::slice::from_ref(&member),
            )
            .unwrap();
        let Resolved::Route {
            chain: retried,
            udp,
            exit_group,
            ..
        } = retry
        else {
            panic!("expected a retry");
        };
        let names: Vec<_> = retried.iter().map(ToString::to_string).collect();
        assert_eq!(
            (udp, exit_group.as_deref(), rig.out.exit_of_chains(&names)),
            (true, Some("lb"), Some(expected_exit.clone())),
            "{kind}"
        );
        assert_eq!(&names[1..], ["s", "lb"]);
    }
}
