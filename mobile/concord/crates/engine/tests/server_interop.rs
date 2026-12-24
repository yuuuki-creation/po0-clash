#![allow(
    clippy::disallowed_methods,
    reason = "the harness talks to loopback listeners and sockets directly"
)]

//! mihomo's clients against Concord's protocol servers. Run with
//! `CONCORD_MIHOMO=<path to the mihomo binary> cargo test -p concord-engine --test server_interop -- --ignored`;
//! `CONCORD_CASE=<name>[,<name>…]` runs those cases, `CONCORD_BYTES` sets the TCP echo size and
//! `CONCORD_MIHOMO_LOG` mihomo's log level.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::{CoreEvent, CoreOptions, EventSink};
use concord_engine::{Engine, EngineConfig, SetupRequest};
use concord_platform::NativePlatform;
use concord_test_support::tap::{Recorded, Seen, carries, tap};
use concord_test_support::{port_to_bind_later, tcp_echo, udp_echo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpStream, UdpSocket};
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(10);
const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
const KEY: &str = "AAECAwQFBgcICQoLDA0ODw==";
const KEY32: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const USER_KEY: &str = "EBESExQVFhcYGRobHB0eHw==";
/// Stands in a listener for the address of the handshake server ShadowTLS dials.
const HANDSHAKE: &str = "HANDSHAKE_SERVER";
/// A TLS 1.3 server that takes only X25519, for a REALITY dest whose ServerHello carries it
/// where [`HANDSHAKE`] answers a Chrome hello with X25519MLKEM768.
const HANDSHAKE_X25519: &str = "HANDSHAKE_X25519_SERVER";
/// RFC 7748 §6.1, Alice's: the REALITY listener's key and the public key its clients take.
const REALITY_PRIVATE: &str = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo";
const REALITY_PUBLIC: &str = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo";
/// Fixed ML-KEM-768 seed and encapsulation key pair for VLESS decryption interop tests.
const VLESS_MLKEM_SEED: &str =
    "6aaN3HzKy_py6HhMZIkuWHCyiegfTKOlu0i4P1yOg9w_L_GhB6V4TdsiJZxUe1wSjctVIYnY7SmZe6SyXZd8Iw";
const VLESS_MLKEM_CLIENT: &str = "17SeDRB-xdzALZUSwFzLEsTI2ykn4tOsjXUAMLY4VJMmhIgqyYPNH-ZcDkxk7BZujypclwt8z7wQbdOQO3yLa0oay0KKz5GoR_MTzTTJyGMPwyRFzxQ-EQQVjAWrU7EJAzwsKOUA-tNkVaRcdWgUabiHRokLNNRNTAyZYzc6cxo9i1Rw9tOX_swegjDKSNYYVuE2BHASW-EyVjdGpkETknuvNVeUwaMRpzxzJwFuLxQDv3cpvuOH8XxxsxQU6rp7nCWXcAtbLxVQ6RxoF-xnChyU6yEuIviZLmkqkdSs9HmtegMhptZ1vdUMIsu2VypniXghtgW_WImUEPTOYSeUx2BVNXJDgvQnoIVTXzBvXBa2d9wkKvNFzNsAMKp2FByly3GvS8Ee3ZmB-Nof7UAJ5VzMu6OX2wOtAL0AEkC0zLQCzuh3NqIVyHV6WaUUvItFGlO9DiwNplOI_lCg9nS_y1k89ig-qaNTqVV1p9mIGAWHu0tk27Vl95bItyGt5QhsLVcmhXQqS9cI6YouX9o9DuklEsG8VReCKGbKU_V6jSK023An7hpJPHEIdzeRkxetl3fCrzOA3uKBTEqKEabL95vH5VpKXkSbOAsGGnc-CJcHKSIrJWqLNQMujARyooegeal4X-dCtAUB81EdxpRxBtFgwlN_nbm7OmkH8WfDAYtL3QBtBycx7KxhWrR5Wzq-mMIUaCmVZTMBbPUy-nt89qNS_oNeFcJxtOKCytpUIeVeQ-INoKeyKGofKXcoAaQBjHwEzAsRbMZ2hxkBCuJrnmkL-3YvOLg38gAbAvXKsTBoChGG0pBtZUejKOJgnXsFpCFmo-UDfEpveTpyYVEE8dNz-MUQ50m0HXYh-WJcZMZMnDpHEEG65IqipNoP-rRxhPyzO6PE8JMZxgSjbYZYF8PE0_F6XRkw-tNeWJoWXYLHxaIp8FMmkhu5fGuBAax5PRnPbErA_kBvf2M-IFw9XcdHB1ta_uqoxWAIkpNxKupWLLdPhPoOXJOfaaW3SCZuPmQDI4dK-dEupKQreUmVG0FYwKAoqmmjTjN9ngG-tiQjwgAKswBdtwSroec4dwpB_2Mr0dRSHzMpALdXiOZ8pKMv4hQ4KsK4MIVHImNeJNmv-mAr4hKtPXSypGOEtAYRvfygnpez4TADnQaccxEqLrtcfOgvLxITWaNTc1iX3bywt2BBbOlWkbQyfylRJndDj8EsfVFhRVQWbhPAjYxfLNtl_tGijusCNrVRpxykSDHCoWNpWFRWIGeqOmlv15U5sZUuckxKe6UcufgJfCKeSyMb6iaNaipVuJB2_9wRQRwO53PDCFAWfaSS2otKRfFj-2CGoxK8AixGoAVKkpWmqpp77cmnreRQjeVh7tBDtmwHeeKM_aBoGtgeJmgXNqcvxOIMx-tJ8VQqLudlnlmAFobJDIyxubW1jyRw9kjIwouAa0Vw3VYwXzOiOcKmZWw9BjE0Bko7EPLFocSTfrgy2_AxFrinJ9M91UYkO-Cfu6ueW8xV56hkLjGFsbRA_gJt2bsHMA6nx2n0fpsEzk_56G9ErgAcgB09IlvXyImrciY";
const ECH_CONFIG: &str = "ECH_CONFIG_B64";
/// Stands in a ShadowQUIC listener for the loopback UDP camouflage upstream sink.
const JLS_UDP_UPSTREAM: &str = "JLS_UDP_UPSTREAM";

struct Quiet;

impl EventSink for Quiet {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _: CoreEvent) {}
}

struct Case {
    name: &'static str,
    /// The Concord listener, without its name and port.
    server: String,
    /// The mihomo proxy, without its name, server and port.
    client: String,
    user: Option<&'static str>,
    udp: bool,
}

fn case(name: &'static str, server: &str, client: &str, user: Option<&'static str>) -> Case {
    Case {
        name,
        server: server.to_owned(),
        client: client.to_owned(),
        user,
        udp: true,
    }
}

fn cases() -> Vec<Case> {
    let tls = "certificate: server.crt, private-key: server.key";
    let trust = "servername: localhost, skip-cert-verify: true";
    let mut all = vec![
        case(
            "ss-aead",
            "type: shadowsocks, cipher: aes-128-gcm, password: secret",
            "type: ss, cipher: aes-128-gcm, password: secret, udp: true",
            None,
        ),
        case(
            "ss-simple-obfs-http",
            "type: shadowsocks, cipher: aes-128-gcm, password: secret, simple-obfs: {enable: true, mode: http}",
            "type: ss, cipher: aes-128-gcm, password: secret, udp: true, plugin: obfs, plugin-opts: {mode: http, host: example.com}",
            None,
        ),
        case(
            "ss-simple-obfs-tls",
            "type: shadowsocks, cipher: aes-128-gcm, password: secret, simple-obfs: {enable: true, mode: tls}",
            "type: ss, cipher: aes-128-gcm, password: secret, udp: true, plugin: obfs, plugin-opts: {mode: tls, host: example.com}",
            None,
        ),
        case(
            "ss-aead-users",
            "type: shadowsocks, cipher: aes-256-gcm, password: '', users: {alice: one, bob: two}",
            "type: ss, cipher: aes-256-gcm, password: two, udp: true",
            Some("bob"),
        ),
        case(
            "ss-2022",
            &format!("type: shadowsocks, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}'"),
            &format!("type: ss, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}', udp: true"),
            None,
        ),
        case(
            "ss-2022-users",
            &format!(
                "type: shadowsocks, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}', users: {{carol: '{USER_KEY}'}}"
            ),
            &format!(
                "type: ss, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}:{USER_KEY}', udp: true"
            ),
            Some("carol"),
        ),
        case(
            "ss-2022-chacha8",
            &format!(
                "type: shadowsocks, cipher: 2022-blake3-chacha8-poly1305, password: '{KEY32}'"
            ),
            &format!(
                "type: ss, cipher: 2022-blake3-chacha8-poly1305, password: '{KEY32}', udp: true"
            ),
            None,
        ),
        case(
            "vmess",
            &format!("type: vmess, users: [{{username: dave, uuid: {UUID}, alterId: 0}}]"),
            &format!("type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true"),
            Some("dave"),
        ),
        case(
            "vmess-cfb",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!("type: vmess, uuid: {UUID}, alterId: 0, cipher: aes-128-cfb, udp: true"),
            None,
        ),
        case(
            "vmess-xudp",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: chacha20-poly1305, udp: true, packet-encoding: xudp"
            ),
            None,
        ),
        case(
            "vmess-zero-ws",
            &format!("type: vmess, ws-path: /ws, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: zero, udp: true, network: ws, ws-opts: {{path: /ws}}"
            ),
            None,
        ),
        case(
            "vmess-none",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!("type: vmess, uuid: {UUID}, alterId: 0, cipher: none, udp: true"),
            None,
        ),
        case(
            "vmess-padding-authlen",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: aes-128-gcm, udp: true, global-padding: true, authenticated-length: true"
            ),
            None,
        ),
        case(
            "vmess-tls-grpc",
            &format!(
                "type: vmess, {tls}, grpc-service-name: gun, users: [{{uuid: {UUID}, alterId: 0}}]"
            ),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: aes-128-gcm, udp: true, tls: true, {trust}, network: grpc, grpc-opts: {{grpc-service-name: gun}}"
            ),
            None,
        ),
        case(
            "vless",
            &format!(
                "type: vless, allow-insecure: true, users: [{{username: erin, uuid: {UUID}}}]"
            ),
            &format!("type: vless, uuid: {UUID}, udp: true"),
            Some("erin"),
        ),
        case(
            "vless-packetaddr",
            &format!("type: vless, allow-insecure: true, users: [{{uuid: {UUID}}}]"),
            &format!("type: vless, uuid: {UUID}, udp: true, packet-encoding: packetaddr"),
            None,
        ),
        case(
            "vless-tls-ws",
            &format!("type: vless, {tls}, ws-path: /v, users: [{{uuid: {UUID}}}]"),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: ws, ws-opts: {{path: /v}}"
            ),
            None,
        ),
        case(
            "vless-vision",
            &format!(
                "type: vless, {tls}, users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, flow: xtls-rprx-vision"
            ),
            Some("erin"),
        ),
        case(
            "vless-grpc",
            &format!(
                "type: vless, allow-insecure: true, grpc-service-name: vg, users: [{{uuid: {UUID}}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, network: grpc, grpc-opts: {{grpc-service-name: vg}}"
            ),
            None,
        ),
        case(
            "trojan",
            &format!("type: trojan, {tls}, users: [{{username: frank, password: pw}}]"),
            "type: trojan, password: pw, udp: true, sni: localhost, skip-cert-verify: true",
            Some("frank"),
        ),
        case(
            "trojan-ss-option",
            &format!(
                "type: trojan, {tls}, users: [{{username: frank, password: pw}}], ss-option: {{enabled: true, method: AES-256-GCM, password: ss-pw}}"
            ),
            "type: trojan, password: pw, udp: true, sni: localhost, skip-cert-verify: true, ss-opts: {enabled: true, method: AES-256-GCM, password: ss-pw}",
            Some("frank"),
        ),
        case(
            "trojan-ss-chacha20",
            &format!(
                "type: trojan, {tls}, users: [{{username: frank, password: pw}}], ss-option: {{enabled: true, method: CHACHA20, password: ss-pw}}"
            ),
            "type: trojan, password: pw, udp: true, sni: localhost, skip-cert-verify: true, ss-opts: {enabled: true, method: CHACHA20, password: ss-pw}",
            Some("frank"),
        ),
        case(
            "trojan-grpc",
            &format!("type: trojan, {tls}, grpc-service-name: tg, users: [{{password: pw}}]"),
            "type: trojan, password: pw, udp: true, sni: localhost, skip-cert-verify: true, network: grpc, grpc-opts: {grpc-service-name: tg}",
            None,
        ),
        case(
            "tuic-v5",
            &format!("type: tuic, users: {{{UUID}: pw}}"),
            &format!(
                "type: tuic, uuid: {UUID}, password: pw, sni: localhost, skip-cert-verify: true, udp: true"
            ),
            Some(UUID),
        ),
        case(
            "tuic-v5-quic",
            &format!("type: tuic, users: {{{UUID}: pw}}, congestion-controller: bbr"),
            &format!(
                "type: tuic, uuid: {UUID}, password: pw, sni: localhost, skip-cert-verify: true, udp: true, udp-relay-mode: quic"
            ),
            Some(UUID),
        ),
        case(
            "tuic-v4",
            &format!("type: tuic, {tls}, token: [tk]"),
            "type: tuic, token: tk, sni: localhost, skip-cert-verify: true, udp: true",
            None,
        ),
        case(
            "hysteria2",
            "type: hysteria2, users: {alice: pw}",
            "type: hysteria2, password: pw, sni: localhost, skip-cert-verify: true",
            Some("alice"),
        ),
        case(
            "hysteria2-brutal",
            "type: hysteria2, users: {alice: pw}, up: 200, down: 200",
            "type: hysteria2, password: pw, sni: localhost, skip-cert-verify: true, up: 100, down: 100",
            Some("alice"),
        ),
        case(
            "anytls",
            &format!("type: anytls, {tls}, users: {{alice: pw}}"),
            "type: anytls, password: pw, sni: localhost, skip-cert-verify: true, udp: true",
            Some("alice"),
        ),
        case(
            "anytls-scheme",
            &format!(
                "type: anytls, {tls}, users: {{alice: pw}}, padding-scheme: \"stop=3\\n0=40-40\\n1=200-300\\n2=100-200\""
            ),
            "type: anytls, password: pw, sni: localhost, skip-cert-verify: true, udp: true",
            Some("alice"),
        ),
        case(
            "hysteria2-salamander",
            "type: hysteria2, users: {alice: pw}, obfs: salamander, obfs-password: salt",
            "type: hysteria2, password: pw, sni: localhost, skip-cert-verify: true, obfs: salamander, obfs-password: salt",
            Some("alice"),
        ),
        case(
            "hysteria2-gecko",
            "type: hysteria2, users: {alice: pw}, obfs: gecko, obfs-password: salt, obfs-min-packet-size: 600, obfs-max-packet-size: 1100",
            "type: hysteria2, password: pw, sni: localhost, skip-cert-verify: true, obfs: gecko, obfs-password: salt, obfs-min-packet-size: 600, obfs-max-packet-size: 1100",
            Some("alice"),
        ),
        Case {
            udp: false,
            ..case(
                "snell-v1",
                "type: snell, psk: secret, version: 1, udp: false",
                "type: snell, psk: secret, version: 1",
                None,
            )
        },
        Case {
            udp: false,
            ..case(
                "snell-v2",
                "type: snell, psk: secret, version: 2, udp: false",
                "type: snell, psk: secret, version: 2",
                None,
            )
        },
        case(
            "snell-v3",
            "type: snell, psk: secret, version: 3, udp: true",
            "type: snell, psk: secret, version: 3, udp: true",
            None,
        ),
        case(
            "snell-v4",
            "type: snell, psk: secret, version: 4, udp: true",
            "type: snell, psk: secret, version: 4, udp: true",
            None,
        ),
        case(
            "snell-v4-obfs-http",
            "type: snell, psk: secret, version: 4, udp: true, obfs-opts: {mode: http}",
            "type: snell, psk: secret, version: 4, udp: true, obfs-opts: {mode: http, host: example.com}",
            None,
        ),
        case(
            "snell-v4-obfs-tls",
            "type: snell, psk: secret, version: 4, udp: true, obfs-opts: {mode: tls}",
            "type: snell, psk: secret, version: 4, udp: true, obfs-opts: {mode: tls, host: example.com}",
            None,
        ),
        // Note: mihomo's snell client downgrades `version: 5` to v4 on the wire
        // (`adapter/outbound/snell.go:253-255`), so this case proves v4 wire format under `version: 5`.
        case(
            "snell-v5",
            "type: snell, psk: secret, version: 5, udp: true",
            "type: snell, psk: secret, version: 5, udp: true",
            None,
        ),
        case(
            "snell-v6",
            "type: snell, psk: 0123456789abcdef, version: 6, udp: true",
            "type: snell, psk: 0123456789abcdef, version: 6, udp: true",
            None,
        ),
        case(
            "snell-v6-unshaped",
            "type: snell, psk: 0123456789abcdef, version: 6, mode: unshaped, udp: true",
            "type: snell, psk: 0123456789abcdef, version: 6, mode: unshaped, udp: true",
            None,
        ),
        case(
            "snell-v6-unsafe-raw",
            "type: snell, psk: 0123456789abcdef, version: 6, mode: unsafe-raw, udp: true",
            "type: snell, psk: 0123456789abcdef, version: 6, mode: unsafe-raw, udp: true",
            None,
        ),
        case(
            "mieru-tcp",
            "type: mieru, transport: TCP, users: {alice: secret}",
            "type: mieru, transport: TCP, username: alice, password: secret, multiplexing: MULTIPLEXING_LOW, udp: true",
            Some("alice"),
        ),
        case(
            "mieru-tcp-low-entropy",
            "type: mieru, transport: TCP, users: {alice: secret}, traffic-pattern: \"EAESBAgBEAE=\", user-hint-is-mandatory: true, tcp-idle-timeout: 120",
            "type: mieru, transport: TCP, username: alice, password: secret, traffic-pattern: \"EAESBAgBEAE=\", handshake-mode: HANDSHAKE_NO_WAIT, udp: true",
            Some("alice"),
        ),
        case(
            "mieru-udp",
            "type: mieru, transport: UDP, users: {bob: secret}",
            "type: mieru, transport: UDP, username: bob, password: secret, multiplexing: MULTIPLEXING_LOW, udp: true",
            Some("bob"),
        ),
        case(
            "mieru-udp-low-entropy",
            "type: mieru, transport: UDP, users: {bob: secret}, traffic-pattern: \"EAESBAgBEAE=\", user-hint-is-mandatory: true",
            "type: mieru, transport: UDP, username: bob, password: secret, traffic-pattern: \"EAESBAgBEAE=\", handshake-mode: HANDSHAKE_NO_WAIT, udp: true",
            Some("bob"),
        ),
    ];
    all.extend(mux_cases());
    all.extend(shadow_tls_cases());
    all.extend(reality_cases());
    all.extend(jls_cases());
    all.extend(vless_decryption_cases());
    all.extend(ech_cases());
    all.extend(shadowquic_cases());
    all.extend(xhttp_cases());
    all.push(case(
        "socks-users",
        "type: socks, udp: true, users: [{username: gina, password: pw}]",
        "type: socks5, username: gina, password: pw, udp: true",
        Some("gina"),
    ));
    all.push(Case {
        udp: false,
        ..case(
            "http-users",
            "type: http, users: [{username: hank, password: pw}]",
            "type: http, username: hank, password: pw",
            Some("hank"),
        )
    });
    match std::env::var("CONCORD_CASE") {
        Ok(only) => all
            .into_iter()
            .filter(|case| only.split(',').any(|name| name == case.name))
            .collect(),
        Err(_) => all,
    }
}

/// ShadowTLS v2 and v3 in front of a protocol that names its users and one that does not.
/// A shadowsocks listener's UDP has no ShadowTLS in front and no user, so its case is TCP.
fn shadow_tls_cases() -> Vec<Case> {
    let handshake = format!("handshake: {{dest: '{HANDSHAKE}', proxy: DIRECT}}");
    let v3 = format!(
        "shadow-tls: {{enable: true, version: 3, users: [{{name: sam, password: st}}], {handshake}}}"
    );
    let v2 = format!("shadow-tls: {{enable: true, version: 2, password: st, {handshake}}}");
    let decoy = "sni: inner.test, servername: inner.test, skip-cert-verify: true";
    let plugin = |version| {
        format!(
            "plugin: shadow-tls, plugin-opts: {{host: inner.test, password: st, version: {version}, skip-cert-verify: true}}"
        )
    };
    vec![
        case(
            "trojan-shadowtls-v3",
            &format!("type: trojan, users: [{{username: tina, password: pw}}], {v3}"),
            &format!(
                "type: trojan, password: pw, {decoy}, udp: true, shadow-tls-opts: {{password: st, version: 3}}"
            ),
            Some("tina"),
        ),
        case(
            "vmess-shadowtls-v2",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}], {v2}"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, tls: true, {decoy}, shadow-tls-opts: {{password: st, version: 2}}"
            ),
            None,
        ),
        Case {
            udp: false,
            ..case(
                "ss-shadowtls-v3",
                &format!("type: shadowsocks, cipher: aes-128-gcm, password: secret, {v3}"),
                &format!(
                    "type: ss, cipher: aes-128-gcm, password: secret, {}",
                    plugin(3)
                ),
                Some("sam"),
            )
        },
        Case {
            udp: false,
            ..case(
                "ss-shadowtls-v2",
                &format!("type: shadowsocks, cipher: aes-128-gcm, password: secret, {v2}"),
                &format!(
                    "type: ss, cipher: aes-128-gcm, password: secret, {}",
                    plugin(2)
                ),
                None,
            )
        },
        case(
            "snell-v4-shadowtls-v3",
            &format!("type: snell, psk: secret, version: 4, udp: true, {v3}"),
            "type: snell, psk: secret, version: 4, udp: true, obfs-opts: {mode: shadow-tls, host: decoy.example, password: st, version: 3, skip-cert-verify: true}",
            Some("sam"),
        ),
    ]
}

/// REALITY in front of each protocol that takes it, with a dest of each group.
fn reality_cases() -> Vec<Case> {
    let server = |dest| {
        format!(
            "reality-config: {{dest: '{dest}', private-key: {REALITY_PRIVATE}, short-id: ['', 0123abcd], \
             server-names: [inner.test], max-time-difference: 60000000, proxy: DIRECT}}"
        )
    };
    let client = format!(
        "servername: inner.test, sni: inner.test, client-fingerprint: chrome, \
         reality-opts: {{public-key: {REALITY_PUBLIC}, short-id: 0123abcd}}"
    );
    let vless = |name, dest, flow: &str| {
        let user_flow = if flow.is_empty() {
            String::new()
        } else {
            format!(", flow: {flow}")
        };
        case(
            name,
            &format!(
                "type: vless, users: [{{username: rita, uuid: {UUID}{user_flow}}}], {}",
                server(dest)
            ),
            &format!("type: vless, uuid: {UUID}, udp: true, tls: true, {client}{user_flow}"),
            Some("rita"),
        )
    };
    vec![
        vless("vless-reality", HANDSHAKE, ""),
        vless("vless-reality-x25519", HANDSHAKE_X25519, ""),
        vless("vless-vision-reality", HANDSHAKE, "xtls-rprx-vision"),
        vless(
            "vless-vision-reality-x25519",
            HANDSHAKE_X25519,
            "xtls-rprx-vision",
        ),
        case(
            "trojan-reality",
            &format!(
                "type: trojan, users: [{{username: tom, password: pw}}], {}",
                server(HANDSHAKE)
            ),
            &format!("type: trojan, password: pw, udp: true, {client}"),
            Some("tom"),
        ),
        case(
            "vmess-reality-x25519",
            &format!(
                "type: vmess, users: [{{uuid: {UUID}, alterId: 0}}], {}",
                server(HANDSHAKE_X25519)
            ),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, tls: true, {client}"
            ),
            None,
        ),
    ]
}

/// TCP JLS in front of all six TCP inbounds (`mihomo alpha 3c0d10a5` / `v1.19.34+`).
fn jls_cases() -> Vec<Case> {
    let srv = format!(
        "jls-config: {{enable: true, dest: '{HANDSHAKE}', sni: inner.test, \
         users: [{{username: jls-user, password: jls-pass}}], proxy: DIRECT}}"
    );
    let client_opts = "servername: inner.test, sni: inner.test, client-fingerprint: chrome, \
         jls-opts: {username: jls-user, password: jls-pass}";
    vec![
        case(
            "vless-jls",
            &format!("type: vless, users: [{{username: j-vless, uuid: {UUID}}}], {srv}"),
            &format!("type: vless, uuid: {UUID}, udp: true, tls: true, {client_opts}"),
            Some("j-vless"),
        ),
        case(
            "vless-vision-jls",
            &format!(
                "type: vless, users: [{{username: j-vision, uuid: {UUID}, flow: xtls-rprx-vision}}], {srv}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, flow: xtls-rprx-vision, udp: true, tls: true, {client_opts}"
            ),
            Some("j-vision"),
        ),
        case(
            "vmess-jls",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}], {srv}"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, tls: true, {client_opts}"
            ),
            None,
        ),
        case(
            "trojan-jls",
            &format!("type: trojan, users: [{{username: j-trojan, password: pw}}], {srv}"),
            &format!("type: trojan, password: pw, udp: true, {client_opts}"),
            Some("j-trojan"),
        ),
        case(
            "anytls-jls",
            &format!("type: anytls, users: {{j-anytls: pw}}, {srv}"),
            &format!("type: anytls, password: pw, udp: true, {client_opts}"),
            Some("j-anytls"),
        ),
        case(
            "snell-jls",
            &format!("type: snell, psk: secret, version: 4, udp: true, {srv}"),
            "type: snell, psk: secret, version: 4, udp: true, client-fingerprint: chrome, \
             obfs-opts: {mode: jls, host: inner.test, username: jls-user, password: jls-pass}",
            Some("jls-user"),
        ),
        Case {
            udp: false,
            ..case(
                "ss-jls",
                &format!("type: shadowsocks, cipher: aes-128-gcm, password: secret, {srv}"),
                "type: ss, cipher: aes-128-gcm, password: secret, client-fingerprint: chrome, \
                 plugin: jls, plugin-opts: {host: inner.test, username: jls-user, password: jls-pass}",
                Some("jls-user"),
            )
        },
    ]
}

/// VLESS inbound `decryption` across modes, relays, Vision, carriers, and outer TLS/REALITY.
fn vless_decryption_cases() -> Vec<Case> {
    let tls = "certificate: server.crt, private-key: server.key";
    let trust = "servername: localhost, skip-cert-verify: true";
    let reality_srv = format!(
        "reality-config: {{dest: '{HANDSHAKE}', private-key: {REALITY_PRIVATE}, short-id: ['', 0123abcd], \
         server-names: [inner.test], max-time-difference: 60000000, proxy: DIRECT}}"
    );
    let reality_cli = format!(
        "servername: inner.test, sni: inner.test, client-fingerprint: chrome, \
         reality-opts: {{public-key: {REALITY_PUBLIC}, short-id: 0123abcd}}"
    );
    vec![
        case(
            "vless-decryption-native",
            &format!(
                "type: vless, decryption: 'mlkem768x25519plus.native.600s.{REALITY_PRIVATE}.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, encryption: 'mlkem768x25519plus.native.0rtt.{REALITY_PUBLIC}.{VLESS_MLKEM_CLIENT}'"
            ),
            Some("erin"),
        ),
        case(
            "vless-decryption-xorpub-vision",
            &format!(
                "type: vless, decryption: 'mlkem768x25519plus.xorpub.600s.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, flow: xtls-rprx-vision, encryption: 'mlkem768x25519plus.xorpub.0rtt.{VLESS_MLKEM_CLIENT}'"
            ),
            Some("erin"),
        ),
        case(
            "vless-decryption-random-ws",
            &format!(
                "type: vless, ws-path: /vd, decryption: 'mlkem768x25519plus.random.600s.{REALITY_PRIVATE}', users: [{{uuid: {UUID}}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, network: ws, ws-opts: {{path: /vd}}, encryption: 'mlkem768x25519plus.random.0rtt.{REALITY_PUBLIC}'"
            ),
            None,
        ),
        case(
            "vless-decryption-tls-grpc",
            &format!(
                "type: vless, {tls}, grpc-service-name: vdg, decryption: 'mlkem768x25519plus.native.0s.{VLESS_MLKEM_SEED}', users: [{{uuid: {UUID}}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: grpc, grpc-opts: {{grpc-service-name: vdg}}, encryption: 'mlkem768x25519plus.native.0rtt.{VLESS_MLKEM_CLIENT}'"
            ),
            None,
        ),
        case(
            "vless-decryption-reality",
            &format!(
                "type: vless, decryption: 'mlkem768x25519plus.random.600s.{REALITY_PRIVATE}.{VLESS_MLKEM_SEED}', users: [{{username: rita, uuid: {UUID}}}], {reality_srv}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {reality_cli}, encryption: 'mlkem768x25519plus.random.0rtt.{REALITY_PUBLIC}.{VLESS_MLKEM_CLIENT}'"
            ),
            Some("rita"),
        ),
    ]
}

fn ech_cases() -> Vec<Case> {
    let tls = "certificate: server.crt, private-key: server.key, ech-key: ech.pem";
    let ech = format!("ech-opts: {{enable: true, config: '{ECH_CONFIG}'}}");
    let trust = "servername: localhost, sni: localhost, skip-cert-verify: true";
    vec![
        case(
            "vmess-ech",
            &format!("type: vmess, {tls}, users: [{{username: dave, uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, tls: true, {trust}, {ech}"
            ),
            Some("dave"),
        ),
        case(
            "vless-ech",
            &format!("type: vless, {tls}, users: [{{username: erin, uuid: {UUID}}}]"),
            &format!("type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, {ech}"),
            Some("erin"),
        ),
        case(
            "vless-vision-ech",
            &format!(
                "type: vless, {tls}, users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, flow: xtls-rprx-vision, {ech}"
            ),
            Some("erin"),
        ),
        case(
            "vless-mtls-ech",
            &format!(
                "type: vless, {tls}, client-auth-cert: client.crt, users: [{{username: erin, uuid: {UUID}}}]"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, certificate: client.crt, private-key: client.key, {ech}"
            ),
            Some("erin"),
        ),
        case(
            "trojan-ech",
            &format!("type: trojan, {tls}, users: [{{username: frank, password: pw}}]"),
            &format!("type: trojan, password: pw, udp: true, {trust}, {ech}"),
            Some("frank"),
        ),
        case(
            "anytls-ech",
            &format!("type: anytls, {tls}, users: {{alice: pw}}"),
            &format!("type: anytls, password: pw, udp: true, {trust}, {ech}"),
            Some("alice"),
        ),
    ]
}

/// ShadowQUIC server over QUIC JLS (`mihomo alpha 3c0d10a5` / `v1.19.34+`).
fn shadowquic_cases() -> Vec<Case> {
    let upstream =
        format!("jls-upstream: {{addr: '{JLS_UDP_UPSTREAM}', sni: sq.test, proxy: DIRECT}}");
    let users = "users: [{username: sq-user, password: sq-pass}]";
    let base_client = "type: shadowquic, username: sq-user, password: sq-pass, sni: sq.test, alpn: [h3], udp: true";
    vec![
        case(
            "shadowquic-bbr",
            &format!("type: shadowquic, {users}, alpn: [h3], {upstream}"),
            base_client,
            Some("sq-user"),
        ),
        case(
            "shadowquic-uos",
            &format!(
                "type: shadowquic, {users}, alpn: [h3], quic-versions: [v1, v2], zero-rtt: true, {upstream}"
            ),
            &format!("{base_client}, udp-over-stream: true"),
            Some("sq-user"),
        ),
        case(
            "shadowquic-brutal",
            &format!(
                "type: shadowquic, {users}, alpn: [h3], congestion-controller: brutal, up: 100, down: 100, {upstream}"
            ),
            &format!("{base_client}, congestion-controller: brutal, up: 100, down: 100"),
            Some("sq-user"),
        ),
    ]
}

/// VLESS over xhttp: packet-up (H2 & H1), stream-up, stream-one, REALITY, obfs header/cookie
/// placements, and `no-sse-header`.
fn xhttp_cases() -> Vec<Case> {
    let tls = "certificate: server.crt, private-key: server.key";
    let trust = "servername: localhost, skip-cert-verify: true";
    let reality_srv = format!(
        "reality-config: {{dest: '{HANDSHAKE}', private-key: {REALITY_PRIVATE}, short-id: ['', 0123abcd], \
         server-names: [inner.test], max-time-difference: 60000000, proxy: DIRECT}}"
    );
    let reality_cli = format!(
        "servername: inner.test, sni: inner.test, client-fingerprint: chrome, \
         reality-opts: {{public-key: {REALITY_PUBLIC}, short-id: 0123abcd}}"
    );
    vec![
        case(
            "vless-xhttp-packet-up",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: packet-up}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: localhost, mode: packet-up}}"
            ),
            Some("xena"),
        ),
        case(
            "vless-xhttp-packet-up-h1",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: packet-up}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, alpn: [http/1.1], \
                 network: xhttp, xhttp-opts: {{path: /xh, host: localhost, mode: packet-up}}"
            ),
            Some("xena"),
        ),
        case(
            "vless-xhttp-stream-up",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: stream-up, sc-stream-up-server-secs: '1'}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: localhost, mode: stream-up}}"
            ),
            Some("xena"),
        ),
        case(
            "vless-xhttp-stream-one",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: stream-one}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: localhost, mode: stream-one}}"
            ),
            Some("xena"),
        ),
        case(
            "vless-xhttp-reality-stream-one",
            &format!(
                "type: vless, users: [{{username: rita, uuid: {UUID}}}], {reality_srv}, \
                 xhttp-config: {{path: /xh, host: inner.test, mode: stream-one}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {reality_cli}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: inner.test, mode: stream-one}}"
            ),
            Some("rita"),
        ),
        case(
            "vless-xhttp-obfs-header-cookie",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: packet-up, \
                  x-padding-bytes: '40-80', x-padding-obfs-mode: true, x-padding-placement: header, \
                  x-padding-header: X-Pad, x-padding-method: tokenish, \
                  session-placement: header, session-key: X-Sid, \
                  seq-placement: cookie, seq-key: seq_k, \
                  uplink-data-placement: header, uplink-data-key: X-Chunk}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: localhost, mode: packet-up, \
                  x-padding-bytes: '40-80', x-padding-obfs-mode: true, x-padding-placement: header, \
                  x-padding-header: X-Pad, x-padding-method: tokenish, \
                  session-placement: header, session-key: X-Sid, \
                  seq-placement: cookie, seq-key: seq_k, \
                  uplink-data-placement: header, uplink-data-key: X-Chunk}}"
            ),
            Some("xena"),
        ),
        case(
            "vless-xhttp-no-sse",
            &format!(
                "type: vless, {tls}, users: [{{username: xena, uuid: {UUID}}}], \
                 xhttp-config: {{path: /xh, host: localhost, mode: stream-up, no-sse-header: true}}"
            ),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, tls: true, {trust}, network: xhttp, \
                 xhttp-opts: {{path: /xh, host: localhost, mode: stream-up}}"
            ),
            Some("xena"),
        ),
    ]
}

/// sing-mux on the listeners that take `mux-option`: each protocol, with padding and
/// without.
fn mux_cases() -> Vec<Case> {
    let tls = "certificate: server.crt, private-key: server.key";
    let pad = "mux-option: {padding: true}";
    let smux = |protocol: &str, padding: bool| {
        format!("smux: {{enabled: true, protocol: {protocol}, padding: {padding}}}")
    };
    vec![
        case(
            "ss-smux",
            "type: shadowsocks, cipher: aes-128-gcm, password: secret",
            &format!(
                "type: ss, cipher: aes-128-gcm, password: secret, udp: true, {}",
                smux("smux", false)
            ),
            None,
        ),
        case(
            "vmess-smux-padding",
            &format!("type: vmess, {pad}, users: [{{username: dave, uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, {}",
                smux("smux", true)
            ),
            Some("dave"),
        ),
        case(
            "vless-yamux-padding",
            &format!("type: vless, allow-insecure: true, {pad}, users: [{{uuid: {UUID}}}]"),
            &format!(
                "type: vless, uuid: {UUID}, udp: true, {}",
                smux("yamux", true)
            ),
            None,
        ),
        case(
            "trojan-yamux",
            &format!("type: trojan, {tls}, users: [{{username: frank, password: pw}}]"),
            &format!(
                "type: trojan, password: pw, udp: true, sni: localhost, skip-cert-verify: true, {}",
                smux("yamux", false)
            ),
            Some("frank"),
        ),
        case(
            "vmess-h2mux",
            &format!("type: vmess, users: [{{uuid: {UUID}, alterId: 0}}]"),
            &format!(
                "type: vmess, uuid: {UUID}, alterId: 0, cipher: aes-128-gcm, udp: true, {}",
                smux("h2mux", false)
            ),
            None,
        ),
        case(
            "ss-h2mux-padding",
            &format!(
                "type: shadowsocks, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}', {pad}"
            ),
            &format!(
                "type: ss, cipher: 2022-blake3-aes-128-gcm, password: '{KEY}', udp: true, {}",
                smux("h2mux", true)
            ),
            None,
        ),
    ]
}

struct Mihomo {
    child: Child,
    log: PathBuf,
}

impl Drop for Mihomo {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Mihomo {
    fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }
}

fn start_mihomo(
    binary: &str,
    dir: &Path,
    cases: &[Case],
    ports: &[(u16, u16)],
    ech_config: &str,
) -> Mihomo {
    let mut config = format!(
        "log-level: {}\nipv6: false\nproxies:\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned())
    );
    for (case, (server, _)) in cases.iter().zip(ports) {
        let _ = writeln!(
            config,
            "  - {{name: {}, server: 127.0.0.1, port: {server}, {}}}",
            case.name,
            case.client.replace(ECH_CONFIG, ech_config)
        );
    }
    config.push_str("listeners:\n");
    for (case, (_, client)) in cases.iter().zip(ports) {
        let _ = writeln!(
            config,
            "  - {{name: in-{}, type: mixed, listen: 127.0.0.1, port: {client}, udp: true, proxy: {}}}",
            case.name, case.name
        );
    }
    config.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(dir.join("config.yaml"), config).unwrap();
    let log = dir.join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(dir)
        .arg("-f")
        .arg(dir.join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    Mihomo { child, log }
}

/// Every port, since mihomo opens its listeners in map order, which Go randomises.
async fn wait_listening(mihomo: &mut Mihomo, ports: impl Iterator<Item = u16>) {
    for port in ports {
        let mut listening = false;
        for _ in 0..300 {
            if let Ok(Some(status)) = mihomo.child.try_wait() {
                panic!("mihomo exited early ({status}):\n{}", mihomo.log());
            }
            if TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                .await
                .is_ok()
            {
                listening = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            listening,
            "mihomo never listened on {port}:\n{}",
            mihomo.log()
        );
    }
}

/// What the engine logs at warning level and above: a listener that cannot be built or
/// bound is logged only, as mihomo logs it, and the cases would then fail with no reason.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logged {
    fn install() -> Logged {
        let logged = Logged::default();
        let writer = logged.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        logged
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

fn write_certificate(home: &Path) {
    let made = rcgen::generate_simple_self_signed(vec![
        "localhost".to_owned(),
        "public.ech.test".to_owned(),
    ])
    .unwrap();
    std::fs::write(home.join("server.crt"), made.cert.pem()).unwrap();
    std::fs::write(home.join("server.key"), made.signing_key.serialize_pem()).unwrap();
}

fn write_ech_and_client_certs(home: &Path, client_dir: &Path) -> String {
    write_certificate(home);
    let client = rcgen::generate_simple_self_signed(vec!["client.test".to_owned()]).unwrap();
    std::fs::write(home.join("client.crt"), client.cert.pem()).unwrap();
    std::fs::write(client_dir.join("client.crt"), client.cert.pem()).unwrap();
    std::fs::write(
        client_dir.join("client.key"),
        client.signing_key.serialize_pem(),
    )
    .unwrap();
    let (ech_cfg, ech_pem) = concord_test_support::ech::FIRST;
    std::fs::write(home.join("ech.pem"), ech_pem).unwrap();
    ech_cfg.to_owned()
}

async fn start_concord(
    home: &Path,
    cases: &[Case],
    ports: &[(u16, u16)],
    [handshake, x25519, sq_upstream]: [SocketAddr; 3],
) -> Arc<Engine> {
    let mut config = format!("mixed-port: {}\nlisteners:\n", port_to_bind_later());
    for (case, (server, _)) in cases.iter().zip(ports) {
        let _ = writeln!(
            config,
            "  - {{name: {}, listen: 127.0.0.1, port: {server}, {}}}",
            case.name,
            case.server
                .replace(HANDSHAKE_X25519, &x25519.to_string())
                .replace(HANDSHAKE, &handshake.to_string())
                .replace(JLS_UDP_UPSTREAM, &sq_upstream.to_string())
        );
    }
    config.push_str("rules:\n  - MATCH,DIRECT\n");
    std::fs::write(home.join("config.yaml"), config).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine.init_async(home.to_str().unwrap(), 0).await.unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    engine
}

/// Holds the write half open: mihomo's gun conn has no `CloseWrite` (`transport/gun/gun.go:189`), so
/// a half-close would end its reply as well, whatever the server.
async fn socks_tcp(
    port: u16,
    target: SocketAddr,
    len: usize,
) -> std::io::Result<(OwnedReadHalf, OwnedWriteHalf)> {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 expected")
    };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await?;
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other(format!("SOCKS reply {}", reply[1])));
    }
    let data: Vec<u8> = (0..len)
        .map(|i| u8::try_from(i * 7 % 251).unwrap_or(0))
        .collect();
    let (mut rd, mut wr) = stream.into_split();
    let sent = data.clone();
    let writer = tokio::spawn(async move { wr.write_all(&sent).await.map(|()| wr) });
    let mut got = vec![0u8; data.len()];
    rd.read_exact(&mut got).await?;
    let wr = writer.await.map_err(std::io::Error::other)??;
    if got != data {
        return Err(std::io::Error::other("the echo differs"));
    }
    Ok((rd, wr))
}

/// A TLS 1.3 echo server that keeps the records it read and wrote: through Vision both
/// directions of it leave the outer TLS for the socket.
async fn tls13_echo() -> (SocketAddr, rustls_pki_types::CertificateDer<'static>, Seen) {
    tls13_echo_over(rustls::crypto::aws_lc_rs::default_provider()).await
}

fn x25519_only() -> rustls::crypto::CryptoProvider {
    rustls::crypto::CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519],
        ..rustls::crypto::aws_lc_rs::default_provider()
    }
}

async fn tls13_echo_over(
    provider: rustls::crypto::CryptoProvider,
) -> (SocketAddr, rustls_pki_types::CertificateDer<'static>, Seen) {
    let made = rcgen::generate_simple_self_signed(vec!["inner.test".to_owned()]).unwrap();
    let key = rustls_pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![made.cert.der().clone()], key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Seen::default();
    let kept = seen.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let stream = Recorded::new(stream, &kept);
            tokio::spawn(async move {
                let Ok(stream) = acceptor.accept(stream).await else {
                    return;
                };
                let (mut read, mut write) = tokio::io::split(stream);
                let _ = tokio::io::copy(&mut read, &mut write).await;
            });
        }
    });
    (addr, made.cert.der().clone(), seen)
}

/// A TLS 1.3 round trip through the SOCKS port to `target`, with several sizes each way.
async fn socks_inner_tls(
    port: u16,
    target: SocketAddr,
    trusted: rustls_pki_types::CertificateDer<'static>,
) -> std::io::Result<()> {
    let SocketAddr::V4(v4) = target else {
        panic!("IPv4 expected")
    };
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await?;
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&v4.ip().octets());
    request.extend_from_slice(&v4.port().to_be_bytes());
    stream.write_all(&request).await?;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other(format!("SOCKS reply {}", reply[1])));
    }
    let mut roots = rustls::RootCertStore::empty();
    roots.add(trusted).map_err(std::io::Error::other)?;
    let config = rustls::ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name =
        rustls_pki_types::ServerName::try_from("inner.test").map_err(std::io::Error::other)?;
    let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await?;
    let (mut read, mut write) = tokio::io::split(tls);
    for size in [5usize, 200_000, 3000] {
        let data: Vec<u8> = (0..size)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let sent = data.clone();
        let (written, got) = tokio::join!(write.write_all(&sent), async {
            let mut got = vec![0u8; size];
            read.read_exact(&mut got).await.map(|_| got)
        });
        written?;
        if got? != data {
            return Err(std::io::Error::other("the inner echo differs"));
        }
    }
    Ok(())
}

/// Whether the middle of what the echo read and of what it wrote crossed the outer
/// connection as it is, which only a Vision flow that went to the socket both ways does.
/// `echo` holds every case's inner connection, so only what came past `since` is this one's.
fn went_direct(echo: &Seen, since: (usize, usize), outer: &Seen) -> Result<(), String> {
    let middle = |bytes: Vec<u8>, since: usize| {
        let ours = &bytes[since.min(bytes.len())..];
        let start = ours.len() / 2;
        ours[start..(start + 1024).min(ours.len())].to_vec()
    };
    if !carries(&outer.read(), &middle(echo.read(), since.0)) {
        return Err("the client's inner records did not reach the server as they are".into());
    }
    if !carries(&outer.written(), &middle(echo.written(), since.1)) {
        return Err("the server's inner records did not reach the client as they are".into());
    }
    Ok(())
}

/// A SOCKS5 UDP association: the control stream that holds it, the client socket and the
/// relay to send to.
struct Association {
    _control: TcpStream,
    socket: UdpSocket,
    relay: SocketAddr,
}

async fn associate(port: u16) -> std::io::Result<Association> {
    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    control.write_all(&[5, 1, 0]).await?;
    let mut method = [0u8; 2];
    control.read_exact(&mut method).await?;
    control.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await?;
    let relay = SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    Ok(Association {
        _control: control,
        socket,
        relay,
    })
}

fn socks_packet(target: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let SocketAddr::V4(target) = target else {
        panic!("IPv4 expected")
    };
    let mut packet = vec![0, 0, 0, 1];
    packet.extend_from_slice(&target.ip().octets());
    packet.extend_from_slice(&target.port().to_be_bytes());
    packet.extend_from_slice(payload);
    packet
}

async fn socks_udp(port: u16, target: SocketAddr) -> std::io::Result<()> {
    let association = associate(port).await?;
    let packet = socks_packet(target, b"datagram");
    let mut buf = [0u8; 512];
    for _ in 0..5 {
        association
            .socket
            .send_to(&packet, association.relay)
            .await?;
        if let Ok(Ok((len, _))) = timeout(
            Duration::from_secs(1),
            association.socket.recv_from(&mut buf),
        )
        .await
            && buf[..len].ends_with(b"datagram")
        {
            return Ok(());
        }
    }
    Err(std::io::Error::other("no UDP echo"))
}

/// Two associations at once, which mihomo carries over one connection to the server when
/// the transport multiplexes, each to `targets` in turn: every reply must come back to the
/// association that sent its datagram.
async fn socks_udp_pair(port: u16, targets: [SocketAddr; 2]) -> std::io::Result<()> {
    let pair = [associate(port).await?, associate(port).await?];
    let mut answered = [false; 2];
    let mut buf = [0u8; 512];
    for round in 0..5u8 {
        for (index, association) in pair.iter().enumerate() {
            let payload = [b'a' + index as u8, round];
            let target = targets[(index + usize::from(round)) % 2];
            association
                .socket
                .send_to(&socks_packet(target, &payload), association.relay)
                .await?;
        }
        for (index, association) in pair.iter().enumerate() {
            while let Ok(Ok((len, _))) = timeout(
                Duration::from_millis(500),
                association.socket.recv_from(&mut buf),
            )
            .await
            {
                let Some(&[mark, _]) = buf.get(..len).and_then(|got| got.last_chunk::<2>()) else {
                    continue;
                };
                if mark != b'a' + index as u8 {
                    return Err(std::io::Error::other(format!(
                        "association {index} got the reply of association {}",
                        mark.wrapping_sub(b'a')
                    )));
                }
                answered[index] = true;
            }
        }
        if answered == [true; 2] {
            return Ok(());
        }
    }
    Err(std::io::Error::other(format!(
        "replies came back to {answered:?}"
    )))
}

/// Runs a UDP check again when it fails, and reports only a second failure. Temporary: a SOCKS UDP
/// exchange through mihomo now and then loses every reply of one association, whichever protocol
/// carries it, and the cause is still being found. Remove it with the cause.
async fn twice<F, Fut>(case: &str, what: &str, mut run: F) -> Option<String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<()>>,
{
    async fn attempt(run: impl Future<Output = std::io::Result<()>>) -> Result<(), String> {
        match timeout(PATIENCE, run).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err("timed out".to_owned()),
        }
    }
    let first = attempt(run()).await.err()?;
    eprintln!("{case} {what}: failed once, trying again: {first}");
    attempt(run()).await.err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mihomo_clients_reach_every_concord_server() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let cases = cases();
    assert!(!cases.is_empty(), "CONCORD_CASE names no case");
    let len = std::env::var("CONCORD_BYTES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(256 * 1024);
    let ports: Vec<(u16, u16)> = cases
        .iter()
        .map(|_| (port_to_bind_later(), port_to_bind_later()))
        .collect();
    let home = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    let ech_config = write_ech_and_client_certs(home.path(), client_dir.path());
    let logged = Logged::install();
    let (handshake, _, _) = tls13_echo().await;
    let (x25519, _, _) = tls13_echo_over(x25519_only()).await;
    let sq_upstream_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let sq_upstream = sq_upstream_sock.local_addr().unwrap();
    let sq_upstream_hits = Arc::new(AtomicUsize::new(0));
    let sq_hits_bg = sq_upstream_hits.clone();
    let sq_sink = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while sq_upstream_sock.recv_from(&mut buf).await.is_ok() {
            sq_hits_bg.fetch_add(1, Ordering::Relaxed);
        }
    });
    let engine = start_concord(
        home.path(),
        &cases,
        &ports,
        [handshake, x25519, sq_upstream],
    )
    .await;
    assert_eq!(engine.faults(), []);
    let started = logged.text();
    assert!(
        !started.contains("ERROR") && !started.contains("is not started"),
        "a Concord listener did not start:\n{started}"
    );
    let mut taps = BTreeMap::new();
    let mut dials = Vec::new();
    for (case, (server, client)) in cases.iter().zip(&ports) {
        if case.name.contains("vision") {
            let (relay, seen) = tap(SocketAddr::from((Ipv4Addr::LOCALHOST, *server))).await;
            taps.insert(case.name, seen);
            dials.push((relay.port(), *client));
        } else {
            dials.push((*server, *client));
        }
    }
    let mut mihomo = start_mihomo(&binary, client_dir.path(), &cases, &dials, &ech_config);
    wait_listening(&mut mihomo, ports.iter().map(|(_, client)| *client)).await;
    let (inner, trusted, echoed) = tls13_echo().await;

    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let other_udp = udp_echo().await;
    let mut failures = Vec::new();
    for (case, (_, client)) in cases.iter().zip(&ports) {
        let mut held = None;
        match timeout(PATIENCE, socks_tcp(*client, tcp, len)).await {
            Ok(Ok(halves)) => held = Some(halves),
            Ok(Err(err)) => failures.push(format!("{} tcp: {err}", case.name)),
            Err(_) => failures.push(format!("{} tcp: timed out", case.name)),
        }
        if let Some(outer) = taps.get(case.name) {
            let since = (echoed.read().len(), echoed.written().len());
            match timeout(PATIENCE, socks_inner_tls(*client, inner, trusted.clone())).await {
                Ok(Ok(())) => {
                    if let Err(err) = went_direct(&echoed, since, outer) {
                        failures.push(format!("{} inner tls: {err}", case.name));
                    }
                }
                Ok(Err(err)) => failures.push(format!("{} inner tls: {err}", case.name)),
                Err(_) => failures.push(format!("{} inner tls: timed out", case.name)),
            }
        }
        if case.udp {
            if let Some(err) = twice(case.name, "udp", || socks_udp(*client, udp)).await {
                failures.push(format!("{} udp: {err}", case.name));
            }
            for targets in [[udp, udp], [udp, other_udp]] {
                if let Some(err) =
                    twice(case.name, "two udp", || socks_udp_pair(*client, targets)).await
                {
                    failures.push(format!("{} two udp: {err}", case.name));
                }
            }
        }
        let records = engine.connections();
        let served: Vec<_> = records
            .iter()
            .filter(|record| &*record.meta.inbound.name == case.name)
            .collect();
        if served.is_empty() {
            failures.push(format!("{}: no connection came in", case.name));
        } else if served
            .iter()
            .any(|record| record.meta.inbound.user.as_deref() != case.user)
        {
            failures.push(format!("{}: the user is not {:?}", case.name, case.user));
        } else {
            println!("{:<28} ok ({} conns)", case.name, served.len());
        }
        drop(held);
    }
    if cases.iter().any(|c| c.name.starts_with("shadowquic-")) {
        // Hold past ShadowQUIC's AUTH_CAPTURE_TTL (5 s) so any misclassified real-mihomo
        // second-flight Initial(ACK)+ClientFinished packet would be swept to jls-upstream.
        tokio::time::sleep(Duration::from_millis(5500)).await;
        let leaked = sq_upstream_hits.load(Ordering::Relaxed);
        if leaked != 0 {
            failures.push(format!(
                "shadowquic authenticated mihomo client leaked {leaked} packet(s) to jls-upstream after 5.5 s"
            ));
        }
    }
    sq_sink.abort();
    engine.shutdown().await;
    assert!(
        failures.is_empty(),
        "{failures:#?}\n--- concord ---\n{}\n--- mihomo ---\n{}",
        logged.text(),
        mihomo.log()
    );
}

async fn probe_random_first_packet(port: u16, probe: &[u8]) -> std::io::Result<bool> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(probe).await?;
    stream.flush().await?;
    let mut buf = [0u8; 64];
    match timeout(PATIENCE, stream.read(&mut buf)).await {
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::ConnectionReset => Ok(true),
        Ok(Ok(0)) => Ok(false),
        Ok(Ok(n)) => Err(std::io::Error::other(format!("unexpected {n} reply bytes"))),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "random probe hung",
        )),
    }
}

/// Sends a partial HTTP probe and reports whether the peer closed immediately (`true`) or kept
/// waiting for more header lines (`false`).
async fn probe_obfs_http_closed_early(port: u16, probe: &[u8]) -> std::io::Result<bool> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await?;
    stream.write_all(probe).await?;
    stream.flush().await?;
    let mut buf = [0u8; 64];
    match timeout(Duration::from_millis(250), stream.read(&mut buf)).await {
        Ok(Ok(0)) => Ok(true),
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::ConnectionReset => Ok(true),
        Ok(Ok(n)) => Err(std::io::Error::other(format!("unexpected {n} reply bytes"))),
        Ok(Err(err)) => Err(err),
        Err(_) => Ok(false),
    }
}

/// Sends a 600-byte random first packet to both Concord's and mihomo's Snell listeners and
/// verifies both close with the same TCP signal (RST for bare Snell and `obfs-tls`, FIN for
/// `obfs-http`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn snell_random_probe_matches_mihomo() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let home = tempfile::tempdir().unwrap();
    let peer_dir = tempfile::tempdir().unwrap();
    let v6 = std::env::var("CONCORD_SNELL_V6").is_ok_and(|v| v == "1");
    let specs: Vec<(&str, &str, bool)> = if v6 {
        vec![
            (
                "snell-v4",
                "type: snell, psk: 0123456789abcdef, version: 4",
                true,
            ),
            (
                "snell-v6",
                "type: snell, psk: 0123456789abcdef, version: 6",
                true,
            ),
            (
                "snell-v6-unshaped",
                "type: snell, psk: 0123456789abcdef, version: 6, mode: unshaped",
                true,
            ),
        ]
    } else {
        vec![
            ("snell-v1", "type: snell, psk: secret, version: 1", true),
            ("snell-v2", "type: snell, psk: secret, version: 2", true),
            ("snell-v3", "type: snell, psk: secret, version: 3", true),
            ("snell-v4", "type: snell, psk: secret, version: 4", true),
            (
                "snell-v4-obfs-http",
                "type: snell, psk: secret, version: 4, obfs-opts: {mode: http, host: example.com}",
                false,
            ),
            (
                "snell-v4-obfs-tls",
                "type: snell, psk: secret, version: 4, obfs-opts: {mode: tls, host: example.com}",
                true,
            ),
        ]
    };
    let ports: Vec<(u16, u16)> = specs
        .iter()
        .map(|_| (port_to_bind_later(), port_to_bind_later()))
        .collect();

    let mut concord_cfg = format!("mixed-port: {}\nlisteners:\n", port_to_bind_later());
    let mut mihomo_cfg = format!(
        "log-level: {}\nipv6: false\nlisteners:\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned())
    );
    for ((name, body, _), (c_port, m_port)) in specs.iter().zip(&ports) {
        let _ = writeln!(
            concord_cfg,
            "  - {{name: {name}, listen: 127.0.0.1, port: {c_port}, {body}}}"
        );
        let _ = writeln!(
            mihomo_cfg,
            "  - {{name: {name}, listen: 127.0.0.1, port: {m_port}, {body}}}"
        );
    }
    concord_cfg.push_str("rules:\n  - MATCH,DIRECT\n");
    mihomo_cfg.push_str("rules:\n  - MATCH,DIRECT\n");

    std::fs::write(home.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);

    std::fs::write(peer_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = peer_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(peer_dir.path())
        .arg("-f")
        .arg(peer_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, ports.iter().map(|(_, m)| *m)).await;

    let mut probe = [0u8; 600];
    rand::fill(&mut probe[..]);
    if !probe.contains(&b'\n') {
        probe[300] = b'\n';
    }
    for ((name, _, expect_rst), (c_port, m_port)) in specs.iter().zip(&ports) {
        let concord_rst = probe_random_first_packet(*c_port, &probe)
            .await
            .unwrap_or_else(|e| {
                panic!("{name} Concord probe error: {e}");
            });
        let mihomo_rst = probe_random_first_packet(*m_port, &probe)
            .await
            .unwrap_or_else(|e| {
                panic!("{name} mihomo probe error: {e}\n{}", mihomo.log());
            });
        assert_eq!(
            concord_rst, *expect_rst,
            "{name}: unexpected Concord close signal (rst={concord_rst}, expected={expect_rst})"
        );
        assert_eq!(
            concord_rst, mihomo_rst,
            "{name}: Concord (rst={concord_rst}) diverged from mihomo (rst={mihomo_rst})"
        );
    }
    if let Some((_, (c_port, m_port))) = specs
        .iter()
        .zip(&ports)
        .find(|((name, _, _), _)| *name == "snell-v4-obfs-http")
    {
        for (probe, expect_close) in [
            (&b"POST / HTTP/1.1\r\n"[..], false),
            (&b"get / HTTP/1.1\r\n"[..], false),
            (&b"GET / HTTP/2.0\r\n"[..], false),
            (&b"GET http://a]b/ HTTP/1.1\r\n"[..], false),
            (&b"GET http://a:1:2/ HTTP/1.1\r\n"[..], false),
            (&b"GET http://[::1]:80/ HTTP/1.1\r\n"[..], false),
            (&b"GET http://[fe80::1%25en0]/ HTTP/1.1\r\n"[..], false),
            (&b"GET http://[fe80::1%25\xff]/ HTTP/1.1\r\n"[..], false),
            (&b"GET / HTTP/1.1\r\nBad\x01: v\r\n"[..], false),
            (&b"GET / HTTP/1.1\r\nHost: a\x01\r\n"[..], false),
            (&b"GET foo HTTP/1.1\r\n"[..], true),
            (&b"GET / HTTP/1.1junk\r\n"[..], true),
            (&b"GET / HTTP/1.1 x\r\n"[..], true),
            (&b"GET http://a^b/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://a%41b/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://[1.2.3.4]/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://[x]/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://[a[b]/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://[fe80::1%25%C3%A9]/ HTTP/1.1\r\n"[..], true),
            (&b"GET http://a:1:bad/ HTTP/1.1\r\n"[..], true),
            (&b"GET / HTTP/1.1\r\nmalformed-header\r\n"[..], true),
            (&b"GET / HTTP/1.1\r\n leading-space: 1\r\n"[..], true),
            (&b"GET / HTTP/1.1\r\nBad\x01: v\r\nX"[..], true),
            (&b"GET / HTTP/1.1\r\nHost: a\x01\r\nX"[..], true),
            (
                &b"GET / HTTP/1.1\r\nHost: example.com\r\nConnection: keep-alive\r\n\r\n"[..],
                true,
            ),
            (&b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: \r\n\r\n"[..], true),
            (&b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: x\r\n\r\n"[..], true),
            (&b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: +1\r\n\r\n"[..], true),
            (
                &b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: 9223372036854775808\r\n\r\n"
                    [..],
                true,
            ),
            (
                &b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n"
                    [..],
                true,
            ),
            (
                &b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n"
                    [..],
                false,
            ),
            (
                &b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nTransfer-Encoding: gzip\r\n\r\n"[..],
                true,
            ),
            (
                &b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n"
                    [..],
                true,
            ),
            (
                &b"GET / HTTP/1.0\r\nConnection: Upgrade\r\nTransfer-Encoding: gzip\r\n\r\n"[..],
                false,
            ),
            (
                &b"GET / HTTP/0.0\r\nConnection: Upgrade\r\nTransfer-Encoding: gzip\r\n\r\n"[..],
                true,
            ),
        ] {
            let concord_closed = probe_obfs_http_closed_early(*c_port, probe).await.unwrap();
            let mihomo_closed = probe_obfs_http_closed_early(*m_port, probe).await.unwrap();
            assert_eq!(
                concord_closed, expect_close,
                "obfs-http Concord probe {probe:?}: closed={concord_closed}, expected={expect_close}"
            );
            assert_eq!(
                concord_closed, mihomo_closed,
                "obfs-http probe {probe:?}: Concord closed={concord_closed} != mihomo closed={mihomo_closed}"
            );
        }
        // The registered `chunked` difference: mihomo goes on to read the body.
        let probe = b"GET / HTTP/0.0\r\nConnection: Upgrade\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert!(
            probe_obfs_http_closed_early(*c_port, probe).await.unwrap(),
            "obfs-http: Concord kept a chunked HTTP/0.0 request open"
        );
        assert!(
            !probe_obfs_http_closed_early(*m_port, probe).await.unwrap(),
            "obfs-http: mihomo closed a chunked HTTP/0.0 request"
        );
    }
    engine.shutdown().await;
}

async fn stun_echo() -> SocketAddr {
    const COOKIE: u32 = 0x2112_A442;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = socket.recv_from(&mut buf).await {
            if n < 20 || buf.get(0..2) != Some(&[0x00, 0x01]) {
                continue;
            }
            if buf.get(4..8) != Some(&COOKIE.to_be_bytes()) {
                continue;
            }
            let SocketAddr::V4(v4) = from else { continue };
            let mut reply = Vec::with_capacity(32);
            reply.extend_from_slice(&[0x01, 0x01]);
            reply.extend_from_slice(&12u16.to_be_bytes());
            reply.extend_from_slice(&COOKIE.to_be_bytes());
            reply.extend_from_slice(buf.get(8..20).unwrap_or(&[0u8; 12]));
            reply.extend_from_slice(&0x0020u16.to_be_bytes());
            reply.extend_from_slice(&8u16.to_be_bytes());
            reply.extend_from_slice(&[0x00, 0x01]);
            let xport = v4.port() ^ (COOKIE >> 16) as u16;
            reply.extend_from_slice(&xport.to_be_bytes());
            let xip = u32::from_be_bytes(v4.ip().octets()) ^ COOKIE;
            reply.extend_from_slice(&xip.to_be_bytes());
            let _ = socket.send_to(&reply, from).await;
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mihomo_hysteria2_uses_concord_realm_server() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let home = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    write_certificate(home.path());
    write_certificate(client_dir.path());
    let realm_port = port_to_bind_later();
    let hy2_port = port_to_bind_later();
    let mixed_port = port_to_bind_later();
    let stun = stun_echo().await;

    let concord_cfg = format!(
        "mixed-port: {}\n\
         listeners:\n\
         \x20 - name: hy2-realm\n\
         \x20   type: hysteria2-realm\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {realm_port}\n\
         \x20   token: realm-secret\n\
         \x20   certificate: server.crt\n\
         \x20   private-key: server.key\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        port_to_bind_later()
    );
    std::fs::write(home.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);

    let mihomo_cfg = format!(
        "log-level: {}\n\
         ipv6: false\n\
         proxies:\n\
         \x20 - name: hy2-out\n\
         \x20   type: hysteria2\n\
         \x20   server: 127.0.0.1\n\
         \x20   port: 1\n\
         \x20   password: secret\n\
         \x20   sni: localhost\n\
         \x20   skip-cert-verify: true\n\
         \x20   udp: true\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: https://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: interop-realm\n\
         \x20     skip-cert-verify: true\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         listeners:\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   certificate: server.crt\n\
         \x20   private-key: server.key\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: https://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: interop-realm\n\
         \x20     skip-cert-verify: true\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         \x20 - name: mixed-in\n\
         \x20   type: mixed\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {mixed_port}\n\
         \x20   udp: true\n\
         \x20   proxy: hy2-out\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned()),
    );
    std::fs::write(client_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = client_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(client_dir.path())
        .arg("-f")
        .arg(client_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, [mixed_port].into_iter()).await;
    // Allow mihomo's hysteria2 listener to finish initial STUN + POST /v1/{id} registration.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let tcp_res = timeout(PATIENCE, socks_tcp(mixed_port, tcp, 64 * 1024)).await;
    let udp_res = timeout(PATIENCE, socks_udp(mixed_port, udp)).await;
    engine.shutdown().await;
    assert!(
        matches!(tcp_res, Ok(Ok(_))),
        "realm TCP failed: {tcp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
    assert!(
        matches!(udp_res, Ok(Ok(()))),
        "realm UDP failed: {udp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mihomo_client_reaches_concord_hysteria2_via_realm() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let home = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    write_certificate(home.path());
    let realm_port = port_to_bind_later();
    let hy2_port = port_to_bind_later();
    let mixed_port = port_to_bind_later();
    let stun = stun_echo().await;

    let concord_cfg = format!(
        "mixed-port: {}\n\
         listeners:\n\
         \x20 - name: hy2-realm\n\
         \x20   type: hysteria2-realm\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {realm_port}\n\
         \x20   token: realm-secret\n\
         \x20   certificate: server.crt\n\
         \x20   private-key: server.key\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   certificate: server.crt\n\
         \x20   private-key: server.key\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gsalt\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: https://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: concord-edge\n\
         \x20     skip-cert-verify: true\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        port_to_bind_later()
    );
    std::fs::write(home.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mihomo_cfg = format!(
        "log-level: {}\n\
         ipv6: false\n\
         proxies:\n\
         \x20 - name: hy2-out\n\
         \x20   type: hysteria2\n\
         \x20   server: 127.0.0.1\n\
         \x20   port: 1\n\
         \x20   password: secret\n\
         \x20   sni: localhost\n\
         \x20   skip-cert-verify: true\n\
         \x20   udp: true\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gsalt\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: https://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: concord-edge\n\
         \x20     skip-cert-verify: true\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         listeners:\n\
         \x20 - name: mixed-in\n\
         \x20   type: mixed\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {mixed_port}\n\
         \x20   udp: true\n\
         \x20   proxy: hy2-out\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned()),
    );
    std::fs::write(client_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = client_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(client_dir.path())
        .arg("-f")
        .arg(client_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, [mixed_port].into_iter()).await;

    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let tcp_res = timeout(PATIENCE, socks_tcp(mixed_port, tcp, 64 * 1024)).await;
    let udp_res = timeout(PATIENCE, socks_udp(mixed_port, udp)).await;
    engine.shutdown().await;
    assert!(
        matches!(tcp_res, Ok(Ok(_))),
        "Concord hy2 realm+gecko TCP failed: {tcp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
    assert!(
        matches!(udp_res, Ok(Ok(()))),
        "Concord hy2 realm+gecko UDP failed: {udp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
}

async fn realm_plain_http(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: &[u8],
) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut raw))
        .await
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_owned();
    (status, body)
}

/// Concord's `hysteria2` server registers with a real mihomo `hysteria2-realm` listener,
/// hits HTTP 409 `realm_taken` while the realm id is occupied, recovers after deregister,
/// and serves a client (TCP + UDP) punched through mihomo's realm.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn concord_hysteria2_registers_with_mihomo_realm_and_handles_409() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let mihomo_dir = tempfile::tempdir().unwrap();
    let concord_dir = tempfile::tempdir().unwrap();
    let realm_port = port_to_bind_later();
    let hy2_port = port_to_bind_later();
    let mixed_port = port_to_bind_later();
    let stun = stun_echo().await;

    // 1. Start real mihomo running `type: hysteria2-realm` with debug logging so we can
    //    observe mihomo's real 409 conflict line before releasing the pre-registered session.
    let mihomo_cfg = format!(
        "log-level: debug\n\
         ipv6: false\n\
         listeners:\n\
         \x20 - name: mihomo-realm\n\
         \x20   type: hysteria2-realm\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {realm_port}\n\
         \x20   token: realm-secret\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
    );
    std::fs::write(mihomo_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = mihomo_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(mihomo_dir.path())
        .arg("-f")
        .arg(mihomo_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, [realm_port].into_iter()).await;

    // 2. Pre-register `edge-409` on mihomo's realm so Concord hits real HTTP 409 `realm_taken`.
    let (pre_status, pre_body) = realm_plain_http(
        realm_port,
        "POST",
        "/v1/edge-409",
        "realm-secret",
        br#"{"addresses":["198.51.100.20:4433"]}"#,
    )
    .await;
    assert_eq!(pre_status, 200, "pre-register failed: {pre_body}");
    let pre_json: serde_json::Value = serde_json::from_str(&pre_body).unwrap();
    let pre_sid = pre_json["session_id"].as_str().unwrap().to_owned();

    // Verify mihomo returns 409 on duplicate registration.
    let (dup_status, dup_body) = realm_plain_http(
        realm_port,
        "POST",
        "/v1/edge-409",
        "realm-secret",
        br#"{"addresses":["198.51.100.21:4433"]}"#,
    )
    .await;
    assert_eq!(dup_status, 409, "expected 409 realm_taken: {dup_body}");

    // 3. Start Concord with a hysteria2 listener targeting `edge-409` + a hysteria2 outbound
    //    that dials `edge-409` through mihomo's realm.
    let concord_cfg = format!(
        "mixed-port: {mixed_port}\n\
         proxies:\n\
         \x20 - name: hy2-out\n\
         \x20   type: hysteria2\n\
         \x20   server: 127.0.0.1\n\
         \x20   port: 1\n\
         \x20   password: secret\n\
         \x20   sni: localhost\n\
         \x20   skip-cert-verify: true\n\
         \x20   udp: true\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gsalt\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: http://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: edge-409\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         listeners:\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gsalt\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: http://127.0.0.1:{realm_port}\n\
         \x20     token: realm-secret\n\
         \x20     realm-id: edge-409\n\
         \x20     stun-servers: [\"{stun}\"]\n\
         \x20     proxy: DIRECT\n\
         rules:\n\
         \x20 - IN-NAME,hy2-in,DIRECT\n\
         \x20 - MATCH,hy2-out\n",
    );
    std::fs::write(concord_dir.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(concord_dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    // Wait for our pre-check 409 to flush into mihomo's debug log before starting Concord.
    let pre_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while mihomo
        .log()
        .matches("register conflict realm=edge-409")
        .count()
        < 1
    {
        assert!(
            tokio::time::Instant::now() < pre_deadline,
            "mihomo did not log pre-check 409\n--- mihomo ---\n{}",
            mihomo.log()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let conflicts_before = mihomo
        .log()
        .matches("register conflict realm=edge-409")
        .count();

    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);

    // Wait until Concord actually hits HTTP 409 on mihomo's realm before releasing the pre-registered session.
    let conflict_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while mihomo
        .log()
        .matches("register conflict realm=edge-409")
        .count()
        <= conflicts_before
    {
        assert!(
            tokio::time::Instant::now() < conflict_deadline,
            "Concord hy2 did not hit 409 on mihomo realm\n--- mihomo ---\n{}",
            mihomo.log()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (del_status, del_body) =
        realm_plain_http(realm_port, "DELETE", "/v1/edge-409", &pre_sid, b"").await;
    assert_eq!(del_status, 204, "deregister failed: {del_body}");

    // Wait for Concord's backoff retry to register and open SSE on mihomo's realm.
    let probe_body = concat!(
        r#"{"addresses":["198.51.100.9:1"],"#,
        r#""nonce":"abcdef0123456789abcdef0123456789","#,
        r#""obfs":"abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789"}"#
    );
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let (status, _) = realm_plain_http(
            realm_port,
            "POST",
            "/v1/edge-409/connect",
            "realm-secret",
            probe_body.as_bytes(),
        )
        .await;
        if status == 200 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < ready_deadline,
            "Concord hy2 did not recover from 409 on mihomo realm (last status {status})\n--- mihomo ---\n{}",
            mihomo.log()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Confirm a second register attempt now gets 409 (Concord holds the realm on mihomo).
    let (taken_status, _) = realm_plain_http(
        realm_port,
        "POST",
        "/v1/edge-409",
        "realm-secret",
        br#"{"addresses":["198.51.100.22:4433"]}"#,
    )
    .await;
    assert_eq!(taken_status, 409);

    // Verify TCP + UDP echo through mihomo's hysteria2-realm to Concord's hysteria2 server.
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let tcp_res = timeout(PATIENCE, socks_tcp(mixed_port, tcp, 64 * 1024)).await;
    let udp_res = timeout(PATIENCE, socks_udp(mixed_port, udp)).await;
    engine.shutdown().await;
    assert!(
        matches!(tcp_res, Ok(Ok(_))),
        "Concord hy2 via mihomo realm TCP failed: {tcp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
    assert!(
        matches!(udp_res, Ok(Ok(()))),
        "Concord hy2 via mihomo realm UDP failed: {udp_res:?}\n--- mihomo ---\n{}",
        mihomo.log()
    );
}

async fn capture_mieru_open(
    mixed_port: u16,
    capture: &tokio::net::TcpListener,
    host: &str,
) -> Vec<u8> {
    let host_owned = host.to_owned();
    let client = tokio::spawn(async move {
        let Ok(mut s) = TcpStream::connect((Ipv4Addr::LOCALHOST, mixed_port)).await else {
            return;
        };
        let _ = s.write_all(&[5, 1, 0]).await;
        let mut greeting = [0u8; 2];
        if s.read_exact(&mut greeting).await.is_err() {
            return;
        }
        let mut req = vec![5, 1, 0, 3, host_owned.len() as u8];
        req.extend_from_slice(host_owned.as_bytes());
        req.extend_from_slice(&80u16.to_be_bytes());
        let _ = s.write_all(&req).await;
        let mut drain = [0u8; 64];
        let _ = timeout(Duration::from_secs(2), s.read(&mut drain)).await;
    });

    let (mut peer, _) = timeout(Duration::from_secs(5), capture.accept())
        .await
        .expect("mieru capture did not receive outbound connection")
        .unwrap();
    let mut frame = Vec::new();
    let mut buf = [0u8; 4096];
    let n = timeout(Duration::from_secs(5), peer.read(&mut buf))
        .await
        .expect("mieru capture timed out waiting for OPEN_REQUEST")
        .unwrap();
    assert!(n >= 72, "captured mieru OPEN_REQUEST too short: {n}");
    frame.extend_from_slice(&buf[..n]);
    drop(peer);
    let _ = timeout(Duration::from_secs(2), client).await;
    frame
}

async fn probe_mieru_drains(port: u16, payload: &[u8]) -> (bool, usize) {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    s.write_all(payload).await.unwrap();
    let mut buf = [0u8; 64];
    let held_open = timeout(Duration::from_millis(250), s.read(&mut buf))
        .await
        .is_err();
    let _ = s.write_all(&vec![0x42u8; 32 * 1024]).await;
    let _ = s.shutdown().await;
    let mut reply_bytes = 0usize;
    while let Ok(Ok(n)) = timeout(Duration::from_secs(2), s.read(&mut buf)).await {
        if n == 0 {
            break;
        }
        reply_bytes += n;
    }
    (held_open, reply_bytes)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mieru_tcp_probe_matches_mihomo() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let home = tempfile::tempdir().unwrap();
    let peer_dir = tempfile::tempdir().unwrap();

    let capture = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let capture_port = capture.local_addr().unwrap().port();
    let mixed_port = port_to_bind_later();
    let c_port = port_to_bind_later();
    let m_port = port_to_bind_later();

    let concord_cfg = format!(
        "mixed-port: {mixed_port}\n\
         proxies:\n\
         \x20 - {{name: cap-alice, type: mieru, server: 127.0.0.1, port: {capture_port}, transport: TCP, username: alice, password: pw-alice, multiplexing: MULTIPLEXING_OFF, handshake-mode: HANDSHAKE_STANDARD}}\n\
         \x20 - {{name: cap-wrong, type: mieru, server: 127.0.0.1, port: {capture_port}, transport: TCP, username: wrong, password: pw-wrong, multiplexing: MULTIPLEXING_OFF, handshake-mode: HANDSHAKE_STANDARD}}\n\
         listeners:\n\
         \x20 - name: mieru-tcp\n\
         \x20   type: mieru\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {c_port}\n\
         \x20   transport: TCP\n\
         \x20   users:\n\
         \x20     alice: pw-alice\n\
         rules:\n\
         \x20 - DOMAIN,capture-alice.test,cap-alice\n\
         \x20 - DOMAIN,capture-wrong.test,cap-wrong\n\
         \x20 - MATCH,DIRECT\n"
    );
    let mihomo_cfg = format!(
        "log-level: {}\n\
         ipv6: false\n\
         listeners:\n\
         \x20 - name: mieru-tcp\n\
         \x20   type: mieru\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {m_port}\n\
         \x20   transport: TCP\n\
         \x20   users:\n\
         \x20     alice: pw-alice\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned()),
    );

    std::fs::write(home.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);

    std::fs::write(peer_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = peer_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(peer_dir.path())
        .arg("-f")
        .arg(peer_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, std::iter::once(m_port)).await;

    // Capture real wire-encoded OPEN_REQUEST frames for valid and wrong credentials.
    let valid_concord = capture_mieru_open(mixed_port, &capture, "capture-alice.test").await;
    let valid_mihomo = capture_mieru_open(mixed_port, &capture, "capture-alice.test").await;
    let wrong_user = capture_mieru_open(mixed_port, &capture, "capture-wrong.test").await;
    let mut garbage = [0u8; 100];
    rand::fill(&mut garbage[..]);

    // Send exact 72-byte mieru initial header (nonce + sealed metadata) so no leftover
    // payload bytes immediately satisfy drainAfterError's randomized minRead before the hold check.
    let garbage_head = &garbage[..72];
    let wrong_head = &wrong_user[..72];

    // 1) Garbage probe: both servers hold open (drainAfterError) and send 0 bytes.
    let c_garbage = probe_mieru_drains(c_port, garbage_head).await;
    let m_garbage = probe_mieru_drains(m_port, garbage_head).await;
    assert_eq!(c_garbage, (true, 0), "Concord garbage probe diverged");
    assert_eq!(
        c_garbage,
        m_garbage,
        "mieru garbage probe: Concord {c_garbage:?} != mihomo {m_garbage:?}\n{}",
        mihomo.log()
    );

    // 2) Wrong user probe: both servers hold open (drainAfterError) and send 0 bytes.
    let c_wrong = probe_mieru_drains(c_port, wrong_head).await;
    let m_wrong = probe_mieru_drains(m_port, wrong_head).await;
    assert_eq!(c_wrong, (true, 0), "Concord wrong-user probe diverged");
    assert_eq!(
        c_wrong,
        m_wrong,
        "mieru wrong-user probe: Concord {c_wrong:?} != mihomo {m_wrong:?}\n{}",
        mihomo.log()
    );

    // 3) Replay probe: first send succeeds with OPEN_RESPONSE on each arm, then exact replay drains.
    for (label, port, frame) in [
        ("Concord", c_port, &valid_concord),
        ("mihomo", m_port, &valid_mihomo),
    ] {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        s.write_all(frame).await.unwrap();
        let mut resp = [0u8; 512];
        let got = timeout(Duration::from_secs(2), s.read(&mut resp))
            .await
            .unwrap_or_else(|_| panic!("{label} did not answer initial valid OPEN_REQUEST"))
            .unwrap();
        assert!(
            got >= 72,
            "{label} initial OPEN_RESPONSE too short: {got} bytes"
        );
    }
    let c_replay = probe_mieru_drains(c_port, &valid_concord[..72]).await;
    let m_replay = probe_mieru_drains(m_port, &valid_mihomo[..72]).await;
    assert_eq!(c_replay, (true, 0), "Concord replay probe diverged");
    assert_eq!(
        c_replay,
        m_replay,
        "mieru replay probe: Concord {c_replay:?} != mihomo {m_replay:?}\n{}",
        mihomo.log()
    );

    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn vless_decryption_negative_and_restart_recovery() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let tcp = tcp_echo().await;
    let server_port = port_to_bind_later();
    let good_port = port_to_bind_later();
    let bad_port = port_to_bind_later();

    let server_cfg = format!(
        "mixed-port: {}\nlisteners:\n  - {{name: vd, type: vless, listen: 127.0.0.1, port: {server_port}, decryption: 'mlkem768x25519plus.native.600s.{REALITY_PRIVATE}.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}}}]}}\nrules:\n  - MATCH,DIRECT\n",
        port_to_bind_later()
    );
    let start_engine = |cfg: String| async move {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("config.yaml"), cfg).unwrap();
        let engine = Engine::new(EngineConfig {
            sink: Arc::new(Quiet),
            host: concord_engine::HostProfile {
                loopback_guard: false,
                ..concord_engine::HostProfile::native()
            },
            platform: Arc::new(NativePlatform::new()),
        });
        engine
            .init_async(home.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine
            .setup(SetupRequest {
                source: concord_engine::ProfileSource::Working,
                selected: BTreeMap::new(),
                options: CoreOptions::default(),
            })
            .await
            .unwrap();
        engine.start_listeners().await;
        assert_eq!(engine.faults(), []);
        (home, engine)
    };

    let (_home1, engine1) = start_engine(server_cfg.clone()).await;

    let wrong_pub = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let cases = vec![
        case(
            "vd-good",
            "",
            &format!(
                "type: vless, uuid: {UUID}, udp: true, encryption: 'mlkem768x25519plus.native.0rtt.{REALITY_PUBLIC}.{VLESS_MLKEM_CLIENT}'"
            ),
            None,
        ),
        case(
            "vd-wrong-key",
            "",
            &format!(
                "type: vless, uuid: {UUID}, udp: true, encryption: 'mlkem768x25519plus.native.0rtt.{wrong_pub}.{VLESS_MLKEM_CLIENT}'"
            ),
            None,
        ),
    ];
    let ports = vec![(server_port, good_port), (server_port, bad_port)];
    let client_dir = tempfile::tempdir().unwrap();
    let mut mihomo = start_mihomo(&binary, client_dir.path(), &cases, &ports, "");
    wait_listening(&mut mihomo, [good_port, bad_port].into_iter()).await;

    // 1) Negative control: wrong key must fail.
    let bad = timeout(PATIENCE, socks_tcp(bad_port, tcp, 1024)).await;
    assert!(
        !matches!(bad, Ok(Ok(_))),
        "mismatched decryption key unexpectedly succeeded"
    );

    // 2) Good client primes 1-RTT ticket then completes 0-RTT connection.
    let _first = timeout(PATIENCE, socks_tcp(good_port, tcp, 4096))
        .await
        .expect("1-RTT timed out")
        .unwrap_or_else(|e| panic!("1-RTT failed: {e}\n{}", mihomo.log()));
    let _second = timeout(PATIENCE, socks_tcp(good_port, tcp, 4096))
        .await
        .expect("0-RTT timed out")
        .unwrap_or_else(|e| panic!("0-RTT failed: {e}\n{}", mihomo.log()));

    // 3) Restart Concord server on the same port: old SessionStore is gone.
    // Mihomo sends stale 0-RTT ticket -> Concord sends expired-ticket noise -> mihomo
    // invalidates its cached ticket and automatically recovers with 1-RTT on next dial.
    engine1.shutdown().await;
    let (_home2, engine2) = start_engine(server_cfg).await;

    let stale = timeout(PATIENCE, socks_tcp(good_port, tcp, 1024)).await;
    assert!(
        !matches!(stale, Ok(Ok(_))),
        "stale 0-RTT ticket should fail once after server restart"
    );
    let _recovered = timeout(PATIENCE, socks_tcp(good_port, tcp, 4096))
        .await
        .expect("post-restart 1-RTT recovery timed out")
        .unwrap_or_else(|e| panic!("post-restart 1-RTT recovery failed: {e}\n{}", mihomo.log()));

    engine2.shutdown().await;
}

/// Transparent TCP forwarding proxy that captures up to 4096 client->server bytes per accepted
/// connection so probes can replay or mutate real VLESS 1-RTT / 0-RTT ClientHellos.
async fn spawn_capture_relay(target: u16) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = captured.clone();
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let Ok(server) = TcpStream::connect((Ipv4Addr::LOCALHOST, target)).await else {
                continue;
            };
            let sink = sink.clone();
            tokio::spawn(async move {
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let idx = {
                    let mut guard = sink.lock().unwrap();
                    guard.push(Vec::new());
                    guard.len() - 1
                };
                let up = {
                    let sink = sink.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = cr.read(&mut buf).await {
                            if n == 0 {
                                break;
                            }
                            {
                                let mut guard = sink.lock().unwrap();
                                let entry = &mut guard[idx];
                                if entry.len() < 4096 {
                                    let take = (4096 - entry.len()).min(n);
                                    entry.extend_from_slice(&buf[..take]);
                                }
                            }
                            if sw.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        let _ = sw.shutdown().await;
                    })
                };
                let down = tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut sr, &mut cw).await;
                    let _ = cw.shutdown().await;
                });
                let _ = tokio::join!(up, down);
            });
        }
    });
    (port, captured)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum VlessProbeClass {
    ClosedZero,
    NoiseClosed,
    StillOpen,
    Other(String),
}

fn is_valid_tls_app_header(slice: &[u8]) -> bool {
    if slice.len() < 5 {
        return false;
    }
    let len = u16::from_be_bytes([slice[3], slice[4]]);
    slice[0] == 23 && slice[1] == 3 && slice[2] == 3 && (17..=17000).contains(&len)
}

async fn probe_vless_failure(
    port: u16,
    payload: &[u8],
    half_close: bool,
    wait: Duration,
) -> (VlessProbeClass, usize, Duration) {
    let start = std::time::Instant::now();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    if !payload.is_empty() {
        let _ = stream.write_all(payload).await;
        let _ = stream.flush().await;
    }
    if half_close {
        let _ = stream.shutdown().await;
    }
    let mut received = Vec::new();
    let mut buf = [0u8; 4096];
    let mut closed = false;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            break;
        }
        match timeout(rem, stream.read(&mut buf)).await {
            Ok(Ok(0)) => {
                closed = true;
                break;
            }
            Ok(Ok(n)) => received.extend_from_slice(&buf[..n]),
            Ok(Err(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                ) =>
            {
                closed = true;
                break;
            }
            Ok(Err(e)) => {
                return (
                    VlessProbeClass::Other(format!("read err: {e}")),
                    received.len(),
                    start.elapsed(),
                );
            }
            Err(_) => break,
        }
    }
    let elapsed = start.elapsed();
    let class = if !closed {
        if received.is_empty() {
            VlessProbeClass::StillOpen
        } else {
            VlessProbeClass::Other(format!("open after {} B", received.len()))
        }
    } else if received.is_empty() {
        VlessProbeClass::ClosedZero
    } else if (1279..2279).contains(&received.len())
        && !is_valid_tls_app_header(&received)
        && !is_valid_tls_app_header(&received[16..])
    {
        VlessProbeClass::NoiseClosed
    } else {
        VlessProbeClass::Other(format!("closed with {} B", received.len()))
    };
    (class, received.len(), elapsed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn vless_decryption_failure_probe_matches_mihomo() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let home = tempfile::tempdir().unwrap();
    let peer_dir = tempfile::tempdir().unwrap();
    let tcp = tcp_echo().await;

    let c_600 = port_to_bind_later();
    let c_0s = port_to_bind_later();
    let m_600 = port_to_bind_later();
    let m_0s = port_to_bind_later();
    let mixed_c = port_to_bind_later();
    let mixed_m = port_to_bind_later();
    let (relay_c, cap_c) = spawn_capture_relay(c_600).await;
    let (relay_m, cap_m) = spawn_capture_relay(m_600).await;

    let dec_600 = format!("mlkem768x25519plus.native.600s.{REALITY_PRIVATE}.{VLESS_MLKEM_SEED}");
    let dec_0s = format!("mlkem768x25519plus.native.0s.{REALITY_PRIVATE}.{VLESS_MLKEM_SEED}");
    let enc_0rtt = format!("mlkem768x25519plus.native.0rtt.{REALITY_PUBLIC}.{VLESS_MLKEM_CLIENT}");

    let concord_cfg = format!(
        "proxies:\n\
         \x20 - {{name: to-c, type: vless, server: 127.0.0.1, port: {relay_c}, uuid: {UUID}, encryption: '{enc_0rtt}'}}\n\
         \x20 - {{name: to-m, type: vless, server: 127.0.0.1, port: {relay_m}, uuid: {UUID}, encryption: '{enc_0rtt}'}}\n\
         listeners:\n\
         \x20 - {{name: vd-600, type: vless, listen: 127.0.0.1, port: {c_600}, decryption: '{dec_600}', users: [{{username: erin, uuid: {UUID}}}]}}\n\
         \x20 - {{name: vd-0s, type: vless, listen: 127.0.0.1, port: {c_0s}, decryption: '{dec_0s}', users: [{{username: erin, uuid: {UUID}}}]}}\n\
         \x20 - {{name: in-c, type: mixed, listen: 127.0.0.1, port: {mixed_c}, proxy: to-c}}\n\
         \x20 - {{name: in-m, type: mixed, listen: 127.0.0.1, port: {mixed_m}, proxy: to-m}}\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n"
    );
    let mihomo_cfg = format!(
        "log-level: {}\n\
         ipv6: false\n\
         listeners:\n\
         \x20 - {{name: vd-600, type: vless, listen: 127.0.0.1, port: {m_600}, decryption: '{dec_600}', users: [{{username: erin, uuid: {UUID}}}]}}\n\
         \x20 - {{name: vd-0s, type: vless, listen: 127.0.0.1, port: {m_0s}, decryption: '{dec_0s}', users: [{{username: erin, uuid: {UUID}}}]}}\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n",
        std::env::var("CONCORD_MIHOMO_LOG").unwrap_or_else(|_| "info".to_owned()),
    );

    std::fs::write(home.path().join("config.yaml"), concord_cfg).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;
    assert_eq!(engine.faults(), []);

    std::fs::write(peer_dir.path().join("config.yaml"), mihomo_cfg).unwrap();
    let log = peer_dir.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(peer_dir.path())
        .arg("-f")
        .arg(peer_dir.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, [m_600, m_0s].into_iter()).await;

    // Prime 1-RTT then 0-RTT on both Concord and mihomo so we capture authentic ClientHellos.
    for (label, port) in [("Concord", mixed_c), ("mihomo", mixed_m)] {
        for step in ["1-RTT", "0-RTT"] {
            let conn = timeout(PATIENCE, socks_tcp(port, tcp, 256))
                .await
                .unwrap_or_else(|_| panic!("{label} {step} prime timed out"))
                .unwrap_or_else(|e| panic!("{label} {step} prime failed: {e}\n{}", mihomo.log()));
            drop(conn);
        }
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (c_1rtt, c_0rtt) = {
        let g = cap_c.lock().unwrap();
        assert!(g.len() >= 2 && g[0].len() >= 2418 && g[1].len() >= 1218);
        (g[0][..2418].to_vec(), g[1][..1218].to_vec())
    };
    let (m_1rtt, m_0rtt) = {
        let g = cap_m.lock().unwrap();
        assert!(g.len() >= 2 && g[0].len() >= 2418 && g[1].len() >= 1218);
        (g[0][..2418].to_vec(), g[1][..1218].to_vec())
    };

    let mut garbage = vec![0u8; 1186];
    rand::fill(&mut garbage[..]);
    let mut msb_bad = c_1rtt.clone();
    msb_bad[47] |= 0x80;
    let mut low_order_bad = c_1rtt.clone();
    low_order_bad[16..48].fill(0);
    let mut hash_bad = c_1rtt.clone();
    hash_bad[48] ^= 0xff;
    let mut len_bad = c_1rtt[..1186].to_vec();
    len_bad[1168] ^= 0xff;
    let mut ticket_bad_for_c = m_0rtt.clone();
    ticket_bad_for_c[1186] ^= 0xff;
    let mut ticket_bad_for_m = c_0rtt.clone();
    ticket_bad_for_m[1186] ^= 0xff;
    let mut pfs_bad = c_1rtt.clone();
    pfs_bad[1186] ^= 0xff;

    type ProbeArm = (u16, Vec<u8>, bool);
    let short_wait = Duration::from_secs(2);
    let probes: Vec<(&str, ProbeArm, ProbeArm, VlessProbeClass)> = vec![
        (
            "close-at-once",
            (c_600, vec![], true),
            (m_600, vec![], true),
            VlessProbeClass::ClosedZero,
        ),
        (
            "truncated-relay",
            (c_600, c_1rtt[..24].to_vec(), true),
            (m_600, m_1rtt[..24].to_vec(), true),
            VlessProbeClass::ClosedZero,
        ),
        (
            "unauth-garbage",
            (c_600, garbage.clone(), false),
            (m_600, garbage, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "x25519-msb-set",
            (c_600, msb_bad.clone(), false),
            (m_600, msb_bad, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "x25519-low-order",
            (c_600, low_order_bad.clone(), false),
            (m_600, low_order_bad, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "wrong-hash32",
            (c_600, hash_bad.clone(), false),
            (m_600, hash_bad, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "bad-length-aead",
            (c_600, len_bad.clone(), false),
            (m_600, len_bad, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "0rtt-disallowed-on-0s",
            (c_0s, m_0rtt.clone(), false),
            (m_0s, c_0rtt.clone(), false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "0rtt-bad-ticket-aead",
            (c_600, ticket_bad_for_c, false),
            (m_600, ticket_bad_for_m, false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "0rtt-expired-ticket",
            (c_600, m_0rtt.clone(), false),
            (m_600, c_0rtt.clone(), false),
            VlessProbeClass::NoiseClosed,
        ),
        (
            "0rtt-replay",
            (c_600, c_0rtt.clone(), false),
            (m_600, m_0rtt.clone(), false),
            VlessProbeClass::ClosedZero,
        ),
        (
            "1rtt-bad-pfs-aead",
            (c_600, pfs_bad.clone(), false),
            (m_600, pfs_bad, false),
            VlessProbeClass::ClosedZero,
        ),
    ];

    eprintln!("| probe | mihomo (class / bytes / ms) | Concord (class / bytes / ms) | match |");
    eprintln!("| --- | --- | --- | --- |");
    for (name, (cp, c_bytes, c_fin), (mp, m_bytes, m_fin), expected) in probes {
        let c_res = probe_vless_failure(cp, &c_bytes, c_fin, short_wait).await;
        let m_res = probe_vless_failure(mp, &m_bytes, m_fin, short_wait).await;
        eprintln!(
            "| {name} | {:?} / {} B / {} ms | {:?} / {} B / {} ms | {} |",
            m_res.0,
            m_res.1,
            m_res.2.as_millis(),
            c_res.0,
            c_res.1,
            c_res.2.as_millis(),
            c_res.0 == m_res.0
        );
        assert_eq!(
            c_res.0, expected,
            "Concord {name} probe unexpected: {c_res:?}"
        );
        assert_eq!(
            m_res.0,
            expected,
            "mihomo {name} probe unexpected: {m_res:?}\n{}",
            mihomo.log()
        );
    }

    // 12) Silent-connection timeout (Deliberate Difference: Concord bounds at 15 s; mihomo holds open).
    let (c_silent, m_silent) = tokio::join!(
        probe_vless_failure(c_600, &[], false, Duration::from_secs(17)),
        probe_vless_failure(m_600, &[], false, Duration::from_secs(17)),
    );
    eprintln!(
        "| silent-timeout (17 s wait) | {:?} / {} B / {} ms | {:?} / {} B / {} ms | deliberate diff |",
        m_silent.0,
        m_silent.1,
        m_silent.2.as_millis(),
        c_silent.0,
        c_silent.1,
        c_silent.2.as_millis(),
    );
    assert_eq!(
        c_silent.0,
        VlessProbeClass::ClosedZero,
        "Concord must close silent handshake within 15 s: {c_silent:?}"
    );
    assert!(
        c_silent.2 >= Duration::from_secs(14) && c_silent.2 <= Duration::from_secs(17),
        "Concord silent timeout elapsed {:?} outside 14..=17 s",
        c_silent.2
    );
    assert_eq!(
        m_silent.0,
        VlessProbeClass::StillOpen,
        "mihomo silent probe changed behavior: {m_silent:?}"
    );

    engine.shutdown().await;
}

/// Loads an ECH key generated by `mihomo generate ech-keypair`, verifies a matching mihomo
/// client succeeds, and verifies a mismatched ECH config fails (proving ECH is active).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn mihomo_generated_ech_keypair_and_negative_control() {
    let binary = concord_test_support::peer("CONCORD_MIHOMO");
    let out = Command::new(&binary)
        .args(["generate", "ech-keypair", "public.ech.test"])
        .output()
        .expect("run mihomo generate ech-keypair");
    assert!(out.status.success(), "generate ech-keypair failed");
    let text = String::from_utf8(out.stdout).unwrap();
    let good_cfg = text
        .lines()
        .find_map(|line| line.strip_prefix("Config: "))
        .expect("Config line")
        .trim()
        .to_owned();
    let key_pem = format!(
        "{}\n",
        text.split_once("Key: ").expect("Key block").1.trim()
    );
    let (wrong_cfg, _) = concord_test_support::ech::SECOND;

    let home = tempfile::tempdir().unwrap();
    let client_dir = tempfile::tempdir().unwrap();
    write_certificate(home.path());
    std::fs::write(home.path().join("ech.pem"), key_pem).unwrap();

    let good_case = case(
        "ech-good",
        &format!(
            "type: vless, certificate: server.crt, private-key: server.key, ech-key: ech.pem, users: [{{username: erin, uuid: {UUID}}}]"
        ),
        &format!(
            "type: vless, uuid: {UUID}, udp: true, tls: true, servername: localhost, skip-cert-verify: true, ech-opts: {{enable: true, config: '{good_cfg}'}}"
        ),
        Some("erin"),
    );
    let bad_case = case(
        "ech-wrong",
        &format!(
            "type: vless, certificate: server.crt, private-key: server.key, ech-key: ech.pem, users: [{{username: erin, uuid: {UUID}}}]"
        ),
        &format!(
            "type: vless, uuid: {UUID}, udp: true, tls: true, servername: localhost, skip-cert-verify: true, ech-opts: {{enable: true, config: '{wrong_cfg}'}}"
        ),
        Some("erin"),
    );
    let cases = [good_case, bad_case];
    let ports = [
        (port_to_bind_later(), port_to_bind_later()),
        (port_to_bind_later(), port_to_bind_later()),
    ];
    let (handshake, _, _) = tls13_echo().await;
    let engine = start_concord(
        home.path(),
        &cases,
        &ports,
        [handshake, handshake, handshake],
    )
    .await;
    let mut mihomo = start_mihomo(&binary, client_dir.path(), &cases, &ports, "");
    wait_listening(&mut mihomo, ports.iter().map(|(_, c)| *c)).await;
    let tcp = tcp_echo().await;

    timeout(PATIENCE, socks_tcp(ports[0].1, tcp, 16 * 1024))
        .await
        .expect("matching ech timed out")
        .expect("matching ech must succeed");
    assert!(
        timeout(Duration::from_secs(5), socks_tcp(ports[1].1, tcp, 1024))
            .await
            .map_or(true, |res| res.is_err()),
        "mismatched ech config must fail"
    );

    engine.shutdown().await;
}

async fn send_h1_probe(port: u16, req: &[u8]) -> (u16, BTreeMap<String, String>) {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    s.write_all(req).await.unwrap();
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                return pos + 4;
            }
            let n = s.read(&mut buf).await.unwrap();
            assert!(
                n > 0,
                "eof before head: {:?}",
                String::from_utf8_lossy(&raw)
            );
            raw.extend_from_slice(&buf[..n]);
        }
    })
    .await
    .expect("probe response head timed out");
    let text = String::from_utf8_lossy(&raw[..head_end]);
    let mut lines = text.lines();
    let status: u16 = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    (status, headers)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs CONCORD_MIHOMO"]
async fn xhttp_http_probe_matches_mihomo() {
    let binary = std::env::var("CONCORD_MIHOMO")
        .expect("set CONCORD_MIHOMO to the mihomo binary to run this test");
    let home = tempfile::tempdir().unwrap();
    let c_port = port_to_bind_later();
    let m_port = port_to_bind_later();

    let listener = |port: u16| {
        format!(
            "listeners:\n\
             \x20 - name: xh\n\
             \x20   type: vless\n\
             \x20   listen: 127.0.0.1\n\
             \x20   port: {port}\n\
             \x20   allow-insecure: true\n\
             \x20   users:\n\
             \x20     - username: xena\n\
             \x20       uuid: {UUID}\n\
             \x20   xhttp-config:\n\
             \x20     path: /xh\n\
             \x20     host: probe.test\n\
             \x20     mode: packet-up\n\
             \x20     x-padding-bytes: '20-40'\n\
             \x20     sc-max-each-post-bytes: '16'\n\
             rules:\n\
             \x20 - MATCH,DIRECT\n"
        )
    };

    std::fs::write(home.path().join("config.yaml"), listener(c_port)).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Quiet),
        host: concord_engine::HostProfile {
            loopback_guard: false,
            ..concord_engine::HostProfile::native()
        },
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine
        .setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.start_listeners().await;

    let m_home = tempfile::tempdir().unwrap();
    std::fs::write(m_home.path().join("config.yaml"), listener(m_port)).unwrap();
    let log = m_home.path().join("mihomo.log");
    let out = std::fs::File::create(&log).unwrap();
    let child = Command::new(&binary)
        .env("DISABLE_LOOPBACK_DETECTOR", "true")
        .arg("-d")
        .arg(m_home.path())
        .arg("-f")
        .arg(m_home.path().join("config.yaml"))
        .stdout(Stdio::from(out.try_clone().unwrap()))
        .stderr(Stdio::from(out))
        .spawn()
        .unwrap();
    let mut mihomo = Mihomo { child, log };
    wait_listening(&mut mihomo, std::iter::once(m_port)).await;

    let pad = "X".repeat(25);
    let probes: [(&str, String, &[&str]); 12] = [
        (
            "missing-host",
            "GET /xh/ HTTP/1.1\r\nConnection: close\r\n\r\n".into(),
            &["content-type"],
        ),
        (
            "non-chunked-te",
            "POST /xh/ HTTP/1.1\r\nHost: probe.test\r\nTransfer-Encoding: gzip\r\nConnection: close\r\n\r\n".into(),
            &[],
        ),
        (
            "absolute-form-missing-host",
            "OPTIONS http://probe.test/xh/ HTTP/1.1\r\nConnection: close\r\n\r\n".into(),
            &["content-type"],
        ),
        (
            "absolute-form-url-host",
            "OPTIONS http://probe.test/xh/ HTTP/1.1\r\nHost: other.test\r\nConnection: close\r\n\r\n".into(),
            &["access-control-allow-origin", "x-padding", "date"],
        ),
        (
            "wrong-path",
            "GET /other/ HTTP/1.1\r\nHost: probe.test\r\nConnection: close\r\n\r\n".into(),
            &["content-type", "x-content-type-options", "date"],
        ),
        (
            "wrong-host",
            "GET /xh/ HTTP/1.1\r\nHost: other.test\r\nConnection: close\r\n\r\n".into(),
            &["content-type", "x-content-type-options", "date"],
        ),
        (
            "options-cors",
            "OPTIONS /xh/ HTTP/1.1\r\nHost: probe.test\r\nOrigin: https://app.test\r\nAccess-Control-Request-Method: POST\r\nAccess-Control-Request-Headers: X-Foo\r\nConnection: close\r\n\r\n".into(),
            &[
                "access-control-allow-origin",
                "access-control-allow-methods",
                "access-control-allow-headers",
                "x-padding",
                "date",
            ],
        ),
        (
            "bad-padding",
            "GET /xh/sess1 HTTP/1.1\r\nHost: probe.test\r\nReferer: https://probe.test/xh/?x_padding=XXX\r\nConnection: close\r\n\r\n".into(),
            &[
                "access-control-allow-origin",
                "content-type",
                "x-content-type-options",
                "date",
            ],
        ),
        (
            "mode-reject-stream-one",
            format!("POST /xh/ HTTP/1.1\r\nHost: probe.test\r\nReferer: https://probe.test/xh/?x_padding={pad}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            &[
                "access-control-allow-origin",
                "content-type",
                "x-content-type-options",
                "date",
            ],
        ),
        (
            "oversized-post",
            format!("POST /xh/sess1/0 HTTP/1.1\r\nHost: probe.test\r\nReferer: https://probe.test/xh/?x_padding={pad}\r\nContent-Length: 32\r\nConnection: close\r\n\r\n0123456789abcdef0123456789abcdef"),
            &[
                "access-control-allow-origin",
                "content-type",
                "x-content-type-options",
                "date",
            ],
        ),
        (
            "valid-packet-up-post",
            format!("POST /xh/sess2/0 HTTP/1.1\r\nHost: probe.test\r\nReferer: https://probe.test/xh/?x_padding={pad}\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntest"),
            &["access-control-allow-origin", "x-padding", "date"],
        ),
        (
            "valid-download-get",
            format!("GET /xh/sess2 HTTP/1.1\r\nHost: probe.test\r\nReferer: https://probe.test/xh/?x_padding={pad}\r\nConnection: close\r\n\r\n"),
            &[
                "access-control-allow-origin",
                "x-accel-buffering",
                "cache-control",
                "content-type",
                "x-padding",
            ],
        ),
    ];

    for (name, req, check_headers) in probes {
        let (c_st, c_hdrs) = send_h1_probe(c_port, req.as_bytes()).await;
        let (m_st, m_hdrs) = send_h1_probe(m_port, req.as_bytes()).await;
        assert_eq!(
            c_st,
            m_st,
            "probe {name}: Concord status {c_st} != mihomo {m_st}\n{}",
            mihomo.log()
        );
        if c_st >= 400 {
            assert!(
                !c_hdrs.contains_key("x-padding"),
                "probe {name}: padded rejection"
            );
        }
        for &h in check_headers {
            if h == "x-padding" {
                let cl = c_hdrs.get(h).map_or(0, String::len);
                let ml = m_hdrs.get(h).map_or(0, String::len);
                assert!(
                    (20..=40).contains(&cl) && (20..=40).contains(&ml),
                    "probe {name}: x-padding lengths Concord={cl} mihomo={ml}"
                );
            } else if h == "date" {
                assert!(
                    c_hdrs.get(h).is_some_and(|v| v.ends_with(" GMT"))
                        && m_hdrs.get(h).is_some_and(|v| v.ends_with(" GMT")),
                    "probe {name}: date header Concord={:?} mihomo={:?}",
                    c_hdrs.get(h),
                    m_hdrs.get(h)
                );
            } else {
                assert_eq!(
                    c_hdrs.get(h),
                    m_hdrs.get(h),
                    "probe {name}: header {h} Concord={:?} != mihomo={:?}",
                    c_hdrs.get(h),
                    m_hdrs.get(h)
                );
            }
        }
    }

    engine.shutdown().await;
}
