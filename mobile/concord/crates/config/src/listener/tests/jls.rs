use concord_common::Address;
use serde_json::{Value, json};

use super::super::{JlsServer, JlsUser, ListenerKind, Security, TcpSecurity, UserSecurity};
use super::{error, one, skipped};

fn jls(block: Value) -> Value {
    json!({
        "name": "in",
        "type": "vless",
        "port": 443,
        "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
        "jls-config": block,
    })
}

fn jls_of(listener: super::super::ListenerDef) -> Option<JlsServer> {
    let wrapped = |security| match security {
        TcpSecurity::Wrapped(Security::WithUser(user)) => Some(user),
        TcpSecurity::Plain | TcpSecurity::Tls(_) => None,
        other => panic!("expected JLS or plain security, got {other:?}"),
    };
    let security = match listener.kind {
        ListenerKind::Vless(s) => wrapped(s.security),
        ListenerKind::Vmess(s) => wrapped(s.security),
        ListenerKind::Trojan(s) => wrapped(s.security),
        ListenerKind::AnyTls(s) => wrapped(s.security),
        ListenerKind::Snell(s) => s.security,
        ListenerKind::Shadowsocks(s) => s.security,
        other => panic!("unexpected listener kind: {other:?}"),
    };
    match security {
        Some(UserSecurity::Jls(server)) => Some(server),
        None => None,
        other => panic!("expected Jls security, got {other:?}"),
    }
}

#[test]
fn a_jls_block_is_read_with_mihomo_defaults() {
    let listener = one(jls(json!({
        "enable": true,
        "dest": "example.com:443",
        "users": [{"username": "alice", "password": "secret"}],
    })));
    assert_eq!(
        jls_of(listener),
        Some(JlsServer {
            dest: Address::new("example.com", 443),
            sni: "example.com".into(),
            alpn: vec!["h2".into(), "http/1.1".into()],
            users: vec![JlsUser {
                username: "alice".into(),
                password: "secret".into(),
            }],
            rate_limit: 0,
            proxy: String::new(),
        })
    );

    // Explicit sni, rate-limit, and proxy override defaults; empty alpn falls back to mihomo's default.
    let custom = one(jls(json!({
        "enable": true,
        "dest": "127.0.0.1:8443",
        "sni": "custom.test",
        "alpn": [],
        "users": [{"username": "bob", "password": "pw"}],
        "rate-limit": 1000000,
        "proxy": "out",
    })));
    assert_eq!(
        jls_of(custom),
        Some(JlsServer {
            dest: Address::new("127.0.0.1", 8443),
            sni: "custom.test".into(),
            alpn: vec!["h2".into(), "http/1.1".into()],
            users: vec![JlsUser {
                username: "bob".into(),
                password: "pw".into(),
            }],
            rate_limit: 1_000_000,
            proxy: "out".into(),
        })
    );

    // enable: false disables jls-config completely.
    let off = one(json!({
        "name": "in",
        "type": "snell",
        "port": 443,
        "psk": "secret",
        "jls-config": {
            "enable": false,
            "dest": "bad",
        },
    }));
    assert_eq!(jls_of(off), None);
}

#[test]
fn jls_fallback_dest_uses_mihomo_inner_port_parsing() {
    for (dest, host, port) in [
        ("fallback.test:https", "fallback.test", 0),
        ("fallback.test:65536", "fallback.test", 0),
        ("[::1]:443", "::1", 443),
    ] {
        let server = jls_of(one(jls(json!({
            "enable": true,
            "dest": dest,
            "users": [{"username": "alice", "password": "secret"}],
        }))))
        .unwrap();
        assert_eq!(server.dest, Address::new(host, port));
        assert_eq!(server.sni, host);
    }
}

#[test]
fn only_enabled_jls_blocks_can_conflict_with_certificate() {
    for block in [
        json!({"enable": "false", "dest": "bad"}),
        json!({"dest": "bad"}),
    ] {
        let mut listener = jls(block);
        listener["certificate"] = json!("server.crt");
        listener["private-key"] = json!("server.key");
        let ListenerKind::Vless(vless) = one(listener).kind else {
            panic!("expected VLESS listener");
        };
        assert!(matches!(vless.security, TcpSecurity::Tls(_)));
    }
}

#[test]
fn jls_is_accepted_by_all_six_tcp_inbounds() {
    let block = json!({
        "enable": true,
        "dest": "a.test:443",
        "users": [{"username": "u", "password": "p"}],
    });
    for listener in [
        json!({
            "name": "vless", "type": "vless", "port": 1,
            "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
            "jls-config": block,
        }),
        json!({
            "name": "vmess", "type": "vmess", "port": 2,
            "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
            "jls-config": block,
        }),
        json!({
            "name": "trojan", "type": "trojan", "port": 3,
            "users": [{"username": "t", "password": "tp"}],
            "jls-config": block,
        }),
        json!({
            "name": "anytls", "type": "anytls", "port": 4,
            "users": {"a": "ap"},
            "jls-config": block,
        }),
        json!({
            "name": "snell", "type": "snell", "port": 5,
            "psk": "secret",
            "jls-config": block,
        }),
        json!({
            "name": "ss", "type": "shadowsocks", "port": 6,
            "cipher": "aes-128-gcm", "password": "sp",
            "jls-config": block,
        }),
    ] {
        assert!(jls_of(one(listener)).is_some());
    }
}

#[test]
fn invalid_jls_config_or_mutual_exclusion_skips_the_listener() {
    for (block, reason) in [
        (
            json!({"enable": true, "users": [{"username": "u", "password": "p"}]}),
            "dest",
        ),
        (
            json!({"enable": true, "dest": "no-port", "users": [{"username": "u", "password": "p"}]}),
            "dest",
        ),
        (
            json!({"enable": true, "dest": "a.test:443", "users": []}),
            "user",
        ),
        (
            json!({"enable": true, "dest": "a.test:443", "users": [{"username": "", "password": "p"}]}),
            "username",
        ),
    ] {
        let message = skipped(jls(block));
        assert!(message.contains(reason), "{message}");
    }

    // Mutually exclusive with certificate, shadow-tls, and reality-config.
    let with_cert = error(json!([{
        "name": "in", "type": "vless", "port": 443,
        "users": [{"uuid": "b831381d-6324-4d53-ad4f-8cda48b30811"}],
        "certificate": "a.pem", "private-key": "a.key",
        "jls-config": {"enable": true, "dest": "a.test:443", "users": [{"username": "u", "password": "p"}]},
    }]));
    assert!(with_cert.contains("mutually exclusive"), "{with_cert}");

    let with_shadow = error(json!([{
        "name": "in", "type": "shadowsocks", "port": 443,
        "cipher": "aes-128-gcm", "password": "sp",
        "shadow-tls": {"enable": true, "version": 3, "users": [{"name": "a", "password": "b"}], "handshake": {"dest": "a.test:443"}},
        "jls-config": {"enable": true, "dest": "a.test:443", "users": [{"username": "u", "password": "p"}]},
    }]));
    assert!(with_shadow.contains("mutually exclusive"), "{with_shadow}");
}
