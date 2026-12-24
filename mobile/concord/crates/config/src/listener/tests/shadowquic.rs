use serde_json::json;

use super::{error, one, skipped};
use crate::listener::{JlsUser, ListenerKind, MuxServer, ShadowQuicJlsUpstream, ShadowQuicServer};

fn sq(extra: serde_json::Value) -> serde_json::Value {
    let mut map = json!({
        "name": "sq-in",
        "type": "shadowquic",
        "port": 443,
        "users": [{"username": "alice", "password": "secret"}],
        "jls-upstream": {"addr": "example.com:443"},
    });
    if let (Some(dst), Some(src)) = (map.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    map
}

#[test]
fn shadowquic_reads_mihomo_defaults_and_explicit_options() {
    let ListenerKind::ShadowQuic(def) = one(sq(json!({}))).kind else {
        panic!("expected shadowquic");
    };
    assert_eq!(
        *def,
        ShadowQuicServer {
            users: vec![JlsUser {
                username: "alice".into(),
                password: "secret".into(),
            }],
            jls_upstream: ShadowQuicJlsUpstream {
                addr: "example.com:443".into(),
                sni: "example.com".into(),
                proxy: String::new(),
                rate_limit: 0,
            },
            alpn: vec!["h3".into()],
            zero_rtt: false,
            congestion: String::new(),
            up: String::new(),
            down: String::new(),
            ignore_client_bandwidth: false,
            max_idle_ms: 0,
            max_datagram_frame_size: 0,
            recv_window_conn: 0,
            recv_window: 0,
            disable_mtu_discovery: false,
            cwnd: 0,
            bbr_profile: String::new(),
            mux: MuxServer::default(),
        }
    );

    // IP literal upstream leaves default sni empty (listener/shadowquic/server.go:199-211).
    let ListenerKind::ShadowQuic(ip_def) = one(sq(json!({
        "jls-upstream": {"addr": "127.0.0.1:8443", "proxy": "out", "rate-limit": 64000},
        "alpn": ["h3", "sq"],
        "zero-rtt": true,
        "congestion-controller": "bbr",
        "up": "50 mbps",
        "down": "100 mbps",
        "ignore-client-bandwidth": true,
        "max-idle-time": 45000,
        "max-datagram-frame-size": 1350,
        "recv-window-conn": 1048576,
        "recv-window": 2097152,
        "disable-mtu-discovery": true,
        "cwnd": 64,
        "bbr-profile": "aggressive",
    })))
    .kind
    else {
        panic!("expected shadowquic");
    };
    assert_eq!(ip_def.jls_upstream.sni, "");
    assert_eq!(ip_def.jls_upstream.proxy, "out");
    assert_eq!(ip_def.jls_upstream.rate_limit, 64_000);
    assert_eq!(ip_def.alpn, vec!["h3", "sq"]);
    assert!(ip_def.zero_rtt);
    assert_eq!(ip_def.cwnd, 64);
    assert_eq!(ip_def.bbr_profile, "aggressive");
}

#[test]
fn shadowquic_quic_versions_validation() {
    for ok in [
        json!([]),
        json!(["v1"]),
        json!(["v1", "v2"]),
        json!(["rfc9000", "rfc-9369"]),
    ] {
        let def = one(sq(json!({"quic-versions": ok, "zero-rtt": true})));
        assert!(matches!(def.kind, ListenerKind::ShadowQuic(_)));
    }

    let v2_only = error(json!([sq(json!({"quic-versions": ["v2"]}))]));
    assert!(v2_only.contains("v1"), "{v2_only}");

    let unknown = error(json!([sq(json!({"quic-versions": ["v3"]}))]));
    assert!(unknown.contains("v1"), "{unknown}");

    let no_upstream = skipped(json!({
        "name": "sq", "type": "shadowquic", "port": 443,
        "users": [{"username": "a", "password": "b"}],
    }));
    assert!(no_upstream.contains("jls-upstream.addr"), "{no_upstream}");

    let no_users = skipped(sq(json!({"users": []})));
    assert!(no_users.contains("user"), "{no_users}");
}
