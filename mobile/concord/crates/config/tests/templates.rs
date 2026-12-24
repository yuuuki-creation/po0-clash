//! Profiles keep the maps their aliases copy under keys of their own, such as `rule-anchor:` with
//! `ip: &ip {...}` under it. mihomo ignores such keys once the aliases are expanded, so they are
//! neither reported nor kept, whichever way the profile is read: on its own (`-t`, an apply) or
//! for `profile.inspect`.

use concord_config::{LoadOptions, RawConfig, load_raw, parse_raw, profile_base};
use serde_json::Value;

/// The load's report carries the raw config's.
fn warned(raw: &RawConfig) -> Vec<String> {
    let profile = load_raw(raw.clone(), &LoadOptions::default()).unwrap();
    profile
        .warnings()
        .iter()
        .map(|w| w.path().to_string())
        .collect()
}

/// Each way in: what it warns about and the config it keeps.
fn every_path(text: &str) -> Vec<(&'static str, Vec<String>, Value)> {
    let direct = parse_raw(text.as_bytes()).unwrap();

    let base = profile_base(text.as_bytes(), None).unwrap();
    vec![
        ("profile", warned(&direct), direct.to_json()),
        ("inspect", Vec::new(), base.config),
    ]
}

fn assert_dropped(text: &str, templates: &[&str]) {
    for (way, warned, config) in every_path(text) {
        assert_eq!(warned, Vec::<String>::new(), "{way} warns");
        for template in templates {
            let mut at = &config;
            let mut kept = true;
            for part in template.split('.') {
                match at.get(part) {
                    Some(next) => at = next,
                    None => kept = false,
                }
            }
            assert!(!kept, "{way} keeps {template}");
        }
    }
}

#[test]
fn a_key_holding_anchored_maps_is_a_template() {
    let text = "rule-anchor:\n  ip: &ip {type: http, interval: 86400, behavior: ipcidr, format: mrs}\n  \
                domain: &domain {type: http, interval: 86400, behavior: domain, format: mrs}\n\
                rule-providers:\n  cn: {<<: *domain, url: 'https://x/cn.mrs'}\n  \
                cnip: {<<: *ip, url: 'https://x/cnip.mrs'}\nrules:\n  - RULE-SET,cn,DIRECT\n  - MATCH,DIRECT\n";
    assert_dropped(text, &["rule-anchor"]);
    let config = parse_raw(text.as_bytes()).unwrap().to_json();
    assert_eq!(config["rule-providers"]["cnip"]["behavior"], "ipcidr");
}

#[test]
fn an_anchored_key_is_a_template() {
    assert_dropped(
        "proxy-provider-anchor: &pp {type: http, interval: 3600, health-check: {enable: true, url: 'https://x/t'}}\n\
         proxy-providers:\n  a:\n    <<: *pp\n    url: https://x/a\n",
        &["proxy-provider-anchor"],
    );
}

#[test]
fn a_template_may_build_on_another_inside_it() {
    assert_dropped(
        "proxy-provider-anchor:\n  check: &check {enable: true, url: 'https://x/t', interval: 300}\n  \
         base: &base {type: http, interval: 3600, health-check: *check}\n  \
         lazy: &lazy {<<: *base, health-check: {<<: *check, lazy: true}}\n\
         proxy-providers:\n  a: {<<: *lazy, url: 'https://x/a'}\n",
        &["proxy-provider-anchor"],
    );
}

#[test]
fn a_list_of_anchored_items_is_a_template() {
    assert_dropped(
        "proxy-provider-anchor:\n  - &pp {type: http, interval: 3600}\nproxy-providers:\n  a: {<<: *pp, url: 'https://x/a'}\n",
        &["proxy-provider-anchor"],
    );
}

#[test]
fn anchored_lists_and_scalars_are_templates() {
    assert_dropped(
        "names: &names [a, b]\nhk: &hk '(?i)港|HK'\nfilters:\n  jp: &jp '(?i)日本|JP'\n\
         proxies:\n  - {name: a, type: direct}\n  - {name: b, type: direct}\n\
         proxy-groups:\n  - {name: g, type: select, proxies: *names, filter: *hk}\n  \
         - {name: j, type: select, proxies: [a], filter: *jp}\n",
        &["names", "hk", "filters"],
    );
}

#[test]
fn an_anchor_deep_under_a_key_makes_it_a_template() {
    assert_dropped(
        "templates:\n  providers:\n    http: &http {type: http, interval: 3600}\n\
         proxy-providers:\n  a: {<<: *http, url: 'https://x/a'}\n",
        &["templates"],
    );
}

#[test]
fn a_section_key_holding_an_anchor_is_a_template() {
    let text = "dns:\n  enable: true\n  cn-dns: &cn [223.5.5.5]\n  nameserver: *cn\n  \
                fallback-filter:\n    hold: &geo [CN]\n    geoip-code: CN\n\
                sniffer:\n  enable: true\n  ports: &ports [80, 443]\n  sniff:\n    TLS: {ports: *ports}\n";
    assert_dropped(
        text,
        &["dns.cn-dns", "dns.fallback-filter.hold", "sniffer.ports"],
    );
    let config = parse_raw(text.as_bytes()).unwrap().to_json();
    assert_eq!(
        config["dns"]["nameserver"],
        serde_json::json!(["223.5.5.5"])
    );
    assert_eq!(
        config["sniffer"]["sniff"]["TLS"]["ports"],
        serde_json::json!(["80", "443"])
    );
}

#[test]
fn a_known_key_that_holds_an_anchor_is_read_as_usual() {
    let text = "dns: &dns {enable: true, ipv6: true}\n\
                proxy-providers:\n  a: &a {type: http, url: 'https://x/a', interval: 3600}\n  \
                b: {<<: *a, url: 'https://x/b'}\n";
    for (way, warned, config) in every_path(text) {
        assert_eq!(warned, Vec::<String>::new(), "{way} warns");
        assert_eq!(config["dns"]["ipv6"], true, "{way}");
        assert_eq!(config["proxy-providers"]["b"]["interval"], 3600, "{way}");
        assert_eq!(
            config["proxy-providers"]["a"]["url"], "https://x/a",
            "{way}"
        );
    }
}

#[test]
fn a_key_that_only_uses_a_template_is_unknown() {
    let text = "base: &base {type: http, interval: 3600}\ncopy: *base\nmerged: {<<: *base, url: 'https://x'}\n";
    for (way, mut warned, config) in every_path(text) {
        warned.sort_unstable();
        if way == "inspect" {
            assert!(config.get("copy").is_some() && config.get("merged").is_some());
            continue;
        }
        assert_eq!(warned, ["copy", "merged"], "{way}");
        assert!(config.get("base").is_none(), "{way}");
    }
}

#[test]
fn a_template_in_a_fixed_section_or_copied_into_one_is_dropped() {
    let text = "tls:\n  x-tpl: &unused 1\n\
                x-base: &base\n  x-inner: &on true\n  enable: *on\n\
                dns: *base\nntp: {<<: *base, server: time.apple.com}\n\
                hosts:\n  x-host: &h 1.1.1.1\n  a.com: *h\n";
    assert_dropped(text, &["tls.x-tpl", "x-base", "dns.x-inner", "ntp.x-inner"]);
    let config = parse_raw(text.as_bytes()).unwrap().to_json();
    assert_eq!(config["dns"]["enable"], true);
    assert_eq!(config["hosts"]["x-host"], "1.1.1.1");
}

#[test]
fn a_field_of_a_fixed_section_that_holds_an_anchor_is_read_as_usual() {
    let text = "tls:\n  custom-certificates: &certs [/c.pem]\n\
                mitm:\n  client-source-address: &lan [192.168.1.0/24]\n  \
                hostname-disabled: &off [a.com]\n  skip-server-cert-verify-hostname: *off\n  \
                module-language: &lang zh-Hans\n\
                experimental:\n  quic-go-disable-gso: &gso true\n";
    for (way, warned, config) in every_path(text) {
        assert_eq!(warned, Vec::<String>::new(), "{way} warns");
        let at = |section: &str, key: &str| config[section][key].clone();
        assert_eq!(
            at("tls", "custom-certificates"),
            serde_json::json!(["/c.pem"]),
            "{way}"
        );
        assert_eq!(
            at("mitm", "client-source-address"),
            serde_json::json!(["192.168.1.0/24"]),
            "{way}"
        );
        assert_eq!(
            at("mitm", "hostname-disabled"),
            serde_json::json!(["a.com"]),
            "{way}"
        );
        assert_eq!(at("mitm", "module-language"), "zh-Hans", "{way}");
        assert_eq!(at("experimental", "quic-go-disable-gso"), true, "{way}");
    }
}
