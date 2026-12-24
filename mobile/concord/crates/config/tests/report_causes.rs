//! Every cause is raised by some profile, and is a warning only on the platforms it reaches.
//! The expectations are written out here, not read from the code.

use std::net::SocketAddr;

use concord_config::listener::{ClientAuth, ListenerKind, TcpSecurity};
use concord_config::{Cause, Level, LoadOptions, Platform, Profile, Warning, load_str};

use Platform::{Android, Ios, Linux, Macos, Ohos, Windows};

const EVERYWHERE: &[Platform] = &[Linux, Android, Macos, Windows, Ios, Ohos];
const DESKTOP: &[Platform] = &[Linux, Macos, Windows];
const LINUX: &[Platform] = &[Linux];
const NOWHERE: &[Platform] = &[];

fn loaded(text: &str, platform: Platform) -> Profile {
    let options = LoadOptions {
        platform,
        ..LoadOptions::default()
    };
    load_str(text, &options).unwrap()
}

fn notice(text: &str, code: &str, path: &str, platform: Platform) -> Warning {
    let reported = loaded(text, platform).warnings();
    let found = reported
        .iter()
        .find(|warning| warning.code() == code && warning.path() == path);
    found
        .unwrap_or_else(|| panic!("no {code} at {path} in {reported:?}\n{text}"))
        .clone()
}

fn assert_warns_on(text: &str, code: &str, path: &str, platforms: &[Platform]) {
    for platform in Platform::ALL {
        let expected = if platforms.contains(&platform) {
            Level::Warning
        } else {
            Level::Info
        };
        let found = notice(text, code, path, platform);
        assert_eq!(found.level(), expected, "{path} on {platform:?}\n{text}");
    }
}

fn notices(text: &str) -> Vec<String> {
    loaded(text, Linux)
        .warnings()
        .iter()
        .map(|warning| warning.path().to_owned())
        .collect()
}

fn trigger(cause: Cause) -> (&'static str, &'static str, &'static [Platform]) {
    match cause {
        Cause::ProxyQuarantined => (
            "proxies:\n  - {name: ts, type: zerotier}\n",
            "proxies.ts",
            EVERYWHERE,
        ),
        Cause::GroupMembersDropped => (
            "proxies:\n  - {name: ts, type: zerotier}\n\
             proxy-groups:\n  - {name: g, type: select, proxies: [DIRECT, ts]}\n",
            "proxy-groups.g",
            EVERYWHERE,
        ),
        Cause::GroupRefused => (
            "proxies:\n  - {name: ts, type: zerotier}\n\
             proxy-groups:\n  - {name: g, type: select, proxies: [ts]}\n",
            "proxy-groups.g",
            EVERYWHERE,
        ),
        Cause::GroupDefaultIgnored => (
            "proxies:\n  - {name: ts, type: zerotier}\n\
             proxy-groups:\n  - {name: g, type: select, proxies: [DIRECT, ts], default-selected: ts}\n",
            "proxy-groups.g",
            EVERYWHERE,
        ),
        Cause::ProviderEmptied => (
            "proxy-providers:\n  sub:\n    type: inline\n    override:\n      override-expr: ['.udp = true']\n",
            "proxy-providers.sub",
            EVERYWHERE,
        ),
        Cause::RuleUnknownScript => (
            "rules:\n  - SCRIPT,gone,DIRECT\n  - MATCH,DIRECT\n",
            "rules[0]",
            EVERYWHERE,
        ),
        Cause::HostUnknownScript => (
            "hosts:\n  a.test: script:nope\n",
            "hosts.a.test",
            EVERYWHERE,
        ),
        Cause::DnsUpstreamSkipped => (
            "dns:\n  nameserver: ['ts://node', 8.8.8.8]\n",
            "dns.nameserver[0]",
            EVERYWHERE,
        ),
        Cause::DnsFallbackDropped => (
            "dns:\n  nameserver: ['ts://node']\n  fallback: [8.8.8.8]\n",
            "dns.fallback",
            EVERYWHERE,
        ),
        Cause::DhcpAsSystem => (
            "dns:\n  enable: true\n  nameserver: ['dhcp://en0']\n",
            "dns.nameserver",
            EVERYWHERE,
        ),
        Cause::ListenerSkipped => ("ss-config: \"not a url\"\n", "ss-config", EVERYWHERE),
        Cause::ListenerWithoutTls => (ANYTLS_CLIENT_AUTH, "listeners[0]", EVERYWHERE),
        Cause::PortOutOfRange => ("mixed-port: 70000\n", "mixed-port", EVERYWHERE),
        Cause::MitmSection => ("mitm: {enable: true, hostname: 5}\n", "mitm", EVERYWHERE),
        Cause::MitmLine => (
            "mitm:\n  enable: true\n  hostname:\n    - a.test, bad host\n",
            "mitm.hostname[0]",
            EVERYWHERE,
        ),
        Cause::TunAddress => (
            "tun:\n  inet6-address: ['fdfe::1/126']\n",
            "tun.inet6-address",
            DESKTOP,
        ),
        Cause::TunInvalid => ("tun: {auto-redirect: bad}", "tun.auto-redirect", EVERYWHERE),
        Cause::TunCapture => (
            "tun: {include-uid-range: ['1:2']}\n",
            "tun.include-uid-range",
            LINUX,
        ),
        Cause::TunDnsMode => ("tun:\n  dns-mode: disabled\n", "tun.dns-mode", DESKTOP),
    }
}

#[test]
fn every_cause_warns_only_where_mihomo_does_what_was_asked() {
    for &cause in Cause::ALL {
        let (text, path, platforms) = trigger(cause);
        assert_warns_on(text, cause.code(), path, platforms);
    }
}

#[test]
fn each_tun_key_warns_where_mihomo_reads_it() {
    let table: [(&[Platform], &[&str]); 2] = [
        (DESKTOP, &["inet6-address", "loopback-address"]),
        (
            NOWHERE,
            &[
                "include-package",
                "exclude-package",
                "include-android-user",
                "iproute2-table-index",
            ],
        ),
    ];
    for (platforms, keys) in table {
        for key in keys {
            assert_warns_on(
                &format!("tun:\n  {key}: true\n"),
                "unsupported_key",
                &format!("tun.{key}"),
                platforms,
            );
        }
    }
}

#[test]
fn a_partial_tls_pair_without_client_auth_is_info() {
    for option in ["certificate: cert.pem", "private-key: key.pem"] {
        let text = format!("listeners: [{{name: in, type: http, port: 7000, {option}}}]\n");
        assert_warns_on(&text, "listener_option", "listeners[0]", NOWHERE);
    }
}

const ANYTLS_CLIENT_AUTH: &str = "
listeners:
  - name: in
    type: anytls
    port: 7000
    users: {alice: example}
    allow-insecure: true
    certificate: cert.pem
    client-auth-type: none
";

#[test]
fn a_partial_tls_pair_with_a_client_auth_type_still_warns() {
    assert_warns_on(
        ANYTLS_CLIENT_AUTH,
        "listener_option",
        "listeners[0]",
        EVERYWHERE,
    );
    let empty = ANYTLS_CLIENT_AUTH.replace("none", "''\n    client-auth-cert: ''");
    assert_warns_on(&empty, "listener_option", "listeners[0]", NOWHERE);
}

fn anytls_with_client_ca(kind: &str) -> String {
    format!(
        "{}    client-auth-cert: ca.pem\n",
        ANYTLS_CLIENT_AUTH.replace("none", kind)
    )
}

#[test]
fn a_client_ca_requires_verified_clients_for_none_and_unknown_types() {
    for (kind, expected) in [
        ("none", ClientAuth::RequireAndVerify),
        ("typo", ClientAuth::RequireAndVerify),
        ("request", ClientAuth::Request),
    ] {
        let text = format!("{}    private-key: key.pem\n", anytls_with_client_ca(kind));
        let profile = loaded(&text, Linux);
        let ListenerKind::AnyTls(server) = &profile.inbounds.listeners[0].kind else {
            panic!("expected AnyTLS");
        };
        let TcpSecurity::Tls(tls) = &server.security else {
            panic!("expected TLS");
        };
        assert_eq!(tls.tls.client_auth, expected, "{kind}");
        assert_eq!(tls.tls.client_auth_cert, "ca.pem");
    }
}

#[test]
fn a_client_ca_skips_a_partial_tls_pair_even_if_insecure_is_allowed() {
    for kind in ["none", "typo"] {
        let text = anytls_with_client_ca(kind);
        for platform in Platform::ALL {
            let profile = loaded(&text, platform);
            assert!(
                profile.inbounds.listeners.is_empty(),
                "{kind} on {platform:?}"
            );
            assert!(profile.warnings().iter().any(|w| {
                w.code() == "listener_skipped"
                    && w.level() == Level::Warning
                    && w.path() == "listeners[0]"
                    && w.message().contains("client-auth requires certificate")
            }));
        }
    }
}

#[test]
fn an_inet6_address_with_ipv6_off_is_info() {
    let text = "ipv6: false\ntun: {inet6-address: ['fdfe::1/126'], loopback-address: [10.0.0.1]}\n";
    assert_warns_on(text, "unsupported_key", "tun.inet6-address", NOWHERE);
    assert_warns_on(text, "unsupported_key", "tun.loopback-address", DESKTOP);
}

#[test]
fn invalid_capture_filters_warn_even_when_inactive() {
    for (key, values) in [
        ("include-mac-address", "[false]"),
        ("exclude-mac-address", "[1]"),
        ("include-uid-range", "[true]"),
        ("exclude-uid-range", "[null]"),
        ("exclude-src-port-range", "[1]"),
        ("exclude-dst-port-range", "true"),
        ("auto-redirect", "'true'"),
        ("route-address-set", "[false]"),
        ("route-exclude-address-set", "routes"),
    ] {
        for flags in [
            "auto-route: false",
            "auto-redirect: true, route-address-set: [x]",
        ] {
            if flags.contains(key) {
                continue;
            }
            let text = format!("tun: {{{flags}, {key}: {values}}}");
            assert_warns_on(&text, "unsupported_key", &format!("tun.{key}"), EVERYWHERE);
        }
    }
}

#[test]
fn linux_warns_for_capture_lists_even_when_the_filter_is_inactive() {
    for (key, item) in [
        ("include-mac-address", "02:00:00:00:00:01"),
        ("exclude-mac-address", "malformed"),
        ("include-uid-range", "1:2"),
        ("exclude-uid-range", "malformed"),
        ("exclude-src-port-range", "1:2"),
        ("exclude-dst-port-range", "malformed"),
    ] {
        for flags in [
            "auto-route: false",
            "auto-redirect: true",
            "auto-redirect: true, route-address-set: [x]",
        ] {
            let text = format!("tun: {{{flags}, {key}: ['{item}']}}");
            assert_warns_on(&text, "unsupported_key", &format!("tun.{key}"), LINUX);
        }
    }
}

fn check_route_set(key: &str) {
    for flags in [
        "",
        "auto-redirect: false,",
        "auto-route: false, auto-redirect: true,",
    ] {
        let text = format!("tun: {{{flags} {key}: [routes]}}\n");
        assert_warns_on(&text, "unsupported_key", &format!("tun.{key}"), NOWHERE);
    }
    let text = format!("tun: {{auto-redirect: true, {key}: [routes]}}\n");
    let path = format!("tun.{key}");
    assert!(!notices(&text).contains(&path), "{text}");
}

#[test]
fn a_route_set_without_redirect_is_info() {
    check_route_set("route-address-set");
}

#[test]
fn an_excluded_route_set_without_redirect_is_info() {
    check_route_set("route-exclude-address-set");
}

#[test]
fn tun_non_boolean_ipv6_keeps_the_desktop_warning() {
    for ipv6 in ["0", "'false'", "'0'"] {
        let text = format!("ipv6: {ipv6}\ntun: {{inet6-address: ['fdfe::1/126']}}\n");
        assert_warns_on(&text, "unsupported_key", "tun.inet6-address", DESKTOP);
    }
}

#[test]
fn tun_invalid_prefixes_warn_even_with_ipv6_off() {
    for value in [
        "['not-a-prefix']",
        "['fdfe::1/126', 'fdfe::2/129']",
        "'fdfe::1/126'",
    ] {
        let text = format!("ipv6: false\ntun: {{inet6-address: {value}}}\n");
        assert_warns_on(&text, "unsupported_key", "tun.inet6-address", DESKTOP);
    }
}

fn check_invalid_route_set(key: &str) {
    for value in ["routes", "[routes, {name: other}]"] {
        let text = format!("tun: {{auto-redirect: false, {key}: {value}}}\n");
        assert_warns_on(&text, "unsupported_key", &format!("tun.{key}"), EVERYWHERE);
    }
}

#[test]
fn tun_invalid_route_set_warns_even_without_redirect() {
    check_invalid_route_set("route-address-set");
}

#[test]
fn tun_invalid_excluded_route_set_warns_even_without_redirect() {
    check_invalid_route_set("route-exclude-address-set");
}

#[test]
fn an_unusable_redirect_number_is_reported_and_loads_while_redirect_is_off() {
    for key in [
        "auto-redirect-input-mark",
        "auto-redirect-output-mark",
        "auto-redirect-iproute2-fallback-rule-index",
    ] {
        for flags in ["enable: false", "enable: true, auto-redirect: false"] {
            let text = format!("tun: {{{flags}, {key}: -1}}\n");
            assert_warns_on(&text, "unsupported_key", &format!("tun.{key}"), EVERYWHERE);
        }
    }
}

#[test]
fn a_boolean_redirect_and_its_marks_are_not_reported() {
    for text in [
        "tun: {auto-redirect: false}\n",
        "tun: {auto-redirect: true}\n",
        "tun: {auto-redirect: true, auto-redirect-input-mark: 1, auto-redirect-output-mark: 2, auto-redirect-iproute2-fallback-rule-index: 3}\n",
    ] {
        assert!(notices(text).is_empty(), "{text}");
    }
}

#[test]
fn tun_non_boolean_redirect_warns_on_every_platform() {
    let text = "tun: {auto-redirect: bad, route-address-set: [a], route-exclude-address-set: [b]}";
    assert_warns_on(text, "unsupported_key", "tun.auto-redirect", EVERYWHERE);
    for key in ["route-address-set", "route-exclude-address-set"] {
        assert_warns_on(text, "unsupported_key", &format!("tun.{key}"), NOWHERE);
    }
}

#[test]
fn dns_mode_warns_only_when_it_asks_for_the_resolver_to_be_left_alone() {
    for (tun, platforms) in [
        ("dns-mode: disabled, auto-route: true", DESKTOP),
        ("dns-mode: disabled, auto-route: false", NOWHERE),
        ("dns-mode: hijack", NOWHERE),
        ("dns-mode: native", NOWHERE),
    ] {
        let text = format!("tun: {{{tun}}}\n");
        assert_warns_on(&text, "unsupported_key", "tun.dns-mode", platforms);
    }
    let reported = load_str("tun: {dns-mode: disabled}\n", &LoadOptions::default())
        .unwrap()
        .warnings();
    let about_it = reported.iter().filter(|w| w.path() == "tun.dns-mode");
    assert_eq!(about_it.count(), 1, "{reported:?}");
}

#[test]
fn a_notice_claims_a_difference_only_where_there_is_one() {
    let tun = |platform| {
        let text = "tun:\n  exclude-uid-range: ['1:2']\n";
        notice(text, "unsupported_key", "tun.exclude-uid-range", platform)
    };
    let ignored = "key is not supported by this core and is ignored";
    assert_eq!(
        tun(Linux).message(),
        format!("{ignored}, so the TUN captures other traffic than the profile says")
    );
    assert_eq!(tun(Macos).message(), ignored);
}

#[test]
fn a_key_mihomo_ignores_too_is_info_everywhere() {
    for key in ["routing-mark: 7", "interface-name: en0", "dialer-proxy: x"] {
        let text =
            format!("proxy-groups:\n  - {{name: g, type: select, proxies: [DIRECT], {key}}}\n");
        let name = key.split(':').next().unwrap();
        let path = format!("proxy-groups.g.{name}");
        assert_warns_on(&text, "not_applied", &path, NOWHERE);
    }
    for key in [
        "ws-path: /x",
        "ws-path: /x, ws-opts: {path: /y}",
        "ws-headers: {Host: h}",
        "ws-headers: {Host: h}, ws-opts: {headers: {Host: other}}",
    ] {
        assert_warns_on(&ws_node("ws", key), "proxy_option", "proxies[0]", NOWHERE);
    }
}

fn ws_node(network: &str, keys: &str) -> String {
    format!(
        "proxies:\n  - {{name: w, type: vmess, server: x, port: 1, uuid: u, cipher: auto, network: {network}, {keys}}}\n"
    )
}

#[test]
fn a_notice_about_a_node_names_the_key_and_the_node() {
    let found = notice(
        &ws_node("ws", "ws-path: /x"),
        "proxy_option",
        "proxies[0]",
        Linux,
    );
    assert_eq!(found.key(), Some("ws-path"));
    let subject = found.subject().unwrap();
    assert_eq!(
        (subject.kind.as_str(), subject.name.as_str()),
        ("node", "w")
    );
    assert!(found.message().starts_with("w: "), "{}", found.message());
}

fn about(warning: &Warning) -> (&str, &str) {
    let subject = warning.subject().unwrap();
    (subject.kind.as_str(), subject.name.as_str())
}

#[test]
fn an_ignored_key_is_named_at_info_too() {
    let found = notice(
        "tun: {include-package: [a]}\n",
        "unsupported_key",
        "tun.include-package",
        Linux,
    );
    assert_eq!(found.level(), Level::Info);
    assert_eq!(found.key(), Some("tun.include-package"));
}

#[test]
fn a_note_on_the_default_tuic_listener_is_about_it() {
    let found = notice(
        "tuic-server: {enable: true, listen: '127.0.0.1:7900', \
         users: {9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68: pw}, cwnd: 4294967296}\n",
        "listener_option",
        "tuic-server.cwnd",
        Linux,
    );
    assert_eq!(about(&found), ("listener", "DEFAULT-TUIC"));
}

#[test]
fn a_node_set_aside_for_its_dialer_is_named() {
    let found = notice(
        "proxies:\n  - {name: ts, type: zerotier}\n  \
         - {name: b, type: socks5, server: 127.0.0.1, port: 1, dialer-proxy: ts}\n",
        "proxy_quarantined",
        "proxies.b",
        Linux,
    );
    assert_eq!(about(&found), ("node", "b"));
}

#[test]
fn a_notice_about_a_listener_option_names_the_listener() {
    let text = "listeners: [{name: in, type: http, port: 7000, certificate: cert.pem}]\n";
    let found = notice(text, "listener_option", "listeners[0]", Linux);
    assert_eq!(about(&found), ("listener", "in"));
    assert!(found.key().is_some());
    assert!(found.message().starts_with("in: "), "{}", found.message());
}

#[test]
fn a_removed_ws_key_names_its_replacement_without_quoting_values() {
    for network in ["ws", "httpupgrade", "tcp"] {
        for (keys, option) in [
            ("ws-path: /s3cr3t", "path"),
            ("ws-path: /s3cr3t, ws-opts: {path: /other}", "path"),
            ("ws-headers: {Host: s3cr3t}", "headers"),
            (
                "ws-headers: {Host: s3cr3t}, ws-opts: {headers: {Host: s3cr3t}}",
                "headers",
            ),
        ] {
            let found = notice(&ws_node(network, keys), "proxy_option", "proxies[0]", Linux);
            assert_eq!(
                found.message(),
                format!(
                    "w: ws-{option} is ignored: it was removed. WebSocket uses ws-opts.{option}"
                )
            );
        }
    }
}

const LOW_PORTS: &str = "\
port: 80
socks-port: 81
mixed-port: 1023
redir-port: 83
tproxy-port: 1
dns: {enable: true, listen: '0.0.0.0:53'}
listeners:
  - {name: low, type: http, port: 80}
  - {name: some, type: http, port: '1000-1030,443,0,8080'}
ss-config: ss://aes-128-gcm:pw@127.0.0.1:443,127.0.0.1:8443
vmess-config: vmess://u:b831381d-6324-4d53-ad4f-8cda48b30811@127.0.0.1:443
tuic-server: {enable: true, listen: '127.0.0.1:443', token: [t]}
tunnels: ['tcp,127.0.0.1:53,a.test:53', 'tcp,127.0.0.1:5353,a.test:53']
";

type Opened = (Vec<u16>, String, Vec<(String, Vec<u16>)>, Vec<u16>);

fn opened(profile: &Profile) -> Opened {
    let general = &profile.general;
    let listeners = profile.inbounds.listeners.iter().map(|def| {
        let ports = def.binds.addrs().iter().map(SocketAddr::port).collect();
        (def.name.clone(), ports)
    });
    let tunnels = profile.inbounds.tunnels.iter();
    (
        vec![
            general.port,
            general.socks_port,
            general.mixed_port,
            general.redir_port,
            general.tproxy_port,
        ],
        profile.dns.listen.clone(),
        listeners.collect(),
        tunnels.map(|tunnel| tunnel.address.port()).collect(),
    )
}

fn listener(name: &str, ports: impl IntoIterator<Item = u16>) -> (String, Vec<u16>) {
    (name.to_owned(), ports.into_iter().collect())
}

fn privileged(profile: &Profile) -> Vec<Warning> {
    let mut found = profile.warnings();
    found.retain(|warning| warning.code() == "privileged_port");
    found
}

#[test]
fn android_keeps_port_zero_in_a_range_and_on_its_own() {
    for (ports, expected) in [
        ("0-1", vec![0]),
        ("0,1", vec![0]),
        ("0-1025", vec![0, 1024, 1025]),
        ("1-1023", vec![]),
    ] {
        let text = format!("listeners: [{{name: x, type: http, port: '{ports}'}}]");
        let profile = loaded(&text, Android);
        assert_eq!(opened(&profile).2, [listener("x", expected)], "{ports}");
        assert_eq!(privileged(&profile).len(), 1, "{ports}");
    }
}

#[test]
fn android_opens_no_port_below_1024_and_says_so_at_info() {
    let profile = loaded(LOW_PORTS, Android);
    let some = (1024..=1030).chain([0, 8080]);
    assert_eq!(
        opened(&profile),
        (
            vec![0; 5],
            String::new(),
            vec![
                listener("low", []),
                listener("some", some),
                listener("DEFAULT-SHADOWSOCKS", [8443]),
                listener("DEFAULT-VMESS", []),
                listener("DEFAULT-TUIC", []),
            ],
            vec![5353],
        )
    );
    let found = privileged(&profile);
    let named: Vec<_> = found
        .iter()
        .map(|warning| {
            assert_eq!(warning.level(), Level::Info, "{warning:?}");
            let subject = warning.subject().map(|subject| subject.name.as_str());
            (warning.path(), warning.key().unwrap(), subject)
        })
        .collect();
    assert_eq!(
        named,
        [
            ("listeners[0]", "port", Some("low")),
            ("listeners[1]", "port", Some("some")),
            ("ss-config", "ss-config", None),
            ("vmess-config", "vmess-config", None),
            ("tuic-server", "tuic-server", None),
            ("port", "port", None),
            ("socks-port", "socks-port", None),
            ("mixed-port", "mixed-port", None),
            ("redir-port", "redir-port", None),
            ("tproxy-port", "tproxy-port", None),
            ("dns.listen", "dns.listen", None),
            ("tunnels[0]", "tunnels", None),
        ]
    );
    for warning in found {
        let says_dns = warning.message().contains("the TUN still answers DNS");
        assert_eq!(says_dns, warning.path() == "dns.listen", "{warning:?}");
    }
}

#[test]
fn a_desktop_opens_the_ports_the_profile_names() {
    let some = (1000..=1030).chain([443, 0, 8080]);
    for platform in DESKTOP {
        let profile = loaded(LOW_PORTS, *platform);
        assert_eq!(
            opened(&profile),
            (
                vec![80, 81, 1023, 83, 1],
                "0.0.0.0:53".to_owned(),
                vec![
                    listener("low", [80]),
                    listener("some", some.clone()),
                    listener("DEFAULT-SHADOWSOCKS", [443, 8443]),
                    listener("DEFAULT-VMESS", [443]),
                    listener("DEFAULT-TUIC", [443]),
                ],
                vec![53, 5353],
            ),
            "{platform:?}"
        );
        assert_eq!(privileged(&profile), [], "{platform:?}");
    }
}

#[test]
fn android_leaves_alone_what_it_can_open_and_what_is_off() {
    for text in [
        "port: 0\nmixed-port: 1024\n",
        "dns: {enable: true, listen: ':1024'}\n",
        "dns: {enable: true, listen: '127.0.0.1:0'}\n",
        "dns: {enable: false, listen: ':53'}\n",
        "listeners:\n  - {name: in, type: http, port: 1024}\n",
        "listeners:\n  - {name: in, type: http}\n",
        "tunnels: ['tcp,127.0.0.1:1024,a.test:53']\n",
    ] {
        assert_eq!(privileged(&loaded(text, Android)), [], "{text}");
    }
    for listen in [":53", "localhost:53", "[::]:53"] {
        let text = format!("dns: {{enable: true, listen: '{listen}'}}\n");
        assert_eq!(loaded(&text, Android).dns.listen, "", "{listen}");
    }
}

#[test]
fn platforms_are_grouped_by_kernel_and_by_who_owns_the_tun() {
    for platform in Platform::ALL {
        let (linux_kernel, host_owns_tun) = match platform {
            Linux => (true, false),
            Android | Ohos => (true, true),
            Ios => (false, true),
            Macos | Windows => (false, false),
        };
        assert_eq!(platform.linux_kernel(), linux_kernel, "{platform:?}");
        assert_eq!(platform.host_owns_tun(), host_owns_tun, "{platform:?}");
    }
}

#[test]
fn mac_lists_apply_only_to_linux_auto_redirect() {
    let active = "enable: true, auto-route: true, auto-redirect: true";
    let linux = LoadOptions {
        platform: Linux,
        ..LoadOptions::default()
    };
    for key in ["include-mac-address", "exclude-mac-address"] {
        for bad in [
            "false",
            "{}",
            "'020000000001'",
            "[1]",
            "[null]",
            "['00:00:00:00:00:01', '00-00:00:00:00:02']",
            "['xyz']",
            "['0000.0000.000g']",
            "['0102030405']",
        ] {
            let text = format!("tun: {{{active}, {key}: {bad}}}");
            assert!(
                load_str(&text, &linux)
                    .unwrap_err()
                    .to_string()
                    .contains(key),
                "{text}"
            );
        }
        for (platform, flags) in [
            (Macos, active),
            (Android, active),
            (Linux, "enable: false, auto-redirect: true"),
            (Linux, "enable: true, auto-redirect: false"),
            (
                Linux,
                "enable: true, auto-redirect: true, auto-route: false",
            ),
        ] {
            let profile = loaded(&format!("tun: {{{flags}, {key}: ['bad']}}"), platform);
            assert!(
                profile
                    .warnings()
                    .iter()
                    .any(|w| w.path() == format!("tun.{key}"))
            );
            assert!(
                profile.tun.include_mac_address.is_empty()
                    && profile.tun.exclude_mac_address.is_empty()
            );
        }
    }
    let text = format!(
        "tun: {{{active}, include-mac-address: ['02:ab:00:00:00:01', '02-AB-00-00-00-01', '02ab.0000.0001', '02ab00000001'], exclude-mac-address: ['02ab00000001']}}"
    );
    let profile = loaded(&text, Linux);
    assert_eq!(profile.tun.include_mac_address, [[2, 0xab, 0, 0, 0, 1]]);
    assert_eq!(
        profile.tun.exclude_mac_address,
        profile.tun.include_mac_address
    );
    assert!(profile.warnings().is_empty());
    let empty = loaded(
        &format!("tun: {{{active}, include-mac-address: [], exclude-mac-address: []}}"),
        Linux,
    );
    assert_eq!(empty.tun, loaded(&format!("tun: {{{active}}}"), Linux).tun);
    assert!(empty.warnings().is_empty());
}

#[test]
fn long_mac_addresses_are_reported_without_truncation() {
    let profile = loaded(
        "tun: {enable: true, auto-redirect: true, include-mac-address: ['01:02:03:04:05:06:07:08'], exclude-mac-address: ['0000.0000.0000.0000.0000.0000.0000.0000.0000.0000', '112233445566']}",
        Linux,
    );
    assert!(profile.tun.include_mac_address.is_empty());
    assert_eq!(
        profile.tun.exclude_mac_address,
        [[0x11, 0x22, 0x33, 0x44, 0x55, 0x66]]
    );
    let warnings = profile.warnings();
    assert!(
        warnings
            .iter()
            .any(|w| w.path() == "tun.include-mac-address" && w.message().contains("wider"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.path() == "tun.exclude-mac-address" && w.message().contains("ignored"))
    );
}
