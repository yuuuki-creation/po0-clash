use concord_config::proxy::{ProxyKind, Transport};
use concord_config::{Capabilities, ProxyParse, parse_proxy};
use serde_json::json;

#[test]
fn a_trimmed_build_distinguishes_missing_names_from_unknown_ones() {
    let tier0 = Capabilities::tier0();
    assert_eq!(tier0.transports, ["ws", "grpc", "h2", "http"]);
    assert_eq!(tier0.ss_plugins, ["obfs", "v2ray-plugin"]);

    let mut caps = Capabilities::full();
    let network =
        |name| json!({"name":"v","type":"vless","server":"x","port":1,"uuid":"u","network":name});
    let plugin = |name| json!({"name":"s","type":"ss","server":"x","port":1,"cipher":"c","password":"p","plugin":name});
    for name in Capabilities::full().transports {
        caps.transports.retain(|&n| n != name);
        let node = network(name);
        let result = parse_proxy(node.as_object().unwrap(), &caps).unwrap();
        assert!(
            matches!(result, ProxyParse::Quarantined { reason, .. } if reason.contains("not implemented yet"))
        );
        caps.transports.push(name);
    }
    for name in Capabilities::full().ss_plugins {
        caps.ss_plugins.retain(|&n| n != name);
        let node = plugin(name);
        let result = parse_proxy(node.as_object().unwrap(), &caps).unwrap();
        assert!(
            matches!(result, ProxyParse::Quarantined { reason, .. } if reason.contains("not implemented yet"))
        );
        caps.ss_plugins.push(name);
    }
    let result = parse_proxy(network("unknown").as_object().unwrap(), &tier0).unwrap();
    assert!(
        matches!(result, ProxyParse::Ok(def) if matches!(&def.kind, ProxyKind::Vless(v) if matches!(v.transport, Transport::Tcp)))
    );
    let result = parse_proxy(plugin("unknown").as_object().unwrap(), &tier0).unwrap();
    assert!(
        matches!(result, ProxyParse::Quarantined { reason, .. } if reason.contains("unknown shadowsocks plugin"))
    );
}
