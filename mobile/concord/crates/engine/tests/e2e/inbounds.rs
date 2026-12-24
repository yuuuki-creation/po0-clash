use super::*;
use concord_engine::Service;

async fn closed(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn profile_listeners_and_tunnels_open_and_close_with_the_listeners() {
    let echo = tcp_echo().await;
    let (side, tunnel) = (port_to_bind_later(), port_to_bind_later());
    let rig = Rig::new();
    rig.apply(&format!(
        "listeners:\n  - {{name: side, type: mixed, listen: 127.0.0.1, port: {side}}}\ntunnels:\n  - tcp,127.0.0.1:{tunnel},{echo}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    assert!(
        closed(side).await && closed(tunnel).await,
        "a config alone opens no port"
    );

    rig.engine.start_listeners().await;
    let mut through_side = socks_connect(side, echo).await.unwrap();
    round_trip(&mut through_side).await;
    let mut through_tunnel = TcpStream::connect((Ipv4Addr::LOCALHOST, tunnel))
        .await
        .unwrap();
    round_trip(&mut through_tunnel).await;

    rig.engine.stop_listeners().await;
    assert!(
        closed(side).await && closed(tunnel).await,
        "stop left a profile inbound open"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_listener_that_does_not_start_is_a_fault_until_it_does_or_is_removed() {
    let echo = tcp_echo().await;
    let held = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let held_by_tunnel = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let busy = held.local_addr().unwrap();
    let tunnel = held_by_tunnel.local_addr().unwrap();
    let (side, bare) = (port_to_bind_later(), port_to_bind_later());
    let kept = format!(
        "  - {{name: busy, type: socks, listen: 127.0.0.1, port: {}}}\n  - {{name: side, type: mixed, listen: 127.0.0.1, port: {side}}}\n",
        busy.port()
    );
    let failing = format!(
        "listeners:\n{kept}  - {{name: bare, type: trojan, listen: 127.0.0.1, port: {bare}, users: [{{username: u, password: p}}], certificate: ./absent.crt, private-key: ./absent.key}}\ntunnels:\n  - tcp,{tunnel},{echo}\nrules:\n  - MATCH,DIRECT\n"
    );
    let rig = Rig::new();
    let faults = || -> Vec<(Service, String, std::io::ErrorKind)> {
        rig.engine
            .faults()
            .into_iter()
            .map(|fault| (fault.service, fault.address, fault.kind))
            .collect()
    };
    let named = |name: &str| Service::Listener(name.into());
    let busy_fault = (
        named("busy"),
        busy.to_string(),
        std::io::ErrorKind::AddrInUse,
    );
    let tunnel_fault = (named(""), tunnel.to_string(), std::io::ErrorKind::AddrInUse);
    let bare_fault = (
        named("bare"),
        format!("127.0.0.1:{bare}"),
        std::io::ErrorKind::Other,
    );
    let all = [busy_fault, tunnel_fault.clone(), bare_fault.clone()];

    rig.apply(&failing).await.unwrap();
    assert_eq!(faults(), []);
    rig.engine.start_listeners().await;
    assert_eq!(faults(), all);
    let mut through_side = socks_connect(side, echo).await.unwrap();
    round_trip(&mut through_side).await;

    rig.apply(&failing).await.unwrap();
    assert_eq!(faults(), all, "a reload tries each again");

    drop(held);
    rig.apply(&failing).await.unwrap();
    assert_eq!(faults(), [tunnel_fault, bare_fault]);
    let mut through_busy = socks_connect(busy.port(), echo).await.unwrap();
    round_trip(&mut through_busy).await;

    rig.apply(&format!("listeners:\n{kept}rules:\n  - MATCH,DIRECT\n"))
        .await
        .unwrap();
    assert_eq!(faults(), []);

    rig.apply(&failing).await.unwrap();
    assert_eq!(faults().len(), 2);
    rig.engine.stop_listeners().await;
    assert_eq!(faults(), []);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_android_engine_leaves_ports_below_1024_closed_without_a_fault() {
    let echo = tcp_echo().await;
    let rig = Rig::built(
        tempfile::tempdir().unwrap(),
        |config| {
            Engine::new(EngineConfig {
                host: concord_engine::HostProfile::android(),
                ..config
            })
        },
        Arc::new(NativePlatform::new()),
    );
    rig.apply(&format!(
        "socks-port: 1023\ndns: {{enable: true, listen: '127.0.0.1:53'}}\nlisteners:\n  - {{name: low, type: http, listen: 127.0.0.1, port: 80}}\ntunnels:\n  - tcp,127.0.0.1:81,{echo}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    assert_eq!(rig.engine.faults(), []);
    assert_eq!(rig.engine.general().await.unwrap().socks_port, 0);
    let mut stream = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut stream).await;
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_default_listener_that_does_not_start_is_named_by_its_top_level_key() {
    let hold = || std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let (held_ss, held_vmess) = (hold(), hold());
    let ss = held_ss.local_addr().unwrap();
    let vmess = held_vmess.local_addr().unwrap();
    let tuic = port_to_bind_later();
    let rig = Rig::new();
    rig.apply(&format!(
        "ss-config: ss://aes-128-gcm:pw@{ss}\nvmess-config: vmess://u:b831381d-6324-4d53-ad4f-8cda48b30811@{vmess}\ntuic-server: {{enable: true, listen: '127.0.0.1:{tuic}', token: [t], certificate: ./absent.crt, private-key: ./absent.key}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let faults: Vec<_> = rig
        .engine
        .faults()
        .into_iter()
        .map(|fault| (fault.service, fault.address))
        .collect();
    assert_eq!(faults.len(), 3, "{faults:?}");
    for (key, address) in [
        ("ss-config", ss.to_string()),
        ("vmess-config", vmess.to_string()),
        ("tuic-server", format!("127.0.0.1:{tuic}")),
    ] {
        let expected = (Service::Listener(key.into()), address);
        assert!(faults.contains(&expected), "{expected:?} not in {faults:?}");
    }
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listener_routes_by_its_proxy_and_by_its_name() {
    let echo = tcp_echo().await;
    let (upstream, seen) = upstream_socks().await;
    let (pinned, named) = (port_to_bind_later(), port_to_bind_later());
    let rig = Rig::new();
    rig.apply(&format!(
        "proxies:\n  - {{name: up, type: socks5, server: 127.0.0.1, port: {upstream}}}\nlisteners:\n  - {{name: pinned, type: socks, listen: 127.0.0.1, port: {pinned}, proxy: up}}\n  - {{name: named, type: socks, listen: 127.0.0.1, port: {named}}}\nrules:\n  - IN-NAME,named,REJECT\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut pinned_stream = socks_connect(pinned, echo).await.unwrap();
    round_trip(&mut pinned_stream).await;
    assert_eq!(*lock(&seen), vec![echo.to_string()]);
    assert!(refused(named, echo).await);
    let mut default = socks_connect(rig.mixed, echo).await.unwrap();
    round_trip(&mut default).await;

    let records = rig.engine.connections();
    let record = records
        .iter()
        .find(|record| &*record.meta.inbound.name == "pinned")
        .expect("the pinned listener's connection is listed");
    assert_eq!(record.meta.special_proxy, "up");
    rig.engine.shutdown().await;
}

const UUID: &str = "b831381d-6324-4d53-ad4f-8cda48b30811";
const VLESS_X25519_PRIVATE: &str = "dwdtCnMYpX08FsFyUbJmRd9ML4frwJkqsXf7pR25LCo";
const VLESS_X25519_PUBLIC: &str = "hSDwCYkwp1R0i33ctD73Wg2_Og0mOBr066SpjqqbTmo";
const VLESS_MLKEM_SEED: &str =
    "6aaN3HzKy_py6HhMZIkuWHCyiegfTKOlu0i4P1yOg9w_L_GhB6V4TdsiJZxUe1wSjctVIYnY7SmZe6SyXZd8Iw";
const VLESS_MLKEM_CLIENT: &str = "17SeDRB-xdzALZUSwFzLEsTI2ykn4tOsjXUAMLY4VJMmhIgqyYPNH-ZcDkxk7BZujypclwt8z7wQbdOQO3yLa0oay0KKz5GoR_MTzTTJyGMPwyRFzxQ-EQQVjAWrU7EJAzwsKOUA-tNkVaRcdWgUabiHRokLNNRNTAyZYzc6cxo9i1Rw9tOX_swegjDKSNYYVuE2BHASW-EyVjdGpkETknuvNVeUwaMRpzxzJwFuLxQDv3cpvuOH8XxxsxQU6rp7nCWXcAtbLxVQ6RxoF-xnChyU6yEuIviZLmkqkdSs9HmtegMhptZ1vdUMIsu2VypniXghtgW_WImUEPTOYSeUx2BVNXJDgvQnoIVTXzBvXBa2d9wkKvNFzNsAMKp2FByly3GvS8Ee3ZmB-Nof7UAJ5VzMu6OX2wOtAL0AEkC0zLQCzuh3NqIVyHV6WaUUvItFGlO9DiwNplOI_lCg9nS_y1k89ig-qaNTqVV1p9mIGAWHu0tk27Vl95bItyGt5QhsLVcmhXQqS9cI6YouX9o9DuklEsG8VReCKGbKU_V6jSK023An7hpJPHEIdzeRkxetl3fCrzOA3uKBTEqKEabL95vH5VpKXkSbOAsGGnc-CJcHKSIrJWqLNQMujARyooegeal4X-dCtAUB81EdxpRxBtFgwlN_nbm7OmkH8WfDAYtL3QBtBycx7KxhWrR5Wzq-mMIUaCmVZTMBbPUy-nt89qNS_oNeFcJxtOKCytpUIeVeQ-INoKeyKGofKXcoAaQBjHwEzAsRbMZ2hxkBCuJrnmkL-3YvOLg38gAbAvXKsTBoChGG0pBtZUejKOJgnXsFpCFmo-UDfEpveTpyYVEE8dNz-MUQ50m0HXYh-WJcZMZMnDpHEEG65IqipNoP-rRxhPyzO6PE8JMZxgSjbYZYF8PE0_F6XRkw-tNeWJoWXYLHxaIp8FMmkhu5fGuBAax5PRnPbErA_kBvf2M-IFw9XcdHB1ta_uqoxWAIkpNxKupWLLdPhPoOXJOfaaW3SCZuPmQDI4dK-dEupKQreUmVG0FYwKAoqmmjTjN9ngG-tiQjwgAKswBdtwSroec4dwpB_2Mr0dRSHzMpALdXiOZ8pKMv4hQ4KsK4MIVHImNeJNmv-mAr4hKtPXSypGOEtAYRvfygnpez4TADnQaccxEqLrtcfOgvLxITWaNTc1iX3bywt2BBbOlWkbQyfylRJndDj8EsfVFhRVQWbhPAjYxfLNtl_tGijusCNrVRpxykSDHCoWNpWFRWIGeqOmlv15U5sZUuckxKe6UcufgJfCKeSyMb6iaNaipVuJB2_9wRQRwO53PDCFAWfaSS2otKRfFj-2CGoxK8AixGoAVKkpWmqpp77cmnreRQjeVh7tBDtmwHeeKM_aBoGtgeJmgXNqcvxOIMx-tJ8VQqLudlnlmAFobJDIyxubW1jyRw9kjIwouAa0Vw3VYwXzOiOcKmZWw9BjE0Bko7EPLFocSTfrgy2_AxFrinJ9M91UYkO-Cfu6ueW8xV56hkLjGFsbRA_gJt2bsHMA6nx2n0fpsEzk_56G9ErgAcgB09IlvXyImrciY";

fn protocol_cases(port: u16) -> Vec<(String, String, Option<&'static str>)> {
    let ss = |cipher: &str, server: &str, users: &str, client: &str| {
        (
            format!(
                "{{name: in, type: shadowsocks, listen: 127.0.0.1, port: {port}, cipher: {cipher}, password: '{server}'{users}}}"
            ),
            format!(
                "{{name: out, type: ss, server: 127.0.0.1, port: {port}, cipher: {cipher}, password: '{client}', udp: true}}"
            ),
        )
    };
    let key = "AAECAwQFBgcICQoLDA0ODw==";
    let key32 = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
    let user_key = "EBESExQVFhcYGRobHB0eHw==";
    let mut cases = Vec::new();
    let (listener, client) = ss("aes-128-gcm", "secret", "", "secret");
    cases.push((listener, client, None));
    for mode in ["http", "tls"] {
        cases.push((
            format!(
                "{{name: in, type: shadowsocks, listen: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: secret, simple-obfs: {{enable: true, mode: {mode}}}}}"
            ),
            format!(
                "{{name: out, type: ss, server: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: secret, udp: true, plugin: obfs, plugin-opts: {{mode: {mode}, host: example.com}}}}"
            ),
            None,
        ));
    }
    let (listener, client) = ss("aes-256-gcm", "", ", users: {alice: one, bob: two}", "two");
    cases.push((listener, client, Some("bob")));
    let (listener, client) = ss("2022-blake3-aes-128-gcm", key, "", key);
    cases.push((listener, client, None));
    let (listener, client) = ss(
        "2022-blake3-aes-128-gcm",
        key,
        &format!(", users: {{carol: '{user_key}'}}"),
        &format!("{key}:{user_key}"),
    );
    cases.push((listener, client, Some("carol")));
    let (listener, client) = ss("2022-blake3-chacha8-poly1305", key32, "", key32);
    cases.push((listener, client, None));
    cases.push((
        format!("{{name: in, type: vmess, listen: 127.0.0.1, port: {port}, users: [{{username: dave, uuid: {UUID}, alterId: 0}}]}}"),
        format!("{{name: out, type: vmess, server: 127.0.0.1, port: {port}, uuid: {UUID}, alterId: 0, cipher: auto, udp: true}}"),
        Some("dave"),
    ));
    cases.push((
        format!("{{name: in, type: vmess, listen: 127.0.0.1, port: {port}, ws-path: /ws, users: [{{uuid: {UUID}, alterId: 0}}]}}"),
        format!("{{name: out, type: vmess, server: 127.0.0.1, port: {port}, uuid: {UUID}, alterId: 0, cipher: aes-128-gcm, udp: true, network: ws, ws-opts: {{path: /ws}}}}"),
        None,
    ));
    cases.push((
        format!("{{name: in, type: vless, listen: 127.0.0.1, port: {port}, allow-insecure: true, users: [{{username: erin, uuid: {UUID}}}]}}"),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, udp: true}}"),
        Some("erin"),
    ));
    cases.push((
        format!("{{name: in, type: vless, listen: 127.0.0.1, port: {port}, allow-insecure: true, grpc-service-name: gun, users: [{{uuid: {UUID}}}]}}"),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, udp: true, network: grpc, grpc-opts: {{grpc-service-name: gun}}}}"),
        None,
    ));
    cases.push((
        format!("{{name: in, type: vless, listen: 127.0.0.1, port: {port}, decryption: 'mlkem768x25519plus.native.600s.{VLESS_X25519_PRIVATE}.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}}}]}}"),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, udp: true, encryption: 'mlkem768x25519plus.native.0rtt.{VLESS_X25519_PUBLIC}.{VLESS_MLKEM_CLIENT}'}}"),
        Some("erin"),
    ));
    cases.push((
        format!("{{name: in, type: vless, listen: 127.0.0.1, port: {port}, decryption: 'mlkem768x25519plus.xorpub.600s.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]}}"),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, flow: xtls-rprx-vision, udp: true, encryption: 'mlkem768x25519plus.xorpub.0rtt.{VLESS_MLKEM_CLIENT}'}}"),
        Some("erin"),
    ));
    cases.push((
        format!("{{name: in, type: vless, listen: 127.0.0.1, port: {port}, ws-path: /vd, decryption: 'mlkem768x25519plus.random.600s.{VLESS_X25519_PRIVATE}', users: [{{uuid: {UUID}}}]}}"),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, udp: true, network: ws, ws-opts: {{path: /vd}}, encryption: 'mlkem768x25519plus.random.0rtt.{VLESS_X25519_PUBLIC}'}}"),
        None,
    ));
    let tuic = format!(
        "name: out, type: tuic, server: 127.0.0.1, port: {port}, skip-cert-verify: true, udp: true"
    );
    for mode in ["native", "quic"] {
        cases.push((
            format!("{{name: in, type: tuic, listen: 127.0.0.1, port: {port}, users: {{{UUID}: secret}}}}"),
            format!("{{{tuic}, uuid: {UUID}, password: secret, udp-relay-mode: {mode}}}"),
            Some(UUID),
        ));
    }
    cases.push((
        format!("{{name: in, type: tuic, listen: 127.0.0.1, port: {port}, token: [secret]}}"),
        format!("{{{tuic}, token: secret}}"),
        None,
    ));
    let hy2 = format!(
        "name: out, type: hysteria2, server: 127.0.0.1, port: {port}, password: secret, skip-cert-verify: true"
    );
    for obfs in ["", ", obfs: salamander, obfs-password: salt"] {
        cases.push((
            format!("{{name: in, type: hysteria2, listen: 127.0.0.1, port: {port}, users: {{alice: secret}}{obfs}}}"),
            format!("{{{hy2}{obfs}}}"),
            Some("alice"),
        ));
    }
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    cases.push((
        format!(
            "{{name: in, type: anytls, listen: 127.0.0.1, port: {port}, users: {{alice: secret}}, certificate: {:?}, private-key: {:?}}}",
            made.cert.pem(),
            made.signing_key.serialize_pem()
        ),
        format!("{{name: out, type: anytls, server: 127.0.0.1, port: {port}, password: secret, skip-cert-verify: true, udp: true}}"),
        Some("alice"),
    ));
    cases.push((
        format!(
            "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, certificate: {:?}, private-key: {:?}, users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]}}",
            made.cert.pem(),
            made.signing_key.serialize_pem()
        ),
        format!("{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, flow: xtls-rprx-vision, tls: true, skip-cert-verify: true, udp: true}}"),
        Some("erin"),
    ));
    for method in ["AEAD_AES_128_GCM", "AES-256-GCM", "CHACHA20"] {
        cases.push((
            format!(
                "{{name: in, type: trojan, listen: 127.0.0.1, port: {port}, certificate: {:?}, private-key: {:?}, users: [{{username: frank, password: secret}}], ss-option: {{enabled: true, method: {method}, password: ss-pw}}}}",
                made.cert.pem(),
                made.signing_key.serialize_pem()
            ),
            format!(
                "{{name: out, type: trojan, server: 127.0.0.1, port: {port}, password: secret, sni: localhost, skip-cert-verify: true, udp: true, ss-opts: {{enabled: true, method: {method}, password: ss-pw}}}}"
            ),
            Some("frank"),
        ));
    }
    cases.push((
        format!("{{name: in, type: snell, listen: 127.0.0.1, port: {port}, psk: secret, version: 4, udp: true}}"),
        format!("{{name: out, type: snell, server: 127.0.0.1, port: {port}, psk: secret, version: 4, udp: true}}"),
        None,
    ));
    for mode in ["http", "tls"] {
        cases.push((
            format!(
                "{{name: in, type: snell, listen: 127.0.0.1, port: {port}, psk: secret, version: 4, udp: true, obfs-opts: {{mode: {mode}}}}}"
            ),
            format!(
                "{{name: out, type: snell, server: 127.0.0.1, port: {port}, psk: secret, version: 4, udp: true, obfs-opts: {{mode: {mode}, host: example.com}}}}"
            ),
            None,
        ));
    }
    for mode in ["default", "unshaped"] {
        cases.push((
            format!(
                "{{name: in, type: snell, listen: 127.0.0.1, port: {port}, psk: 0123456789abcdef, version: 6, mode: {mode}, udp: true}}"
            ),
            format!(
                "{{name: out, type: snell, server: 127.0.0.1, port: {port}, psk: 0123456789abcdef, version: 6, mode: {mode}, userkey: grace, udp: true}}"
            ),
            Some("grace"),
        ));
    }
    cases.push((
        format!("{{name: in, type: mieru, listen: 127.0.0.1, port: {port}, transport: TCP, users: {{alice: secret}}}}"),
        format!("{{name: out, type: mieru, server: 127.0.0.1, port: {port}, transport: TCP, username: alice, password: secret, udp: true}}"),
        Some("alice"),
    ));
    cases.push((
        format!("{{name: in, type: mieru, listen: 127.0.0.1, port: {port}, transport: TCP, users: {{alice: secret}}, traffic-pattern: \"EAESBAgBEAE=\", user-hint-is-mandatory: true, tcp-idle-timeout: 120}}"),
        format!("{{name: out, type: mieru, server: 127.0.0.1, port: {port}, transport: TCP, username: alice, password: secret, traffic-pattern: \"EAESBAgBEAE=\", handshake-mode: HANDSHAKE_NO_WAIT, udp: true}}"),
        Some("alice"),
    ));
    cases.push((
        format!("{{name: in, type: mieru, listen: 127.0.0.1, port: {port}, transport: UDP, users: {{bob: secret}}}}"),
        format!("{{name: out, type: mieru, server: 127.0.0.1, port: {port}, transport: UDP, username: bob, password: secret, udp: true}}"),
        Some("bob"),
    ));
    cases
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protocol_listeners_serve_concord_clients_over_tcp_and_udp() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    for (listener, client, user) in protocol_cases(port_to_bind_later()) {
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            serves_a_concord_client(&listener, &client, [user, user], tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadow_tls_listeners_serve_concord_clients_past_a_real_handshake() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let (decoy, _, _) = tls13_echo().await;
    let port = port_to_bind_later();
    let handshake = format!("handshake: {{dest: '{decoy}', proxy: DIRECT}}");
    let v3 = format!(
        "shadow-tls: {{enable: true, version: 3, users: [{{name: sam, password: one}}], {handshake}}}"
    );
    let decoy_tls = "sni: inner.test, servername: inner.test, skip-cert-verify: true";
    let cases = [
        (
            format!(
                "{{name: in, type: trojan, listen: 127.0.0.1, port: {port}, users: [{{username: tina, password: secret}}], {v3}}}"
            ),
            format!(
                "{{name: out, type: trojan, server: 127.0.0.1, port: {port}, password: secret, {decoy_tls}, udp: true, shadow-tls-opts: {{password: one, version: 3}}}}"
            ),
            [Some("tina"); 2],
        ),
        (
            format!(
                "{{name: in, type: shadowsocks, listen: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: secret, {v3}}}"
            ),
            format!(
                "{{name: out, type: ss, server: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: secret, udp: true, plugin: shadow-tls, plugin-opts: {{host: inner.test, password: one, version: 3, skip-cert-verify: true}}}}"
            ),
            // The listener's UDP socket has no ShadowTLS in front, so no user signs it.
            [Some("sam"), None],
        ),
        (
            format!(
                "{{name: in, type: vmess, listen: 127.0.0.1, port: {port}, ws-path: /ws, users: [{{uuid: {UUID}, alterId: 0}}], shadow-tls: {{enable: true, version: 2, password: pw, {handshake}}}}}"
            ),
            format!(
                "{{name: out, type: vmess, server: 127.0.0.1, port: {port}, uuid: {UUID}, alterId: 0, cipher: auto, udp: true, tls: true, {decoy_tls}, network: ws, ws-opts: {{path: /ws}}, shadow-tls-opts: {{password: pw, version: 2}}}}"
            ),
            [None; 2],
        ),
    ];
    for (listener, client, users) in cases {
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            serves_a_concord_client(&listener, &client, users, tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shadow_tls_handshake_that_comes_back_to_its_listener_goes_no_further() {
    let port = port_to_bind_later();
    let rig = Rig::new();
    rig.apply(&format!(
        "listeners:\n  - {{name: in, type: trojan, listen: 127.0.0.1, port: {port}, users: [{{username: tina, password: secret}}], shadow-tls: {{enable: true, version: 3, users: [{{name: sam, password: one}}], handshake: {{dest: '127.0.0.1:{port}', proxy: DIRECT}}}}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let hello = client_hello("loop.test");
    let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    stranger.write_all(&hello).await.unwrap();
    let mut rest = Vec::new();
    let _ = timeout(Duration::from_secs(10), stranger.read_to_end(&mut rest))
        .await
        .expect("the stranger is still held");
    let (up, _) = rig.engine.traffic_total(false);
    let hello = i64::try_from(hello.len()).unwrap();
    assert!(up <= 2 * hello, "the hello went round {} times", up / hello);
    rig.engine.shutdown().await;
}

fn client_hello(sni: &str) -> Vec<u8> {
    let name = sni.as_bytes();
    let u16_of = |n: usize| u16::try_from(n).unwrap().to_be_bytes();
    let mut extension = vec![0, 0];
    extension.extend(u16_of(name.len() + 5));
    extension.extend(u16_of(name.len() + 3));
    extension.push(0);
    extension.extend(u16_of(name.len()));
    extension.extend(name);
    let mut body = vec![3, 3];
    body.extend([7; 32]);
    body.push(32);
    body.extend([9; 32]);
    body.extend([0, 2, 0x13, 0x01, 1, 0]);
    body.extend(u16_of(extension.len()));
    body.extend(extension);
    let mut record = vec![22, 3, 1];
    record.extend(u16_of(body.len() + 4));
    record.push(1);
    record.extend(&u32::try_from(body.len()).unwrap().to_be_bytes()[1..]);
    record.extend(body);
    record
}

/// `users` are the users of the TCP flows, then of the UDP ones.
async fn serves_a_concord_client(
    listener: &str,
    client: &str,
    users: [Option<&str>; 2],
    tcp: std::net::SocketAddr,
    udp: std::net::SocketAddr,
) {
    serves_in_a_profile("", listener, client, users, tcp, udp).await;
}

async fn serves_in_a_profile(
    head: &str,
    listener: &str,
    client: &str,
    users: [Option<&str>; 2],
    tcp: std::net::SocketAddr,
    udp: std::net::SocketAddr,
) {
    let rig = Rig::new();
    rig.apply(&format!(
        "{head}proxies:\n  - {client}\nlisteners:\n  - {listener}\nrules:\n  - IN-NAME,in,DIRECT\n  - MATCH,out\n"
    ))
    .await
    .unwrap_or_else(|err| panic!("{listener}: {err:?}"));
    rig.engine.start_listeners().await;

    let mut stream = socks_connect(rig.mixed, tcp).await.unwrap();
    round_trip(&mut stream).await;
    let session = associate(rig.mixed).await;
    assert!(session.echoes(udp).await, "{listener}: no UDP echo");

    let served = rig
        .engine
        .connections()
        .into_iter()
        .filter(|record| &*record.meta.inbound.name == "in")
        .collect::<Vec<_>>();
    assert!(!served.is_empty(), "{listener}: nothing came in");
    assert!(
        served.iter().all(|record| {
            let user = match record.meta.network {
                concord_common::Network::Tcp => users[0],
                concord_common::Network::Udp => users[1],
            };
            record.meta.inbound.user.as_deref() == user
        }),
        "{listener}: wrong user"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_quic_listener_whose_obfuscation_changes_serves_the_new_key_after_a_reload() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::ERROR)
        .with_test_writer()
        .try_init();
    let tcp = tcp_echo().await;
    let port = port_to_bind_later();
    let rig = Rig::new();
    let profile = |salt: &str| {
        format!(
            "proxies:\n  - {{name: out, type: hysteria2, server: 127.0.0.1, port: {port}, password: secret, skip-cert-verify: true, obfs: salamander, obfs-password: {salt}}}\nlisteners:\n  - {{name: in, type: hysteria2, listen: 127.0.0.1, port: {port}, users: {{alice: secret}}, obfs: salamander, obfs-password: {salt}}}\nrules:\n  - IN-NAME,in,DIRECT\n  - MATCH,out\n"
        )
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        rig.apply(&profile("first")).await.unwrap();
        rig.engine.start_listeners().await;
        let open = echoed(&rig, tcp)
            .await
            .unwrap_or_else(|err| panic!("before the reload: {err}\n{}", flows(&rig)));

        rig.apply(&profile("second")).await.unwrap();
        echoed(&rig, tcp)
            .await
            .unwrap_or_else(|err| panic!("after the reload: {err}\n{}", flows(&rig)));
        drop(open);
    })
    .await
    .expect("the reloaded listener serves the new key");
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_manual_memory_release_leaves_a_pooled_stream_in_use_open() {
    let tcp = tcp_echo().await;
    let (listener, client, _) = protocol_cases(port_to_bind_later())
        .into_iter()
        .find(|(listener, ..)| listener.contains("type: anytls"))
        .unwrap();
    let rig = Rig::new();
    rig.apply(&format!(
        "proxies:\n  - {client}\nlisteners:\n  - {listener}\nrules:\n  - IN-NAME,in,DIRECT\n  - MATCH,out\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = echoed(&rig, tcp)
        .await
        .unwrap_or_else(|err| panic!("before the release: {err}\n{}", flows(&rig)));

    rig.engine.release_memory();
    round_trip(&mut stream).await;
    rig.engine.shutdown().await;
}

async fn echoed(rig: &Rig, target: SocketAddr) -> std::io::Result<TcpStream> {
    let mut stream = socks_connect(rig.mixed, target).await?;
    stream.write_all(b"ping").await?;
    let mut buf = [0u8; 4];
    timeout(PATIENCE, stream.read_exact(&mut buf))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    if &buf != b"ping" {
        return Err(std::io::Error::other(format!("echoed {buf:?}")));
    }
    Ok(stream)
}

/// Every flow the rig has listed, a failed dial among them, and how each ended.
fn flows(rig: &Rig) -> String {
    lock(&rig.events.seen)
        .iter()
        .filter_map(|event| match event {
            CoreEvent::Request(record) => Some(format!(
                "{} -> {:?}: dial {:?}, end {:?}",
                record.meta.inbound.name,
                record.chains,
                record.failure.get(),
                record.end(),
            )),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A TLS 1.3 echo server, so that a Vision flow to it hands both directions to the socket,
/// and the records it read and wrote.
async fn tls13_echo() -> (
    SocketAddr,
    rustls_pki_types::CertificateDer<'static>,
    concord_test_support::tap::Seen,
) {
    let made = rcgen::generate_simple_self_signed(vec!["inner.test".to_owned()]).unwrap();
    let key = rustls_pki_types::PrivateKeyDer::try_from(made.signing_key.serialize_der()).unwrap();
    let config = tokio_rustls::rustls::ServerConfig::builder_with_protocol_versions(&[
        &tokio_rustls::rustls::version::TLS13,
    ])
    .with_no_client_auth()
    .with_single_cert(vec![made.cert.der().clone()], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = concord_test_support::tap::Seen::default();
    let kept = seen.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let stream = concord_test_support::tap::Recorded::new(stream, &kept);
            tokio::spawn(async move {
                let Ok(stream) = acceptor.accept(stream).await else {
                    return;
                };
                let (mut read, mut write) = tokio::io::split(stream);
                let _ = tokio::io::copy(&mut read, &mut write).await;
                let _ = write.shutdown().await;
            });
        }
    });
    (addr, made.cert.der().clone(), seen)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vision_listener_carries_an_inner_tls13_connection_both_ways() {
    let (echo, inner, echoed) = tls13_echo().await;
    let port = port_to_bind_later();
    let (relay, outer) =
        concord_test_support::tap::tap(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await;
    let relay = relay.port();
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let rig = Rig::new();
    rig.apply(&format!(
        "proxies:\n  - {{name: out, type: vless, server: 127.0.0.1, port: {relay}, uuid: {UUID}, flow: xtls-rprx-vision, tls: true, skip-cert-verify: true}}\nlisteners:\n  - {{name: in, type: vless, listen: 127.0.0.1, port: {port}, certificate: {:?}, private-key: {:?}, users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]}}\nrules:\n  - IN-NAME,in,DIRECT\n  - MATCH,out\n",
        made.cert.pem(),
        made.signing_key.serialize_pem()
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let stream = socks_connect(rig.mixed, echo).await.unwrap();
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots.add(inner).unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(
        tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let name = rustls_pki_types::ServerName::try_from("inner.test").unwrap();
    let secured = timeout(Duration::from_secs(10), tls.connect(name, stream))
        .await
        .expect("the inner handshake stalled")
        .unwrap();
    let (mut read, mut write) = tokio::io::split(secured);
    let sent: Vec<u8> = (0..1u32 << 20).map(|i| (i % 251) as u8).collect();
    let sending = {
        let sent = sent.clone();
        tokio::spawn(async move {
            write.write_all(&sent).await.unwrap();
            write.flush().await.unwrap();
            write
        })
    };
    let mut got = vec![0u8; sent.len()];
    timeout(Duration::from_secs(20), read.read_exact(&mut got))
        .await
        .expect("the echo stalled")
        .unwrap();
    assert!(got == sent, "the echo differs from what was sent");
    drop(sending.await.unwrap());
    let middle = |bytes: Vec<u8>| bytes[bytes.len() / 2..][..1024].to_vec();
    assert!(
        concord_test_support::tap::carries(&outer.read(), &middle(echoed.read())),
        "the client's inner records were not sent to the socket as they are"
    );
    assert!(
        concord_test_support::tap::carries(&outer.written(), &middle(echoed.written())),
        "the server's inner records were not sent to the socket as they are"
    );
    let served = rig
        .engine
        .connections()
        .into_iter()
        .filter(|record| &*record.meta.inbound.name == "in")
        .collect::<Vec<_>>();
    assert!(
        served
            .iter()
            .any(|record| record.meta.inbound.user.as_deref() == Some("erin"))
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trojan_ss_option_runs_without_tls() {
    use aws_lc_rs::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    use aws_lc_rs::hkdf::{HKDF_SHA1_FOR_LEGACY_USE_ONLY, KeyType, Salt};
    use md5::Md5;
    use sha2::{Digest, Sha224};

    struct KeyLen(usize);
    impl KeyType for KeyLen {
        fn len(&self) -> usize {
            self.0
        }
    }
    fn ss_subkey(password: &[u8], salt: &[u8]) -> LessSafeKey {
        // EVP_BytesToKey(MD5) for 16-byte AES-128-GCM master key = MD5(password).
        let master = Md5::digest(password);
        let prk = Salt::new(HKDF_SHA1_FOR_LEGACY_USE_ONLY, salt).extract(&master);
        let mut sub = [0u8; 16];
        prk.expand(&[b"ss-subkey"], KeyLen(16))
            .unwrap()
            .fill(&mut sub)
            .unwrap();
        LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &sub).unwrap())
    }
    fn seal_chunk(key: &LessSafeKey, counter: &mut u64, plain: &[u8]) -> Vec<u8> {
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[..8].copy_from_slice(&counter.to_le_bytes());
        *counter += 1;
        let mut buf = plain.to_vec();
        key.seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::empty(),
            &mut buf,
        )
        .unwrap();
        buf
    }
    fn open_chunk(key: &LessSafeKey, counter: &mut u64, sealed: &mut [u8]) -> Vec<u8> {
        let mut nonce_bytes = [0u8; 12];
        nonce_bytes[..8].copy_from_slice(&counter.to_le_bytes());
        *counter += 1;
        key.open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::empty(),
            sealed,
        )
        .unwrap()
        .to_vec()
    }

    let tcp = tcp_echo().await;
    let port = port_to_bind_later();
    let yaml = format!(
        "listeners:\n  - {{name: in, type: trojan, listen: 127.0.0.1, port: {port}, users: [{{username: frank, password: secret}}], ss-option: {{enabled: true, method: AES-128-GCM, password: ss-pw}}}}\nrules:\n  - MATCH,DIRECT\n"
    );
    let rig = Rig::new();
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;

    // 1) Plaintext / wrong-key probe must be rejected immediately while client stays open.
    let mut bad = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    bad.write_all(&[0x55u8; 64]).await.unwrap();
    let mut probe_resp = [0u8; 16];
    let probe_res =
        tokio::time::timeout(std::time::Duration::from_secs(5), bad.read(&mut probe_resp))
            .await
            .expect("wrong-key probe hung");
    assert!(
        matches!(probe_res, Ok(0))
            || matches!(probe_res, Err(ref e) if e.kind() == std::io::ErrorKind::ConnectionReset),
        "expected immediate rejection for bad AEAD probe, got {probe_res:?}"
    );
    drop(bad);

    // 2) Real AES-128-GCM ss-option without TLS carries Trojan request and echo round-trip.
    let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let digest = Sha224::digest(b"secret");
    let mut plain = Vec::new();
    for byte in digest {
        plain.extend_from_slice(format!("{byte:02x}").as_bytes());
    }
    plain.extend_from_slice(b"\r\n");
    plain.push(1);
    let std::net::IpAddr::V4(ip) = tcp.ip() else {
        panic!("expected ipv4 echo address");
    };
    plain.push(1);
    plain.extend_from_slice(&ip.octets());
    plain.extend_from_slice(&tcp.port().to_be_bytes());
    plain.extend_from_slice(b"\r\naead-ss-option");

    let client_salt = [0x42u8; 16];
    let enc_key = ss_subkey(b"ss-pw", &client_salt);
    let mut enc_n = 0u64;
    let mut wire = client_salt.to_vec();
    wire.extend_from_slice(&seal_chunk(
        &enc_key,
        &mut enc_n,
        &(plain.len() as u16).to_be_bytes(),
    ));
    wire.extend_from_slice(&seal_chunk(&enc_key, &mut enc_n, &plain));
    conn.write_all(&wire).await.unwrap();

    let mut srv_salt = [0u8; 16];
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        conn.read_exact(&mut srv_salt),
    )
    .await
    .expect("no-TLS AEAD ss-option salt timed out")
    .unwrap();
    let dec_key = ss_subkey(b"ss-pw", &srv_salt);
    let mut dec_n = 0u64;
    let mut len_buf = [0u8; 18];
    conn.read_exact(&mut len_buf).await.unwrap();
    let len_plain = open_chunk(&dec_key, &mut dec_n, &mut len_buf);
    let payload_len = usize::from(u16::from_be_bytes([len_plain[0], len_plain[1]]));
    let mut body_buf = vec![0u8; payload_len + 16];
    conn.read_exact(&mut body_buf).await.unwrap();
    let got = open_chunk(&dec_key, &mut dec_n, &mut body_buf);
    assert_eq!(got, b"aead-ss-option");

    let served = rig
        .engine
        .connections()
        .into_iter()
        .filter(|record| &*record.meta.inbound.name == "in")
        .collect::<Vec<_>>();
    assert!(
        served
            .iter()
            .any(|record| record.meta.inbound.user.as_deref() == Some("frank"))
    );
    drop(conn);
    rig.engine.shutdown().await;
}
async fn realm_http(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: &[u8],
) -> (u16, String) {
    let mut conn = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    conn.write_all(req.as_bytes()).await.unwrap();
    conn.write_all(body).await.unwrap();
    let mut resp = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        conn.read_to_end(&mut resp),
    )
    .await
    .unwrap()
    .unwrap();
    let text = String::from_utf8_lossy(&resp).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    (status, body.to_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hysteria2_realm_listener_serves_register_and_deregister() {
    let port = port_to_bind_later();
    let yaml_for = |token: &str| {
        format!(
            "listeners:\n  - {{name: rm, type: hysteria2-realm, listen: 127.0.0.1, port: {port}, token: {token}}}\nrules:\n  - MATCH,DIRECT\n"
        )
    };
    let rig = Rig::new();
    rig.apply(&yaml_for("realm-tok")).await.unwrap();
    rig.engine.start_listeners().await;

    let (status, body) = realm_http(
        port,
        "POST",
        "/v1/edge1",
        "realm-tok",
        br#"{"addresses":["203.0.113.20:4433"]}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let reg: serde_json::Value = serde_json::from_str(&body).unwrap();
    let sid = reg["session_id"].as_str().unwrap().to_owned();

    let mut sse = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let sse_req = format!(
        "GET /v1/edge1/events HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {sid}\r\n\r\n"
    );
    sse.write_all(sse_req.as_bytes()).await.unwrap();
    let mut sse_buf = [0u8; 512];
    let n = tokio::time::timeout(std::time::Duration::from_secs(5), sse.read(&mut sse_buf))
        .await
        .unwrap()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&sse_buf[..n]).starts_with("HTTP/1.1 200 OK"),
        "{}",
        String::from_utf8_lossy(&sse_buf[..n])
    );

    rig.apply(&yaml_for("realm-tok")).await.unwrap();
    let (hb_status, hb_body) = realm_http(port, "POST", "/v1/edge1/heartbeat", &sid, b"").await;
    assert_eq!(hb_status, 200, "{hb_body}");

    let nonce = "0123456789abcdef0123456789abcdef";
    let obfs = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let connect_body =
        format!(r#"{{"addresses":["198.51.100.5:5555"],"nonce":"{nonce}","obfs":"{obfs}"}}"#);
    let connect_task = tokio::spawn(async move {
        realm_http(
            port,
            "POST",
            "/v1/edge1/connect",
            "realm-tok",
            connect_body.as_bytes(),
        )
        .await
    });
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !seen.contains("event: punch") {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let n = tokio::time::timeout(left, sse.read(&mut sse_buf))
            .await
            .expect("SSE punch event did not arrive after unchanged apply")
            .unwrap();
        assert!(n > 0, "SSE stream closed during unchanged apply");
        seen.push_str(&String::from_utf8_lossy(&sse_buf[..n]));
    }
    let (resp_status, _) = realm_http(
        port,
        "POST",
        &format!("/v1/edge1/connects/{nonce}"),
        &sid,
        br#"{"addresses":["203.0.113.21:4433"]}"#,
    )
    .await;
    assert_eq!(resp_status, 204);
    let (conn_status, conn_body) = connect_task.await.unwrap();
    assert_eq!(conn_status, 200, "{conn_body}");
    assert!(conn_body.contains("203.0.113.21:4433"), "{conn_body}");

    rig.apply(&yaml_for("realm-tok-2")).await.unwrap();
    let connect_body2 =
        format!(r#"{{"addresses":["198.51.100.5:5555"],"nonce":"{nonce}","obfs":"{obfs}"}}"#);
    let (after_status, after_body) = realm_http(
        port,
        "POST",
        "/v1/edge1/connect",
        "realm-tok-2",
        connect_body2.as_bytes(),
    )
    .await;
    assert_eq!(after_status, 404, "{after_body}");

    drop(sse);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hysteria2_realm_opts_and_gecko_round_trip() {
    const COOKIE: u32 = 0x2112_A442;
    let stun_sock = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let stun_addr = stun_sock.local_addr().unwrap();
    let stun_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = stun_sock.recv_from(&mut buf).await {
            if n < 20 || buf.get(0..2) != Some(&[0x00, 0x01]) {
                continue;
            }
            if buf.get(4..8) != Some(&COOKIE.to_be_bytes()) {
                continue;
            }
            let std::net::SocketAddr::V4(v4) = from else {
                continue;
            };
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
            let _ = stun_sock.send_to(&reply, from).await;
        }
    });

    let tcp = tcp_echo().await;
    let realm_port = port_to_bind_later();
    let hy2_port = port_to_bind_later();
    let rig = Rig::new();
    let yaml = format!(
        "proxies:\n\
         \x20 - name: hy2-out\n\
         \x20   type: hysteria2\n\
         \x20   server: 127.0.0.1\n\
         \x20   port: 1\n\
         \x20   password: secret\n\
         \x20   sni: localhost\n\
         \x20   skip-cert-verify: true\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gecko-pw\n\
         \x20   obfs-min-packet-size: 600\n\
         \x20   obfs-max-packet-size: 1100\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: http://127.0.0.1:{realm_port}\n\
         \x20     token: realm-tok\n\
         \x20     realm-id: e2e-realm\n\
         \x20     stun-servers: [\"{stun_addr}\"]\n\
         listeners:\n\
         \x20 - name: rm\n\
         \x20   type: hysteria2-realm\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {realm_port}\n\
         \x20   token: realm-tok\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: gecko-pw\n\
         \x20   obfs-min-packet-size: 600\n\
         \x20   obfs-max-packet-size: 1100\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: http://127.0.0.1:{realm_port}\n\
         \x20     token: realm-tok\n\
         \x20     realm-id: e2e-realm\n\
         \x20     stun-servers: [\"{stun_addr}\"]\n\
         \x20     proxy: DIRECT\n\
         rules:\n\
         \x20 - IN-NAME,hy2-in,DIRECT\n\
         \x20 - MATCH,hy2-out\n"
    );
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;
    // Wait until hy2-in has registered and opened its SSE stream on rm.
    let probe_body = concat!(
        r#"{"addresses":["198.51.100.9:1"],"#,
        r#""nonce":"0123456789abcdef0123456789abcdef","#,
        r#""obfs":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#
    );
    let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (status, _) = realm_http(
            realm_port,
            "POST",
            "/v1/e2e-realm/connect",
            "realm-tok",
            probe_body.as_bytes(),
        )
        .await;
        if status == 200 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < ready_deadline,
            "hy2-in did not register and open SSE on realm (last status {status})"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let mut stream = socks_connect(rig.mixed, tcp).await.unwrap();
    stream.write_all(b"realm-gecko-ok").await.unwrap();
    let mut got = [0u8; 14];
    timeout(Duration::from_secs(10), stream.read_exact(&mut got))
        .await
        .expect("realm+gecko TCP echo timed out")
        .unwrap();
    assert_eq!(&got, b"realm-gecko-ok");
    drop(stream);
    stun_task.abort();
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hysteria2_realm_reload_releases_port_with_unreachable_realm_and_inflight_punch() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::watch;

    const COOKIE: u32 = 0x2112_A442;
    let stun_sock = tokio::net::UdpSocket::bind(("127.0.0.1", 0)).await.unwrap();
    let stun_addr = stun_sock.local_addr().unwrap();
    // Answer the first STUN probe so registration succeeds, then blackhole STUN while
    // the mock realm hangs on POST /connects and DELETE deregister.
    let stun_blackhole = Arc::new(AtomicBool::new(false));
    let stun_flag = stun_blackhole.clone();
    let (punch_in_flight_tx, mut punch_in_flight_rx) = watch::channel(false);
    let punch_in_stun_tx = punch_in_flight_tx.clone();
    let stun_task = tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((n, from)) = stun_sock.recv_from(&mut buf).await {
            if stun_flag.load(Ordering::SeqCst) {
                punch_in_stun_tx.send_replace(true);
                continue;
            }
            if n < 20 || buf.get(0..2) != Some(&[0x00, 0x01]) {
                continue;
            }
            let std::net::SocketAddr::V4(v4) = from else {
                continue;
            };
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
            let _ = stun_sock.send_to(&reply, from).await;
        }
    });

    // Mock realm server: lets register + SSE succeed, pushes a punch event immediately,
    // then blackholes all subsequent HTTP requests (connects & DELETE deregister).
    let realm_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let realm_port = realm_listener.local_addr().unwrap().port();
    let (punch_sent_tx, mut punch_sent_rx) = watch::channel(false);
    let stun_flag_srv = stun_blackhole.clone();
    let realm_task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((mut conn, _)) = realm_listener.accept().await {
            let mut req_buf = vec![0u8; 2048];
            let Ok(Ok(n)) = timeout(Duration::from_secs(2), conn.read(&mut req_buf)).await else {
                continue;
            };
            let req = String::from_utf8_lossy(&req_buf[..n]);
            if req.starts_with("POST /v1/reload-realm HTTP/") {
                let body = r#"{"session_id":"sid-reload","ttl":60}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(resp.as_bytes()).await;
                let _ = conn.shutdown().await;
            } else if req.starts_with("GET /v1/reload-realm/events HTTP/") {
                // Switch STUN to blackhole before triggering punch so handle_punch stalls on POST /connects.
                stun_flag_srv.store(true, Ordering::SeqCst);
                let event = concat!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n",
                    "event: punch\n",
                    r#"data: {"addresses":["198.51.100.77:9999"],"nonce":"0123456789abcdef0123456789abcdef","obfs":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"}"#,
                    "\n\n"
                );
                let _ = conn.write_all(event.as_bytes()).await;
                punch_sent_tx.send_replace(true);
                held.push(conn);
            } else {
                if req.starts_with("POST /v1/reload-realm/connects/") {
                    punch_in_flight_tx.send_replace(true);
                }
                // Hang connects / DELETE requests to simulate an unreachable/stalled realm.
                held.push(conn);
            }
        }
    });

    let tcp = tcp_echo().await;
    let hy2_port = port_to_bind_later();
    let rig = Rig::new();
    let first_yaml = format!(
        "listeners:\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   obfs: salamander\n\
         \x20   obfs-password: old-pw\n\
         \x20   realm-opts:\n\
         \x20     enable: true\n\
         \x20     server-url: http://127.0.0.1:{realm_port}\n\
         \x20     token: tok\n\
         \x20     realm-id: reload-realm\n\
         \x20     stun-servers: [\"{stun_addr}\"]\n\
         \x20     proxy: DIRECT\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n"
    );
    rig.apply(&first_yaml).await.unwrap();
    rig.engine.start_listeners().await;
    timeout(Duration::from_secs(5), punch_sent_rx.wait_for(|&sent| sent))
        .await
        .expect("mock realm did not receive SSE and push punch event")
        .unwrap();
    timeout(
        Duration::from_secs(5),
        punch_in_flight_rx.wait_for(|&seen| seen),
    )
    .await
    .expect("handle_punch did not enter STUN/POST")
    .unwrap();

    // Reload changing obfs to gecko (changes socket_key -> forces rebind on same port)
    // while realm is hung on POST /connects and DELETE deregister.
    let second_yaml = format!(
        "proxies:\n\
         \x20 - name: hy2-out\n\
         \x20   type: hysteria2\n\
         \x20   server: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   password: secret\n\
         \x20   sni: localhost\n\
         \x20   skip-cert-verify: true\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: new-gecko-pw\n\
         listeners:\n\
         \x20 - name: hy2-in\n\
         \x20   type: hysteria2\n\
         \x20   listen: 127.0.0.1\n\
         \x20   port: {hy2_port}\n\
         \x20   users:\n\
         \x20     alice: secret\n\
         \x20   obfs: gecko\n\
         \x20   obfs-password: new-gecko-pw\n\
         rules:\n\
         \x20 - IN-NAME,hy2-in,DIRECT\n\
         \x20 - MATCH,hy2-out\n"
    );
    let reload_start = std::time::Instant::now();
    timeout(Duration::from_secs(5), rig.apply(&second_yaml))
        .await
        .expect("reload must release and rebind port within 5 s")
        .unwrap();
    assert!(
        reload_start.elapsed() < Duration::from_secs(5),
        "reload took {:?}",
        reload_start.elapsed()
    );
    assert_eq!(rig.engine.faults(), []);

    let mut stream = socks_connect(rig.mixed, tcp).await.unwrap();
    stream.write_all(b"rebound-ok").await.unwrap();
    let mut got = [0u8; 10];
    timeout(Duration::from_secs(5), stream.read_exact(&mut got))
        .await
        .expect("reloaded hy2 listener did not serve traffic on same port")
        .unwrap();
    assert_eq!(&got, b"rebound-ok");

    drop(stream);
    realm_task.abort();
    stun_task.abort();
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jls_listeners_serve_concord_clients_and_fall_back_strangers() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;

    let fallback_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let fallback_addr = fallback_listener.local_addr().unwrap();
    let fallback_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = fallback_listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                if let Ok(n @ 1..) = s.read(&mut buf).await {
                    let reply = format!("FALLBACK:{n}:{}", String::from_utf8_lossy(&buf[..n]));
                    let _ = s.write_all(reply.as_bytes()).await;
                    let _ = s.shutdown().await;
                }
            });
        }
    });

    let port = port_to_bind_later();
    let jls_srv = format!(
        "jls-config: {{enable: true, dest: '{fallback_addr}', sni: jls.test, users: [{{username: jls-alice, password: jls-pw}}], proxy: DIRECT}}"
    );
    let client_opts = "servername: jls.test, sni: jls.test, client-fingerprint: chrome, jls-opts: {username: jls-alice, password: jls-pw}";

    let cases = [
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, users: [{{username: u-vless, uuid: {UUID}}}], {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, tls: true, udp: true, {client_opts}}}"
            ),
            [Some("u-vless"); 2],
        ),
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, users: [{{username: u-vision, uuid: {UUID}, flow: xtls-rprx-vision}}], {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, flow: xtls-rprx-vision, tls: true, udp: true, {client_opts}}}"
            ),
            [Some("u-vision"); 2],
        ),
        (
            format!(
                "{{name: in, type: vmess, listen: 127.0.0.1, port: {port}, users: [{{uuid: {UUID}, alterId: 0}}], {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: vmess, server: 127.0.0.1, port: {port}, uuid: {UUID}, alterId: 0, cipher: auto, tls: true, udp: true, {client_opts}}}"
            ),
            [None; 2],
        ),
        (
            format!(
                "{{name: in, type: trojan, listen: 127.0.0.1, port: {port}, users: [{{username: u-trojan, password: tpw}}], {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: trojan, server: 127.0.0.1, port: {port}, password: tpw, udp: true, {client_opts}}}"
            ),
            [Some("u-trojan"); 2],
        ),
        (
            format!(
                "{{name: in, type: anytls, listen: 127.0.0.1, port: {port}, users: {{u-anytls: apw}}, {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: anytls, server: 127.0.0.1, port: {port}, password: apw, udp: true, {client_opts}}}"
            ),
            [Some("u-anytls"); 2],
        ),
        (
            format!(
                "{{name: in, type: snell, listen: 127.0.0.1, port: {port}, psk: snell-psk, version: 4, udp: true, {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: snell, server: 127.0.0.1, port: {port}, psk: snell-psk, version: 4, udp: true, client-fingerprint: chrome, obfs-opts: {{mode: jls, host: jls.test, username: jls-alice, password: jls-pw}}}}"
            ),
            [Some("jls-alice"); 2],
        ),
        (
            format!(
                "{{name: in, type: shadowsocks, listen: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: ss-pw, {jls_srv}}}"
            ),
            format!(
                "{{name: out, type: ss, server: 127.0.0.1, port: {port}, cipher: aes-128-gcm, password: ss-pw, udp: true, client-fingerprint: chrome, plugin: jls, plugin-opts: {{host: jls.test, username: jls-alice, password: jls-pw}}}}"
            ),
            // Shadowsocks UDP has no JLS wrapper, so only TCP carries the JLS user.
            [Some("jls-alice"), None],
        ),
    ];
    for (listener, client, users) in cases {
        timeout(
            Duration::from_secs(30),
            serves_a_concord_client(&listener, &client, users, tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }

    // Stranger plaintext probe falls back transparently to `fallback_addr`.
    let rig = Rig::new();
    let yaml = format!(
        "listeners:\n\
         \x20 - {{name: in-jls, type: vless, listen: 127.0.0.1, port: {port}, users: [{{username: u, uuid: {UUID}}}], {jls_srv}}}\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n"
    );
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;
    assert_eq!(rig.engine.faults(), []);

    let mut stranger = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stranger.write_all(b"GET / HTTP/1.1\r\n\r\n").await.unwrap();
    stranger.shutdown().await.unwrap();
    let mut resp = Vec::new();
    timeout(Duration::from_secs(5), stranger.read_to_end(&mut resp))
        .await
        .expect("stranger fallback timed out")
        .unwrap();
    assert_eq!(resp, b"FALLBACK:18:GET / HTTP/1.1\r\n\r\n");

    fallback_task.abort();
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vless_decryption_vision_direct_and_restart_ticket_recovery() {
    let (echo, inner, echoed) = tls13_echo().await;
    let tcp = tcp_echo().await;
    let port = port_to_bind_later();
    let (relay, outer) =
        concord_test_support::tap::tap(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await;
    let relay = relay.port();

    let server_cfg = format!(
        "listeners:\n  - {{name: in, type: vless, listen: 127.0.0.1, port: {port}, decryption: 'mlkem768x25519plus.xorpub.600s.{VLESS_X25519_PRIVATE}.{VLESS_MLKEM_SEED}', users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]}}\nrules:\n  - MATCH,DIRECT\n"
    );
    let client_cfg = format!(
        "proxies:\n  - {{name: out, type: vless, server: 127.0.0.1, port: {relay}, uuid: {UUID}, flow: xtls-rprx-vision, encryption: 'mlkem768x25519plus.xorpub.0rtt.{VLESS_X25519_PUBLIC}.{VLESS_MLKEM_CLIENT}'}}\nrules:\n  - MATCH,out\n"
    );

    let server1 = Rig::new();
    server1.apply(&server_cfg).await.unwrap();
    server1.engine.start_listeners().await;
    let client = Rig::new();
    client.apply(&client_cfg).await.unwrap();
    client.engine.start_listeners().await;

    // 1) Vision directly over VLESS decryption (no outer TLS): inner TLS 1.3 goes direct.
    let stream = socks_connect(client.mixed, echo).await.unwrap();
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    roots.add(inner).unwrap();
    let tls = tokio_rustls::TlsConnector::from(Arc::new(
        tokio_rustls::rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let name = rustls_pki_types::ServerName::try_from("inner.test").unwrap();
    let secured = timeout(Duration::from_secs(10), tls.connect(name, stream))
        .await
        .expect("inner TLS over VLESS decryption + Vision stalled")
        .unwrap();
    let (mut read, mut write) = tokio::io::split(secured);
    let sent: Vec<u8> = (0..1u32 << 18).map(|i| (i % 251) as u8).collect();
    let sending = {
        let sent = sent.clone();
        tokio::spawn(async move {
            write.write_all(&sent).await.unwrap();
            write.flush().await.unwrap();
            write
        })
    };
    let mut got = vec![0u8; sent.len()];
    timeout(Duration::from_secs(20), read.read_exact(&mut got))
        .await
        .expect("inner TLS echo stalled")
        .unwrap();
    assert_eq!(got, sent, "inner TLS echo mismatch");
    drop(sending.await.unwrap());
    let middle = |bytes: Vec<u8>| bytes[bytes.len() / 2..][..1024].to_vec();
    assert!(
        concord_test_support::tap::carries(&outer.read(), &middle(echoed.read())),
        "client inner TLS records did not go direct over VLESS decryption"
    );
    assert!(
        concord_test_support::tap::carries(&outer.written(), &middle(echoed.written())),
        "server inner TLS records did not go direct over VLESS decryption"
    );

    // 2) Second connection exercises 0-RTT resumption against server1.
    let mut resumed = socks_connect(client.mixed, tcp).await.unwrap();
    round_trip(&mut resumed).await;
    drop(resumed);

    // 3) Restart server on the same port: old SessionStore is dropped; stale 0-RTT ticket
    // triggers expired-ticket noise, client invalidates it, and next dial recovers via 1-RTT.
    server1.engine.shutdown().await;
    let server2 = Rig::new();
    server2.apply(&server_cfg).await.unwrap();
    server2.engine.start_listeners().await;

    let stale = async {
        let mut s = socks_connect(client.mixed, tcp).await?;
        s.write_all(b"stale-0rtt").await?;
        let mut buf = [0u8; 10];
        s.read_exact(&mut buf).await
    }
    .await;
    assert!(
        stale.is_err(),
        "stale 0-RTT ticket should fail once after restart"
    );

    let mut recovered = socks_connect(client.mixed, tcp).await.unwrap();
    round_trip(&mut recovered).await;
    drop(recovered);

    client.engine.shutdown().await;
    server2.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ech_listeners_serve_concord_clients_with_retry_vision_and_mtls() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let port = port_to_bind_later();
    let made = rcgen::generate_simple_self_signed(vec![
        "localhost".to_owned(),
        "public.ech.test".to_owned(),
    ])
    .unwrap();
    let cert_pem = made.cert.pem();
    let key_pem = made.signing_key.serialize_pem();
    let (ech_cfg, ech_pem) = concord_test_support::ech::FIRST;
    let (stale_cfg, _) = concord_test_support::ech::SECOND;
    let tls_fields =
        format!("certificate: {cert_pem:?}, private-key: {key_pem:?}, ech-key: {ech_pem:?}");

    let cases = [
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls_fields}, users: [{{username: erin, uuid: {UUID}}}]}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, tls: true, servername: localhost, skip-cert-verify: true, udp: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
            ),
            [Some("erin"); 2],
        ),
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls_fields}, users: [{{username: erin, uuid: {UUID}, flow: xtls-rprx-vision}}]}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, flow: xtls-rprx-vision, tls: true, servername: localhost, skip-cert-verify: true, udp: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
            ),
            [Some("erin"); 2],
        ),
        (
            format!(
                "{{name: in, type: trojan, listen: 127.0.0.1, port: {port}, {tls_fields}, users: [{{username: frank, password: secret}}]}}"
            ),
            format!(
                "{{name: out, type: trojan, server: 127.0.0.1, port: {port}, password: secret, sni: localhost, skip-cert-verify: true, udp: true, ech-opts: {{enable: true, config: {stale_cfg:?}}}}}"
            ),
            [Some("frank"); 2],
        ),
        (
            format!(
                "{{name: in, type: vmess, listen: 127.0.0.1, port: {port}, {tls_fields}, users: [{{username: dave, uuid: {UUID}, alterId: 0}}]}}"
            ),
            format!(
                "{{name: out, type: vmess, server: 127.0.0.1, port: {port}, uuid: {UUID}, alterId: 0, cipher: auto, tls: true, servername: localhost, skip-cert-verify: true, udp: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
            ),
            [Some("dave"); 2],
        ),
        (
            format!(
                "{{name: in, type: anytls, listen: 127.0.0.1, port: {port}, {tls_fields}, users: {{alice: secret}}}}"
            ),
            format!(
                "{{name: out, type: anytls, server: 127.0.0.1, port: {port}, password: secret, sni: localhost, skip-cert-verify: true, udp: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
            ),
            [Some("alice"); 2],
        ),
    ];
    // A retry list is taken only from a server verified for the public name, skip or not.
    let trust = format!("tls:\n  custom-certifactes: [{cert_pem:?}]\n");
    for (listener, client, users) in cases {
        timeout(
            Duration::from_secs(30),
            serves_in_a_profile(&trust, &listener, &client, users, tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }

    // mTLS + ECH: trusted client cert succeeds; missing client cert is rejected.
    let client_cert = rcgen::generate_simple_self_signed(vec!["client.test".to_owned()]).unwrap();
    let client_cert_pem = client_cert.cert.pem();
    let client_key_pem = client_cert.signing_key.serialize_pem();
    let mtls_listener = format!(
        "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls_fields}, client-auth-cert: {client_cert_pem:?}, users: [{{username: erin, uuid: {UUID}}}]}}"
    );
    let mtls_client = format!(
        "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, tls: true, servername: localhost, skip-cert-verify: true, certificate: {client_cert_pem:?}, private-key: {client_key_pem:?}, udp: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
    );
    timeout(
        Duration::from_secs(30),
        serves_a_concord_client(&mtls_listener, &mtls_client, [Some("erin"); 2], tcp, udp),
    )
    .await
    .expect("mTLS+ECH timed out");

    let rig = Rig::new();
    let no_cert_client = format!(
        "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, tls: true, servername: localhost, skip-cert-verify: true, ech-opts: {{enable: true, config: {ech_cfg:?}}}}}"
    );
    rig.apply(&format!(
        "proxies:\n  - {no_cert_client}\nlisteners:\n  - {mtls_listener}\nrules:\n  - IN-NAME,in,DIRECT\n  - MATCH,out\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    assert!(
        refused(rig.mixed, tcp).await,
        "mTLS+ECH listener must reject a client without a certificate"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadowquic_listener_serves_concord_clients_and_falls_back_strangers() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;

    // Loopback UDP echo upstream for non-QUIC fallback verification.
    let udp_fallback = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let udp_fallback_addr = udp_fallback.local_addr().unwrap();
    let fallback_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, peer)) = udp_fallback.recv_from(&mut buf).await {
            let mut reply = b"SQ-FALLBACK:".to_vec();
            reply.extend_from_slice(&buf[..n]);
            let _ = udp_fallback.send_to(&reply, peer).await;
        }
    });

    let port = port_to_bind_later();
    let upstream =
        format!("jls-upstream: {{addr: '{udp_fallback_addr}', sni: sq.test, proxy: DIRECT}}");

    let cases = [
        (
            format!(
                "{{name: in, type: shadowquic, listen: 127.0.0.1, port: {port}, \
                 users: [{{username: sq-alice, password: sq-pw}}], alpn: [h3], \
                 quic-versions: [v1, v2], zero-rtt: true, {upstream}}}"
            ),
            format!(
                "{{name: out, type: shadowquic, server: 127.0.0.1, port: {port}, \
                 username: sq-alice, password: sq-pw, sni: sq.test, alpn: [h3], udp: true}}"
            ),
        ),
        (
            format!(
                "{{name: in, type: shadowquic, listen: 127.0.0.1, port: {port}, \
                 users: [{{username: sq-alice, password: sq-pw}}], alpn: [h3], {upstream}}}"
            ),
            format!(
                "{{name: out, type: shadowquic, server: 127.0.0.1, port: {port}, \
                 username: sq-alice, password: sq-pw, sni: sq.test, alpn: [h3], \
                 udp: true, udp-over-stream: true}}"
            ),
        ),
        (
            format!(
                "{{name: in, type: shadowquic, listen: 127.0.0.1, port: {port}, \
                 users: [{{username: sq-alice, password: sq-pw}}], alpn: [h3], \
                 congestion-controller: brutal, up: 100, down: 100, {upstream}}}"
            ),
            format!(
                "{{name: out, type: shadowquic, server: 127.0.0.1, port: {port}, \
                 username: sq-alice, password: sq-pw, sni: sq.test, alpn: [h3], \
                 congestion-controller: brutal, up: 100, down: 100, udp: true}}"
            ),
        ),
    ];
    for (listener, client) in cases {
        timeout(
            Duration::from_secs(30),
            serves_a_concord_client(&listener, &client, [Some("sq-alice"); 2], tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }

    // Verify IN-TYPE,SHADOWQUIC rule routing and stranger non-QUIC UDP fallback.
    let rig = Rig::new();
    let mixed = port_to_bind_later();
    let yaml = format!(
        "listeners:\n\
         \x20 - {{name: in-sq, type: shadowquic, listen: 127.0.0.1, port: {port}, users: [{{username: sq-alice, password: sq-pw}}], alpn: [h3], {upstream}}}\n\
         \x20 - {{name: in-mixed, type: mixed, listen: 127.0.0.1, port: {mixed}, proxy: out-sq}}\n\
         proxies:\n\
         \x20 - {{name: out-sq, type: shadowquic, server: 127.0.0.1, port: {port}, username: sq-alice, password: sq-pw, sni: sq.test, alpn: [h3], udp: true}}\n\
         rules:\n\
         \x20 - IN-TYPE,SHADOWQUIC,DIRECT\n\
         \x20 - IN-TYPE,INNER,DIRECT\n\
         \x20 - MATCH,REJECT\n"
    );
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;
    assert_eq!(rig.engine.faults(), []);

    let mut via_sq = socks_connect(mixed, tcp).await.unwrap();
    round_trip(&mut via_sq).await;
    drop(via_sq);

    // Stranger non-QUIC UDP packet is forwarded verbatim to `jls-upstream` and echoed back.
    let stranger = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    stranger
        .send_to(b"HELLO-STRANGER", (Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let mut resp = [0u8; 64];
    let (n, _) = timeout(Duration::from_secs(5), stranger.recv_from(&mut resp))
        .await
        .expect("stranger UDP fallback timed out")
        .unwrap();
    assert_eq!(&resp[..n], b"SQ-FALLBACK:HELLO-STRANGER");

    fallback_task.abort();
    rig.engine.shutdown().await;
}

// Linux routes all of 127.0.0.0/8 to loopback, so a reply's default source is another address.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadowquic_wildcard_listener_answers_a_stranger_from_the_address_it_reached() {
    let upstream = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    let echo = tokio::spawn(async move {
        let mut buf = [0u8; 64];
        while let Ok((n, peer)) = upstream.recv_from(&mut buf).await {
            let _ = upstream.send_to(&buf[..n], peer).await;
        }
    });
    let port = port_to_bind_later();
    let rig = Rig::new();
    let yaml = format!(
        "listeners:\n\
         \x20 - {{name: in-sq, type: shadowquic, listen: 0.0.0.0, port: {port}, users: [{{username: u, password: p}}], alpn: [h3], jls-upstream: {{addr: '{upstream_addr}', sni: sq.test, proxy: DIRECT}}}}\n\
         rules:\n\
         \x20 - IN-TYPE,INNER,DIRECT\n\
         \x20 - MATCH,REJECT\n"
    );
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;
    assert_eq!(rig.engine.faults(), []);

    let stranger = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let reached = SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), port));
    stranger.send_to(b"STRANGER", reached).await.unwrap();
    let mut buf = [0u8; 64];
    let (n, from) = timeout(Duration::from_secs(5), stranger.recv_from(&mut buf))
        .await
        .expect("stranger UDP fallback timed out")
        .unwrap();
    assert_eq!((&buf[..n], from), (b"STRANGER".as_slice(), reached));

    echo.abort();
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shadowquic_multi_port_fallback_nat_rebinding_and_bulk_upload() {
    let tcp = tcp_echo().await;

    // Loopback UDP echo upstream recording every received packet count.
    let udp_fallback = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let udp_fallback_addr = udp_fallback.local_addr().unwrap();
    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = upstream_hits.clone();
    let fallback_task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, peer)) = udp_fallback.recv_from(&mut buf).await {
            hits_bg.fetch_add(1, Ordering::Relaxed);
            let mut reply = b"SQ-FB:".to_vec();
            reply.extend_from_slice(&buf[..n]);
            let _ = udp_fallback.send_to(&reply, peer).await;
        }
    });

    // Multi-port shadowquic listener (two distinct ports on one listener).
    let port1 = port_to_bind_later();
    let port2 = port_to_bind_later();
    let upstream =
        format!("jls-upstream: {{addr: '{udp_fallback_addr}', sni: sq.test, proxy: DIRECT}}");
    let srv_rig = Rig::new();
    let srv_yaml = format!(
        "listeners:\n\
         \x20 - {{name: in-sq, type: shadowquic, listen: 127.0.0.1, port: '{port1},{port2}', users: [{{username: sq-alice, password: sq-pw}}], alpn: [h3], {upstream}}}\n\
         rules:\n\
         \x20 - MATCH,DIRECT\n"
    );
    srv_rig.apply(&srv_yaml).await.unwrap();
    srv_rig.engine.start_listeners().await;
    assert_eq!(srv_rig.engine.faults(), []);

    // 1. Multi-port fallback: each port must reply from its own bound UDP socket (Blocker 3).
    for (label, p) in [
        (b"PORT-ONE".as_slice(), port1),
        (b"PORT-TWO".as_slice(), port2),
    ] {
        let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        s.send_to(label, (Ipv4Addr::LOCALHOST, p)).await.unwrap();
        let mut buf = [0u8; 128];
        let (n, from) = timeout(Duration::from_secs(5), s.recv_from(&mut buf))
            .await
            .expect("multi-port fallback timed out")
            .unwrap();
        assert_eq!(
            from.port(),
            p,
            "fallback reply must come from the receiving socket port"
        );
        let mut expected = b"SQ-FB:".to_vec();
        expected.extend_from_slice(label);
        assert_eq!(&buf[..n], expected.as_slice());
    }

    // 2. Continuous burst of stranger UDP packets exercises GRO segment splitting on Linux (Blocker 1).
    let burst_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let burst_payload = vec![0x5au8; 1100];
    let burst_count = 32usize;
    for seq in 0..burst_count {
        let mut pkt = burst_payload.clone();
        pkt[0] = (seq & 0xff) as u8;
        burst_sock
            .send_to(&pkt, (Ipv4Addr::LOCALHOST, port1))
            .await
            .unwrap();
    }
    let mut echoed = 0usize;
    let mut rbuf = [0u8; 2048];
    let burst_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while echoed < burst_count {
        match tokio::time::timeout_at(burst_deadline, burst_sock.recv_from(&mut rbuf)).await {
            Ok(Ok((n, from))) if from.port() == port1 && n == 6 + burst_payload.len() => {
                echoed += 1;
            }
            _ => break,
        }
    }
    assert!(
        echoed >= burst_count / 2,
        "expected continuous stranger UDP burst to forward through GRO, got only {echoed}/{burst_count}"
    );

    // 3. NAT rebinding + 4 MiB authenticated bulk upload (Blockers 1 & 4).
    // Loopback UDP NAT proxy that can swap its server-facing source port mid-connection.
    let nat_front = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let nat_addr = nat_front.local_addr().unwrap();
    let server_target = SocketAddr::from((Ipv4Addr::LOCALHOST, port2));
    let client_addr: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    let nat_back: Arc<Mutex<Arc<UdpSocket>>> = Arc::new(Mutex::new(Arc::new(
        UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap(),
    )));
    let spawn_back_reader =
        |sock: Arc<UdpSocket>, front: Arc<UdpSocket>, cli: Arc<Mutex<Option<SocketAddr>>>| {
            tokio::spawn(async move {
                let mut buf = [0u8; 65_535];
                while let Ok((n, _)) = sock.recv_from(&mut buf).await {
                    let dst = *lock(&cli);
                    if let Some(dst) = dst {
                        let _ = front.send_to(&buf[..n], dst).await;
                    }
                }
            })
        };
    let mut back_readers = vec![spawn_back_reader(
        lock(&nat_back).clone(),
        nat_front.clone(),
        client_addr.clone(),
    )];
    let nat_front_task = {
        let front = nat_front.clone();
        let back = nat_back.clone();
        let cli = client_addr.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 65_535];
            while let Ok((n, src)) = front.recv_from(&mut buf).await {
                *lock(&cli) = Some(src);
                let out = lock(&back).clone();
                let _ = out.send_to(&buf[..n], server_target).await;
            }
        })
    };

    let cli_rig = Rig::new();
    let cli_mixed = port_to_bind_later();
    let cli_yaml = format!(
        "listeners:\n\
         \x20 - {{name: in-mixed, type: mixed, listen: 127.0.0.1, port: {cli_mixed}, proxy: out-sq}}\n\
         proxies:\n\
         \x20 - {{name: out-sq, type: shadowquic, server: 127.0.0.1, port: {}, \
         username: sq-alice, password: sq-pw, sni: sq.test, alpn: [h3], udp: true}}\n\
         rules:\n\
         \x20 - MATCH,out-sq\n",
        nat_addr.port()
    );
    cli_rig.apply(&cli_yaml).await.unwrap();
    cli_rig.engine.start_listeners().await;
    assert_eq!(cli_rig.engine.faults(), []);

    let hits_before_authed = upstream_hits.load(Ordering::Relaxed);

    // First stream establishes the authenticated ShadowQUIC connection and sends 4 MiB bulk upload.
    let mut bulk = socks_connect(cli_mixed, tcp).await.unwrap();
    let total_bytes = 4 * 1024 * 1024usize;
    let (mut rd, mut wr) = bulk.split();
    let writer = async {
        let chunk = vec![0x3cu8; 32 * 1024];
        let mut left = total_bytes;
        while left > 0 {
            let n = left.min(chunk.len());
            wr.write_all(&chunk[..n]).await.unwrap();
            left -= n;
        }
    };
    let reader = async {
        let mut got = 0usize;
        let mut buf = vec![0u8; 32 * 1024];
        while got < total_bytes {
            let n = rd.read(&mut buf).await.unwrap();
            assert!(n > 0, "short bulk echo at {got}/{total_bytes}");
            assert!(buf[..n].iter().all(|&b| b == 0x3c));
            got += n;
        }
    };
    timeout(Duration::from_secs(30), async {
        tokio::join!(writer, reader)
    })
    .await
    .expect("4 MiB ShadowQUIC bulk upload timed out");
    drop(bulk);

    // Simulate passive NAT rebinding: swap the server-facing UDP socket to a brand-new port.
    let rebound = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let old_port = lock(&nat_back).local_addr().unwrap().port();
    assert_ne!(rebound.local_addr().unwrap().port(), old_port);
    back_readers.push(spawn_back_reader(
        rebound.clone(),
        nat_front.clone(),
        client_addr.clone(),
    ));
    *lock(&nat_back) = rebound;

    // A new stream over the SAME ShadowQUIC connection continues seamlessly after NAT rebinding.
    let mut after_rebind = socks_connect(cli_mixed, tcp).await.unwrap();
    timeout(Duration::from_secs(10), round_trip(&mut after_rebind))
        .await
        .expect("ShadowQUIC traffic stalled after NAT rebinding");
    drop(after_rebind);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        upstream_hits.load(Ordering::Relaxed),
        hits_before_authed,
        "authenticated ShadowQUIC 1-RTT packets must never leak to jls-upstream during bulk upload or NAT rebinding"
    );

    cli_rig.engine.shutdown().await;
    srv_rig.engine.shutdown().await;
    nat_front_task.abort();
    for h in back_readers {
        h.abort();
    }
    fallback_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn vless_xhttp_listeners_serve_all_modes_and_rebind_after_stop() {
    let tcp = tcp_echo().await;
    let udp = udp_echo().await;
    let made = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let tls = format!(
        "certificate: {:?}, private-key: {:?}",
        made.cert.pem(),
        made.signing_key.serialize_pem()
    );
    let port = port_to_bind_later();
    let cases = [
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls}, \
                  users: [{{username: xena, uuid: {UUID}}}], \
                  xhttp-config: {{path: /xh, host: localhost, mode: stream-one}}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, \
                  tls: true, servername: localhost, skip-cert-verify: true, udp: true, \
                  network: xhttp, xhttp-opts: {{path: /xh, host: localhost, mode: stream-one}}}}"
            ),
        ),
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls}, \
                  users: [{{username: xena, uuid: {UUID}}}], \
                  xhttp-config: {{path: /xh, host: localhost, mode: stream-up, sc-stream-up-server-secs: '1'}}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, \
                  tls: true, servername: localhost, skip-cert-verify: true, udp: true, \
                  network: xhttp, xhttp-opts: {{path: /xh, host: localhost, mode: stream-up}}}}"
            ),
        ),
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls}, \
                  users: [{{username: xena, uuid: {UUID}}}], \
                  xhttp-config: {{path: /xh, host: localhost, mode: packet-up}}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, \
                  tls: true, servername: localhost, skip-cert-verify: true, udp: true, \
                  network: xhttp, xhttp-opts: {{path: /xh, host: localhost, mode: packet-up}}}}"
            ),
        ),
        (
            format!(
                "{{name: in, type: vless, listen: 127.0.0.1, port: {port}, {tls}, \
                  users: [{{username: xena, uuid: {UUID}}}], \
                  xhttp-config: {{path: /xh, host: localhost, mode: packet-up}}}}"
            ),
            format!(
                "{{name: out, type: vless, server: 127.0.0.1, port: {port}, uuid: {UUID}, \
                  tls: true, servername: localhost, skip-cert-verify: true, udp: true, \
                  alpn: [http/1.1], network: xhttp, xhttp-opts: {{path: /xh, host: localhost, mode: packet-up}}}}"
            ),
        ),
    ];
    for (listener, client) in &cases {
        timeout(
            Duration::from_secs(30),
            serves_a_concord_client(listener, client, [Some("xena"), Some("xena")], tcp, udp),
        )
        .await
        .unwrap_or_else(|_| panic!("{listener}: timed out"));
    }

    // Stop and rebind on the exact same port.
    let rebind_port = port_to_bind_later();
    let rig = Rig::new();
    let yaml = format!(
        "listeners:\n  - {{name: xh, type: vless, listen: 127.0.0.1, port: {rebind_port}, \
         allow-insecure: true, users: [{{uuid: {UUID}}}], xhttp-config: {{path: /xh, mode: auto}}}}\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    rig.apply(&yaml).await.unwrap();
    rig.engine.start_listeners().await;
    rig.engine.stop_listeners().await;
    let bound = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, rebind_port)).await;
    assert!(bound.is_ok(), "xhttp port was not released after stop");
    drop(bound);
    rig.engine.shutdown().await;
}

async fn http_tiny_origin() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 512];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    buf.drain(..end);
                    if stream
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    addr
}

async fn read_http_head_and_body(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        timeout(PATIENCE, stream.read_exact(&mut byte))
            .await
            .expect("HTTP head timed out")
            .unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let len = head
        .to_ascii_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: ").map(str::to_owned))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    if len > 0 {
        timeout(PATIENCE, stream.read_exact(&mut body))
            .await
            .expect("HTTP body timed out")
            .unwrap();
    }
    (head, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_keep_alive_routes_by_authenticated_user_and_rejects_spoofed_credentials() {
    let origin = http_tiny_origin().await;
    let rig = Rig::new();
    rig.apply(
        "authentication:\n  - alice:apw\n  - bob:bpw\n\
         rules:\n  - IN-USER,alice,DIRECT\n  - IN-USER,bob,REJECT\n  - MATCH,REJECT\n",
    )
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, rig.mixed))
        .await
        .unwrap();
    let req = |path: &str, auth: Option<&str>| {
        let auth = auth.map_or_else(String::new, |h| {
            format!("Proxy-Authorization: Basic {h}\r\n")
        });
        format!(
            "GET http://{origin}{path} HTTP/1.1\r\nHost: {origin}\r\nProxy-Connection: keep-alive\r\n{auth}\r\n"
        )
    };

    // Valid alice -> routed via IN-USER,alice,DIRECT
    stream
        .write_all(req("/1", Some("YWxpY2U6YXB3")).as_bytes())
        .await
        .unwrap();
    let (head, body) = read_http_head_and_body(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");

    // Wrong password for bob -> 403, never enters router
    stream
        .write_all(req("/2", Some("Ym9iOndyb25n")).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_http_head_and_body(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 403"), "{head}");

    // Omitted credentials on trusted connection -> preserves IN-USER,alice,DIRECT (200 OK)
    stream.write_all(req("/3", None).as_bytes()).await.unwrap();
    let (head, body) = read_http_head_and_body(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert_eq!(body, b"ok");

    // Valid bob -> clears alice's idle upstream and hits IN-USER,bob,REJECT (502)
    stream
        .write_all(req("/4", Some("Ym9iOmJwdw==")).as_bytes())
        .await
        .unwrap();
    let (head, _) = read_http_head_and_body(&mut stream).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");

    rig.engine.shutdown().await;
}

async fn socks5_auth_associate(
    port: u16,
    user: &str,
    pass: &str,
    declared: SocketAddr,
) -> (TcpStream, SocketAddr) {
    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    control.write_all(&[5, 1, 2]).await.unwrap();
    let mut choice = [0u8; 2];
    control.read_exact(&mut choice).await.unwrap();
    assert_eq!(choice, [5, 2]);
    let mut auth = vec![1, user.len() as u8];
    auth.extend_from_slice(user.as_bytes());
    auth.push(pass.len() as u8);
    auth.extend_from_slice(pass.as_bytes());
    control.write_all(&auth).await.unwrap();
    let mut auth_reply = [0u8; 2];
    control.read_exact(&mut auth_reply).await.unwrap();
    assert_eq!(auth_reply, [1, 0]);

    let SocketAddr::V4(v4) = declared else {
        panic!("IPv4 expected");
    };
    let mut req = vec![5, 3, 0, 1];
    req.extend_from_slice(&v4.ip().octets());
    req.extend_from_slice(&v4.port().to_be_bytes());
    control.write_all(&req).await.unwrap();
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0);
    let relay = SocketAddr::from((
        Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]),
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    (control, relay)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socks5_udp_associations_isolate_tunnel_nat_and_in_user_routing() {
    let echo = udp_echo().await;
    let SocketAddr::V4(echo_v4) = echo else {
        panic!("IPv4 echo expected");
    };
    let rig = Rig::new();
    rig.apply(
        "authentication:\n  - alice:apw\n  - bob:bpw\n\
         rules:\n  - IN-USER,alice,DIRECT\n  - IN-USER,bob,REJECT\n  - MATCH,REJECT\n",
    )
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut packet = vec![0, 0, 0, 1];
    packet.extend_from_slice(&echo_v4.ip().octets());
    packet.extend_from_slice(&echo_v4.port().to_be_bytes());
    packet.extend_from_slice(b"ping");

    // Concurrent same-IP associations: alice echoes (DIRECT), bob is rejected (REJECT).
    let unspec: SocketAddr = "0.0.0.0:0".parse().unwrap();
    let (alice_ctrl, alice_relay) = socks5_auth_associate(rig.mixed, "alice", "apw", unspec).await;
    let (bob_ctrl, bob_relay) = socks5_auth_associate(rig.mixed, "bob", "bpw", unspec).await;
    let shared_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let bob_sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();

    shared_sock.send_to(&packet, alice_relay).await.unwrap();
    let mut buf = [0u8; 64];
    let (len, _) = timeout(PATIENCE, shared_sock.recv_from(&mut buf))
        .await
        .expect("alice UDP echo timed out")
        .unwrap();
    assert!(buf[..len].ends_with(b"ping"));

    bob_sock.send_to(&packet, bob_relay).await.unwrap();
    assert!(
        timeout(Duration::from_millis(200), bob_sock.recv_from(&mut buf))
            .await
            .is_err(),
        "bob should be rejected by IN-USER,bob,REJECT"
    );

    // Close alice and open bob reusing alice's exact client UDP port: must not hit alice's NAT flow.
    drop(alice_ctrl);
    drop(bob_ctrl);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (_bob_reuse_ctrl, bob_reuse_relay) =
        socks5_auth_associate(rig.mixed, "bob", "bpw", shared_sock.local_addr().unwrap()).await;
    shared_sock.send_to(&packet, bob_reuse_relay).await.unwrap();
    assert!(
        timeout(Duration::from_millis(200), shared_sock.recv_from(&mut buf))
            .await
            .is_err(),
        "bob reusing alice's UDP endpoint must not hit alice's NAT flow"
    );

    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn socks5_udp_control_close_immediately_tears_down_tunnel_session() {
    let echo = udp_echo().await;
    let SocketAddr::V4(echo_v4) = echo else {
        panic!("IPv4 echo expected");
    };
    let rig = Rig::new();
    rig.apply("authentication:\n  - alice:apw\nrules:\n  - MATCH,DIRECT\n")
        .await
        .unwrap();
    rig.engine.start_listeners().await;

    let mut packet = vec![0, 0, 0, 1];
    packet.extend_from_slice(&echo_v4.ip().octets());
    packet.extend_from_slice(&echo_v4.port().to_be_bytes());
    packet.extend_from_slice(b"hello-assoc");

    let (control, relay) =
        socks5_auth_associate(rig.mixed, "alice", "apw", "0.0.0.0:0".parse().unwrap()).await;
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client.send_to(&packet, relay).await.unwrap();

    let mut buf = [0u8; 64];
    let (len, _) = timeout(PATIENCE, client.recv_from(&mut buf))
        .await
        .expect("UDP echo timed out")
        .unwrap();
    assert!(buf[..len].ends_with(b"hello-assoc"));

    let active_before = rig
        .engine
        .connections()
        .into_iter()
        .filter(|c| c.meta.network == concord_common::Network::Udp)
        .count();
    assert_eq!(active_before, 1, "expected 1 active UDP tunnel session");

    // Closing the SOCKS5 TCP control channel must tear down the tunnel UDP
    // session immediately, well before the 60 s UDP NAT idle timeout.
    drop(control);
    let closed_in_time = timeout(Duration::from_secs(2), async {
        loop {
            let active = rig
                .engine
                .connections()
                .into_iter()
                .filter(|c| c.meta.network == concord_common::Network::Udp)
                .count();
            if active == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        closed_in_time.is_ok(),
        "SOCKS5 UDP control close must tear down the tunnel UDP session immediately"
    );

    // Cross-association isolation: closing assoc1 tears down only assoc1 while assoc2 stays active.
    let (ctrl1, relay1) =
        socks5_auth_associate(rig.mixed, "alice", "apw", "0.0.0.0:0".parse().unwrap()).await;
    let (ctrl2, relay2) =
        socks5_auth_associate(rig.mixed, "alice", "apw", "0.0.0.0:0".parse().unwrap()).await;
    let c1 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let c2 = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    c1.send_to(&packet, relay1).await.unwrap();
    c2.send_to(&packet, relay2).await.unwrap();
    let (len1, _) = timeout(PATIENCE, c1.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let (len2, _) = timeout(PATIENCE, c2.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(buf[..len1].ends_with(b"hello-assoc"));
    assert!(buf[..len2].ends_with(b"hello-assoc"));
    assert_eq!(
        rig.engine
            .connections()
            .into_iter()
            .filter(|c| c.meta.network == concord_common::Network::Udp)
            .count(),
        2
    );

    drop(ctrl1);
    let dropped_to_one = timeout(Duration::from_secs(2), async {
        loop {
            let active = rig
                .engine
                .connections()
                .into_iter()
                .filter(|c| c.meta.network == concord_common::Network::Udp)
                .count();
            if active == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        dropped_to_one.is_ok(),
        "closing assoc1 must tear down only assoc1's tunnel session"
    );

    // assoc2 continues echoing cleanly.
    c2.send_to(&packet, relay2).await.unwrap();
    let (len2, _) = timeout(PATIENCE, c2.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(buf[..len2].ends_with(b"hello-assoc"));

    drop(ctrl2);
    let dropped_to_zero = timeout(Duration::from_secs(2), async {
        loop {
            let active = rig
                .engine
                .connections()
                .into_iter()
                .filter(|c| c.meta.network == concord_common::Network::Udp)
                .count();
            if active == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        dropped_to_zero.is_ok(),
        "closing assoc2 must tear down the remaining tunnel session"
    );

    rig.engine.shutdown().await;
}
