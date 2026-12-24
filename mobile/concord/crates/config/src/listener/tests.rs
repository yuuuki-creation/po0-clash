use serde_json::{Value, json};

use super::*;
use crate::Map;
use crate::report::LoadReport;

mod jls;
mod reality;
mod shadowquic;

fn maps(items: Value) -> Vec<Map> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item.as_object().unwrap().clone())
        .collect()
}

fn load(listeners: Value) -> (InboundDefs, LoadReport) {
    let mut report = LoadReport::default();
    let defs = read(
        &maps(listeners),
        &[],
        "",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    (defs, report)
}

fn one(listener: Value) -> ListenerDef {
    let (defs, report) = load(json!([listener]));
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .all(|w| w.code() != "listener_skipped"),
        "{report:?}"
    );
    defs.listeners.into_iter().next().unwrap()
}

fn error(listeners: Value) -> String {
    let mut report = LoadReport::default();
    read(
        &maps(listeners),
        &[],
        "",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap_err()
    .to_string()
}

fn skipped(listener: Value) -> String {
    let (defs, report) = load(json!([listener]));
    assert!(defs.listeners.is_empty());
    let reported = report.read(crate::Platform::TARGET);
    let warning = reported
        .iter()
        .find(|w| w.code() == "listener_skipped")
        .expect("a listener_skipped warning");
    warning.message().to_string()
}

#[test]
fn the_base_follows_mihomo_defaults() {
    let def = one(json!({"name": "in", "type": "mixed", "port": "7000-7001,7005"}));
    assert_eq!(
        def.binds.addrs(),
        ["0.0.0.0:7000", "0.0.0.0:7001", "0.0.0.0:7005"]
            .map(|a| a.parse().unwrap())
            .to_vec()
    );
    let ListenerKind::Mixed(server) = def.kind else {
        panic!("mixed")
    };
    assert_eq!(server.users, ProxyUsers::Global);
    assert!(server.udp);
    let empty = one(json!({"name": "x", "type": "socks", "listen": "::1"}));
    assert_eq!(empty.binds.addrs(), vec!["[::1]:0".parse().unwrap()]);
}

#[test]
fn keys_fold_case_and_underscores_as_mihomo_decodes_them() {
    let def = one(
        json!({"Name": "in", "type": "tproxy", "port": 1, "UDP": false,
        "routing_mark": 7}),
    );
    assert_eq!(def.name, "in");
    assert_eq!(def.kind, ListenerKind::TProxy { udp: false });
    assert_eq!(def.routing_mark, 7);
}

#[test]
fn malformed_listeners_reject_the_profile() {
    assert!(error(json!([{"type": "mixed"}])).contains("has unset fields: name"));
    assert!(error(json!([{"type": "tun"}])).contains("has unset fields: name"));
    assert!(error(json!([{"name": "a"}])).contains("missing type"));
    assert!(error(json!([{"name": "a", "type": "nope"}])).contains("unsupport proxy type: nope"));
    assert!(
        error(json!([{"name": "a", "type": "http", "listen": "localhost"}])).contains("ParseAddr")
    );
    assert!(error(json!([{"name": "a", "type": "http", "port": "x"}])).contains("intRanges"));
    let duplicate = json!([{"name": "a", "type": "http"}, {"name": "a", "type": "socks"}]);
    assert!(error(duplicate).contains("listener a is the duplicate name"));
    assert!(
        error(json!([{"name": "s", "type": "shadowsocks", "cipher": "aes-128-gcm"}]))
            .contains("shadowsocks: missing password")
    );
    assert!(error(json!([{"name": "v", "type": "vmess"}])).contains("users"));
    assert!(
        error(json!([{"name": "v", "type": "vmess", "users": [{"username": "a"}]}]))
            .contains("uuid")
    );
}

#[test]
fn listeners_this_core_does_not_serve_are_skipped_with_a_warning() {
    for (listener, reason) in [
        (json!({"name": "t", "type": "tun"}), "not supported"),
        (
            json!({"name": "s", "type": "sudoku", "key": "k"}),
            "not supported",
        ),
        (
            json!({"name": "e", "type": "vmess", "users": [{"uuid": "u"}], "ech-key": "k"}),
            "ech-key",
        ),
        (
            json!({"name": "k", "type": "vmess", "users": [{"uuid": "u"}], "mkcp-config": {"enable": true}}),
            "mkcp-config",
        ),
        (
            json!({"name": "v", "type": "vmess", "res-tls": {"enable": 1},
                   "tlsmirror-config": {"primary-key": "test-key"}}),
            "option 'res-tls'",
        ),
        (
            json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
                   "res-tls": {"dest": "example.test:443", "password": "test"}}),
            "option 'res-tls'",
        ),
        (
            json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
                   "TLSMIRROR_CONFIG": {"Primary_Key": "test-key"}}),
            "option 'tlsmirror-config'",
        ),
        (
            json!({"name": "p", "type": "vless", "users": [{"uuid": "u"}]}),
            "disallow using Vless",
        ),
        (
            json!({"name": "q", "type": "trojan", "users": [{"password": "p"}]}),
            "disallow using Trojan",
        ),
        (
            json!({"name": "s", "type": "mixed", "certificate": "c", "private-key": "k"}),
            "TLS on an HTTP or SOCKS",
        ),
    ] {
        let message = skipped(listener.clone());
        assert!(message.contains(reason), "{listener}: {message}");
    }
}

#[test]
fn only_one_security_layer_is_allowed() {
    let both = json!([{"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "certificate": "c", "private-key": "k", "shadow-tls": {"enable": true}}]);
    assert!(error(both).contains("security modes are mutually exclusive: certificate, shadow-tls"));
    let off = one(
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "shadow-tls": {"enable": false}}),
    );
    assert_eq!(off.kind.type_name(), "vmess");
}

#[test]
fn unsupported_security_tlsmirror_keeps_the_vmess_listener_closed() {
    let profile = crate::load_str(
        "listeners:\n- name: vmess-test\n  type: vmess\n  users: [{uuid: u}]\n  tlsmirror-config: {enable: false, primary-key: test-key}\n",
        &crate::LoadOptions::default(),
    )
    .unwrap();
    assert!(profile.inbounds.listeners.is_empty());
    assert!(profile.warnings().iter().any(|warning| {
        warning.code() == "listener_skipped"
            && warning.path() == "listeners[0]"
            && warning.message()
                == "vmess-test: option 'tlsmirror-config' is not supported by this core"
    }));
    let inactive = one(
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
                               "tlsmirror-config": {"enable": true, "primary-key": ""}}),
    );
    assert!(matches!(inactive.kind, ListenerKind::Vmess(_)));
}

#[test]
fn unsupported_security_restls_zero_leaves_vmess_enabled() {
    let profile = crate::load_str(
        "listeners:\n- name: vmess-test\n  type: vmess\n  users: [{uuid: u}]\n  res-tls: {enable: 0, dest: 'example.test:443', password: test}\n",
        &crate::LoadOptions::default(),
    )
    .unwrap();
    assert!(matches!(
        profile.inbounds.listeners.as_slice(),
        [ListenerDef {
            kind: ListenerKind::Vmess(_),
            ..
        }]
    ));
    assert!(
        profile
            .warnings()
            .iter()
            .all(|warning| warning.code() != "listener_skipped")
    );
}

#[test]
fn unsupported_security_required_fields_and_invalid_shapes_stay_closed() {
    let profile = crate::load_str(
        "listeners:\n\
         - {name: good, type: vmess, users: [{uuid: u}], res-tls: {ENABLE: null, dest: 'example.test:443', password: test}}\n\
         - {name: bad-kcp, type: shadowsocks, cipher: aes-128-gcm, password: test, kcp-tun: {key: test}}\n\
         - {name: empty-restls, type: vmess, users: [{uuid: u}], res-tls: {}}\n\
         - {name: incomplete-restls, type: vmess, users: [{uuid: u}], res-tls: {enable: 0}}\n\
         - {name: bad-mirror, type: vmess, users: [{uuid: u}], tlsmirror-config: {dest: []}}\n\
         - {name: bad-mkcp, type: vmess, users: [{uuid: u}], mkcp-config: {mtu: []}}\n\
         - {name: bad-shape, type: vmess, users: [{uuid: u}], tlsmirror-config: []}\n",
        &crate::LoadOptions::default(),
    )
    .unwrap();
    let names: Vec<_> = profile
        .inbounds
        .listeners
        .iter()
        .map(|def| def.name.as_str())
        .collect();
    assert_eq!(names, ["good"]);
    let reported = profile.warnings();
    let skipped: Vec<_> = reported
        .iter()
        .filter(|warning| warning.code() == "listener_skipped")
        .map(|warning| warning.path())
        .collect();
    assert_eq!(
        skipped,
        [
            "listeners[1]",
            "listeners[2]",
            "listeners[3]",
            "listeners[4]",
            "listeners[5]",
            "listeners[6]"
        ]
    );
}

#[test]
fn unsupported_security_rejects_before_later_options_and_protocol_fields() {
    let message = skipped(json!({
        "name": "vmess-test", "type": "vmess", "users": "invalid",
        "tlsmirror-config": {"enable": false, "primary-key": "test-key"},
        "mkcp-config": {"enable": true}
    }));
    assert_eq!(
        message,
        "vmess-test: option 'tlsmirror-config' is not supported by this core"
    );
}

fn shadow_tls(block: Value) -> Value {
    json!({"name": "v", "type": "vless", "users": [{"uuid": "u"}], "shadow-tls": block})
}

#[test]
fn a_shadow_tls_block_is_read_as_mihomo_decodes_it() {
    let listener = one(shadow_tls(json!({
        "enable": true, "version": 3, "password": "unused",
        "users": [{"name": "alice", "password": "one"}, {"password": "two"}],
        "handshake": {"dest": "a.test:443", "proxy": "out"},
        "handshake-for-server-name": {"B.test": {"dest": "b.test:8443"}},
        "strict-mode": true, "wildcard-sni": "authed",
    })));
    let ListenerKind::Vless(server) = &listener.kind else {
        panic!("vless")
    };
    let TcpSecurity::Wrapped(Security::WithUser(UserSecurity::ShadowTls(shadow))) =
        &server.security
    else {
        panic!("shadow-tls security")
    };
    assert_eq!(shadow.version, 3);
    assert_eq!(
        shadow.users,
        [
            ("alice".into(), "one".into()),
            (String::new(), "two".into())
        ]
    );
    assert_eq!(
        shadow.handshake,
        ShadowTlsHandshake {
            dest: "a.test:443".into(),
            proxy: "out".into()
        }
    );
    assert_eq!(
        shadow.handshake_for_server_name["B.test"].dest,
        "b.test:8443"
    );
    assert!(shadow.strict_mode);
    assert_eq!(shadow.wildcard_sni, WildcardSni::Authed);
    let all = |block: Value| {
        let listener = one(shadow_tls(block));
        let ListenerKind::Vless(server) = listener.kind else {
            panic!("vless")
        };
        let TcpSecurity::Wrapped(Security::WithUser(UserSecurity::ShadowTls(shadow))) =
            server.security
        else {
            panic!("shadow-tls security")
        };
        shadow
    };
    let wildcard = all(
        json!({"enable": true, "version": 3, "users": [{"password": "p"}],
        "wildcard-sni": "all"}),
    );
    assert_eq!(wildcard.wildcard_sni, WildcardSni::All);
    assert!(wildcard.handshake.dest.is_empty());
    let v1 = all(
        json!({"enable": true, "version": "1", "handshake": {"dest": "a.test:443"},
        "handshake-for-server-name": {"b.test": {"dest": ""}}, "wildcard-sni": "any"}),
    );
    assert_eq!(v1.version, 1);
    assert!(v1.handshake_for_server_name.is_empty());
    assert_eq!(v1.wildcard_sni, WildcardSni::Off);
    for listener in [
        json!({"name": "s", "type": "shadowsocks", "cipher": "aes-128-gcm", "password": "p",
            "shadow-tls": {"enable": true, "version": 2, "handshake": {"dest": "a.test:443"}}}),
        json!({"name": "t", "type": "trojan", "users": [{"password": "p"}],
            "shadow-tls": {"enable": true, "version": 2, "handshake": {"dest": "a.test:443"}}}),
        json!({"name": "a", "type": "anytls", "users": {"u": "p"},
            "shadow-tls": {"enable": true, "version": 2, "handshake": {"dest": "a.test:443"}}}),
    ] {
        one(listener);
    }
}

#[test]
fn a_shadow_tls_block_mihomo_would_not_start_skips_its_listener() {
    let v3 = |more: Value| {
        let mut block = json!({"enable": true, "version": 3, "users": [{"password": "p"}],
            "handshake": {"dest": "a.test:443"}});
        for (key, value) in more.as_object().unwrap() {
            block[key] = value.clone();
        }
        block
    };
    for (block, reason) in [
        (
            json!({"enable": true}),
            "shadow-tls: unknown protocol version: 0",
        ),
        (
            v3(json!({"version": 4})),
            "shadow-tls: unknown protocol version: 4",
        ),
        (
            v3(json!({"users": []})),
            "shadow-tls: at least one user is required",
        ),
        (
            v3(json!({"handshake": {"dest": ""}})),
            "shadow-tls: missing default handshake information",
        ),
        (
            v3(json!({"version": 2, "handshake": null, "wildcard-sni": "all"})),
            "shadow-tls: missing default handshake information",
        ),
        (
            v3(json!({"handshake-for-server-name": {"b.test": {"dest": ""}}})),
            "shadow-tls: invalid handshake for server name \"b.test\"",
        ),
    ] {
        let message = skipped(shadow_tls(block.clone()));
        assert!(message.contains(reason), "{block}: {message}");
    }
    let unset = error(json!([shadow_tls(json!({"version": 3}))]));
    assert!(unset.contains("unset fields: enable"), "{unset}");
    let undestined = error(json!([shadow_tls(
        json!({"enable": false, "handshake": {}})
    )]));
    assert!(undestined.contains("unset fields: dest"), "{undestined}");
}

#[test]
fn proxy_users_have_three_states() {
    let server = |users: Value| match one(json!({"name": "h", "type": "http", "users": users})).kind
    {
        ListenerKind::Http(server) => server.users,
        other => panic!("{other:?}"),
    };
    assert_eq!(server(Value::Null), ProxyUsers::Global);
    assert_eq!(server(json!([])), ProxyUsers::Open);
    assert_eq!(
        server(json!([{"username": "a", "password": "b"}])),
        ProxyUsers::Own(vec![("a".into(), "b".into())])
    );
}

#[test]
fn a_vless_user_keeps_its_flow() {
    let def = one(
        json!({"name": "f", "type": "vless", "certificate": "c", "private-key": "k",
        "users": [{"uuid": "u", "flow": "xtls-rprx-vision"}, {"uuid": "w"}]}),
    );
    let ListenerKind::Vless(server) = def.kind else {
        panic!("vless")
    };
    let flows: Vec<&str> = server.users.iter().map(|user| user.flow.as_str()).collect();
    assert_eq!(flows, ["xtls-rprx-vision", ""]);
}

#[test]
fn tls_needs_both_halves_and_client_auth_needs_a_certificate() {
    let def = one(
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "certificate": "c", "private-key": "k", "client-auth-cert": "ca"}),
    );
    let ListenerKind::Vmess(server) = def.kind else {
        panic!("vmess")
    };
    let TcpSecurity::Tls(tls) = server.security else {
        panic!("TLS security")
    };
    let tls = tls.tls;
    assert_eq!(tls.client_auth, ClientAuth::RequireAndVerify);
    let (defs, report) = load(
        json!([{"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "certificate": "c"}]),
    );
    assert_eq!(defs.listeners.len(), 1);
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.message().contains("private-key"))
    );
    let message = skipped(
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "client-auth-type": "request"}),
    );
    assert!(message.contains("client-auth requires certificate"));
}

#[test]
fn stream_protocols_read_their_users_and_carriers() {
    let def = one(json!({"name": "v", "type": "vmess", "ws-path": "/ws",
        "users": [{"username": "a", "uuid": "u1", "alterId": 2}, {"uuid": "u2"}]}));
    let ListenerKind::Vmess(server) = def.kind else {
        panic!("vmess")
    };
    assert_eq!(server.users[0].alter_id, 2);
    assert_eq!(server.users[1].username, "");
    assert_eq!(server.carriers.ws_path.as_deref(), Some("/ws"));
    let def = one(
        json!({"name": "t", "type": "trojan", "allow-insecure": true,
        "grpc-service-name": "g", "users": [{"username": "a", "password": "p"}]}),
    );
    let ListenerKind::Trojan(server) = def.kind else {
        panic!("trojan")
    };
    assert_eq!(server.users[0].password, "p");
    assert_eq!(server.carriers.grpc_service_name.as_deref(), Some("g"));
    let def = one(
        json!({"name": "s", "type": "shadowsocks", "cipher": "2022-blake3-aes-128-gcm",
        "password": "ipsk", "users": {"alice": "upsk"}, "udp": false}),
    );
    let ListenerKind::Shadowsocks(server) = def.kind else {
        panic!("ss")
    };
    assert_eq!(server.users.get("alice").map(String::as_str), Some("upsk"));
    assert!(!server.udp);
}

#[test]
fn tunnel_listeners_warn_on_unknown_networks() {
    let (defs, report) = load(json!([{"name": "t", "type": "tunnel", "port": 53,
        "network": ["udp", "sctp"], "target": "1.1.1.1:53", "proxy": "DIRECT"}]));
    let def = &defs.listeners[0];
    assert_eq!(def.proxy.as_deref(), Some("DIRECT"));
    assert_eq!(
        def.kind,
        ListenerKind::Tunnel {
            networks: Networks {
                tcp: false,
                udp: true
            },
            target: "1.1.1.1:53".into(),
        }
    );
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.message().contains("unknown network type sctp"))
    );
}

#[test]
fn ss_config_and_vmess_config_become_default_listeners() {
    let mut report = LoadReport::default();
    let defs = read(
        &[],
        &[json!("tcp,:6553,1.1.1.1:53")],
        "ss://2022-blake3-aes-256-gcm:vlmpIPSy+/w==@:23456,[::1]:23457",
        "vmess://1:9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68@:12345",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    let [ss, vmess] = defs.listeners.as_slice() else {
        panic!("{defs:?}")
    };
    assert_eq!(ss.name, "DEFAULT-SHADOWSOCKS");
    assert_eq!(
        ss.binds.addrs(),
        ["0.0.0.0:23456", "[::1]:23457"]
            .map(|a| a.parse().unwrap())
            .to_vec()
    );
    let ListenerKind::Shadowsocks(server) = &ss.kind else {
        panic!("ss")
    };
    assert_eq!(server.password, "vlmpIPSy+/w==");
    assert!(server.udp);
    let ListenerKind::Vmess(server) = &vmess.kind else {
        panic!("vmess")
    };
    assert_eq!(server.users[0].alter_id, 1);
    assert_eq!(server.users[0].username, "1");
    assert_eq!(defs.tunnels.len(), 1);
    assert_eq!(ss.default_of, Some("ss-config"));
    let mut report = LoadReport::default();
    let defs = read(
        &[],
        &[],
        "ss-no-at",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    assert!(defs.listeners.is_empty());
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.path() == "ss-config")
    );
}

#[test]
fn a_listener_left_unread_is_still_declared() {
    let mut report = LoadReport::default();
    let listeners = maps(json!([{"Name": "closed", "type": "sudoku", "port": 1}]));
    let defs = read(
        &listeners,
        &[],
        "ss://aes-128-gcm:hunter2@nowhere",
        "vmess://1:hunter2@nowhere",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();

    assert!(defs.listeners.is_empty());
    assert_eq!(
        defs.skipped,
        [
            SkippedListener::Named("closed".into()),
            SkippedListener::Default("ss-config"),
            SkippedListener::Default("vmess-config"),
        ]
    );
    let (defs, _) = general(json!({"enable": true, "listen": "nowhere"}));
    assert_eq!(defs.skipped, [SkippedListener::Default("tuic-server")]);
    let (defs, _) = general(json!({"enable": false, "listen": "nowhere"}));
    assert!(defs.skipped.is_empty());
}

#[test]
fn a_default_listener_url_is_percent_decoded() {
    let mut report = LoadReport::default();
    let defs = read(
        &[],
        &[],
        "ss://aes-128-gcm:p%40ss%2Fw@:23456",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    let ListenerKind::Shadowsocks(server) = &defs.listeners[0].kind else {
        panic!("{defs:?}")
    };
    assert_eq!(server.password, "p@ss/w");
    let mut report = LoadReport::default();
    let defs = read(
        &[],
        &[],
        "ss://aes-128-gcm:p%zz@:23456",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    assert!(defs.listeners.is_empty());
}

#[test]
fn a_listener_named_like_a_default_one_is_its_own() {
    let mut report = LoadReport::default();
    let listeners =
        maps(json!([{"name": "DEFAULT-VMESS", "type": "vmess", "users": [{"uuid": "u"}]}]));
    let defs = read(
        &listeners,
        &[],
        "",
        "vmess://1:9d0cb9d0-964f-4ef6-897d-6c6b3ccf9e68@:12345",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    let defaults: Vec<_> = defs.listeners.iter().map(|def| def.default_of).collect();
    assert_eq!(defaults, [None, Some("vmess-config")]);
}

#[test]
fn a_tunnel_line_ending_in_an_empty_proxy_has_none() {
    let mut report = LoadReport::default();
    let defs = read(
        &[],
        &[json!("tcp,:6553,1.1.1.1:53,")],
        "",
        "",
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    assert_eq!(defs.tunnels[0].proxy, None);
}

#[test]
fn a_tuic_listener_reads_tokens_users_and_its_own_certificate() {
    let def = one(json!({
        "name": "in", "type": "tuic", "port": 443,
        "token": ["t"], "users": {"b831381d-6324-4d53-ad4f-8cda48b30811": "pw"},
        "congestion-controller": "bbr", "bbr-profile": "aggressive", "max-idle-time": 20000,
    }));
    let ListenerKind::Tuic(server) = def.kind else {
        panic!("tuic")
    };
    assert_eq!(server.tokens, ["t"]);
    assert_eq!(server.users["b831381d-6324-4d53-ad4f-8cda48b30811"], "pw");
    assert!(server.tls.certificate.is_empty() && server.tls.private_key.is_empty());
    assert_eq!(
        (server.congestion.as_str(), server.bbr_profile.as_str()),
        ("bbr", "aggressive")
    );
    assert_eq!((server.max_idle_ms, server.auth_timeout_ms), (20000, 0));
    assert!(
        skipped(json!({"name": "in", "type": "tuic", "port": 443, "ech-key": "k"}))
            .contains("ech-key")
    );
}

#[test]
fn a_hysteria2_listener_reads_users_rates_obfs_and_windows() {
    let (defs, report) = load(json!([{
        "name": "in", "type": "hysteria2", "port": 443,
        "users": {"alice": "pw"}, "up": "30 Mbps", "down": "100",
        "ignore-client-bandwidth": true, "obfs": "salamander", "obfs-password": "salt",
        "udp-mtu": 1400, "cwnd": 16, "max-stream-receive-window": 1024,
        "masquerade": "https://example.com",
    }]));
    let [def] = defs.listeners.as_slice() else {
        panic!("one listener: {report:?}")
    };
    let ListenerKind::Hysteria2(server) = &def.kind else {
        panic!("hysteria2")
    };
    assert_eq!(server.users["alice"], "pw");
    assert_eq!(
        (server.up.as_str(), server.down.as_str()),
        ("30 Mbps", "100")
    );
    assert!(server.ignore_client_bandwidth);
    assert_eq!(server.obfs, Hysteria2Obfs::Salamander("salt".into()));
    assert_eq!((server.udp_mtu, server.cwnd), (1400, 16));
    assert_eq!(
        (server.initial_stream_window, server.max_stream_window),
        (0, 1024)
    );
    assert!(server.tls.certificate.is_empty() && server.tls.private_key.is_empty());
    assert_eq!(
        server.masquerade,
        Some(Masquerade::Proxy("https://example.com".parse().unwrap()))
    );
    assert!(
        !report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.message().contains("masquerade")),
        "{report:?}"
    );
}

#[test]
fn a_hysteria2_listener_reads_gecko_and_realm_opts_and_skips_invalid() {
    for (listener, reason) in [
        (json!({"obfs": "salamander"}), "missing obfs password"),
        (json!({"obfs": "gecko"}), "missing obfs password"),
        (
            json!({"obfs": "other", "obfs-password": "p"}),
            "unknown obfs type",
        ),
        (json!({"realm-opts": {"enable": true}}), "server-url"),
        (
            json!({"realm-opts": {"enable": true, "server-url": "https://r.test"}}),
            "realm-id",
        ),
        (
            json!({"realm-opts": {"enable": true, "server-url": "https://r.test", "realm-id": "r1"}}),
            "stun-server",
        ),
    ] {
        let mut listener = listener;
        let fields = listener.as_object_mut().unwrap();
        fields.insert("name".into(), json!("in"));
        fields.insert("type".into(), json!("hysteria2"));
        fields.insert("port".into(), json!(443));
        let message = skipped(listener);
        assert!(message.contains(reason), "{message}");
    }
    let def = one(json!({
        "name": "in", "type": "hysteria2", "port": 443,
        "obfs": "gecko", "obfs-password": "gpw",
        "obfs-min-packet-size": 600, "obfs-max-packet-size": 1100,
        "realm-opts": {
            "enable": true,
            "server-url": "https://realm.test:8443",
            "token": "tok",
            "realm-id": "edge-1",
            "stun-servers": ["stun.test:3478"],
            "skip-cert-verify": true,
            "proxy": "DIRECT",
        },
    }));
    let ListenerKind::Hysteria2(server) = def.kind else {
        panic!("hysteria2");
    };
    assert_eq!(
        server.obfs,
        Hysteria2Obfs::Gecko {
            password: "gpw".into(),
            min_packet_size: 600,
            max_packet_size: 1100,
        }
    );
    let realm = server.realm.expect("realm-opts");
    assert_eq!(realm.realm.server_url, "https://realm.test:8443");
    assert_eq!(realm.realm.realm_id, "edge-1");
    assert_eq!(realm.realm.stun_servers, ["stun.test:3478"]);
    assert!(realm.realm.skip_cert_verify);
    assert_eq!(realm.proxy, "DIRECT");

    let disabled = one(json!({
        "name": "in", "type": "hysteria2", "port": 443, "realm-opts": {"enable": false},
    }));
    let ListenerKind::Hysteria2(server) = disabled.kind else {
        panic!("hysteria2 disabled");
    };
    assert!(server.realm.is_none());
}

fn general(tuic: Value) -> (InboundDefs, LoadReport) {
    let mut report = LoadReport::default();
    let general = json!({ "tuic-server": tuic });
    let defs = from_general(
        general.as_object().unwrap(),
        crate::Platform::TARGET,
        &mut report,
    )
    .unwrap();
    (defs, report)
}

#[test]
fn tuic_server_becomes_a_default_listener_on_each_address() {
    let (defs, _) = general(json!({
        "enable": true, "listen": "127.0.0.1:10443,:10444",
        "users": {"b831381d-6324-4d53-ad4f-8cda48b30811": "pw"},
        "client-auth-type": "require-any", "bbr-profile": "aggressive",
    }));
    let [def] = defs.listeners.as_slice() else {
        panic!("one listener: {:?}", defs.listeners)
    };
    assert_eq!(
        (def.name.as_str(), def.default_of),
        ("DEFAULT-TUIC", Some("tuic-server"))
    );
    assert_eq!(
        def.binds.addrs(),
        ["127.0.0.1:10443", "0.0.0.0:10444"]
            .map(|a| a.parse().unwrap())
            .to_vec()
    );
    let ListenerKind::Tuic(server) = &def.kind else {
        panic!("tuic")
    };
    assert_eq!(server.tls.client_auth, ClientAuth::None);
    assert!(server.bbr_profile.is_empty());

    let (defs, _) = general(json!({"enable": false, "listen": ":10443"}));
    assert!(defs.listeners.is_empty());
    let (defs, report) = general(json!({"enable": true, "listen": "nowhere"}));
    assert!(defs.listeners.is_empty());
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.code() == "listener_skipped" && w.path() == "tuic-server")
    );
}

#[test]
fn tuic_rejects_invalid_user_uuid_in_listeners_and_default_tuic_server() {
    for bad in [
        "not-a-uuid",
        "",
        "{b831381d63244d53ad4f8cda48b30811}",
        "urn:uuid:{b831381d-6324-4d53-ad4f-8cda48b30811}",
    ] {
        let (defs, report) = general(json!({
            "enable": true, "listen": "127.0.0.1:10443",
            "users": {bad: "pw"},
        }));
        assert!(defs.listeners.is_empty(), "tuic-server accepted {bad:?}");
        assert!(
            report
                .read(crate::Platform::TARGET)
                .iter()
                .any(|w| w.code() == "listener_skipped" && w.path() == "tuic-server"),
            "tuic-server missing skip warning for {bad:?}"
        );

        let mut report = LoadReport::default();
        let listeners = vec![
            json!({
                "name": "bad-tuic", "type": "tuic", "port": 10443,
                "users": {bad: "pw"},
            })
            .as_object()
            .unwrap()
            .clone(),
        ];
        assert!(
            read(
                &listeners,
                &[],
                "",
                "",
                crate::Platform::TARGET,
                &mut report
            )
            .is_err(),
            "listeners[] accepted {bad:?}"
        );
    }

    let (defs, _) = load(json!([{
        "name": "ok-tuic", "type": "tuic", "port": 10443,
        "users": {
            "b831381d-6324-4d53-ad4f-8cda48b30811": "p1",
            "B831381D63244D53AD4F8CDA48B30812": "p2",
            "urn:uuid:b831381d-6324-4d53-ad4f-8cda48b30813": "p3",
            "{b831381d-6324-4d53-ad4f-8cda48b30814}": "p4",
        },
    }]));
    assert_eq!(defs.listeners.len(), 1);
}

#[test]
fn an_anytls_listener_reads_users_padding_and_tls() {
    let (defs, report) = load(json!([{
        "name": "in", "type": "anytls", "port": 443,
        "users": {"alice": "pw"}, "padding-scheme": "stop=1\n0=10-20",
        "certificate": "c.pem", "private-key": "k.pem",
    }, {
        "name": "plain", "type": "anytls", "port": 444,
        "users": {"bob": "pw"}, "allow-insecure": true,
    }]));
    let [tls, plain] = defs.listeners.as_slice() else {
        panic!("two listeners: {report:?}")
    };
    let ListenerKind::AnyTls(server) = &tls.kind else {
        panic!("anytls")
    };
    assert_eq!(server.users["alice"], "pw");
    assert_eq!(server.padding_scheme, "stop=1\n0=10-20");
    assert!(matches!(server.security, TcpSecurity::Tls(_)));
    let ListenerKind::AnyTls(server) = &plain.kind else {
        panic!("anytls")
    };
    assert!(server.padding_scheme.is_empty() && matches!(server.security, TcpSecurity::Plain));
}

#[test]
fn an_anytls_listener_without_a_security_layer_is_skipped() {
    for (listener, reason) in [
        (json!({}), "disallow using AnyTLS"),
        (json!({"res-tls": {"enable": true}}), "res-tls"),
    ] {
        let mut listener = listener;
        let fields = listener.as_object_mut().unwrap();
        fields.insert("name".into(), json!("in"));
        fields.insert("type".into(), json!("anytls"));
        fields.insert("port".into(), json!(443));
        fields.insert("users".into(), json!({"u": "pw"}));
        let message = skipped(listener);
        assert!(message.contains(reason), "{message}");
    }
}

#[test]
fn mux_option_sets_padding_and_an_enabled_brutal() {
    let vmess = |mux: Value, platform| {
        let listener = json!([{
            "name": "v", "type": "vmess", "port": 1, "users": [{"uuid": "u"}], "mux-option": mux
        }]);
        let mut report = LoadReport::default();
        let defs = read(&maps(listener), &[], "", "", platform, &mut report).unwrap();
        let mux = defs.listeners.into_iter().next().map(|def| match def.kind {
            ListenerKind::Vmess(server) => server.mux,
            other => panic!("{other:?}"),
        });
        (mux, report.read(platform))
    };
    let linux = crate::Platform::Linux;
    assert_eq!(vmess(json!({}), linux).0, Some(MuxServer::default()));
    let off = json!({"padding": true, "brutal": {"enabled": false, "up": "10 Mbps"}});
    let padded = MuxServer {
        padding: true,
        brutal: None,
    };
    assert_eq!(vmess(off, linux).0, Some(padded));
    let brutal = json!({"brutal": {"enabled": true, "up": "10 Mbps", "down": "20 Mbps"}});
    for platform in crate::Platform::ALL {
        let (mux, reported) = vmess(brutal.clone(), platform);
        if platform.linux_kernel() {
            let rates = MuxBrutal {
                up: "10 Mbps".into(),
                down: "20 Mbps".into(),
            };
            assert_eq!(mux.unwrap().brutal, Some(rates), "{platform:?}");
        } else {
            assert_eq!(mux, None, "{platform:?}");
            assert_eq!(
                reported[0].message(),
                "v: TCP Brutal is only supported on Linux"
            );
        }
    }
}

#[test]
fn a_hysteria2_masquerade_takes_a_file_path_or_an_http_url_and_nothing_else() {
    let masquerade = |url: &str| {
        let (defs, report) = load(json!([{
            "name": "in", "type": "hysteria2", "port": 443, "masquerade": url,
        }]));
        let [def] = defs.listeners.as_slice() else {
            panic!("one listener: {report:?}")
        };
        let ListenerKind::Hysteria2(server) = &def.kind else {
            panic!("hysteria2")
        };
        server.masquerade.clone()
    };
    assert_eq!(
        masquerade("file:///srv/www"),
        Some(Masquerade::File("/srv/www".into()))
    );
    assert_eq!(
        masquerade("file://host/www"),
        Some(Masquerade::File("/www".into()))
    );
    assert_eq!(
        masquerade("file:///my%20site?x#y"),
        Some(Masquerade::File("/my site".into()))
    );
    assert_eq!(
        masquerade("http://127.0.0.1:8080/base?x=1"),
        Some(Masquerade::Proxy(
            "http://127.0.0.1:8080/base?x=1".parse().unwrap()
        ))
    );
    assert_eq!(masquerade(""), None);
    let refused = |url: &str| {
        skipped(json!({"name": "in", "type": "hysteria2", "port": 443, "masquerade": url}))
    };
    assert!(refused("ftp://example.com").contains("unknown masquerade URL scheme: ftp"));
    for url in [
        "example.com",
        "//hunter2@host:8443/path",
        "hunter2:x@host:8443/path",
    ] {
        let message = refused(url);
        assert!(
            message.contains("unknown masquerade URL scheme"),
            "{message}"
        );
    }
    for url in [
        "https://",
        "https://user:hunter2@",
        "file:///%ff?token=hunter2",
    ] {
        let message = refused(url);
        assert!(message.contains("parse masquerade URL"), "{message}");
    }
    assert!(refused("file:site").contains("names no directory"));
}

#[test]
fn a_shadowsocks_listener_reads_simple_obfs_and_skips_unknown_modes() {
    let parse = |obfs: Value| {
        let def = one(json!({
            "name": "ss", "type": "shadowsocks", "cipher": "aes-128-gcm", "password": "pw",
            "simple-obfs": obfs,
        }));
        let ListenerKind::Shadowsocks(server) = def.kind else {
            panic!("shadowsocks")
        };
        server.simple_obfs
    };
    assert_eq!(
        parse(json!({"enable": true, "mode": "http"})),
        Some(SimpleObfsMode::Http)
    );
    assert_eq!(
        parse(json!({"enable": true, "mode": "tls"})),
        Some(SimpleObfsMode::Tls)
    );
    assert_eq!(parse(json!({"enable": false, "mode": "bogus"})), None);
    for mode in ["", "quic"] {
        let msg = skipped(json!({
            "name": "ss", "type": "shadowsocks", "cipher": "aes-128-gcm", "password": "pw",
            "simple-obfs": {"enable": true, "mode": mode},
        }));
        assert!(
            msg.contains("unsupported simple obfs mode"),
            "{mode}: {msg}"
        );
    }
}

#[test]
fn a_trojan_listener_reads_ss_option_and_accepts_it_as_security_layer() {
    let def = one(json!({
        "name": "tr", "type": "trojan", "users": [{"password": "pw"}],
        "ss-option": {"enabled": true, "method": "AES-256-GCM", "password": "ss-pw"},
    }));
    let ListenerKind::Trojan(server) = def.kind else {
        panic!("trojan")
    };
    assert_eq!(
        server.ss,
        Some(TrojanSsServer {
            method: "AES-256-GCM".into(),
            password: "ss-pw".into(),
        })
    );
    assert!(matches!(server.security, TcpSecurity::Plain));

    let msg = skipped(json!({
        "name": "tr", "type": "trojan", "users": [{"password": "pw"}],
        "ss-option": {"enabled": true, "method": "AES-128-GCM"},
    }));
    assert!(msg.contains("empty password"), "{msg}");

    let msg = skipped(json!({
        "name": "tr", "type": "trojan", "users": [{"password": "pw"}],
        "ss-option": {"enabled": false, "password": "ss-pw"},
    }));
    assert!(msg.contains("disallow using Trojan"), "{msg}");
}

#[test]
fn a_snell_listener_reads_versions_obfs_and_validates_v6_options() {
    let def = one(json!({
        "name": "sn", "type": "snell", "psk": "secret",
        "obfs-opts": {"mode": "http", "host": "example.com"},
    }));
    let ListenerKind::Snell(server) = def.kind else {
        panic!("snell")
    };
    assert_eq!(server.version, 4);
    assert!(server.udp);
    assert_eq!(server.simple_obfs, Some(SimpleObfsMode::Http));
    assert!(server.mode.is_empty());

    let def = one(json!({
        "name": "sn6", "type": "snell", "version": 6, "psk": "0123456789abcdef",
        "mode": "unshaped", "udp": false,
    }));
    let ListenerKind::Snell(server) = def.kind else {
        panic!("snell v6")
    };
    assert_eq!(server.version, 6);
    assert_eq!(server.mode, "unshaped");
    assert!(!server.udp);

    assert!(error(json!([{"name": "s", "type": "snell"}])).contains("psk"));
    assert!(
        skipped(json!({"name": "s", "type": "snell", "psk": "pw", "version": 7}))
            .contains("version 7")
    );
    assert!(
        skipped(json!({"name": "s", "type": "snell", "psk": "pw", "mode": "unshaped"}))
            .contains("only supported on version 6")
    );
    assert!(
        skipped(json!({"name": "s", "type": "snell", "version": 6, "psk": "short"}))
            .contains("between 12 and 255")
    );
    assert!(
        skipped(json!({
            "name": "s", "type": "snell", "version": 6, "psk": "0123456789abcdef",
            "obfs-opts": {"mode": "tls"},
        }))
        .contains("does not support obfs")
    );
    assert!(
        skipped(json!({
            "name": "s", "type": "snell", "version": 6, "psk": "0123456789abcdef",
            "mode": "bogus",
        }))
        .contains("unknown mode")
    );
    assert!(
        skipped(json!({
            "name": "s", "type": "snell", "psk": "pw",
            "obfs-opts": {"mode": "ws"},
        }))
        .contains("obfs mode error")
    );
    assert!(
        skipped(json!({
            "name": "s", "type": "snell", "psk": "pw",
            "res-tls": {"enable": true},
        }))
        .contains("res-tls")
    );
}

#[test]
fn a_hysteria2_realm_listener_reads_defaults_limits_and_validates_pattern() {
    let def = one(json!({
        "name": "rm", "type": "hysteria2-realm", "token": "tok",
    }));
    let ListenerKind::Hysteria2Realm(server) = def.kind else {
        panic!("hysteria2-realm")
    };
    assert_eq!(server.token, "tok");
    assert_eq!(server.max_realms, 65_536);
    assert_eq!(server.max_realms_per_ip, 4);
    assert_eq!(
        server.realm_name_pattern,
        "^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$"
    );
    assert!(server.tls.is_none());

    let def = one(json!({
        "name": "rm2", "type": "hysteria2-realm", "token": "t",
        "max-realms": 0, "max-realms-per-ip": 2,
        "trusted-proxy-header": "X-Forwarded-For",
        "realm-name-pattern": "^[a-z]+$",
        "alpn": ["http/1.1"],
    }));
    let ListenerKind::Hysteria2Realm(server) = def.kind else {
        panic!("hysteria2-realm 2")
    };
    assert_eq!(server.max_realms, 0);
    assert_eq!(server.max_realms_per_ip, 2);
    assert_eq!(server.trusted_proxy_header, "X-Forwarded-For");
    assert_eq!(server.realm_name_pattern, "^[a-z]+$");

    let def = one(json!({
        "name": "rm-empty-pat", "type": "hysteria2-realm", "token": "t",
        "realm-name-pattern": "",
    }));
    let ListenerKind::Hysteria2Realm(server) = def.kind else {
        panic!("hysteria2-realm empty pattern")
    };
    assert_eq!(server.realm_name_pattern, "");

    assert!(error(json!([{"name": "rm", "type": "hysteria2-realm"}])).contains("token"));
    assert!(
        skipped(json!({
            "name": "rm", "type": "hysteria2-realm", "token": "t",
            "realm-name-pattern": "[unclosed",
        }))
        .contains("invalid realm name pattern")
    );
    assert!(
        skipped(json!({
            "name": "rm", "type": "hysteria2-realm", "token": "t",
            "ech-key": "k",
        }))
        .contains("ech-key")
    );
}

#[test]
fn a_mieru_listener_parses_options_and_validates_fields() {
    let def = one(json!({
        "name": "m-tcp", "type": "mieru", "port": "2012-2013",
        "transport": "TCP", "users": {"alice": "secret"},
        "traffic-pattern": "CgA=", "user-hint-is-mandatory": true,
        "tcp-idle-timeout": 120,
    }));
    assert_eq!(
        def.binds.addrs(),
        ["0.0.0.0:2012", "0.0.0.0:2013"]
            .map(|addr| addr.parse().unwrap())
            .to_vec()
    );
    let ListenerKind::Mieru(server) = def.kind else {
        panic!("mieru")
    };
    assert_eq!(server.transport, MieruTransport::Tcp);
    assert_eq!(
        server.users.get("alice").map(String::as_str),
        Some("secret")
    );
    assert_eq!(server.traffic_pattern, "CgA=");
    assert!(server.user_hint_is_mandatory);
    assert_eq!(server.tcp_idle_timeout_secs, 120);

    let udp = one(json!({
        "name": "m-udp", "type": "mieru", "port": 2014,
        "transport": "UDP", "users": {"bob": "pw"},
    }));
    let ListenerKind::Mieru(server) = udp.kind else {
        panic!("mieru udp")
    };
    assert_eq!(server.transport, MieruTransport::Udp);
    assert!(!server.user_hint_is_mandatory);
    assert_eq!(server.tcp_idle_timeout_secs, 0);

    assert!(error(json!([{"name": "m", "type": "mieru", "port": 2014}])).contains("transport"));
    assert!(
        error(json!([{"name": "m", "type": "mieru", "port": 2014, "transport": "TCP"}]))
            .contains("users")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "QUIC", "users": {"a": "b"},
        }))
        .contains("TCP or UDP")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru",
            "transport": "TCP", "users": {"a": "b"},
        }))
        .contains("port is not set")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {},
        }))
        .contains("users is empty")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {"": "b"},
        }))
        .contains("username is empty")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {"a": ""},
        }))
        .contains("password is empty")
    );
    let long = "x".repeat(65);
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {long: "b"},
        }))
        .contains("64 bytes")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {"a": "x".repeat(65)},
        }))
        .contains("64 bytes")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {"a": "b"}, "tcp-idle-timeout": 59,
        }))
        .contains("60")
    );
    assert!(
        skipped(json!({
            "name": "m", "type": "mieru", "port": 2014,
            "transport": "TCP", "users": {"a": "b"}, "tcp-idle-timeout": -1,
        }))
        .contains("60")
    );
}

#[test]
fn vless_decryption_parses_and_satisfies_security_requirement() {
    let dec = "mlkem768x25519plus.native.600s.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let def = one(json!({
        "name": "v", "type": "vless", "decryption": dec,
        "users": [{"uuid": "u"}]
    }));
    let ListenerKind::Vless(server) = def.kind else {
        panic!("vless")
    };
    assert_eq!(server.decryption.as_deref(), Some(dec));
    assert!(matches!(server.security, TcpSecurity::Plain));

    for none in ["", "none"] {
        assert!(
            skipped(json!({
                "name": "v", "type": "vless", "decryption": none,
                "users": [{"uuid": "u"}]
            }))
            .contains("disallow using Vless without any")
        );
        let def = one(json!({
            "name": "v", "type": "vless", "decryption": none, "allow-insecure": true,
            "users": [{"uuid": "u"}]
        }));
        let ListenerKind::Vless(server) = def.kind else {
            panic!("vless")
        };
        assert!(server.decryption.is_none());
    }

    let combined = one(json!({
        "name": "v", "type": "vless", "decryption": dec,
        "certificate": "c", "private-key": "k",
        "users": [{"uuid": "u"}]
    }));
    let ListenerKind::Vless(server) = combined.kind else {
        panic!("vless")
    };
    assert_eq!(server.decryption.as_deref(), Some(dec));
    assert!(matches!(server.security, TcpSecurity::Tls(_)));
}

#[test]
fn ech_key_is_read_on_tls_listeners_and_skipped_where_unsupported() {
    for listener in [
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}], "certificate": "c", "private-key": "k", "ech-key": "e.pem"}),
        json!({"name": "l", "type": "vless", "users": [{"uuid": "u"}], "certificate": "c", "private-key": "k", "ech-key": "e.pem"}),
        json!({"name": "t", "type": "trojan", "users": [{"password": "p"}], "certificate": "c", "private-key": "k", "ech-key": "e.pem"}),
        json!({"name": "a", "type": "anytls", "users": {"u": "p"}, "certificate": "c", "private-key": "k", "ech-key": "e.pem"}),
        json!({"name": "r", "type": "hysteria2-realm", "token": "tok", "certificate": "c", "private-key": "k", "ech-key": "e.pem"}),
    ] {
        let def = one(listener.clone());
        let tls = match def.kind {
            ListenerKind::Vmess(s) => s.security,
            ListenerKind::Vless(s) => s.security,
            ListenerKind::Trojan(s) => s.security,
            ListenerKind::AnyTls(s) => s.security,
            ListenerKind::Hysteria2Realm(s) => s.tls.map_or(TcpSecurity::Plain, TcpSecurity::Tls),
            other => panic!("unexpected {other:?}"),
        };
        let TcpSecurity::Tls(tls) = tls else {
            panic!("TLS security for {listener}")
        };
        assert_eq!(tls.ech_key, "e.pem", "{listener}");
    }

    // Without certificate/private-key, ech-key skips the listener rather than dropping ECH silently.
    for listener in [
        json!({"name": "v", "type": "vmess", "users": [{"uuid": "u"}], "ech-key": "e.pem"}),
        json!({"name": "l", "type": "vless", "users": [{"uuid": "u"}], "allow-insecure": true, "ech-key": "e.pem"}),
        json!({"name": "t", "type": "trojan", "users": [{"password": "p"}], "allow-insecure": true, "ech-key": "e.pem"}),
        json!({"name": "a", "type": "anytls", "users": {"u": "p"}, "allow-insecure": true, "ech-key": "e.pem"}),
        json!({"name": "r", "type": "hysteria2-realm", "token": "tok", "ech-key": "e.pem"}),
        json!({"name": "m", "type": "mixed", "ech-key": "e.pem"}),
    ] {
        let msg = skipped(listener.clone());
        assert!(
            msg.contains("ech-key requires certificate"),
            "{listener}: {msg}"
        );
    }

    // Mutual exclusion with REALITY and ShadowTLS when TLS + ech-key are set.
    let key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    assert!(
        error(json!([{
            "name": "v", "type": "vless", "users": [{"uuid": "u"}],
            "certificate": "c", "private-key": "k", "ech-key": "e.pem",
            "reality-config": {"private-key": key}
        }]))
        .contains("security modes are mutually exclusive: certificate, reality")
    );
    assert!(
        error(json!([{
            "name": "v", "type": "trojan", "users": [{"password": "p"}],
            "certificate": "c", "private-key": "k", "ech-key": "e.pem",
            "shadow-tls": {"enable": true}
        }]))
        .contains("security modes are mutually exclusive: certificate, shadow-tls")
    );

    // QUIC listeners (tuic, hysteria2, top-level tuic-server) skip ech-key.
    for listener in [
        json!({"name": "t", "type": "tuic", "port": 443, "ech-key": "e.pem"}),
        json!({"name": "h", "type": "hysteria2", "port": 443, "ech-key": "e.pem"}),
    ] {
        let msg = skipped(listener.clone());
        assert!(msg.contains("ech-key"), "{listener}: {msg}");
    }
    let (defs, report) = general(json!({"enable": true, "listen": ":10443", "ech-key": "e.pem"}));
    assert!(defs.listeners.is_empty());
    assert!(
        report
            .read(crate::Platform::TARGET)
            .iter()
            .any(|w| w.code() == "listener_skipped" && w.message().contains("ech-key")),
        "{report:?}"
    );
}

#[test]
fn vless_xhttp_config_reads_all_fields_and_validates_mode_and_ranges() {
    use concord_common::xhttp::{Range, XhttpMode};

    let def = one(json!({
        "name": "vx",
        "type": "vless",
        "allow-insecure": true,
        "ws-path": "/ws",
        "grpc-service-name": "gun",
        "users": [{"username": "alice", "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
        "xhttp-config": {
            "path": "/xh",
            "host": "cdn.example.com",
            "mode": "packet-up",
            "x-padding-bytes": "120-240",
            "x-padding-obfs-mode": true,
            "x-padding-key": "pad",
            "x-padding-header": "X-Pad",
            "x-padding-placement": "header",
            "x-padding-method": "tokenish",
            "uplink-http-method": "PUT",
            "session-placement": "header",
            "session-key": "X-Sid",
            "seq-placement": "cookie",
            "seq-key": "seq_k",
            "uplink-data-placement": "cookie",
            "uplink-data-key": "data",
            "uplink-chunk-size": "1024-2048",
            "no-sse-header": true,
            "sc-stream-up-server-secs": "10-30",
            "sc-max-buffered-posts": 16,
            "sc-max-each-post-bytes": "500000",
        }
    }));
    let ListenerKind::Vless(vless) = def.kind else {
        panic!("vless");
    };
    assert_eq!(vless.carriers.ws_path.as_deref(), Some("/ws"));
    assert_eq!(vless.carriers.grpc_service_name.as_deref(), Some("gun"));
    let xh = vless.carriers.xhttp.expect("xhttp enabled");
    assert_eq!(xh.path, "/xh");
    assert_eq!(xh.host, "cdn.example.com");
    assert_eq!(xh.mode, XhttpMode::PacketUp);
    assert_eq!(xh.x_padding_bytes, Range::new(120, 240));
    assert!(xh.x_padding_obfs_mode);
    assert_eq!(xh.x_padding_key, "pad");
    assert_eq!(xh.x_padding_header, "X-Pad");
    assert_eq!(xh.x_padding_placement, "header");
    assert_eq!(xh.x_padding_method, "tokenish");
    assert_eq!(xh.session_placement, "header");
    assert_eq!(xh.session_key, "X-Sid");
    assert_eq!(xh.seq_placement, "cookie");
    assert_eq!(xh.seq_key, "seq_k");
    assert_eq!(xh.uplink_data_placement, "cookie");
    assert_eq!(xh.uplink_data_key, "data");
    assert!(xh.no_sse_header);
    assert_eq!(xh.sc_stream_up_server_secs, Range::new(10, 30));
    assert_eq!(*xh.sc_max_buffered_posts, Range::fixed(16));
    assert_eq!(*xh.sc_max_each_post_bytes, Range::fixed(500_000));

    let inactive = one(json!({
        "name": "vx0",
        "type": "vless",
        "allow-insecure": true,
        "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
        "xhttp-config": {"no-sse-header": true}
    }));
    let ListenerKind::Vless(vless0) = inactive.kind else {
        panic!("vless");
    };
    assert!(vless0.carriers.xhttp.is_none());

    assert!(
        skipped(json!({
            "name": "vx1", "type": "vless", "allow-insecure": true,
            "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
            "xhttp-config": {"mode": "bogus"}
        }))
        .contains("unsupported xhttp mode")
    );
    for (field, value) in [
        ("x-padding-bytes", "50-10"),
        ("sc-max-buffered-posts", "0"),
        ("sc-max-each-post-bytes", "0"),
        ("sc-stream-up-server-secs", "bad"),
    ] {
        assert!(
            skipped(json!({
                "name": "vx2", "type": "vless", "allow-insecure": true,
                "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
                "xhttp-config": {"path": "/xh", field: value}
            }))
            .contains(field),
            "expected {field} rejection"
        );
    }
}

#[test]
fn xhttp_config_from_yaml_keeps_its_warnings_defaults_and_modes() {
    use concord_common::xhttp::{NonZeroRange, Range, XhttpMode};

    let try_load = |xhttp: &str| {
        let yaml = format!(
            "listeners:\n- {{name: x, type: vless, port: 443, allow-insecure: true, \
             users: [{{uuid: b831381d-6324-4d53-ad4f-8cda48b30811}}], xhttp-config: {xhttp}}}\n"
        );
        crate::load_str(&yaml, &crate::LoadOptions::default())
    };
    let load = |xhttp: &str| try_load(xhttp).unwrap();
    // A field the listener never reads still has to be a string.
    let error = try_load("{path: /x, uplink-chunk-size: []}")
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("uplink-chunk-size"), "{error}");
    let warning = |xhttp: &str| {
        let profile = load(xhttp);
        assert!(profile.inbounds.listeners.is_empty(), "{xhttp}");
        profile
            .warnings()
            .iter()
            .find(|w| w.code() == "listener_skipped")
            .unwrap()
            .message()
            .to_string()
    };
    let read = |xhttp: &str| {
        let mut listeners = load(xhttp).inbounds.listeners;
        let ListenerKind::Vless(vless) = listeners.remove(0).kind else {
            panic!("vless");
        };
        vless.carriers.xhttp
    };
    let message = warning("{path: /x, x-padding-bytes: \" 4-2 \"}");
    assert!(
        message.ends_with("invalid x-padding-bytes: invalid range:  4-2 "),
        "{message}"
    );
    let message = warning("{path: /x, sc-max-buffered-posts: \"0\"}");
    assert!(
        message.ends_with("invalid sc-max-buffered-posts: must be greater than zero"),
        "{message}"
    );

    let defaults = read("{path: /x}").unwrap();
    assert_eq!(defaults.x_padding_bytes, Range::new(100, 1000));
    assert_eq!(defaults.sc_stream_up_server_secs, Range::new(20, 80));
    assert_eq!(*defaults.sc_max_buffered_posts, Range::fixed(30));
    assert_eq!(*defaults.sc_max_each_post_bytes, Range::fixed(1_000_000));
    assert_eq!(
        NonZeroRange::new(Range::new(0, 1)),
        Some(
            read("{path: /x, sc-max-buffered-posts: 0-1}")
                .unwrap()
                .sc_max_buffered_posts
        )
    );
    for (text, mode) in [
        ("auto", XhttpMode::Auto),
        ("stream-up", XhttpMode::StreamUp),
        ("stream-one", XhttpMode::StreamOne),
        ("packet-up", XhttpMode::PacketUp),
    ] {
        assert_eq!(read(&format!("{{mode: {text}}}")).unwrap().mode, mode);
    }
    assert!(read("{x-padding-bytes: bad}").is_none());
}
