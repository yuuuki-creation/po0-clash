use serde_json::{Value, json};

use super::{error, one, skipped};
use crate::listener::{ListenerKind, RealityLimit, RealityServer, Security, TcpSecurity};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

fn vless(reality: Value) -> Value {
    json!({"name": "r", "type": "vless", "users": [{"uuid": "u"}], "reality-config": reality})
}

fn reality_of(listener: Value) -> RealityServer {
    let ListenerKind::Vless(server) = one(listener).kind else {
        panic!("vless")
    };
    match server.security {
        TcpSecurity::Wrapped(Security::Reality(reality)) => reality,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reality_block_is_read_as_mihomo_builds_it() {
    let reality = reality_of(vless(json!({
        "dest": "a.test:443", "private-key": KEY,
        "short-id": ["", "ab", "0123456789abcdef"], "server-names": ["a.test", "b.test"],
        "max-time-difference": 30_000_000, "proxy": "out",
        "limit-fallback-upload": {"after-bytes": 1, "bytes-per-sec": 2, "burst-bytes-per-sec": 3},
        "limit-fallback-download": {"bytes-per-sec": 4},
    })));
    assert_eq!(
        reality,
        RealityServer {
            dest: "a.test:443".into(),
            private_key: std::array::from_fn(|n| n as u8),
            short_ids: vec![
                [0; 8],
                [0xab, 0, 0, 0, 0, 0, 0, 0],
                [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            ],
            server_names: vec!["a.test".into(), "b.test".into()],
            max_time_difference_us: 30_000_000,
            proxy: "out".into(),
            limit_fallback_upload: RealityLimit {
                after_bytes: 1,
                bytes_per_sec: 2,
                burst_bytes_per_sec: 3,
            },
            limit_fallback_download: RealityLimit {
                bytes_per_sec: 4,
                ..RealityLimit::default()
            },
        }
    );
}

/// `listener/sing_vless/server.go:131`: the private key alone turns REALITY on.
#[test]
fn a_reality_block_without_a_private_key_is_no_security() {
    let message = skipped(vless(
        json!({"dest": "a.test:443", "server-names": ["a.test"]}),
    ));
    assert!(message.contains("disallow using Vless"), "{message}");
}

#[test]
fn a_reality_block_mihomo_would_not_build_skips_its_listener() {
    let over = 1_u64 << 63;
    for (block, reason) in [
        (json!({"private-key": "!"}), "decode private key"),
        (
            json!({"private-key": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}),
            "invalid private key",
        ),
        (
            json!({"private-key": KEY, "short-id": ["0123456789abcdef01"]}),
            "invalid short_id[0]",
        ),
        (
            json!({"private-key": KEY, "short-id": ["", "abc"]}),
            "decode short_id[1] 'abc'",
        ),
        (
            json!({"private-key": KEY, "max-time-difference": -1}),
            "negative max-time-difference",
        ),
        (
            json!({"private-key": KEY, "limit-fallback-upload": {"after-bytes": over}}),
            "limit-fallback-upload",
        ),
        (
            json!({"private-key": KEY, "limit-fallback-download": {"bytes-per-sec": over}}),
            "limit-fallback-download",
        ),
        (
            json!({"private-key": KEY, "limit-fallback-upload": {"burst-bytes-per-sec": over}}),
            "limit-fallback-upload",
        ),
    ] {
        let message = skipped(vless(block.clone()));
        assert!(message.contains(reason), "{block}: {message}");
    }
    let below = reality_of(vless(json!({"private-key": KEY,
        "limit-fallback-upload": {"after-bytes": over - 1}})));
    assert_eq!(below.limit_fallback_upload.after_bytes, over - 1);
}

#[test]
fn reality_takes_no_certificate_or_other_layer_beside_it() {
    let both = json!([{"name": "v", "type": "trojan", "users": [{"password": "p"}],
        "certificate": "c", "private-key": "k", "reality-config": {"private-key": KEY}}]);
    let message = error(both);
    assert!(
        message.contains("security modes are mutually exclusive: certificate, reality"),
        "{message}"
    );
    let shadow = json!([{"name": "v", "type": "vmess", "users": [{"uuid": "u"}],
        "shadow-tls": {"enable": true}, "reality-config": {"private-key": KEY}}]);
    let message = error(shadow);
    assert!(
        message.contains("mutually exclusive: reality, shadow-tls"),
        "{message}"
    );
}

/// Shadowsocks has no `reality-config` (`listener/inbound/shadowsocks.go:12-23`); HTTP and
/// SOCKS listeners take one, but serve no TLS layer here yet.
#[test]
fn reality_is_served_by_the_listeners_that_take_it() {
    let ss = one(
        json!({"name": "s", "type": "shadowsocks", "cipher": "aes-128-gcm",
        "password": "p", "reality-config": {"private-key": KEY}}),
    );
    let ListenerKind::Shadowsocks(server) = ss.kind else {
        panic!("shadowsocks")
    };
    assert!(server.security.is_none());
    let message = skipped(json!({"name": "m", "type": "mixed",
        "reality-config": {"private-key": KEY}}));
    assert!(message.contains("reality-config"), "{message}");
}
