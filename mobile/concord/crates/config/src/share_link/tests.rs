use serde_json::{Value, json};

use super::*;
use crate::lenient::scalar_text;

fn go_sprint(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "<nil>".to_string(),
        Some(Value::Array(items)) => {
            let parts: Vec<String> = items.iter().map(|item| go_sprint(Some(item))).collect();
            format!("[{}]", parts.join(" "))
        }
        Some(other) => scalar_text(other).unwrap_or_default(),
    }
}

fn lookup<'a>(proxy: &'a Map, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let mut current = proxy.get(parts.next()?)?;
    for part in parts {
        current = current.as_object()?.get(part)?;
    }
    Some(current)
}

fn object(value: Value) -> Map {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn check(proxy: Value, prefix: &str, want: &[(&str, &str)]) {
    let proxy = object(proxy);
    let link = encode_link(&proxy);
    assert!(
        link.starts_with(prefix),
        "link {link:?} does not start with {prefix:?}"
    );
    let read = decode_subscription(&link).unwrap_or_default();
    assert_eq!(read.len(), 1, "link {link:?} read back as {read:?}");
    for (path, expected) in want {
        let got = go_sprint(lookup(&read[0], path));
        assert_eq!(&got, expected, "{path} from {link:?}");
    }
}

#[test]
fn shadowsocks_links_read_back() {
    check(
        json!({"name": "ss node", "type": "ss", "server": "a.example", "port": 8388,
            "cipher": "aes-256-gcm", "password": "p@ss:word", "udp-over-tcp": true,
            "plugin": "obfs", "plugin-opts": {"mode": "tls", "host": "cdn.example"}}),
        "ss://aes-256-gcm:p%40ss%3Aword@a.example:8388",
        &[
            ("name", "ss node"),
            ("server", "a.example"),
            ("port", "8388"),
            ("cipher", "aes-256-gcm"),
            ("password", "p@ss:word"),
            ("udp-over-tcp", "true"),
            ("plugin", "obfs"),
            ("plugin-opts.mode", "tls"),
            ("plugin-opts.host", "cdn.example"),
        ],
    );
    check(
        json!({"name": "ss 2022", "type": "ss", "server": "2001:db8::1", "port": 443,
            "cipher": "2022-blake3-aes-128-gcm", "password": "AAAAAAAAAAAAAAAAAAAAAA=="}),
        "",
        &[
            ("server", "2001:db8::1"),
            ("cipher", "2022-blake3-aes-128-gcm"),
            ("password", "AAAAAAAAAAAAAAAAAAAAAA=="),
        ],
    );
    check(
        json!({"name": "ssr", "type": "ssr", "server": "b.example", "port": 443, "cipher": "chacha20-ietf",
            "password": "secret", "obfs": "tls1.2_ticket_auth", "protocol": "auth_aes128_md5",
            "obfs-param": "obfs.example", "protocol-param": "1:p"}),
        "",
        &[
            ("name", "ssr"),
            ("server", "b.example"),
            ("port", "443"),
            ("cipher", "chacha20-ietf"),
            ("password", "secret"),
            ("obfs", "tls1.2_ticket_auth"),
            ("protocol", "auth_aes128_md5"),
            ("obfs-param", "obfs.example"),
            ("protocol-param", "1:p"),
        ],
    );
}

#[test]
fn vmess_links_read_back() {
    check(
        json!({"name": "vmess ws", "type": "vmess", "server": "c.example", "port": 443,
            "uuid": "b831381d-6324-4d53-ad4f-8cda48b30811", "alterId": 64, "cipher": "auto", "tls": true,
            "servername": "sni.example", "network": "ws",
            "ws-opts": {"path": "/ray", "headers": {"Host": "host.example"}, "max-early-data": 2048}}),
        "vmess://eyJ",
        &[
            ("name", "vmess ws"),
            ("server", "c.example"),
            ("port", "443"),
            ("uuid", "b831381d-6324-4d53-ad4f-8cda48b30811"),
            ("alterId", "64"),
            ("cipher", "auto"),
            ("tls", "true"),
            ("servername", "sni.example"),
            ("network", "ws"),
            ("ws-opts.path", "/ray"),
            ("ws-opts.headers.Host", "host.example"),
            ("ws-opts.max-early-data", "2048"),
        ],
    );
    check(
        json!({"name": "vmess grpc", "type": "vmess", "server": "c.example", "port": "443", "uuid": "u",
            "cipher": "aes-128-gcm", "network": "grpc", "grpc-opts": {"grpc-service-name": "svc"}}),
        "vmess://u@c.example:443?",
        &[
            ("network", "grpc"),
            ("grpc-opts.grpc-service-name", "svc"),
            ("tls", "<nil>"),
            ("alterId", "0"),
            ("cipher", "aes-128-gcm"),
        ],
    );
    check(
        json!({"name": "vmess aead ws", "type": "vmess", "server": "c.example", "port": 443, "uuid": "u",
            "alterId": 0, "cipher": "auto", "tls": true, "servername": "sni.example",
            "client-fingerprint": "chrome", "network": "ws",
            "ws-opts": {"path": "/ray", "headers": {"Host": "host.example"}}}),
        "vmess://u@c.example:443?",
        &[
            ("name", "vmess aead ws"),
            ("cipher", "auto"),
            ("tls", "true"),
            ("servername", "sni.example"),
            ("client-fingerprint", "chrome"),
            ("network", "ws"),
            ("ws-opts.path", "/ray"),
            ("ws-opts.headers.Host", "host.example"),
        ],
    );
}

#[test]
fn vless_links_read_back() {
    check(
        json!({"name": "vless reality", "type": "vless", "server": "d.example", "port": 443, "uuid": "u-1",
            "flow": "xtls-rprx-vision", "tls": true, "servername": "www.example",
            "client-fingerprint": "firefox", "network": "tcp",
            "reality-opts": {"public-key": "pk", "short-id": "ab"}}),
        "",
        &[
            ("name", "vless reality"),
            ("uuid", "u-1"),
            ("flow", "xtls-rprx-vision"),
            ("tls", "true"),
            ("servername", "www.example"),
            ("client-fingerprint", "firefox"),
            ("network", "tcp"),
            ("reality-opts.public-key", "pk"),
            ("reality-opts.short-id", "ab"),
            ("xudp", "<nil>"),
        ],
    );
    check(
        json!({"name": "vless h2", "type": "vless", "server": "d.example", "port": 443, "uuid": "u-2",
            "xudp": true, "network": "h2", "h2-opts": {"path": "/h2", "host": ["h2.example"]}}),
        "",
        &[
            ("network", "h2"),
            ("h2-opts.path", "/h2"),
            ("h2-opts.host", "[h2.example]"),
            ("xudp", "true"),
        ],
    );
}

#[test]
fn trojan_and_quic_links_read_back() {
    check(
        json!({"name": "trojan", "type": "trojan", "server": "e.example", "port": 443,
            "password": "pass word", "sni": "sni.example", "skip-cert-verify": true,
            "alpn": ["h2", "http/1.1"], "network": "grpc", "grpc-opts": {"grpc-service-name": "g"}}),
        "",
        &[
            ("name", "trojan"),
            ("password", "pass word"),
            ("sni", "sni.example"),
            ("skip-cert-verify", "true"),
            ("alpn", "[h2 http/1.1]"),
            ("network", "grpc"),
            ("grpc-opts.grpc-service-name", "g"),
        ],
    );
    check(
        json!({"name": "trojan ws", "type": "trojan", "server": "e.example", "port": 443, "password": "p",
            "network": "ws", "ws-opts": {"path": "/ws"}}),
        "",
        &[("network", "ws"), ("ws-opts.path", "/ws")],
    );
    check(
        json!({"name": "hy", "type": "hysteria", "server": "f.example", "port": 443, "auth-str": "token",
            "up": "30 Mbps", "down": "200 Mbps", "sni": "hy.example", "protocol": "udp", "obfs": "o"}),
        "",
        &[
            ("auth_str", "token"),
            ("up", "30 Mbps"),
            ("down", "200 Mbps"),
            ("sni", "hy.example"),
            ("protocol", "udp"),
            ("obfs", "o"),
        ],
    );
    check(
        json!({"name": "hy2", "type": "hysteria2", "server": "g.example", "port": 443,
            "ports": "443,20000-30000", "password": "pw", "obfs": "salamander", "obfs-password": "op",
            "sni": "hy2.example", "skip-cert-verify": true}),
        "",
        &[
            ("name", "hy2"),
            ("port", "443"),
            ("ports", "443,20000-30000"),
            ("password", "pw"),
            ("obfs", "salamander"),
            ("obfs-password", "op"),
            ("sni", "hy2.example"),
            ("skip-cert-verify", "true"),
        ],
    );
    check(
        json!({"name": "tuic", "type": "tuic", "server": "h.example", "port": 443, "uuid": "u-3",
            "password": "pw", "congestion-controller": "bbr", "udp-relay-mode": "quic", "alpn": ["h3"]}),
        "",
        &[
            ("uuid", "u-3"),
            ("password", "pw"),
            ("congestion-controller", "bbr"),
            ("udp-relay-mode", "quic"),
            ("alpn", "[h3]"),
        ],
    );
}

#[test]
fn proxy_links_read_back() {
    check(
        json!({"name": "socks", "type": "socks5", "server": "i.example", "port": 1080,
            "username": "me", "password": "secret"}),
        "",
        &[
            ("name", "socks"),
            ("type", "socks5"),
            ("username", "me"),
            ("password", "secret"),
        ],
    );
    check(
        json!({"name": "https", "type": "http", "server": "j.example", "port": 443, "username": "test", "tls": true}),
        "",
        &[
            ("type", "http"),
            ("username", "test"),
            ("password", ""),
            ("tls", "true"),
        ],
    );
    check(
        json!({"name": "anytls", "type": "anytls", "server": "k.example", "port": 443, "password": "pw",
            "sni": "a.example", "skip-cert-verify": true}),
        "",
        &[
            ("name", "anytls"),
            ("password", "pw"),
            ("sni", "a.example"),
            ("skip-cert-verify", "true"),
        ],
    );
    check(
        json!({"name": "mieru", "type": "mieru", "server": "l.example", "port": 2999, "transport": "TCP",
            "username": "u", "password": "p", "multiplexing": "MULTIPLEXING_LOW"}),
        "",
        &[
            ("name", "mieru:2999/TCP"),
            ("port", "2999"),
            ("transport", "TCP"),
            ("username", "u"),
            ("password", "p"),
            ("multiplexing", "MULTIPLEXING_LOW"),
        ],
    );
}

#[test]
fn an_httpupgrade_proxy_in_mihomo_shape_reads_back_as_httpupgrade() {
    let opts = json!({"path": "/up", "headers": {"Host": "host.example"},
        "v2ray-http-upgrade": true, "v2ray-http-upgrade-fast-open": true});
    let upgraded = [
        ("network", "ws"),
        ("ws-opts.path", "/up"),
        ("ws-opts.headers.Host", "host.example"),
        ("ws-opts.v2ray-http-upgrade", "true"),
        ("ws-opts.v2ray-http-upgrade-fast-open", "true"),
        ("ws-opts.max-early-data", "<nil>"),
    ];
    check(
        json!({"name": "vmess httpupgrade", "type": "vmess", "server": "c.example", "port": 443,
            "uuid": "u", "alterId": 64, "cipher": "auto", "network": "ws", "ws-opts": opts}),
        "vmess://",
        &upgraded,
    );
    check(
        json!({"name": "vless httpupgrade", "type": "vless", "server": "d.example", "port": 443,
            "uuid": "u", "tls": true, "network": "ws", "ws-opts": opts}),
        "vless://u@d.example:443?",
        &upgraded,
    );
    check(
        json!({"name": "trojan httpupgrade", "type": "trojan", "server": "e.example", "port": 443,
            "password": "p", "network": "ws", "ws-opts": {"path": "/up", "v2ray-http-upgrade": true}}),
        "trojan://",
        &[
            ("network", "ws"),
            ("ws-opts.path", "/up"),
            ("ws-opts.v2ray-http-upgrade", "true"),
        ],
    );
}

#[test]
fn links_leave_out_what_no_link_carries() {
    let proxies = [
        json!({"name": "wg", "type": "wireguard", "server": "a.example", "port": 51820}),
        json!({"name": "no server", "type": "ss", "cipher": "aes-128-gcm", "password": "p"}),
        json!({"name": "ssr v6", "type": "ssr", "server": "2001:db8::1", "port": 443}),
        json!({"name": "realm", "type": "hysteria2", "server": "a.example", "port": 443,
            "realm-opts": {"enable": true}}),
        json!({"name": "shadow-tls", "type": "ss", "server": "a.example", "port": 443, "cipher": "aes-128-gcm",
            "password": "p", "plugin": "shadow-tls", "plugin-opts": {"host": "cdn.example", "password": "x"}}),
        json!({"name": "trojan ws host", "type": "trojan", "server": "a.example", "port": 443, "password": "p",
            "network": "ws", "ws-opts": {"path": "/ws", "headers": {"Host": "cdn.example"}}}),
        json!({"name": "trojan httpupgrade fast open", "type": "trojan", "server": "a.example", "port": 443,
            "password": "p", "network": "ws",
            "ws-opts": {"path": "/up", "v2ray-http-upgrade": true, "v2ray-http-upgrade-fast-open": true}}),
    ];
    for (index, proxy) in proxies.into_iter().enumerate() {
        assert_eq!(encode_link(&object(proxy)), "", "mapping {index}");
    }
}

#[test]
fn decoding_answers_each_line_on_its_own() {
    assert_eq!(
        decode_link("trojan://pw@a.example:443#one")[0]["name"],
        "one"
    );
    assert!(decode_link("not a link").is_empty());
    assert_eq!(decode_link("socks5://b.example:1080#two")[0]["name"], "two");
}

#[test]
fn subscriptions_dedupe_names_and_accept_base64() {
    let text = "trojan://a@x.example:443#n\ntrojan://b@y.example:443#n\n";
    let proxies = decode_subscription(text).unwrap();
    assert_eq!(proxies[0]["name"], "n");
    assert_eq!(proxies[1]["name"], "n-01");
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    assert_eq!(decode_subscription(&encoded).unwrap().len(), 2);
    assert!(decode_subscription("nothing here").is_err());
}

const GBK_COMMENT: &[u8] = b"# \xb6\xa9\xd4\xc4\xd0\xc5\xcf\xa2\n";

fn subscription_with_gbk_lines() -> Vec<u8> {
    let mut bytes = b"trojan://a@x.example:443#one\n".to_vec();
    bytes.extend_from_slice(GBK_COMMENT);
    bytes.extend_from_slice(b"trojan://b@y.example:443#\xb6\xa9\xd4\xc4\n");
    bytes.extend_from_slice(b"trojan://c@z.example:443#three\n");
    bytes
}

fn assert_gbk_subscription_read(proxies: &[Map]) {
    assert_eq!(proxies.len(), 3);
    assert_eq!(proxies[0]["server"], "x.example");
    assert_eq!(proxies[1]["server"], "y.example");
    assert_eq!(proxies[1]["name"], "\u{fffd}\u{fffd}\u{fffd}\u{fffd}");
    assert_eq!(proxies[2]["server"], "z.example");
}

#[test]
fn a_non_utf8_line_does_not_fail_the_subscription() {
    let proxies = decode_subscription_bytes(&subscription_with_gbk_lines()).unwrap();
    assert_gbk_subscription_read(&proxies);
    assert!(decode_subscription_bytes(GBK_COMMENT).is_err());
}

#[test]
fn a_non_utf8_line_inside_base64_does_not_fail_the_subscription() {
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(subscription_with_gbk_lines());
    let proxies = decode_subscription_bytes(encoded.as_bytes()).unwrap();
    assert_gbk_subscription_read(&proxies);
}

#[test]
fn folded_subscriptions_match_plain_lines_in_both_alphabets() {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

    let bytes = subscription_with_gbk_lines();
    let expected = decode_subscription_bytes(&bytes).unwrap();
    for alphabet in [STANDARD, URL_SAFE_NO_PAD] {
        let encoded = alphabet.encode(&bytes);
        let folded = encoded
            .as_bytes()
            .chunks(7)
            .collect::<Vec<_>>()
            .join(&b"\r\n"[..]);
        for input in [encoded.as_bytes(), &folded] {
            let wrapped = [&b" \n"[..], input, b"\r "].concat();
            assert_eq!(decode_subscription_bytes(&wrapped).unwrap(), expected);
        }
    }
}

#[test]
fn subscriptions_accept_url_safe_base64() {
    use base64::Engine as _;
    let text = "trojan://a@x.example:443#\u{9999}\u{6e2f}>>\ntrojan://b@y.example:443#\u{65e5}\u{672c}??\n";
    let std = base64::engine::general_purpose::STANDARD.encode(text);
    let url = base64::engine::general_purpose::URL_SAFE.encode(text);
    assert!(std.contains(['+', '/']) && url.contains(['-', '_']));
    for encoded in [url.clone(), url.trim_end_matches('=').to_string()] {
        let proxies = decode_subscription(&encoded).unwrap();
        assert_eq!(proxies.len(), 2);
        assert_eq!(proxies[0]["server"], "x.example");
        assert_eq!(proxies[1]["server"], "y.example");
    }
    let wrapped = url
        .as_bytes()
        .chunks(16)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join("\r\n");
    assert_eq!(decode_subscription(&wrapped).unwrap().len(), 2);
}

#[test]
fn hysteria2_port_hopping_links() {
    let proxies =
        decode_subscription("hysteria2://pw@h.example:443,20000-30000/?sni=s#hop").unwrap();
    assert_eq!(proxies[0]["port"], "443");
    assert_eq!(proxies[0]["ports"], "443,20000-30000");
    assert_eq!(proxies[0]["password"], "pw");
}

#[test]
fn naive_links_follow_ducksofts_scheme() {
    let read = decode_link("naive+https://what:happened@test.someone.cf?padding=false#Naive!");
    assert_eq!(read[0]["name"], "Naive!");
    assert_eq!(read[0]["port"], "443");
    assert_eq!(read[0]["username"], "what");
    assert_eq!(read[0]["password"], "happened");
    assert_eq!(read[0]["quic"], false);
    let read = decode_link("naive+quic://manhole:114514@quic.test.me");
    assert_eq!(read[0]["name"], "quic.test.me:443");
    assert_eq!(read[0]["quic"], true);
    let read = decode_link(
        "naive+https://u:p@a.example:8443?extra-headers=X-Username%3Auser%0D%0AX-Password%3A%20pass&sni=b.example&insecure-concurrency=3",
    );
    assert_eq!(read[0]["port"], "8443");
    assert_eq!(read[0]["sni"], "b.example");
    assert_eq!(read[0]["insecure-concurrency"], 3);
    assert_eq!(
        read[0]["headers"],
        json!({"X-Username": "user", "X-Password": "pass"})
    );
    check(
        json!({"name": "naive", "type": "naive", "server": "m.example", "port": 443, "quic": true,
            "username": "u", "password": "p@ss", "headers": {"X-A": "1", "X-B": "2"},
            "sni": "s.example", "insecure-concurrency": 2}),
        "naive+quic://u:p%40ss@m.example:443?extra-headers=X-A%3A+1%0D%0AX-B%3A+2&insecure-concurrency=2&sni=s.example#naive",
        &[
            ("name", "naive"),
            ("type", "naive"),
            ("username", "u"),
            ("password", "p@ss"),
            ("quic", "true"),
            ("headers.X-A", "1"),
            ("headers.X-B", "2"),
            ("sni", "s.example"),
            ("insecure-concurrency", "2"),
        ],
    );
}

#[test]
fn vless_share_link_options_decode_all_branches() {
    let rich = decode_link(
        "vless://u-1@d.example:443?security=reality&pbk=PK&sid=AB&support-x25519mlkem768=false&fp=safari&alpn=h2,http/1.1&pcs=sha256&packetEncoding=packet&type=ws&path=/ws&host=ws.example&ed=2048&eh=X-Early&encryption=none&flow=XTLS-RPRX-VISION#rich",
    );
    assert_eq!(rich.len(), 1);
    let node = &rich[0];
    assert_eq!(node["tls"], true);
    assert_eq!(node["client-fingerprint"], "safari");
    assert_eq!(node["alpn"], json!(["h2", "http/1.1"]));
    assert_eq!(node["fingerprint"], "sha256");
    assert_eq!(
        node["reality-opts"],
        json!({"public-key": "PK", "short-id": "AB", "support-x25519mlkem768": false})
    );
    assert_eq!(node["packet-addr"], true);
    assert!(node.get("xudp").is_none());
    assert_eq!(node["ws-opts"]["path"], "/ws");
    assert_eq!(node["ws-opts"]["headers"]["Host"], "ws.example");
    assert_eq!(node["ws-opts"]["max-early-data"], 2048);
    assert_eq!(node["ws-opts"]["early-data-header-name"], "X-Early");
    assert_eq!(node["flow"], "xtls-rprx-vision");
    assert_eq!(node["encryption"], "none");

    let http = decode_link(
        "vless://u-2@d.example:80?pbk=PK&support-x25519mlkem768=1&packetEncoding=none&type=tcp&headerType=http&host=h.example&path=/p&method=POST#http",
    );
    assert_eq!(http[0]["reality-opts"]["support-x25519mlkem768"], true);
    assert!(http[0].get("packet-addr").is_none() && http[0].get("xudp").is_none());
    assert_eq!(http[0]["network"], "http");
    assert_eq!(
        serde_json::to_string(&http[0]["http-opts"]).unwrap(),
        r#"{"path":["/p"],"method":"POST","headers":{"Host":["h.example"]}}"#
    );

    let h2 =
        decode_link("vless://u-3@d.example:443?pbk=PK&support-x25519mlkem768=bad&type=http#h2");
    assert!(
        h2[0]["reality-opts"]
            .get("support-x25519mlkem768")
            .is_none()
    );
    assert_eq!(h2[0]["network"], "h2");
    assert_eq!(h2[0]["h2-opts"], json!({"path": "/"}));

    let xhttp = decode_link(
        "vless://u-4@d.example:443?type=xhttp&path=/x&host=x.example&mode=stream-one#xh",
    );
    assert_eq!(
        xhttp[0]["xhttp-opts"],
        json!({"path": "/x", "host": "x.example", "mode": "stream-one"})
    );

    assert!(decode_link("vless://u@d.example:443?type=ws&ed=bad#err").is_empty());
    assert!(decode_link("vless://u@d.example?type=tcp#noport").is_empty());
}

#[test]
fn vmess_json_transports_and_early_data_query_decoding() {
    use base64::Engine as _;
    let encode_vmess = |val: Value| {
        format!(
            "vmess://{}",
            base64::engine::general_purpose::STANDARD.encode(val.to_string())
        )
    };

    let http = decode_link(&encode_vmess(json!({
        "ps": "v-http", "add": "c.example", "port": 80, "id": "u", "net": "tcp", "type": "http", "host": "h.example"
    })));
    assert_eq!(http[0]["network"], "http");
    assert_eq!(
        http[0]["http-opts"],
        json!({"path": ["/"], "headers": {"Host": ["h.example"]}})
    );

    let h2 = decode_link(&encode_vmess(json!({
        "ps": "v-h2", "add": "c.example", "port": 443, "id": "u", "net": "http",
        "host": "h2.example", "path": "/h2", "tls": "tls", "alpn": "h2,http/1.1"
    })));
    assert_eq!(h2[0]["network"], "h2");
    assert_eq!(h2[0]["tls"], true);
    assert_eq!(h2[0]["alpn"], json!(["h2", "http/1.1"]));
    assert_eq!(
        h2[0]["h2-opts"],
        json!({"path": "/h2", "host": ["h2.example"]})
    );

    let ws = decode_link(&encode_vmess(json!({
        "ps": "v-ws", "add": "c.example", "port": 443, "id": "u", "net": "ws",
        "host": "ws.example", "path": "/ray?keep=1&ed=2048&eh=X-Custom"
    })));
    assert_eq!(
        ws[0]["ws-opts"],
        json!({
            "path": "/ray?eh=X-Custom&keep=1",
            "headers": {"Host": "ws.example"},
            "max-early-data": 2048,
            "early-data-header-name": "X-Custom",
        })
    );

    let up = decode_link(&encode_vmess(json!({
        "ps": "v-up", "add": "c.example", "port": 443, "id": "u", "net": "httpupgrade", "path": "/up?ed=1&v=a%26b"
    })));
    assert_eq!(up[0]["network"], "ws");
    assert_eq!(up[0]["ws-opts"]["path"], "/up?v=a%26b");
    assert_eq!(up[0]["ws-opts"]["v2ray-http-upgrade"], true);
    assert_eq!(up[0]["ws-opts"]["v2ray-http-upgrade-fast-open"], true);
    assert!(up[0]["ws-opts"].get("max-early-data").is_none());

    let ws_path = |path: &str| {
        let ws = decode_link(&encode_vmess(json!({
            "ps": "v-p", "add": "c.example", "port": 443, "id": "u", "net": "ws", "path": path
        })));
        ws[0]["ws-opts"].clone()
    };
    assert_eq!(ws_path("/up?ed=1&v=a#frag")["path"], "/up?v=a#frag");
    assert_eq!(ws_path("/a b?ed=1&v=1")["path"], "/a%20b?v=1");
    let skipped = ws_path("/s?bad=%zz&x;y=1&ed=2&eh=&eh=X-Second");
    assert_eq!(skipped["path"], "/s?eh=&eh=X-Second");
    assert_eq!(skipped["max-early-data"], 2);
    assert_eq!(skipped["early-data-header-name"], "Sec-WebSocket-Protocol");

    assert!(decode_link(&encode_vmess(json!({"add": "c.example", "port": 443}))).is_empty());
}

#[test]
fn protocol_line_decoders_cover_realm_tuic_socks_ss_and_mieru_variants() {
    use base64::Engine as _;

    let realm = decode_link(
        "hysteria2+realm://tok:sec@r.example:8443/realm-1?stun=s1.example&stun=s2.example&auth=pw&insecure=1#rm",
    );
    assert_eq!(realm[0]["type"], "hysteria2");
    assert_eq!(realm[0]["password"], "pw");
    assert_eq!(realm[0]["skip-cert-verify"], true);
    assert_eq!(
        realm[0]["realm-opts"],
        json!({
            "enable": true,
            "server-url": "https://r.example:8443",
            "token": "tok:sec",
            "realm-id": "realm-1",
            "stun-servers": ["s1.example", "s2.example"],
        })
    );
    let realm_v6 = decode_link("hy2+realm://tok@[2001:db8::1]:8443//rid#rm6");
    assert_eq!(
        realm_v6[0]["realm-opts"],
        json!({
            "enable": true,
            "server-url": "https://[2001:db8::1]:8443",
            "token": "tok",
            "realm-id": "/rid",
        })
    );
    let hy2_escaped = decode_link("hysteria2://p%40ss@h.example:443#esc");
    assert_eq!(hy2_escaped[0]["password"], "p%40ss");
    let hy2_canonical = decode_link("hysteria2://p%61ss:w%3a1@h.example:443#canon");
    assert_eq!(hy2_canonical[0]["password"], "pass:w%3A1");
    assert!(decode_link("hysteria2://p%zz@h.example:443#bad").is_empty());

    let tuic = decode_link("tuic://tok@t.example:443?disable_sni=1#tv4");
    assert_eq!(tuic[0]["token"], "tok");
    assert_eq!(tuic[0]["disable-sni"], true);
    assert!(tuic[0].get("uuid").is_none());

    let cred = base64::engine::general_purpose::STANDARD.encode("u:p");
    let socks = decode_link(&format!("socks5://{cred}@s.example:1080"));
    assert_eq!(socks[0]["name"], "s.example:1080");
    assert_eq!(socks[0]["type"], "socks5");
    assert_eq!(socks[0]["username"], "u");
    assert_eq!(socks[0]["password"], "p");

    let legacy = base64::engine::general_purpose::STANDARD.encode("aes-128-gcm:pw@ss.example:8388");
    let ss_legacy = decode_link(&format!("ss://{legacy}#leg"));
    assert_eq!(ss_legacy[0]["name"], "leg");
    assert_eq!(ss_legacy[0]["cipher"], "aes-128-gcm");
    assert_eq!(ss_legacy[0]["password"], "pw");
    assert_eq!(ss_legacy[0]["server"], "ss.example");

    let ss_v2 = decode_link(
        "ss://aes-128-gcm:pw@ss.example:443?uot=1&plugin=v2ray-plugin%3Bmode%3Dwebsocket%3Bhost%3Dv.example%3Bpath%3D%2Fv%3Btls#v2",
    );
    assert_eq!(ss_v2[0]["udp-over-tcp"], true);
    assert_eq!(ss_v2[0]["plugin"], "v2ray-plugin");
    assert_eq!(
        ss_v2[0]["plugin-opts"],
        json!({"mode": "websocket", "host": "v.example", "path": "/v", "tls": true})
    );

    let mieru =
        decode_link("mierus://u:p@m.example?port=2000-2010&protocol=UDP&port=3000&protocol=TCP#m");
    assert_eq!(mieru.len(), 2);
    assert_eq!(mieru[0]["name"], "m:2000-2010/UDP");
    assert_eq!(mieru[0]["port-range"], "2000-2010");
    assert_eq!(mieru[1]["name"], "m:3000/TCP");
    assert_eq!(mieru[1]["port"], 3000);
}

#[test]
fn xhttp_download_settings_follow_mihomo() {
    let extra = serde_json::json!({
        "downloadSettings": {
            "address": "dl.example",
            "port": 8443,
            "security": "reality",
            "tlsSettings": {
                "serverName": "dl-sni.example",
                "fingerprint": "firefox",
                "alpn": ["h2", "http/1.1"],
                "allowInsecure": true,
            },
            "realitySettings": {
                "publicKey": "pub-k",
                "shortId": "abcd",
            },
            "xhttpSettings": {
                "path": "/dl",
                "host": "dl-host.example",
                "headers": {"X-Dl": "1"},
                "extra": {
                    "xmux": {
                        "maxConcurrency": 4,
                        "hKeepAlivePeriod": 30,
                    }
                }
            }
        }
    });
    let encoded_extra = super::urlx::escape(&extra.to_string(), super::urlx::EscapeMode::Query);
    let vless = decode_link(&format!(
        "vless://u@a.example:443?type=xhttp&path=/up&extra={encoded_extra}#xh"
    ));
    assert_eq!(
        vless[0]["xhttp-opts"]["download-settings"],
        json!({
            "server": "dl.example",
            "port": 8443,
            "tls": true,
            "servername": "dl-sni.example",
            "client-fingerprint": "firefox",
            "alpn": ["h2", "http/1.1"],
            "skip-cert-verify": true,
            "reality-opts": {"public-key": "pub-k", "short-id": "abcd"},
            "path": "/dl",
            "host": "dl-host.example",
            "headers": {"X-Dl": "1"},
            "reuse-settings": {"max-concurrency": "4", "h-keep-alive-period": 30},
        })
    );
}

#[test]
fn a_bad_query_pair_is_skipped_or_refuses_the_link_as_mihomo_reads_that_query() {
    use base64::Engine as _;

    let hy2 = decode_link("hysteria2://pw@h.example:443?x;y=1&bad=%zz&sni=s.example#h");
    assert_eq!(hy2[0]["sni"], "s.example");

    let ss = decode_link(
        "ss://aes-128-gcm:pw@ss.example:443?plugin=obfs-local%3Bobfs%3Dhttp%3Bbad%3D%25zz%3Bobfs-host%3Do.example#o",
    );
    assert_eq!(
        ss[0]["plugin-opts"],
        json!({"mode": "http", "host": "o.example"})
    );

    let ssr = |query: &str| {
        let body = base64::engine::general_purpose::STANDARD.encode(format!(
            "s.example:443:origin:aes-128-cfb:plain:cHc/?{query}"
        ));
        decode_link(&format!("ssr://{body}"))
    };
    assert_eq!(ssr("remarks=bm9kZQ")[0]["name"], "node");
    assert!(ssr("remarks=bm9kZQ&bad=%zz").is_empty());
}
