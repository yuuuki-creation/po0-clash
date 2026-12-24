use serde_yaml_ng::{Mapping, Value};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::Duration;

pub const PO0_HOSTS: [&str; 2] = ["43.142.1.200", "124.221.69.228"];
pub const PO0_CIDRS: [&str; 2] = ["43.142.1.200/32", "124.221.69.228/32"];
pub const GGY_HOST: &str = "www.guguyun.com";

#[derive(Debug, Clone)]
pub struct DirectProxy {
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl DirectProxy {
    pub fn proxy_url(&self) -> String {
        format!(
            "http://{}:{}@127.0.0.1:{}",
            self.username, self.password, self.port
        )
    }

    pub fn is_listening(&self) -> bool {
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
    }
}

static DIRECT_PROXY: OnceLock<DirectProxy> = OnceLock::new();

pub fn direct_proxy() -> &'static DirectProxy {
    DIRECT_PROXY.get_or_init(|| {
        let port = TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .map(|addr| addr.port())
            .unwrap_or(17899);
        let password = nanoid::nanoid!(24);
        DirectProxy {
            port,
            username: "po0".to_owned(),
            password,
        }
    })
}

/// Injects the `po0-direct` DIRECT-only HTTP listener, direct rules for po0/ggy endpoints,
/// and macOS TUN route exclusions so whitelist traffic always exits on the physical network.
pub fn inject_po0_direct(config: &mut Mapping) {
    let proxy = direct_proxy();

    let mut user = Mapping::new();
    user.insert(Value::String("username".into()), Value::String(proxy.username.clone()));
    user.insert(Value::String("password".into()), Value::String(proxy.password.clone()));

    let mut listener = Mapping::new();
    listener.insert(Value::String("name".into()), Value::String("po0-direct".into()));
    listener.insert(Value::String("type".into()), Value::String("http".into()));
    listener.insert(Value::String("port".into()), Value::Number(proxy.port.into()));
    listener.insert(Value::String("listen".into()), Value::String("127.0.0.1".into()));
    listener.insert(Value::String("proxy".into()), Value::String("DIRECT".into()));
    listener.insert(Value::String("users".into()), Value::Sequence(vec![Value::Mapping(user)]));

    let listeners_key = Value::String("listeners".into());
    let listeners = match config.get_mut(&listeners_key) {
        Some(Value::Sequence(seq)) => {
            seq.retain(|item| {
                item.as_mapping()
                    .and_then(|m| m.get(Value::String("name".into())))
                    .and_then(Value::as_str)
                    != Some("po0-direct")
            });
            seq
        }
        _ => {
            config.insert(listeners_key.clone(), Value::Sequence(Vec::new()));
            match config.get_mut(&listeners_key) {
                Some(Value::Sequence(seq)) => seq,
                _ => return,
            }
        }
    };
    listeners.push(Value::Mapping(listener));

    let required_rules = [
        format!("IP-CIDR,{},DIRECT,no-resolve", PO0_CIDRS[0]),
        format!("IP-CIDR,{},DIRECT,no-resolve", PO0_CIDRS[1]),
        format!("DOMAIN,{GGY_HOST},DIRECT"),
    ];
    let rules_key = Value::String("rules".into());
    if let Some(Value::Sequence(rules)) = config.get_mut(&rules_key) {
        for rule in required_rules.iter().rev() {
            let exists = rules.iter().any(|r| r.as_str() == Some(rule.as_str()));
            if !exists {
                rules.insert(0, Value::String(rule.clone()));
            }
        }
    } else {
        config.insert(
            rules_key,
            Value::Sequence(required_rules.into_iter().map(Value::String).collect()),
        );
    }

    #[cfg(target_os = "macos")]
    {
        let tun_key = Value::String("tun".into());
        if let Some(Value::Mapping(tun)) = config.get_mut(&tun_key) {
            let excl_key = Value::String("route-exclude-address".into());
            let seq = match tun.get_mut(&excl_key) {
                Some(Value::Sequence(seq)) => seq,
                _ => {
                    tun.insert(excl_key.clone(), Value::Sequence(Vec::new()));
                    match tun.get_mut(&excl_key) {
                        Some(Value::Sequence(seq)) => seq,
                        _ => return,
                    }
                }
            };
            for cidr in PO0_CIDRS {
                if !seq.iter().any(|v| v.as_str() == Some(cidr)) {
                    seq.push(Value::String(cidr.to_owned()));
                }
            }
        }
    }
}
