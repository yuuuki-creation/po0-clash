use concord_config::{Level, LoadOptions, Platform, Profile, load_str};

const NODES: &str = "\
proxies:
  - {name: a, type: socks5, server: 127.0.0.1, port: 1080}
  - {name: ts, type: zerotier}
";

/// Linux, where every key mihomo acts on anywhere is acted on.
fn load(text: &str) -> Profile {
    let options = LoadOptions {
        platform: Platform::Linux,
        ..LoadOptions::default()
    };
    load_str(text, &options).unwrap()
}

fn levels(text: &str) -> Vec<(Level, &'static str, String)> {
    load(text)
        .warnings()
        .iter()
        .map(|w| (w.level(), w.code(), w.path().to_string()))
        .collect()
}

fn assert_reported(text: &str, level: Level, code: &'static str, path: &str) {
    let found = levels(text);
    assert!(
        found.contains(&(level, code, path.to_string())),
        "{level:?} {code} {path} not in {found:?}\n{text}"
    );
}

#[test]
fn what_changes_where_traffic_goes_or_which_nodes_work_is_a_warning() {
    let groups = format!(
        "{NODES}proxy-groups:\n  - {{name: mixed, type: select, proxies: [a, ts]}}\n  \
         - {{name: only, type: select, proxies: [ts]}}\n  \
         - {{name: dflt, type: select, proxies: [a, ts], default-selected: ts}}\n"
    );
    for (code, path) in [
        ("proxy_quarantined", "proxies.ts"),
        ("group_members_dropped", "proxy-groups.mixed"),
        ("group_refused", "proxy-groups.only"),
        ("group_default_ignored", "proxy-groups.dflt"),
    ] {
        assert_reported(&groups, Level::Warning, code, path);
    }
    let chained = "proxies:\n  - {name: ts, type: zerotier}\n  \
                   - {name: b, type: socks5, server: 127.0.0.1, port: 1, dialer-proxy: ts}\n";
    assert_reported(chained, Level::Warning, "proxy_quarantined", "proxies.b");
    assert_reported(
        "proxy-providers:\n  sub:\n    type: inline\n    override:\n      override-expr: ['.udp = true']\n",
        Level::Warning,
        "provider_emptied",
        "proxy-providers.sub",
    );
    assert_reported(
        "rules:\n  - SCRIPT,gone,DIRECT\n  - MATCH,DIRECT\n",
        Level::Warning,
        "rule_unknown_script",
        "rules[0]",
    );
}

#[test]
fn what_changes_how_dns_resolves_is_a_warning() {
    let skipped = "dns:\n  nameserver: ['ts://node', 8.8.8.8]\n";
    assert_reported(skipped, Level::Warning, "not_applied", "dns.nameserver[0]");
    let dropped = "dns:\n  nameserver: ['ts://node']\n  fallback: [8.8.8.8]\n";
    assert_reported(dropped, Level::Warning, "not_applied", "dns.fallback");
    let dhcp = "dns:\n  enable: true\n  nameserver: ['dhcp://en0']\n";
    let found = levels(dhcp);
    assert!(
        found
            .iter()
            .any(|(level, code, _)| (*level, *code) == (Level::Warning, "dhcp_as_system")),
        "{found:?}"
    );
    assert_reported(
        "hosts:\n  a.test: script:nope\n",
        Level::Warning,
        "invalid_host",
        "hosts.a.test",
    );
}

#[test]
fn only_a_tun_key_that_moves_the_capture_scope_is_a_warning() {
    let text = "tun:\n  enable: true\n  exclude-uid-range: ['1:2']\n  \
                include-package: [a.b]\n  exclude-package: [c.d]\n  include-android-user: [0]\n  \
                dns-mode: fake\n";
    assert_reported(
        text,
        Level::Warning,
        "unsupported_key",
        "tun.exclude-uid-range",
    );
    for path in [
        "tun.include-package",
        "tun.exclude-package",
        "tun.include-android-user",
        "tun.dns-mode",
    ] {
        assert_reported(text, Level::Info, "unsupported_key", path);
    }
}

#[test]
fn an_inbound_that_does_not_start_is_a_warning() {
    assert_reported(
        "ss-config: \"not a url\"\n",
        Level::Warning,
        "listener_skipped",
        "ss-config",
    );
    assert_reported(
        "mixed-port: 70000\nsocks-port: -1\n",
        Level::Warning,
        "out_of_range",
        "mixed-port",
    );
    assert_reported(
        "mixed-port: 70000\nsocks-port: -1\n",
        Level::Warning,
        "out_of_range",
        "socks-port",
    );
}

#[test]
fn a_mitm_rule_that_does_not_apply_is_a_warning() {
    assert_reported(
        "mitm:\n  enable: true\n  hostname:\n    - a.test, bad host\n",
        Level::Warning,
        "mitm_line",
        "mitm.hostname[0]",
    );
    assert_reported(
        "mitm: {enable: true, hostname: 5}\n",
        Level::Warning,
        "mitm_section",
        "mitm",
    );
}

#[test]
fn what_changes_no_behaviour_is_info() {
    let cases: [(&str, &'static str, &str); 11] = [
        ("foo: bar\n", "unknown_key", "foo"),
        ("dns:\n  nope: 1\n", "unknown_key", "dns.nope"),
        ("iptables: {enable: true}\n", "unsupported_key", "iptables"),
        ("tls: {certificate: x}\n", "not_applied", "tls.certificate"),
        (
            "rule-providers:\n  cn: {type: http, behavior: domain, format: mrs, url: \"https://a.test/cn.mrs\", path: ./cn.mrs, path-in-bundle: x}\n",
            "not_applied",
            "rule-providers.cn.path-in-bundle",
        ),
        (
            "dns: {fake-ip-ttl: -1}\n",
            "out_of_range",
            "dns.fake-ip-ttl",
        ),
        (
            "ntp: {enable: true, port: 70000}\n",
            "out_of_range",
            "ntp.port",
        ),
        (
            "proxies:\n  - {name: a, type: trojan, server: h.test, port: 443, password: p, client-fingerprint: chrome_pq}\n",
            "proxy_option",
            "proxies[0]",
        ),
        (
            "listeners:\n  - {name: t, type: tunnel, port: 7000, network: [tcp, quic], target: 'a.test:1'}\n",
            "listener_option",
            "listeners[0]",
        ),
        ("hosts:\n  a.test: a.test\n", "invalid_host", "hosts.a.test"),
        (
            "proxy-groups:\n  - {name: s, type: smart, proxies: [DIRECT], policy-priority: bad}\n",
            "not_applied",
            "proxy-groups.s.policy-priority",
        ),
    ];
    for (text, code, path) in cases {
        assert_reported(text, Level::Info, code, path);
    }
}

#[test]
fn a_node_or_group_key_mihomo_ignores_too_is_info() {
    let ws = "proxies:\n  - {name: w, type: vmess, server: x, port: 1, uuid: u, cipher: auto, network: ws, ws-path: /x}\n";
    assert_reported(ws, Level::Info, "proxy_option", "proxies[0]");
    let headers = "proxy-providers:\n  p:\n    type: inline\n    payload:\n      - {name: w, type: vmess, server: x, port: 1, uuid: u, cipher: auto, network: ws, ws-headers: {Host: h}}\n";
    assert_reported(headers, Level::Info, "proxy_option", "proxy-providers.p[0]");
    for key in ["routing-mark: 7", "interface-name: en0", "dialer-proxy: x"] {
        let text =
            format!("proxy-groups:\n  - {{name: g, type: select, proxies: [DIRECT], {key}}}\n");
        let name = key.split(':').next().unwrap();
        assert_reported(
            &text,
            Level::Info,
            "not_applied",
            &format!("proxy-groups.g.{name}"),
        );
    }
}

#[test]
fn a_key_the_core_reads_past_is_info() {
    assert_reported(
        "proxies:\n  - {name: s, type: socks5, server: 127.0.0.1, port: 1080, alpn: [h2]}\n",
        Level::Info,
        "proxy_option",
        "proxies[0]",
    );
    assert_reported(
        "proxy-groups:\n  - {name: s, type: smart, proxies: [DIRECT], uselightgbm: true}\n",
        Level::Info,
        "not_applied",
        "proxy-groups.s.uselightgbm",
    );
}

#[test]
fn a_node_option_read_differently_in_a_provider_is_info() {
    let text = "proxy-providers:\n  p:\n    type: inline\n    payload:\n      - {name: a, type: trojan, server: h.test, port: 443, password: p, client-fingerprint: chrome_pq}\n";
    assert_reported(text, Level::Info, "proxy_option", "proxy-providers.p[0]");
}

#[test]
fn tun_address_keys_warn_and_a_table_index_is_info() {
    let text = "tun:\n  enable: true\n  inet6-address: ['fdfe::1/126']\n  \
                loopback-address: ['10.7.0.1']\n  iproute2-table-index: 9\n";
    for path in ["tun.inet6-address", "tun.loopback-address"] {
        assert_reported(text, Level::Warning, "unsupported_key", path);
    }
    assert_reported(
        text,
        Level::Info,
        "unsupported_key",
        "tun.iproute2-table-index",
    );
}

#[test]
fn every_general_port_out_of_range_is_a_warning() {
    let text = "port: 70000\nsocks-port: 70000\nmixed-port: 70000\nredir-port: 70000\ntproxy-port: 70000\n";
    for path in [
        "port",
        "socks-port",
        "mixed-port",
        "redir-port",
        "tproxy-port",
    ] {
        assert_reported(text, Level::Warning, "out_of_range", path);
    }
}

#[test]
fn an_entry_hosts_skips_and_a_default_listener_option_are_info() {
    assert_reported(
        "hosts:\n  \"a b.test\": 1.2.3.4\n",
        Level::Info,
        "invalid_host",
        "hosts.a b.test",
    );
    assert_reported(
        "tuic-server: {enable: true, listen: \"127.0.0.1:7900\", users: {9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68: pw}, cwnd: 4294967296}\n",
        Level::Info,
        "listener_option",
        "tuic-server.cwnd",
    );
}

#[test]
fn a_profile_with_only_info_has_no_warning() {
    let reported = load("foo: bar\niptables: {enable: true}\ndns: {fake-ip-ttl: -1}\n").warnings();
    assert!(!reported.is_empty());
    assert!(
        reported.iter().all(|w| w.level() == Level::Info),
        "{reported:?}"
    );
}

#[test]
fn unknown_entry_keys_report_once_without_values_or_changes_to_selection() {
    let text = "
proxies:
  - {name: a, type: direct, Dialer_Prox: hidden-value}
proxy-groups:
  - {name: pick, type: select, proxies: [a], use: [p], filte: hidden-value}
proxy-providers:
  p:
    type: inline
    filte: hidden-value
    payload:
      - {name: b, type: direct, udpp: hidden-value}
rule-providers:
  r: {type: inline, behavior: domain, payload: [a.test], intervall: hidden-value}
rules: ['MATCH,pick']
";
    let profile = load(text);
    let mut clean = text.replace("    filte: hidden-value\n", "");
    for key in ["Dialer_Prox", "filte", "udpp", "intervall"] {
        clean = clean.replace(&format!(", {key}: hidden-value"), "");
    }
    let baseline = load(&clean);
    assert_eq!(profile.groups[0].proxies, baseline.groups[0].proxies);
    assert_eq!(
        profile.groups[0].use_providers,
        baseline.groups[0].use_providers
    );
    let candidate = serde_json::json!({"name":"n", "type":"direct"})
        .as_object()
        .unwrap()
        .clone();
    let selected = |p: &Profile| {
        p.proxy_providers[0]
            .select_proxies(vec![candidate.clone()])
            .unwrap()
    };
    assert_eq!(selected(&profile), selected(&baseline));
    assert_eq!(
        profile.rule_providers[0].source,
        baseline.rule_providers[0].source
    );
    let warnings = profile.warnings();
    assert_eq!(warnings.len(), 5, "{warnings:?}");
    for (path, key, node) in [
        ("proxies[0]", "Dialer_Prox", Some("a")),
        ("proxy-providers.p[0]", "udpp", Some("b")),
        ("proxy-groups.pick.filte", "filte", None),
        ("proxy-providers.p.filte", "filte", None),
        ("rule-providers.r.intervall", "intervall", None),
    ] {
        let notice = warnings.iter().find(|w| w.path() == path).unwrap();
        assert_eq!(notice.level(), Level::Info);
        assert_eq!(
            notice.code(),
            if node.is_some() {
                "proxy_option"
            } else {
                "unknown_key"
            }
        );
        assert_eq!(notice.key(), Some(key));
        assert_eq!(notice.subject().map(|s| s.name.as_str()), node);
        assert!(!notice.message().contains("hidden-value"));
    }
}

#[test]
fn unknown_entry_keys_skip_folded_aliases_templates_and_inactive_fields() {
    let text = "
shared: &shared
  type: vmess
  server: a.test
  port: 443
  uuid: u
  cipher: auto
  WS_Opts: malformed-but-inactive
  Mekya_Opts: []
  mkcp-opts: malformed-but-inactive
proxies:
  - {<<: *shared, name: a, IP_VERSION: dual, ip-version: ipv4}
  - {name: wg, type: wireguard, private-key: k, ip: 10.0.0.1, port: [], peers: [{server: b.test, port: 1, public-key: p, allowed-ips: [0.0.0.0/0]}]}
proxy-groups:
  - {name: pick, type: select, include-all: true, include-all-proxies: [], tolerance: []}
proxy-providers:
  p:
    Type: inline
    url: []
    override: {up: 5, udp-over-tcp: true, skip-cert-verify: true}
    payload: [{name: b, type: direct}]
rule-providers:
  r: {type: inline, behavior: domain, header: [], payload: [a.test]}
";
    let warnings = load(text).warnings();
    assert!(
        warnings
            .iter()
            .all(|w| !w.message().contains("unknown key")),
        "{warnings:?}"
    );
}

#[test]
fn only_vmess_recognizes_its_inactive_mekya_and_mkcp_options() {
    let warnings = load(
        "
proxies:
  - {name: v, type: vmess, server: a.test, port: 443, uuid: u, cipher: auto, network: tcp, mekya-opts: {}, mkcp-opts: {}, mkcp-opt: typo}
  - {name: other, type: vless, server: a.test, port: 443, uuid: u, mekya-opts: {}, mkcp-opts: {}}
proxy-providers:
  sub:
    type: inline
    payload:
      - {name: n, type: vmess, server: a.test, port: 443, uuid: u, cipher: auto, network: ws, mekya-opts: [], mkcp-opts: []}
",
    )
    .warnings();
    let unknown: Vec<_> = warnings
        .iter()
        .filter(|w| w.message().contains("unknown key"))
        .map(|w| (w.path(), w.key()))
        .collect();
    assert_eq!(
        unknown,
        [
            ("proxies[0]", Some("mkcp-opt")),
            ("proxies[1]", Some("mekya-opts")),
            ("proxies[1]", Some("mkcp-opts")),
        ]
    );
}
