//! Which wrongly typed values refuse a profile as it is read, which wait until it is applied, and
//! which refuse it at neither point.

use concord_config::raw::RawConfig;
use concord_config::{Capabilities, ConfigError, LoadOptions, Platform, load_raw, parse_raw_str};
use serde_json::{Value, json};

fn read(text: &str) -> Option<ConfigError> {
    parse_raw_str(text).err()
}

fn apply_on(text: &str, platform: Platform) -> Result<(), ConfigError> {
    let options = LoadOptions {
        capabilities: Capabilities::default(),
        platform,
        ..LoadOptions::default()
    };
    load_raw(parse_raw_str(text)?, &options).map(drop)
}

fn assert_each<T>(cases: &[T], wrong: impl Fn(&T) -> Option<String>) {
    let wrong: Vec<String> = cases.iter().filter_map(wrong).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn assert_refused_on_read(cases: &[(&str, &str)]) {
    assert_each(cases, |(text, key)| match read(text) {
        None => Some(format!("read: {text}")),
        Some(err) if !err.to_string().contains(key) => Some(format!("{text}: {err}")),
        Some(_) => None,
    });
}

fn assert_refused_on_apply(cases: &[(&str, &str)]) {
    assert_each(cases, |(text, key)| {
        if let Some(err) = read(text) {
            return Some(format!("refused on read: {text}: {err}"));
        }
        match apply_on(text, Platform::Linux) {
            Ok(()) => Some(format!("applied: {text}")),
            Err(err) if !err.to_string().contains(key) => Some(format!("{text}: {err}")),
            Err(_) => None,
        }
    });
}

fn assert_runs(cases: &[&str]) {
    assert_each(cases, |text| {
        if let Some(err) = read(text) {
            return Some(format!("refused on read: {text}: {err}"));
        }
        let err = apply_on(text, Platform::Linux).err()?;
        Some(format!("refused on apply: {text}: {err}"))
    });
}

#[test]
fn a_subscription_with_a_list_for_a_dns_switch_is_refused_on_read() {
    let text =
        "dns:\n  enable: true\n  nameserver: [1.1.1.1]\n  prefer-h3: []\nrules: ['MATCH,DIRECT']\n";
    assert_refused_on_read(&[(text, "dns.prefer-h3")]);
}

#[test]
fn a_wrongly_typed_dns_value_is_refused_on_read() {
    assert_refused_on_read(&[
        ("dns: {ipv6: []}", "dns.ipv6"),
        ("dns: {use-hosts: maybe}", "dns.use-hosts"),
        ("dns: {use-system-hosts: {}}", "dns.use-system-hosts"),
        ("dns: {respect-rules: []}", "dns.respect-rules"),
        ("dns: {fallback-lazy-query: []}", "dns.fallback-lazy-query"),
        (
            "dns: {direct-nameserver-follow-policy: []}",
            "dns.direct-nameserver-follow-policy",
        ),
        ("dns: {ipv6-timeout: soon}", "dns.ipv6-timeout"),
        ("dns: {fake-ip-ttl: []}", "dns.fake-ip-ttl"),
        ("dns: {cache-max-size: big}", "dns.cache-max-size"),
        ("dns: {listen-routing-mark: {}}", "dns.listen-routing-mark"),
        ("dns: {fake-ip-range: []}", "dns.fake-ip-range"),
        ("dns: {fake-ip-range6: {}}", "dns.fake-ip-range6"),
        ("dns: {cache-algorithm: []}", "dns.cache-algorithm"),
        ("dns: {listen: []}", "dns.listen"),
        ("dns: {fake-ip-filter-mode: odd}", "dns.fake-ip-filter-mode"),
        ("dns: {default-nameserver: {}}", "dns.default-nameserver"),
        (
            "dns: {proxy-server-nameserver: {}}",
            "dns.proxy-server-nameserver",
        ),
        ("dns: {direct-nameserver: [[a]]}", "dns.direct-nameserver"),
        ("dns: {fallback: {}}", "dns.fallback"),
        ("dns: {fake-ip-filter: {}}", "dns.fake-ip-filter"),
        ("dns: {nameserver-policy: []}", "dns.nameserver-policy"),
        (
            "dns: {proxy-server-nameserver-policy: x}",
            "dns.proxy-server-nameserver-policy",
        ),
        ("dns: {fallback-filter: []}", "dns.fallback-filter"),
    ]);
}

#[test]
fn a_wrongly_typed_tun_value_is_refused_on_read() {
    assert_refused_on_read(&[
        ("tun: {strict-route: []}", "tun.strict-route"),
        (
            "tun: {disable-icmp-forwarding: {}}",
            "tun.disable-icmp-forwarding",
        ),
        ("tun: {gso: []}", "tun.gso"),
        ("tun: {mtu: -1}", "tun.mtu"),
        ("tun: {udp-timeout: long}", "tun.udp-timeout"),
        (
            "tun: {congestion-controller: []}",
            "tun.congestion-controller",
        ),
        ("tun: {include-interface: {}}", "tun.include-interface"),
        ("tun: {exclude-interface: {}}", "tun.exclude-interface"),
        ("tun: {include-uid: [x]}", "tun.include-uid"),
        ("tun: {exclude-uid: [-1]}", "tun.exclude-uid"),
        ("tun: {exclude-src-port: [70000]}", "tun.exclude-src-port"),
        ("tun: {exclude-dst-port: [{}]}", "tun.exclude-dst-port"),
        ("tun: {route-address: [x]}", "tun.route-address"),
        (
            "tun: {route-exclude-address: {}}",
            "tun.route-exclude-address",
        ),
        ("tun: {inet4-route-address: [x]}", "tun.inet4-route-address"),
        ("tun: {inet6-route-address: [x]}", "tun.inet6-route-address"),
        (
            "tun: {inet4-route-exclude-address: [x]}",
            "tun.inet4-route-exclude-address",
        ),
        (
            "tun: {inet6-route-exclude-address: [x]}",
            "tun.inet6-route-exclude-address",
        ),
    ]);
}

#[test]
fn a_wrongly_typed_sniffer_value_is_refused_on_read() {
    assert_refused_on_read(&[
        ("sniffer: {enable: []}", "sniffer.enable"),
        (
            "sniffer: {override-destination: {}}",
            "sniffer.override-destination",
        ),
        (
            "sniffer: {force-dns-mapping: []}",
            "sniffer.force-dns-mapping",
        ),
        ("sniffer: {parse-pure-ip: []}", "sniffer.parse-pure-ip"),
        ("sniffer: {force-domain: {}}", "sniffer.force-domain"),
        ("sniffer: {skip-domain: {}}", "sniffer.skip-domain"),
        (
            "sniffer: {skip-src-address: {}}",
            "sniffer.skip-src-address",
        ),
        (
            "sniffer: {skip-dst-address: {}}",
            "sniffer.skip-dst-address",
        ),
        ("sniffer: {sniff: [TLS]}", "sniffer.sniff"),
        ("sniffer: {port-whitelist: {}}", "sniffer.port-whitelist"),
        ("sniffer: {sniffing: {}}", "sniffer.sniffing"),
    ]);
}

#[test]
fn a_wrongly_typed_ntp_value_is_refused_on_read() {
    assert_refused_on_read(&[
        ("ntp: {enable: []}", "ntp.enable"),
        ("ntp: {server: []}", "ntp.server"),
        ("ntp: {dialer-proxy: {}}", "ntp.dialer-proxy"),
        ("ntp: {port: ntp}", "ntp.port"),
        ("ntp: {interval: []}", "ntp.interval"),
    ]);
}

#[test]
fn the_fallback_filter_is_judged_only_beside_a_fallback_that_is_asked() {
    assert_refused_on_read(&[
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {geoip: []}}",
            "dns.fallback-filter.geoip",
        ),
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {geoip-code: []}}",
            "dns.fallback-filter.geoip-code",
        ),
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {geosite: {}}}",
            "dns.fallback-filter.geosite",
        ),
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {domain: {}}}",
            "dns.fallback-filter.domain",
        ),
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {ipcidr: {}}}",
            "dns.fallback-filter.ipcidr",
        ),
        (
            "dns: {nameserver: ['ts://n', 'system://'], fallback: [8.8.8.8], fallback-filter: {geoip: []}}",
            "dns.fallback-filter.geoip",
        ),
    ]);
    assert_runs(&[
        "dns: {fallback-filter: {geoip: []}}",
        "dns: {nameserver: ['ts://n'], fallback: [8.8.8.8], fallback-filter: {geoip: []}}",
    ]);
}

#[test]
fn the_older_sniffer_keys_are_judged_only_without_sniff() {
    assert_runs(&["sniffer: {sniff: {TLS: {}}, sniffing: {}, port-whitelist: {}}"]);
}

#[test]
fn a_value_the_host_replaces_is_refused_by_the_apply() {
    assert_refused_on_apply(&[
        ("tun: {enable: []}", "tun.enable"),
        ("tun: {device: []}", "tun.device"),
        ("tun: {auto-route: []}", "tun.auto-route"),
        (
            "tun: {auto-detect-interface: []}",
            "tun.auto-detect-interface",
        ),
        ("tun: {dns-hijack: {}}", "tun.dns-hijack"),
        ("dns: {enable: []}", "dns.enable"),
        ("dns: {enhanced-mode: odd}", "dns.enhanced-mode"),
        (
            "dns: {enable: false, enhanced-mode: odd}",
            "dns.enhanced-mode",
        ),
        ("dns: {enable: false, nameserver: {}}", "dns.nameserver"),
        ("ntp: {write-to-system: []}", "ntp.write-to-system"),
        ("geox-url: {mmdb: []}", "geox-url.mmdb"),
        ("listeners: {}", "listeners"),
        ("tunnels: {}", "tunnels"),
    ]);
}

#[test]
fn what_the_host_keeps_of_an_enabled_dns_section_is_refused_on_read() {
    assert_refused_on_read(&[
        (
            "dns: {enable: true, enhanced-mode: odd}",
            "dns.enhanced-mode",
        ),
        ("dns: {enable: true, nameserver: {}}", "dns.nameserver"),
    ]);
}

#[test]
fn an_auto_redirect_key_is_judged_by_the_platform_that_applies_it() {
    for (key, value) in [
        ("auto-redirect-input-mark", "-1"),
        ("auto-redirect-output-mark", "x"),
        ("auto-redirect-iproute2-fallback-rule-index", "[1]"),
        ("route-address-set", "{}"),
        ("route-exclude-address-set", "[1]"),
    ] {
        let text = format!("tun: {{enable: true, auto-redirect: true, {key}: {value}}}");
        assert_eq!(read(&text), None, "{text}");
        let err = apply_on(&text, Platform::Linux).expect_err(&text);
        assert!(err.to_string().contains(key), "{text}: {err}");
        apply_on(&text, Platform::Android).unwrap_or_else(|err| panic!("{text}: {err}"));
    }
}

#[test]
fn weakly_typed_values_still_read_and_load() {
    assert_runs(&[
        "dns: {prefer-h3: 'true', ipv6: 0, use-hosts: 'off', fake-ip-ttl: '5'}",
        "dns: {enable: 'yes', nameserver: 1.1.1.1, fake-ip-filter: a.test}",
        "dns: {ipv6-timeout: 999999999999, cache-max-size: 999999999999}",
        "dns: {PREFER-H3: 'true', listen: 53}",
        "tun: {mtu: '1500', gso: 1, device: 5, exclude-dst-port: 53}",
        "sniffer: {enable: 'true', force-domain: a.test}",
        "ntp: {port: '123', interval: 999999999999, server: 1}",
    ]);
}

#[test]
fn values_the_load_does_not_refuse_still_read_and_load() {
    assert_runs(&[
        "profile: {store-selected: [], store-fake-ip: {}}",
        "experimental: {dialer-ip4p-convert: [], quic-go-disable-ecn: {}}",
        "tls: {certificate: [], custom-certifactes: {}}",
        "tuic-server: {enable: []}",
        "ss-config: []\nvmess-config: {}",
        "sniffer: {sniff: {TLS: [], HTTP: {override-destination: []}}}",
        "tun: {auto-redirect: [], stack: [], inet6-address: {}, loopback-address: 5}",
        "tun: {auto-redirect-input-mark: x, route-address-set: {}}",
        "iptables: []\nexternal-ui: []\ngeodata-mode: []",
        "dns: {some-future-key: []}\nsome-future-section: []",
    ]);
}

type Edit = fn(&mut RawConfig, Value);

const EDITS: [(&str, &str, Edit); 5] = [
    ("general", "ipv6", |raw, value| {
        raw.general_mut().insert("ipv6".into(), value);
    }),
    ("dns", "prefer-h3", |raw, value| {
        raw.dns_mut().insert("prefer-h3".into(), value);
    }),
    ("tun", "strict-route", |raw, value| {
        raw.tun_mut().insert("strict-route".into(), value);
    }),
    ("sniffer", "parse-pure-ip", |raw, value| {
        raw.sniffer_mut().insert("parse-pure-ip".into(), value);
    }),
    ("ntp", "enable", |raw, value| {
        raw.ntp_mut().insert("enable".into(), value);
    }),
];

fn switches(raw: RawConfig) -> Result<[bool; 5], ConfigError> {
    let profile = load_raw(raw, &LoadOptions::default())?;
    Ok([
        profile.general.ipv6,
        profile.dns.prefer_h3,
        profile.tun.strict_route,
        profile.sniffer.parse_pure_ip,
        profile.ntp.enable,
    ])
}

const ALL_ON: &str = "ipv6: true\ndns: {prefer-h3: true}\ntun: {strict-route: true}\nsniffer: {parse-pure-ip: true}\nntp: {enable: true}";

#[test]
fn a_section_changed_after_reading_loads_as_changed() {
    let read = parse_raw_str(ALL_ON).unwrap();
    assert_eq!(switches(read.clone()), Ok([true; 5]));
    let mut wrong = Vec::new();
    for (index, (section, key, edit)) in EDITS.into_iter().enumerate() {
        let mut raw = read.clone();
        edit(&mut raw, json!(false));
        let mut expected = [true; 5];
        expected[index] = false;
        let loaded = switches(raw);
        if loaded != Ok(expected) {
            wrong.push(format!("{section}.{key}: {loaded:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(switches(read), Ok([true; 5]));
}

#[test]
fn a_section_made_wrong_after_reading_is_refused() {
    let read = parse_raw_str(ALL_ON).unwrap();
    let mut wrong = Vec::new();
    for (section, key, edit) in EDITS {
        let mut raw = read.clone();
        edit(&mut raw, json!([{}]));
        match switches(raw) {
            Err(err) if err.to_string().contains(key) => {}
            loaded => wrong.push(format!("{section}.{key}: {loaded:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_section_replaced_after_reading_loads_as_replaced() {
    let mut raw = parse_raw_str(ALL_ON).unwrap();
    let section = |value: Value| value.as_object().unwrap().clone();
    let mut general = raw.general().clone();
    general.insert("ipv6".into(), json!(false));
    *raw.general_mut() = general;
    *raw.dns_mut() = section(json!({"default-nameserver": ["1.1.1.1"]}));
    *raw.tun_mut() = section(json!({}));
    *raw.sniffer_mut() = section(json!({}));
    *raw.ntp_mut() = section(json!({}));
    let profile = load_raw(raw, &LoadOptions::default()).unwrap();
    assert_eq!(
        [
            profile.general.ipv6,
            profile.dns.prefer_h3,
            profile.tun.strict_route,
            profile.sniffer.parse_pure_ip,
            profile.ntp.enable,
        ],
        [false; 5]
    );
}

#[test]
fn a_null_in_an_integer_list_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        ("tun: {include-uid: [null, 1000]}", "tun.include-uid"),
        ("tun: {exclude-uid: [null, 1000]}", "tun.exclude-uid"),
        (
            "tun: {exclude-src-port: [null, 53]}",
            "tun.exclude-src-port",
        ),
        (
            "tun: {exclude-dst-port: [null, 53]}",
            "tun.exclude-dst-port",
        ),
    ]);
}

#[test]
fn a_null_or_empty_prefix_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        (
            "tun: {route-address: [null, '10.0.0.0/8']}",
            "tun.route-address",
        ),
        (
            "tun: {route-exclude-address: [null, '10.0.0.0/8']}",
            "tun.route-exclude-address",
        ),
        (
            "tun: {inet4-route-address: [null, '10.0.0.0/8']}",
            "tun.inet4-route-address",
        ),
        (
            "tun: {inet6-route-address: [null, 'fd00::/8']}",
            "tun.inet6-route-address",
        ),
        (
            "tun: {inet4-route-exclude-address: [null, '10.0.0.0/8']}",
            "tun.inet4-route-exclude-address",
        ),
        (
            "tun: {inet6-route-exclude-address: [null, 'fd00::/8']}",
            "tun.inet6-route-exclude-address",
        ),
        ("tun: {route-address: ['']}", "tun.route-address"),
        ("tun: {route-address: [{}]}", "tun.route-address"),
    ]);
}

#[test]
fn a_key_in_another_case_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        ("tun: {STRICT-ROUTE: []}", "tun.strict-route"),
        ("tun: {GSO: []}", "tun.gso"),
        ("tun: {MTU: -1}", "tun.mtu"),
        ("tun: {Udp-Timeout: long}", "tun.udp-timeout"),
        (
            "tun: {Congestion-Controller: []}",
            "tun.congestion-controller",
        ),
        ("tun: {Include-Interface: {}}", "tun.include-interface"),
        ("tun: {Include-Uid: [x]}", "tun.include-uid"),
        ("tun: {ROUTE-ADDRESS: [x]}", "tun.route-address"),
    ]);
}

#[test]
fn a_bad_value_after_one_left_to_the_apply_is_still_refused_on_read() {
    assert_refused_on_read(&[
        ("tun: {STRICT-ROUTE: [], mtu: -1}", "tun.mtu"),
        (
            "tun: {include-uid: [null], exclude-uid: [x]}",
            "tun.exclude-uid",
        ),
    ]);
}

#[test]
fn a_number_mihomo_reads_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        ("tun: {mtu: 1500.0}", "tun.mtu"),
        ("tun: {udp-timeout: 1e3}", "tun.udp-timeout"),
        ("tun: {udp-timeout: 08}", "tun.udp-timeout"),
        ("tun: {udp-timeout: 1__000}", "tun.udp-timeout"),
        ("tun: {udp-timeout: -1e40}", "tun.udp-timeout"),
        (
            "tun: {udp-timeout: 9223372036854775808.0}",
            "tun.udp-timeout",
        ),
        (
            "tun: {udp-timeout: 9223372036854775807.5}",
            "tun.udp-timeout",
        ),
        (
            "tun: {udp-timeout: +9223372036854775808}",
            "tun.udp-timeout",
        ),
        (
            "tun: {udp-timeout: -9223372036854775809}",
            "tun.udp-timeout",
        ),
        ("tun: {mtu: -9223372036854775809}", "tun.mtu"),
        (
            "tun: {include-uid: [-9223372036854775809]}",
            "tun.include-uid",
        ),
        (
            "dns: {ipv6-timeout: 18446744073709551616.0}",
            "dns.ipv6-timeout",
        ),
        ("ntp: {port: 9223372036854775808.0}", "ntp.port"),
        ("tun: {include-uid: [1000.0]}", "tun.include-uid"),
        ("tun: {exclude-dst-port: [53.0]}", "tun.exclude-dst-port"),
        ("dns: {ipv6-timeout: 100.0}", "dns.ipv6-timeout"),
        ("dns: {fake-ip-ttl: 1.0}", "dns.fake-ip-ttl"),
        ("dns: {cache-max-size: 1e3}", "dns.cache-max-size"),
        ("dns: {listen-routing-mark: 1.0}", "dns.listen-routing-mark"),
        ("ntp: {port: 123.0}", "ntp.port"),
        ("ntp: {interval: 3e1}", "ntp.interval"),
    ]);
}

#[test]
fn a_number_mihomo_does_not_read_is_refused_on_read() {
    assert_refused_on_read(&[
        ("tun: {mtu: 5e9}", "tun.mtu"),
        ("tun: {mtu: 4294967296}", "tun.mtu"),
        ("tun: {udp-timeout: 1e40}", "tun.udp-timeout"),
        ("tun: {exclude-dst-port: [7e4]}", "tun.exclude-dst-port"),
        ("tun: {exclude-dst-port: 70000}", "tun.exclude-dst-port"),
        ("ntp: {port: true}", "ntp.port"),
        ("tun: {udp-timeout: 9223372036854775808}", "tun.udp-timeout"),
        (
            "tun: {udp-timeout: 9223372036854777856.0}",
            "tun.udp-timeout",
        ),
        ("tun: {udp-timeout: -0x8000000000000001}", "tun.udp-timeout"),
        ("tun: {udp-timeout: .inf}", "tun.udp-timeout"),
        ("tun: {udp-timeout: 1e400}", "tun.udp-timeout"),
        ("tun: {mtu: 4294967296.0}", "tun.mtu"),
        ("tun: {exclude-dst-port: [65536.0]}", "tun.exclude-dst-port"),
    ]);
}

#[test]
fn a_mode_mihomo_lowercases_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        (
            "dns: {enable: true, nameserver: [1.1.1.1], enhanced-mode: \"fake-\u{130}p\"}",
            "dns.enhanced-mode",
        ),
        (
            "dns: {fake-ip-filter-mode: \"wh\u{130}telist\"}",
            "dns.fake-ip-filter-mode",
        ),
    ]);
}

#[test]
fn a_value_under_a_tag_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        ("dns: {prefer-h3: !!binary eWVz}", "dns.prefer-h3"),
        (
            "dns: {prefer-h3: !<tag:yaml.org,2002:binary> eWVz}",
            "dns.prefer-h3",
        ),
        ("dns: {prefer-h3: !!null \"null\"}", "dns.prefer-h3"),
        (
            "dns: {enable: true, nameserver: [1.1.1.1], enhanced-mode: !!binary ZmFrZS1pcA==}",
            "dns.enhanced-mode",
        ),
        (
            "dns: {fake-ip-filter-mode: !!binary cnVsZQ==}",
            "dns.fake-ip-filter-mode",
        ),
        (
            "dns: {fallback: [8.8.8.8], fallback-filter: {geoip: !!binary eWVz}}",
            "dns.fallback-filter.geoip",
        ),
        ("dns: {ipv6-timeout: !!null ''}", "dns.ipv6-timeout"),
        (
            "tun: {route-address: [!!binary MTAuMC4wLjAvOA==]}",
            "tun.route-address",
        ),
        ("tun: {mtu: !!null ''}", "tun.mtu"),
        ("tun: {include-uid: [!!null '', 1000]}", "tun.include-uid"),
        ("tun: {strict-route: !!binary eWVz}", "tun.strict-route"),
        ("sniffer: {enable: !!binary eWVz}", "sniffer.enable"),
        ("ntp: {enable: !!binary eWVz}", "ntp.enable"),
    ]);
}

#[test]
fn a_tagged_value_reached_by_alias_or_merge_is_left_to_the_apply() {
    assert_refused_on_apply(&[
        (
            "x-a: &a !!binary eWVz\ndns: {prefer-h3: *a}",
            "dns.prefer-h3",
        ),
        (
            "x-a: &a !!binary MTAuMC4wLjAvOA==\ntun: {route-address: [*a]}",
            "tun.route-address",
        ),
        (
            "x-m: &m {prefer-h3: !!binary eWVz}\ndns:\n  <<: *m",
            "dns.prefer-h3",
        ),
    ]);
}

#[test]
fn a_tagged_key_is_left_to_the_apply() {
    assert_refused_on_apply(&[("dns: {!!binary ipv6: []}", "dns.ipv6")]);
}

#[test]
fn a_str_or_merge_tag_leaves_a_bad_value_refused_on_read() {
    assert_refused_on_read(&[
        ("dns: {prefer-h3: !!str maybe}", "dns.prefer-h3"),
        (
            "x-m: &m {prefer-h3: []}\ndns:\n  !!merge <<: *m",
            "dns.prefer-h3",
        ),
    ]);
}
