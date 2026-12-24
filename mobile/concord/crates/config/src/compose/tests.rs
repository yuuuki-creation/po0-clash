#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use serde_json::{Value, json};

use super::*;
use crate::raw::RawConfig;

fn document(yaml: &str) -> ParsedDocument {
    read_document(yaml.as_bytes()).unwrap()
}

fn patch(entries: Value) -> Vec<PatchEntry> {
    serde_json::from_value(entries).unwrap()
}

fn patched(yaml: &str, entries: Value) -> Result<(ParsedDocument, Report)> {
    let mut doc = document(yaml);
    let mut report = Report::default();
    apply_patch(&mut doc, &patch(entries), Vec::new(), &mut report)?;
    Ok((doc, report))
}

fn root_of(doc: &ParsedDocument) -> Value {
    let mut root = doc.root.clone();
    if let Some(lines) = &doc.rules {
        root.insert("rules".into(), json!(lines.iter().collect::<Vec<_>>()));
    }
    Value::Object(root)
}

#[test]
fn a_pointer_unescapes_its_segments_and_names_a_key() {
    let pointer = Pointer::parse("/dns/nameserver-policy/+.a~1b~0c").unwrap();
    assert_eq!(pointer.segments(), ["dns", "nameserver-policy", "+.a/b~c"]);
    assert_eq!(text_of(pointer.segments()), pointer.as_str());
    assert!(Pointer::parse("").unwrap().segments().is_empty());
    assert!(Pointer::parse("dns").is_err());
    assert!(Pointer::parse("/a~2").is_err());
}

#[test]
fn replace_drops_what_the_source_wrote_before_it_is_read() {
    let (doc, _) = patched(
        "log-level: 7\nmesh: false\n",
        json!([
            {"op": "replace", "path": "/log-level", "value": "info"},
            {"op": "delete", "path": "/mesh"},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"log-level": "info"}));
    RawConfig::from_document(doc).unwrap();
    assert!(RawConfig::from_document(document("log-level: 7\n")).is_err());
}

#[test]
fn replace_makes_the_way_to_a_key_through_values_that_are_not_mappings() {
    let (doc, _) = patched(
        "dns: false\n",
        json!([{"op": "replace", "path": "/dns/enable", "value": true}]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"dns": {"enable": true}}));
}

#[test]
fn merge_follows_rfc_7386() {
    let (doc, _) = patched(
        "dns:\n  enable: false\n  nameserver: [a]\n  fallback-filter: {geoip: true, ipcidr: [x]}\n",
        json!([{"op": "merge", "path": "/dns", "value": {
            "enable": true,
            "nameserver": ["b"],
            "fallback-filter": {"geoip": null, "domain": ["d"]},
        }}]),
    )
    .unwrap();
    assert_eq!(
        root_of(&doc),
        json!({"dns": {
            "enable": true,
            "nameserver": ["b"],
            "fallback-filter": {"ipcidr": ["x"], "domain": ["d"]},
        }})
    );
    let (doc, _) = patched(
        "sniffer: off\n",
        json!([{"op": "merge", "path": "/sniffer", "value": {"enable": true}}]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"sniffer": {"enable": true}}));
    assert!(
        patched(
            "dns: {}\n",
            json!([{"op": "merge", "path": "/dns", "value": [1]}])
        )
        .is_err()
    );
    let providers = "rule-providers:\n  outbound: {type: http, url: u, behavior: domain}\n";
    for entry in [
        json!({"op": "merge", "path": "", "value": {"rule-providers": {}}}),
        json!({"op": "merge", "path": "", "value": {"rule-providers": {"gone": null}}}),
        json!({"op": "merge", "path": "/rule-providers", "value": {}}),
        json!({"op": "merge", "path": "/rule-providers/outbound", "value": {}}),
    ] {
        let (doc, _) = patched(providers, json!([entry])).unwrap();
        assert_eq!(root_of(&doc), root_of(&document(providers)), "{entry}");
    }
}

#[test]
fn a_list_written_as_one_value_takes_items_as_a_list_of_that_value() {
    let tun = "tun:\n  route-address: 1.0.0.0/8\n  route-exclude-address: 192.168.0.0/16\n";
    for (op, path, wanted) in [
        (
            "append",
            "/tun/route-exclude-address",
            json!(["192.168.0.0/16", "2.0.0.0/8"]),
        ),
        (
            "append",
            "/tun/route-address",
            json!(["1.0.0.0/8", "2.0.0.0/8"]),
        ),
        (
            "prepend",
            "/tun/route-address",
            json!(["2.0.0.0/8", "1.0.0.0/8"]),
        ),
    ] {
        let entry = json!([{"op": op, "path": path, "value": ["2.0.0.0/8"]}]);
        let (doc, _) = patched(tun, entry).unwrap();
        let key = path.rsplit('/').next().unwrap();
        assert_eq!(root_of(&doc)["tun"][key], wanted, "{op} {path}");
    }
}

#[test]
fn lists_take_items_first_or_last_and_refuse_a_value_that_is_not_a_list() {
    let (doc, _) = patched(
        "rules:\n  - MATCH,DIRECT\ntun:\n  route-exclude-address: [a]\n",
        json!([
            {"op": "prepend", "path": "/rules", "value": ["DOMAIN,a.com,REJECT"]},
            {"op": "append", "path": "/tun/route-exclude-address", "value": ["b"]},
            {"op": "append", "path": "/tun/route-address", "value": ["c"]},
        ]),
    )
    .unwrap();
    assert_eq!(
        doc.rules.as_ref().unwrap(),
        &["DOMAIN,a.com,REJECT", "MATCH,DIRECT"]
    );
    assert_eq!(
        root_of(&doc)["tun"],
        json!({"route-exclude-address": ["a", "b"], "route-address": ["c"]})
    );
    let error = patched(
        "rules: x\n",
        json!([{"op": "prepend", "path": "/rules", "value": ["A"]}]),
    )
    .unwrap_err();
    assert_eq!(error.path.as_deref(), Some("/rules"));
    let error = patched(
        "tun: {mtu: 1}\n",
        json!([{"op": "append", "path": "/tun", "value": [1]}]),
    )
    .unwrap_err();
    assert_eq!(error.path.as_deref(), Some("/tun"));
}

#[test]
fn delete_leaves_a_missing_key_alone_and_entries_apply_in_order() {
    let (doc, _) = patched(
        "a: 1\n",
        json!([
            {"op": "delete", "path": "/b/c"},
            {"op": "replace", "path": "/a", "value": 2},
            {"op": "replace", "path": "/a", "value": 3},
            {"op": "delete", "path": "/rules"},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"a": 3}));
}

#[test]
fn source_permissions_leave_proxy_ports_and_dns_to_the_host() {
    let yaml = "port: 1\nsocks-port: 2\nmixed-port: 3\nredir-port: 4\ntproxy-port: 5\n\
                dns: {listen: '127.0.0.1:1053'}\ntun: {enable: true}\nexternal-controller: ':9090'\n\
                external-controller-tls: ':9091'\nexternal-controller-unix: sock\nexternal-controller-pipe: pipe\n";
    let mut doc = document(yaml);
    let mut report = Report::default();
    restrict_source(&mut doc.root, &untrusted(), &mut report);
    assert_eq!(root_of(&doc), root_of(&document(yaml)));
    assert_eq!(report, Report::default());
    withhold_host_effects(&mut doc.root, &mut report);
    assert_eq!(
        report.host_effects,
        [
            "/tun/enable",
            "/external-controller",
            "/external-controller-tls",
            "/external-controller-unix",
            "/external-controller-pipe",
            "/dns/listen"
        ]
    );
    assert_eq!(
        root_of(&doc),
        json!({
            "port":1, "socks-port":2, "mixed-port":3, "redir-port":4, "tproxy-port":5,
            "dns":{"listen":""}, "tun":{"enable":false}, "external-controller":"",
            "external-controller-tls":"", "external-controller-unix":"", "external-controller-pipe":""
        })
    );
    assert_eq!(report.inbounds, 0);
}

fn untrusted() -> Source {
    Source {
        path: String::new(),
        inbounds: false,
        system: false,
    }
}

// FlClash v0.9.7-pre.1 task.dart: sanitizeSubscriptionConfig and _disableHostEffects.
#[test]
fn subscription_and_safe_mode_match_the_host_for_each_service() {
    for (key, value, off, count) in [
        (
            "listeners",
            json!([{"name":"a"},{"name":"b"}]),
            json!([]),
            2,
        ),
        ("tunnels", json!(["a", "b"]), json!([]), 2),
        ("ss-config", json!("ss://a"), json!(""), 1),
        ("vmess-config", json!("vmess://a"), json!(""), 1),
        ("vmess-config", json!(""), json!(""), 0),
        (
            "tuic-server",
            json!({"enable":true,"token":"x"}),
            json!({"enable":false}),
            1,
        ),
        (
            "tuic-server",
            json!({"enable":false}),
            json!({"enable":false}),
            0,
        ),
        (
            "iptables",
            json!({"enable":true}),
            json!({"enable":false}),
            0,
        ),
        (
            "ntp",
            json!({"write-to-system":true}),
            json!({"write-to-system":false}),
            0,
        ),
    ] {
        for safe in [false, true] {
            let mut doc = document("{}");
            doc.root.insert(key.into(), value.clone());
            let mut report = Report::default();
            let source = Source {
                inbounds: safe,
                system: safe,
                ..untrusted()
            };
            let losses = restrict_source(&mut doc.root, &source, &mut report);
            apply_patch(&mut doc, &[], losses, &mut report).unwrap();
            if safe {
                withhold_host_effects(&mut doc.root, &mut report);
            }
            assert_eq!(doc.root[key], off, "{key}");
            assert_eq!(report.inbounds, if safe { 0 } else { count }, "{key}");
        }
    }
}

#[test]
fn system_and_inbound_permissions_are_independent() {
    let yaml = "listeners: [x]\ntls: {custom-certificates: [c], custom-certifactes: [d]}\n\
                iptables: {enable: true}\nntp: {write-to-system: true}\n";
    for system in [false, true] {
        let mut doc = document(yaml);
        let mut report = Report::default();
        restrict_source(
            &mut doc.root,
            &Source {
                system,
                inbounds: !system,
                ..untrusted()
            },
            &mut report,
        );
        assert_eq!(
            doc.root["listeners"],
            if system { json!([]) } else { json!(["x"]) }
        );
        assert_eq!(doc.root.contains_key("tls"), system);
        assert_eq!(doc.root["iptables"]["enable"], system);
        assert_eq!(doc.root["ntp"]["write-to-system"], system);
        if !system {
            assert_eq!(
                report.removed,
                [
                    "/iptables",
                    "/ntp/write-to-system",
                    "/tls/custom-certificates",
                    "/tls/custom-certifactes"
                ]
            );
        }
    }
}

fn restricted(yaml: &str, entries: Value) -> Report {
    let mut doc = document(yaml);
    let mut report = Report::default();
    let losses = restrict_source(&mut doc.root, &untrusted(), &mut report);
    apply_patch(&mut doc, &patch(entries), losses, &mut report).unwrap();
    report
}

#[test]
fn only_settings_taken_over_by_the_patch_leave_the_count() {
    let yaml = "listeners: [x,y]\ntuic-server: {enable: true}\nss-config: ss://a\n";
    for (entry, count) in [
        (json!({"op":"replace","path":"","value":{}}), 0),
        (json!({"op":"replace","path":"/listeners","value":[]}), 2),
        (json!({"op":"delete","path":"/listeners"}), 2),
        (
            json!({"op":"merge","path":"","value":{"listeners":null,"ss-config":""}}),
            1,
        ),
        (
            json!({"op":"merge","path":"/tuic-server","value":{"enable":false}}),
            3,
        ),
        (
            json!({"op":"merge","path":"/tuic-server","value":{"port":123}}),
            4,
        ),
        (
            json!({"op":"replace","path":"/listeners","value":[],"if":{"path":"/mode","is":"global"}}),
            4,
        ),
        (json!({"op":"append","path":"/listeners","value":["z"]}), 4),
    ] {
        let report = restricted(yaml, json!([entry]));
        assert_eq!(report.inbounds, count, "{entry}");
        assert_eq!(report.removed, ["/listeners", "/ss-config", "/tuic-server"]);
    }
}

#[test]
fn a_host_that_supplies_the_mesh_and_ports_loses_no_inbounds() {
    let yaml = "mixed-port: 7890\ndns: {listen: ':53'}\nmesh: {tailscale: {enable: true, inbound: {tcp: [22]}}}\n";
    assert_eq!(restricted(yaml, json!([])).inbounds, 1);
    for mesh in [
        json!({"op":"delete","path":"/mesh"}),
        json!({"op":"replace","path":"/mesh","value":{"tailscale":{"enable":true}}}),
    ] {
        let mut doc = document(yaml);
        let mut report = Report::default();
        let losses = restrict_source(&mut doc.root, &untrusted(), &mut report);
        assert_eq!(doc.root["mesh"], json!({"tailscale":{"enable":true}}));
        apply_patch(
            &mut doc,
            &patch(json!([mesh,{"op":"replace","path":"/mixed-port","value":0}])),
            losses,
            &mut report,
        )
        .unwrap();
        assert_eq!(report.removed, ["/mesh/tailscale/inbound"]);
        assert_eq!(report.inbounds, 0);
        assert_eq!(doc.root["dns"]["listen"], ":53");
        assert_eq!(doc.root["mixed-port"], 0);
    }
}

#[test]
fn a_source_trusted_with_everything_keeps_what_it_wrote() {
    let yaml = "listeners: [{name: a}]\niptables: {enable: true}\nmixed-port: 7890\n";
    let mut doc = document(yaml);
    let mut report = Report::default();
    let source = Source {
        path: String::new(),
        inbounds: true,
        system: true,
    };
    restrict_source(&mut doc.root, &source, &mut report);
    assert_eq!(root_of(&doc), root_of(&document(yaml)));
    assert_eq!(report, Report::default());
}

#[test]
fn host_effects_are_withheld_whoever_turned_them_on() {
    let (mut doc, mut report) = patched(
        "tun: {enable: false}\nmixed-port: 7890\ntls: {custom-certificates: [c]}\n",
        json!([
            {"op": "replace", "path": "/tun/enable", "value": true},
            {"op": "replace", "path": "/external-controller", "value": "127.0.0.1:9090"},
            {"op": "replace", "path": "/listeners", "value": [{"name": "a"}]},
            {"op": "replace", "path": "/mesh/tailscale", "value": {"inbound": {"tcp": [22]}}},
            {"op": "replace", "path": "/dns/listen", "value": ":53"},
        ]),
    )
    .unwrap();
    withhold_host_effects(&mut doc.root, &mut report);
    let root = root_of(&doc);
    assert_eq!(root["tun"]["enable"], json!(false));
    assert_eq!(root["external-controller"], json!(""));
    assert_eq!(root["listeners"], json!([]));
    assert_eq!(root["mesh"], json!({"tailscale": {}}));
    assert_eq!(root["dns"]["listen"], json!(""));
    assert_eq!(root["mixed-port"], json!(7890));
    assert_eq!(root["tls"], json!({"custom-certificates": ["c"]}));
    assert_eq!(
        report.host_effects,
        [
            "/tun/enable",
            "/external-controller",
            "/listeners",
            "/mesh/tailscale/inbound",
            "/dns/listen",
        ]
    );
}

#[test]
fn an_outbound_reference_takes_the_first_candidate_the_config_defines() {
    let (doc, report) = patched(
        "proxies: [{name: HK, type: ss}]\nproxy-groups: [{name: Proxy, type: select}]\nrules: ['MATCH,Proxy']\n",
        json!([
            {"op": "prepend", "path": "/rules", "value": [
                {"rule": "DOMAIN,a.com", "outbound": ["Gone", "HK"], "otherwise": "match"},
                {"rule": "IP-CIDR,1.0.0.0/8", "outbound": ["Gone"], "otherwise": "match", "params": ["no-resolve"]},
                {"rule": "DOMAIN,b.com", "outbound": ["Gone"]},
            ]},
            {"op": "replace", "path": "/mitm", "value": {"module-policy": {
                "a": {"outbound": ["Gone", "Proxy"]},
                "b": {"outbound": ["Gone"], "otherwise": "REJECT"},
                "c": {"outbound": ["Gone"]},
            }}},
        ]),
    )
    .unwrap();
    assert_eq!(
        doc.rules.as_ref().unwrap(),
        &[
            "DOMAIN,a.com,HK",
            "IP-CIDR,1.0.0.0/8,Proxy,no-resolve",
            "MATCH,Proxy"
        ]
    );
    assert_eq!(
        root_of(&doc)["mitm"],
        json!({"module-policy": {"a": "Proxy", "b": "REJECT"}})
    );
    assert_eq!(report.unresolved, ["/rules/2", "/mitm/module-policy/c"]);
}

#[test]
fn match_is_the_sources_own_and_without_one_falls_to_direct() {
    let (doc, _) = patched(
        "proxies: [{name: HK, type: ss}]\nrules: []\n",
        json!([
            {"op": "append", "path": "/rules", "value": [
                {"rule": "DOMAIN,a.com", "outbound": ["Gone"], "otherwise": "match"},
                {"rule": "DOMAIN,b.com", "outbound": ["REJECT-DROP"]},
                "MATCH,HK",
            ]},
        ]),
    )
    .unwrap();
    assert_eq!(
        doc.rules.as_ref().unwrap(),
        &[
            "DOMAIN,a.com,DIRECT",
            "DOMAIN,b.com,REJECT-DROP",
            "MATCH,HK"
        ]
    );
}

#[test]
fn the_tailnet_is_an_outbound_only_while_the_profile_turns_it_on() {
    let rule = json!([{"op": "append", "path": "/rules", "value": [
        {"rule": "DOMAIN,a.com", "outbound": ["TAILSCALE"], "otherwise": "REJECT"},
    ]}]);
    let on = "mesh: {tailscale: {enable: true, hostname: h}}\nrules: []\n";
    let (doc, _) = patched(on, rule.clone()).unwrap();
    assert_eq!(doc.rules.as_ref().unwrap(), &["DOMAIN,a.com,TAILSCALE"]);
    RawConfig::from_document(doc).unwrap();
    let mut dialed = rule.as_array().unwrap().clone();
    dialed.insert(
        0,
        json!({"op": "replace", "path": "/mesh/tailscale/dialer-proxy",
        "value": {"outbound": ["Gone"], "otherwise": "DIRECT"}}),
    );
    let (doc, _) = patched(on, Value::Array(dialed)).unwrap();
    assert_eq!(doc.rules.as_ref().unwrap(), &["DOMAIN,a.com,TAILSCALE"]);
    assert_eq!(root_of(&doc)["mesh"]["tailscale"]["dialer-proxy"], "DIRECT");
    for off in [
        "mesh: {tailscale: {enable: false, hostname: h}}\nrules: []\n",
        "mesh: {tailscale: {}}\nrules: []\n",
        "rules: []\n",
    ] {
        let (doc, _) = patched(off, rule.clone()).unwrap();
        assert_eq!(
            doc.rules.as_ref().unwrap(),
            &["DOMAIN,a.com,REJECT"],
            "{off}"
        );
        RawConfig::from_document(doc).unwrap();
    }
}

#[test]
fn a_reference_in_any_source_resolves_against_the_patched_document() {
    let (doc, report) = patched(
        "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n",
        json!([
            {"op": "replace", "path": "/proxies", "value": [{"name": "JP", "type": "ss"}]},
            {"op": "merge", "path": "", "value": {"mitm": {"module-policy": {"a": {"outbound": ["HK", "JP"]}}}}},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc)["mitm"], json!({"module-policy": {"a": "JP"}}));
    assert!(report.unresolved.is_empty());
}

#[test]
fn a_reference_is_a_rule_in_the_rules_however_an_entry_put_it_there() {
    let source = "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n";
    let rule = json!({"rule": "DOMAIN,a.com", "outbound": ["Gone", "HK"]});
    for entry in [
        json!({"op": "merge", "path": "", "value": {"rules": [rule]}}),
        json!({"op": "replace", "path": "", "value": {"proxies": [{"name": "HK", "type": "ss"}], "rules": [rule]}}),
        json!({"op": "replace", "path": "/rules/0", "value": rule}),
    ] {
        let (doc, _) = patched(source, json!([entry])).unwrap();
        assert_eq!(doc.rules.as_ref().unwrap(), &["DOMAIN,a.com,HK"], "{entry}");
    }
}

#[test]
fn pointers_follow_rfc_6901_for_the_document_and_list_indices() {
    let (doc, _) = patched(
        "a: [x, y]\n",
        json!([
            {"op": "replace", "path": "/a/1", "value": "z"},
            {"op": "merge", "path": "", "value": {"b": 1}},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"a": ["x", "z"], "b": 1}));
    let (doc, _) = patched("a: [x, y]\n", json!([{"op": "delete", "path": "/a/0"}])).unwrap();
    assert_eq!(root_of(&doc), json!({"a": ["y"]}));
    for (entry, path) in [
        (
            json!({"op": "replace", "path": "/a/01", "value": 1}),
            "/a/01",
        ),
        (json!({"op": "replace", "path": "/a/-", "value": 1}), "/a/-"),
        (json!({"op": "replace", "path": "/a/2", "value": 1}), "/a/2"),
        (json!({"op": "delete", "path": ""}), ""),
        (json!({"op": "replace", "path": "", "value": [1]}), ""),
    ] {
        let error = patched("a: [x, y]\n", json!([entry])).unwrap_err();
        assert_eq!(error.path.as_deref(), Some(path), "{error}");
    }
}

#[test]
fn a_reference_stands_only_where_it_can_be_found_again() {
    let inside_list = json!([{"op": "replace", "path": "/a", "value": [{"outbound": ["x"]}]}]);
    assert!(patched("{}", inside_list).is_err());
    let appended = json!([{"op": "append", "path": "/a", "value": [{"outbound": ["x"]}]}]);
    assert!(patched("{}", appended).is_err());
    let unknown =
        json!([{"op": "replace", "path": "/a", "value": {"outbound": ["x"], "rule": "y"}}]);
    assert!(patched("{}", unknown).is_err());
    let (doc, report) = patched(
        "{}",
        json!([
            {"op": "replace", "path": "/a", "value": {"outbound": ["DIRECT"]}},
            {"op": "replace", "path": "/a", "value": "kept"},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"a": "kept"}));
    assert!(report.unresolved.is_empty());
}

#[test]
fn an_entry_that_completes_a_rule_makes_it_a_reference() {
    let source = "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n";
    let rule = json!({"op": "replace", "path": "/rules/0", "value": {"rule": "DOMAIN,a.com"}});
    for completed in [
        json!({"op": "merge", "path": "/rules/0", "value": {"outbound": ["REJECT"]}}),
        json!({"op": "replace", "path": "/rules/0/outbound", "value": ["REJECT"]}),
    ] {
        let (doc, _) = patched(source, json!([rule.clone(), completed.clone()])).unwrap();
        assert_eq!(
            doc.rules.as_ref().unwrap(),
            &["DOMAIN,a.com,REJECT"],
            "{completed}"
        );
    }
    let merged = json!([{"op": "merge", "path": "/rules/0", "value": {"rule": "DOMAIN,a.com", "outbound": ["HK"]}}]);
    let (doc, _) = patched(source, merged).unwrap();
    assert_eq!(doc.rules.as_ref().unwrap(), &["DOMAIN,a.com,HK"]);
}

#[test]
fn an_entry_edits_a_reference_like_any_value_while_it_stays_whole() {
    let source = "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n";
    let written = json!({"op": "prepend", "path": "/rules", "value": [
        {"rule": "DOMAIN,a.com", "outbound": ["DIRECT"], "otherwise": "REJECT"},
    ]});
    for (edit, line) in [
        (
            json!({"op": "replace", "path": "/rules/0/outbound/0", "value": "HK"}),
            "DOMAIN,a.com,HK",
        ),
        (
            json!({"op": "merge", "path": "/rules/0", "value": {"outbound": ["Gone"]}}),
            "DOMAIN,a.com,REJECT",
        ),
        (
            json!({"op": "merge", "path": "/rules/0", "value": {"outbound": ["Gone"], "otherwise": "HK"}}),
            "DOMAIN,a.com,HK",
        ),
        (
            json!({"op": "delete", "path": "/rules/0/otherwise"}),
            "DOMAIN,a.com,DIRECT",
        ),
    ] {
        let (doc, _) = patched(source, json!([written.clone(), edit.clone()])).unwrap();
        assert_eq!(
            doc.rules.as_ref().unwrap(),
            &[line, "MATCH,DIRECT"],
            "{edit}"
        );
    }
}

#[test]
fn an_entry_that_leaves_a_reference_unclear_fails_there() {
    let written = json!({"op": "prepend", "path": "/rules", "value": [
        {"rule": "DOMAIN,a.com", "outbound": ["DIRECT"], "otherwise": "REJECT"},
    ]});
    for entries in [
        json!([{"op": "prepend", "path": "/rules", "value": [{"rule": "DOMAIN,a.com", "otherwise": "DIRECT"}]}]),
        json!([{"op": "prepend", "path": "/rules", "value": [{"outbound": ["DIRECT"]}]}]),
        json!([{"op": "replace", "path": "/a", "value": {"outbound": []}}]),
        json!([{"op": "replace", "path": "/a", "value": {"outbound": ["DIRECT"], "otherwise": ["DIRECT"]}}]),
        json!([{"op": "replace", "path": "/proxies", "value": [{"name": "P", "dialer-proxy": {"otherwise": "DIRECT"}}]}]),
        json!([written.clone(), {"op": "delete", "path": "/rules/0/outbound"}]),
        json!([written.clone(), {"op": "merge", "path": "/rules/0", "value": {"outbound": null}}]),
        json!([written.clone(), {"op": "replace", "path": "/rules/0/param", "value": "x"}]),
        json!([written.clone(), {"op": "merge", "path": "/rules/0/extra", "value": {"a": 1}}]),
        json!([written.clone(), {"op": "replace", "path": "/rules/0/outbound/0/meta/outbound", "value": ["DIRECT"]}]),
    ] {
        let last = entries.as_array().unwrap().last().unwrap()["path"].clone();
        let error = patched("rules: ['MATCH,DIRECT']\n", entries.clone()).unwrap_err();
        assert_eq!(error.path.as_deref(), last.as_str(), "{entries}");
    }
}

#[test]
fn only_what_an_entry_wrote_is_a_reference() {
    let (doc, report) = patched(
        "x: {outbound: [Gone]}\nw: {z: {outbound: [Gone]}}\nrules: ['MATCH,DIRECT']\n",
        json!([
            {"op": "prepend", "path": "/rules", "value": [{"rule": "DOMAIN,a.com", "outbound": ["DIRECT"]}]},
            {"op": "delete", "path": "/rules/0"},
            {"op": "delete", "path": "/nowhere/at/all"},
            {"op": "merge", "path": "/y", "value": {"a": 1}},
        ]),
    )
    .unwrap();
    assert_eq!(root_of(&doc)["x"], json!({"outbound": ["Gone"]}));
    assert_eq!(root_of(&doc)["w"], json!({"z": {"outbound": ["Gone"]}}));
    assert_eq!(doc.rules.as_ref().unwrap(), &["MATCH,DIRECT"]);
    assert!(report.unresolved.is_empty());
}

#[test]
fn a_reference_keeps_its_place_as_its_list_moves() {
    let (doc, _) = patched(
        "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n",
        json!([
            {"op": "prepend", "path": "/rules", "value": [{"rule": "DOMAIN,a.com", "outbound": ["HK"]}]},
            {"op": "prepend", "path": "/rules", "value": [{"rule": "DOMAIN,b.com", "outbound": ["Gone"], "otherwise": "REJECT"}]},
            {"op": "prepend", "path": "/rules", "value": ["DOMAIN,c.com,DIRECT"]},
            {"op": "delete", "path": "/rules/1"},
        ]),
    )
    .unwrap();
    assert_eq!(
        doc.rules.as_ref().unwrap(),
        &["DOMAIN,c.com,DIRECT", "DOMAIN,a.com,HK", "MATCH,DIRECT"]
    );
}

#[test]
fn edits_keep_their_meaning_around_references() {
    let (doc, _) = patched("{}", json!([{"op": "append", "path": "/proxy-groups", "value": [{"name": "G", "type": "select"}]}])).unwrap();
    assert_eq!(
        root_of(&doc)["proxy-groups"],
        json!([{"name": "G", "type": "select"}])
    );
    assert!(
        patched(
            "rules: []\n",
            json!([{"op": "merge", "path": "/rules", "value": {"a": 1}}])
        )
        .is_err()
    );
    let (doc, _) = patched(
        "log-level: info\n",
        json!([{"op": "delete", "path": "/log-level/x"}]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"log-level": "info"}));
    let (doc, _) = patched(
        "a: 1\n",
        json!([{"op": "replace", "path": "/", "value": 2}]),
    )
    .unwrap();
    assert_eq!(root_of(&doc), json!({"a": 1, "": 2}));
}

#[test]
fn a_missing_container_and_an_empty_one_load_the_same() {
    for (key, list) in [
        ("proxies", true),
        ("proxy-groups", true),
        ("rules", true),
        ("proxy-providers", false),
        ("rule-providers", false),
        ("dns", false),
        ("tun", false),
        ("sniffer", false),
        ("ntp", false),
        ("hosts", false),
        ("profile", false),
    ] {
        let empty = if list { "[]" } else { "{}" };
        let missing = RawConfig::from_document(document("mode: rule\n")).unwrap();
        let given =
            RawConfig::from_document(document(&format!("mode: rule\n{key}: {empty}\n"))).unwrap();
        assert_eq!(missing.to_json(), given.to_json(), "{key}");
    }
}

#[test]
fn a_script_sees_what_the_source_wrote_with_its_containers() {
    let doc = document("mode: rule\nrules:\n  - MATCH,DIRECT\ndns: null\n");
    let input: Value = serde_json::from_str(&script_input(&doc).unwrap()).unwrap();
    assert_eq!(input["mode"], json!("rule"));
    assert_eq!(input["rules"], json!(["MATCH,DIRECT"]));
    assert_eq!(input["dns"], json!({}));
    assert_eq!(input["proxies"], json!([]));
    assert!(input.get("mesh").is_none());
    assert!(input.get("log-level").is_none());
    let back = script_output(&input.to_string()).unwrap();
    assert_eq!(back.rules.as_ref().unwrap(), &["MATCH,DIRECT"]);
    assert!(script_output("[1]").is_err());
}

#[test]
fn a_recipe_reads_with_its_defaults_and_refuses_unknown_keys() {
    let recipe_in = |bytes: &[u8]| match profile_document(bytes)? {
        ProfileDocument::Recipe(value) => Recipe::from_value(value).map(Some),
        ProfileDocument::Profile(_) => Ok(None),
    };
    let recipe = recipe_in(
        b"compose:\n  source: {path: profiles/1.yaml, inbounds: false}\n  script: s.js\n  patch:\n    - {op: replace, path: /mode, value: global}\n",
    )
    .unwrap()
    .unwrap();
    assert!(!recipe.source.inbounds && recipe.source.system && recipe.host_effects);
    assert_eq!(recipe.patch.len(), 1);
    assert!(recipe_in(b"mode: rule\n").unwrap().is_none());
    assert!(recipe_in(b"compose: {source: {path: a}}\nmode: rule\n").is_err());
    assert!(recipe_in(b"compose: {source: {path: a}}\nrules: []\n").is_err());
    assert!(recipe_in(b"compose: {source: {path: a}, extra: 1}\n").is_err());
    assert!(
        recipe_in(b"compose: {source: {path: a}, patch: [{op: replace, path: /a}]}\n").is_err()
    );
    let large = format!(
        "compose: {{source: {{path: a}}}}\n#{}\n",
        "x".repeat(2 << 20)
    );
    assert!(recipe_in(large.as_bytes()).unwrap().is_some());
}

#[test]
fn an_update_replaces_only_what_it_gives() {
    let recipe = Recipe::from_value(json!({"source": {"path": "a"}, "script": "s.js", "patch": [{"op": "delete", "path": "/a"}]})).unwrap();
    let update: RecipeUpdate =
        serde_json::from_value(json!({"source": {"inbounds": false}, "script": null})).unwrap();
    let updated = recipe.clone().updated(update);
    assert_eq!(updated.source.path, "a");
    assert!(!updated.source.inbounds);
    assert_eq!(updated.script, None);
    assert_eq!(updated.patch, recipe.patch);
}

#[test]
fn a_projection_reads_each_section_on_its_own() {
    let doc = document(
        "proxies: [{name: a, type: ss}]\nproxy-groups: [{name: g, type: select}]\ndns: false\n\
         sniffer: {enable: true}\nrules: ['DOMAIN,a,g', 'MATCH,g']\nipv6: true\n",
    );
    let sections: Vec<String> = ["dns", "sniffer", "general", "nope"]
        .map(String::from)
        .to_vec();
    let projection = project(&doc, &sections);
    assert_eq!(projection.proxies[0].name, "a");
    assert_eq!(projection.proxy_groups[0].kind, "select");
    assert_eq!(projection.rules, 2);
    assert_eq!(projection.match_rules, ["MATCH,g"]);
    let section = |name: &str| {
        &projection
            .sections
            .iter()
            .find(|(n, _)| n == name)
            .unwrap()
            .1
    };
    assert_eq!(
        section("dns").as_ref().unwrap_err().path.as_deref(),
        Some("/dns")
    );
    assert_eq!(section("sniffer").as_ref().unwrap()["enable"], json!(true));
    assert_eq!(section("general").as_ref().unwrap()["ipv6"], json!(true));
    assert!(section("nope").is_err());
}

#[test]
fn an_entry_with_a_condition_applies_only_while_it_holds() {
    let defaults = json!([{
        "op": "replace", "path": "/dns", "value": {"enable": true, "enhanced-mode": "fake-ip"},
        "if": {"path": "/dns/enable", "is-not": true},
    }]);
    for (yaml, applied) in [
        ("{}", true),
        ("dns: {enable: false}\n", true),
        ("dns: {enable: true, ipv6: true}\n", false),
    ] {
        let (doc, _) = patched(yaml, defaults.clone()).unwrap();
        assert_eq!(
            root_of(&doc)["dns"].get("enhanced-mode").is_some(),
            applied,
            "{yaml}"
        );
    }
    let (doc, _) = patched(
        "rules: ['MATCH,DIRECT']\n",
        json!([
            {"op": "replace", "path": "/mode", "value": "global"},
            {"op": "replace", "path": "/log-level", "value": "debug", "if": {"path": "/mode", "is": "global"}},
            {"op": "append", "path": "/rules", "value": ["X"], "if": {"path": "/rules/0", "is": "MATCH,DIRECT"}},
            {"op": "delete", "path": "/mode", "if": {"path": "/absent", "is": null}},
            {"op": "merge", "path": "", "value": {"ipv6": true},
                "if": {"path": "", "is": {"log-level": "debug", "rules": ["MATCH,DIRECT", "X"]}}},
        ]),
    )
    .unwrap();
    assert_eq!(
        root_of(&doc),
        json!({"log-level": "debug", "rules": ["MATCH,DIRECT", "X"], "ipv6": true})
    );
}

#[test]
fn an_entry_says_what_it_does_in_one_shape() {
    let entries = json!([
        {"op": "replace", "path": "/a", "value": null, "if": {"path": "/b", "is-not": [1]}},
        {"op": "delete", "path": "/a"},
        {"op": "append", "path": "/a", "value": [1]},
    ]);
    let read = patch(entries.clone());
    assert_eq!(serde_json::to_value(&read).unwrap(), entries);
    for wrong in [
        json!({"op": "delete", "path": "/a", "value": 1}),
        json!({"op": "replace", "path": "/a"}),
        json!({"op": "prepend", "path": "/a", "value": 1}),
        json!({"op": "replace", "path": "/a", "value": 1, "if": {"path": "/b"}}),
        json!({"op": "replace", "path": "/a", "value": 1, "if": {"path": "/b", "is": 1, "is-not": 2}}),
        json!({"op": "replace", "path": "/a", "value": 1, "unless": {"path": "/b", "is": 1}}),
    ] {
        assert!(
            serde_json::from_value::<PatchEntry>(wrong.clone()).is_err(),
            "{wrong}"
        );
    }
}

#[test]
fn a_reference_at_the_top_of_the_document_resolves_as_one_inside() {
    let source = "proxies: [{name: HK, type: ss}]\nrules: ['MATCH,DIRECT']\n";
    let to = |name: &str| json!({"outbound": [name]});
    for entries in [
        json!([{"op": "replace", "path": "/x", "value": to("HK")}]),
        json!([{"op": "replace", "path": "", "value": {"proxies": [{"name": "HK", "type": "ss"}], "x": to("HK")}}]),
        json!([{"op": "merge", "path": "", "value": {"x": to("HK")}}]),
        json!([
            {"op": "replace", "path": "/x", "value": to("Gone")},
            {"op": "replace", "path": "/x/outbound", "value": ["HK"]},
        ]),
    ] {
        let (doc, report) = patched(source, entries.clone()).unwrap();
        assert_eq!(root_of(&doc)["x"], json!("HK"), "{entries}");
        assert!(report.unresolved.is_empty(), "{entries}");
    }
    let gone = json!([{"op": "replace", "path": "/x", "value": to("Gone")}]);
    let (doc, report) = patched(source, gone).unwrap();
    assert_eq!(root_of(&doc).get("x"), None);
    assert_eq!(report.unresolved, ["/x"]);
}

#[test]
fn fill_uses_only_declared_defaults_and_preserves_present_values() {
    let entries = json!([
        {"op":"fill","path":"/mixed-port"},
        {"op":"fill","path":"/dns/fallback-filter/geoip"},
        {"op":"fill","path":"/dns/nameserver"},
        {"op":"fill","path":"/dns/fallback"},
    ]);
    assert_eq!(
        serde_json::to_value(patch(entries.clone())).unwrap(),
        entries
    );
    let (made, _) = patched("dns: {nameserver: null, fallback: []}", entries).unwrap();
    let root = root_of(&made);
    assert_eq!(
        root["mixed-port"],
        crate::keys::general_defaults()["mixed-port"]
    );
    assert_eq!(
        root["dns"],
        json!({"fallback-filter":{"geoip":false},"nameserver":null,"fallback":[]})
    );
    assert!(
        patched("unknown: 1", json!([{"op":"fill","path":"/unknown"}]))
            .unwrap_err()
            .to_string()
            .contains("no default")
    );
    assert!(
        serde_json::from_value::<PatchEntry>(json!({"op":"fill","path":"/dns","value":null}))
            .is_err()
    );
}

#[test]
fn fill_then_append_keeps_dns_overrides_and_precedes_module_replacement() {
    let servers = |dns: Value, replace: bool, module: bool| {
        let mut entries = vec![];
        if replace {
            entries.push(json!({"op":"replace","path":"/dns/nameserver","value":["1.1.1.1"]}));
        } else {
            entries.push(json!({"op":"fill","path":"/dns/nameserver"}));
        }
        entries.push(json!({"op":"append","path":"/dns/nameserver","value":["system://"]}));
        let mut source = json!({"dns":dns,"rules":["MATCH,DIRECT"]});
        if module {
            source["mitm"] = json!({"enable":true,"modules":[{"name":"dns","text":"[General]\ndns-server = 8.8.8.8\n"}]});
        }
        let (doc, _) = patched(&source.to_string(), Value::Array(entries)).unwrap();
        let raw = RawConfig::from_document(doc).unwrap();
        let profile = crate::load_raw(raw, &crate::LoadOptions::default()).unwrap();
        profile
            .dns
            .nameserver
            .into_iter()
            .map(|server| server.text)
            .collect::<Vec<_>>()
    };
    let enabled = json!({"enable":true});
    let mut expected = crate::keys::dns_defaults()["nameserver"]
        .as_array()
        .unwrap()
        .clone();
    expected.push(json!("system://"));
    assert_eq!(
        json!(servers(enabled.clone(), false, false)),
        Value::Array(expected)
    );
    for empty in [json!(null), json!([])] {
        assert_eq!(
            servers(json!({"enable":true,"nameserver":empty}), false, false),
            ["system://"]
        );
    }
    assert_eq!(
        servers(
            json!({"enable":true,"nameserver":["9.9.9.9"]}),
            false,
            false
        ),
        ["9.9.9.9", "system://"]
    );
    assert_eq!(
        servers(enabled.clone(), true, false),
        ["1.1.1.1", "system://"]
    );
    assert_eq!(servers(enabled, false, true), ["8.8.8.8"]);
}
