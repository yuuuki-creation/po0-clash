use std::net::IpAddr;

use async_trait::async_trait;
use concord_common::ConnRecord;
use concord_common::mesh::{MeshClaims, NameClaim};

use super::*;

const PHONE: &str = "100.64.0.2";

struct Tailnet {
    loopback: bool,
    subnets: bool,
}

#[async_trait]
impl MeshClaims for Tailnet {
    fn name(&self, host: &str) -> NameClaim {
        match host.ends_with(".tail.example") {
            true => NameClaim::Yes,
            false => NameClaim::No,
        }
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        match ip.to_string().as_str() {
            PHONE => Some(Arc::from("phone")),
            "10.1.0.9" if self.subnets => Some(Arc::from("10.1.0.0/16")),
            "fd7a:115c:a1e0::9" if self.subnets => Some(Arc::from("fd7a:115c:a1e0::/48")),
            _ if self.loopback && ip.is_loopback() => Some(Arc::from("loopback")),
            _ => None,
        }
    }

    fn subnet(&self, ip: IpAddr) -> Option<Arc<str>> {
        self.addr(ip).filter(|_| ip.to_string() != PHONE)
    }

    fn has_subnets(&self) -> bool {
        self.subnets
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

fn joined_to(tailnet: Tailnet) -> Rig {
    let platform = Arc::new(NativePlatform::new());
    let build = |config| Engine::with_mesh(config, Arc::new(tailnet));
    Rig::built(tempfile::tempdir().unwrap(), build, platform)
}

fn joined() -> Rig {
    joined_to(Tailnet {
        loopback: false,
        subnets: true,
    })
}

/// A SOCKS5 CONNECT that names its target, which the core routes without waiting for it.
async fn socks_to(port: u16, host: &str, target_port: u16) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    let mut request = match host.parse::<Ipv4Addr>() {
        Ok(ip) => [&[5, 1, 0, 1][..], &ip.octets()].concat(),
        Err(_) => [&[5, 1, 0, 3, host.len() as u8][..], host.as_bytes()].concat(),
    };
    request.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&request).await.unwrap();
    stream
}

/// The profile's own node under the network's policy name stands in for the tailnet.
fn profile(port: u16, mode: &str) -> String {
    format!(
        "mode: {mode}\nhosts: {{db.example: 10.1.0.9}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {port}}}\nrules:\n  - MATCH,REJECT\n"
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_joined_network_takes_its_names_and_addresses_in_every_mode() {
    for mode in ["rule", "global", "direct"] {
        let (port, seen) = upstream_socks().await;
        let rig = joined();
        rig.apply(&profile(port, mode)).await.unwrap();
        rig.engine.start_listeners().await;
        let _held = [
            socks_to(rig.mixed, "phone.tail.example", 80).await,
            socks_to(rig.mixed, PHONE, 81).await,
            socks_to(rig.mixed, "db.example", 82).await,
        ];
        assert!(
            eventually(|| lock(&seen).len() == 3).await,
            "{mode}: {:?}",
            lock(&seen)
        );
        let mut targets = lock(&seen).clone();
        targets.sort();
        assert_eq!(
            targets,
            ["10.1.0.9:82", "100.64.0.2:81", "phone.tail.example:80"],
            "{mode}"
        );
        rig.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_the_network_took_names_the_peer_as_its_rule() {
    let echo = tcp_echo().await;
    let (port, seen) = upstream_socks_to(Some(echo.port())).await;
    let rig = joined();
    rig.apply(&format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {port}}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "phone.tail.example", echo.port()).await;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();
    round_trip(&mut stream).await;
    assert_eq!(
        *lock(&seen),
        [format!("phone.tail.example:{}", echo.port())]
    );
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    let record = &rig.engine.connections()[0];
    assert_eq!(
        (record.rule.as_ref(), record.rule_payload.as_ref()),
        ("Tailscale", "phone.tail.example")
    );
    assert_eq!(record.rule_index, None);
    assert_eq!(*record.chains, [Arc::from("TAILSCALE")]);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_network_does_not_hold_follows_the_rules() {
    let echo = tcp_echo().await;
    let (port, seen) = upstream_socks().await;
    let rig = joined();
    rig.apply(&profile(port, "rule")).await.unwrap();
    rig.engine.start_listeners().await;
    assert!(refused(rig.mixed, echo).await);
    assert!(lock(&seen).is_empty());
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_without_the_networks_policy_leaves_its_traffic_to_the_rules() {
    let rig = joined();
    rig.apply("rules:\n  - MATCH,REJECT\n").await.unwrap();
    rig.engine.start_listeners().await;
    let target: SocketAddr = format!("{PHONE}:80").parse().unwrap();
    assert!(refused(rig.mixed, target).await);
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_networks_policy_the_cores_own_connections_stay_on_the_device() {
    let echo = tcp_echo().await;
    let (port, seen) = upstream_socks().await;
    let rig = joined_to(Tailnet {
        loopback: true,
        subnets: true,
    });
    rig.apply(&format!(
        "proxies:\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {port}}}\nproxy-groups:\n  - {{name: pick, type: select, proxies: [DIRECT, hop]}}\nrules:\n  - MATCH,pick\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut direct = socks_connect(rig.mixed, echo).await.unwrap();
    direct.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    direct.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
    let record = rig.engine.connections().pop().unwrap();
    assert_eq!(*record.chains, [Arc::from("DIRECT"), Arc::from("pick")]);

    rig.engine.select("pick", "hop").await.unwrap();
    let _through = socks_connect(rig.mixed, echo).await;
    assert!(
        eventually(|| *lock(&seen) == [echo.to_string()]).await,
        "{:?}",
        lock(&seen)
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_whose_server_is_on_the_network_is_dialed_through_it() {
    let echo = tcp_echo().await;
    let (port, seen) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {port}}}\n  - {{name: far, type: socks5, server: {PHONE}, port: 1080}}\n  - {{name: named, type: socks5, server: hop.tail.example, port: 1081}}\nproxy-groups:\n  - {{name: pick, type: select, proxies: [far, named]}}\nrules:\n  - MATCH,pick\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let _first = socks_connect(rig.mixed, echo).await;
    assert!(
        eventually(|| *lock(&seen) == ["100.64.0.2:1080"]).await,
        "{:?}",
        lock(&seen)
    );
    rig.engine.select("pick", "named").await.unwrap();
    let _second = socks_connect(rig.mixed, echo).await;
    assert!(
        eventually(|| lock(&seen)
            .last()
            .is_some_and(|last| last == "hop.tail.example:1081"))
        .await,
        "{:?}",
        lock(&seen)
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_on_the_network_is_fetched_through_it() {
    let (port, seen) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {port}}}\nproxy-providers:\n  p: {{type: http, url: \"http://{PHONE}:8080/p.yaml\", path: ./p.yaml}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    assert!(
        eventually(|| *lock(&seen) == ["100.64.0.2:8080"]).await,
        "{:?}",
        lock(&seen)
    );
    rig.engine.shutdown().await;
}

async fn nameserver(
    records: &'static [(&'static str, &'static [[u8; 4]])],
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    nameserver_by(move |name, _| {
        let known = records.iter().find(|(known, _)| *known == name);
        let ips = known.map_or(&[][..], |(_, ips)| ips);
        (ips.iter().map(|ip| IpAddr::from(*ip)).collect(), 60)
    })
    .await
}

/// A nameserver whose answers and TTL for a name come from `answer`, given how many times
/// its A record was asked for before; only A questions are logged.
async fn nameserver_by(
    answer: impl Fn(&str, usize) -> (Vec<IpAddr>, u8) + Send + 'static,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf).await {
            let mut name = Vec::new();
            let mut at = 12;
            while at < len && buf[at] != 0 {
                let label = &buf[at + 1..at + 1 + usize::from(buf[at])];
                name.push(String::from_utf8_lossy(label).into_owned());
                at += 1 + label.len();
            }
            let name = name.join(".");
            let end = at + 5;
            let qtype = buf.get(end - 4..end - 2).map(|qtype| qtype[1]);
            let before = lock(&log).iter().filter(|asked| **asked == name).count();
            if qtype == Some(1) {
                lock(&log).push(name.clone());
            }
            let (ips, ttl) = answer(&name, before);
            let records: Vec<Vec<u8>> = ips
                .iter()
                .filter_map(|ip| match (ip, qtype) {
                    (IpAddr::V4(ip), Some(1)) => Some(ip.octets().to_vec()),
                    (IpAddr::V6(ip), Some(28)) => Some(ip.octets().to_vec()),
                    _ => None,
                })
                .collect();
            let mut reply = buf[..end].to_vec();
            reply[2..4].copy_from_slice(&[0x81, 0x80]);
            reply[6..12].copy_from_slice(&[0, records.len() as u8, 0, 0, 0, 0]);
            for record in &records {
                let kind = qtype.unwrap_or(1);
                reply.extend_from_slice(&[0xc0, 0x0c, 0, kind, 0, 1, 0, 0, 0, ttl, 0]);
                reply.push(record.len() as u8);
                reply.extend_from_slice(record);
            }
            let _ = socket.send_to(&reply, from).await;
        }
    });
    (addr, asked)
}

const RECORDS: &[(&str, &[[u8; 4]])] = &[
    ("mixed.example", &[[203, 0, 113, 5], [10, 1, 0, 9]]),
    ("public.example", &[[203, 0, 113, 5]]),
    ("subnet.example", &[[10, 1, 0, 9]]),
];

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_that_resolves_into_a_subnet_is_dialed_at_that_address_with_one_lookup() {
    let (dns, asked) = nameserver(RECORDS).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let (hop, to_hop) = upstream_socks().await;
    let listen = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nrules:\n  - IP-CIDR,203.0.113.0/24,hop\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let _mixed = socks_to(rig.mixed, "subnet.example", 80).await;
    assert!(
        eventually(|| *lock(&to_tailnet) == ["10.1.0.9:80"]).await,
        "{:?}",
        lock(&to_tailnet)
    );

    let _public = socks_to(rig.mixed, "public.example", 80).await;
    assert!(
        eventually(|| *lock(&to_hop) == ["public.example:80"]).await,
        "{:?}",
        lock(&to_hop)
    );
    assert_eq!(*lock(&asked), ["subnet.example", "public.example"]);

    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let query = dns_query("subnet.example");
    asking
        .send_to(&query, (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    let mut answer = [0u8; 512];
    let (len, _) = timeout(PATIENCE, asking.recv_from(&mut answer))
        .await
        .unwrap()
        .unwrap();
    let fake = Ipv4Addr::from(last_a_record(&answer[..len]));
    assert!(fake.octets().starts_with(&[198, 18]), "{fake}");
    let _faked = socks_to(rig.mixed, &fake.to_string(), 81).await;
    assert!(
        eventually(|| lock(&to_tailnet)
            .last()
            .is_some_and(|last| last == "10.1.0.9:81"))
        .await,
        "{:?}",
        lock(&to_tailnet)
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_its_proxy_keeps_it_for_what_the_network_holds() {
    let (tailnet, to_tailnet) = upstream_socks().await;
    let (hop, to_hop) = upstream_socks().await;
    let pinned = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nlisteners:\n  - {{name: pinned, type: mixed, port: {pinned}, listen: 127.0.0.1, proxy: hop}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let _stream = socks_to(pinned, PHONE, 80).await;
    assert!(
        eventually(|| *lock(&to_hop) == ["100.64.0.2:80"]).await,
        "{:?}",
        lock(&to_hop)
    );
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sniffed_name_of_the_network_takes_a_flow_to_an_address_outside_it() {
    let (server, _) = http_server(HashMap::from([("/", "hello".to_string())])).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n\
         sniffer:\n  enable: true\n  parse-pure-ip: true\n  sniff:\n    HTTP:\n      ports: [{}]\n      override-destination: false\n\
         rules:\n  - MATCH,REJECT\n",
        server.port()
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut stream = socks_connect(rig.mixed, server).await.unwrap();
    let request = b"GET / HTTP/1.1\r\nHost: phone.tail.example\r\nConnection: close\r\n\r\n";
    stream.write_all(request).await.unwrap();
    let mut body = Vec::new();
    let read = timeout(PATIENCE, stream.read_to_end(&mut body)).await;
    read.expect("no HTTP answer").unwrap();
    assert!(String::from_utf8_lossy(&body).ends_with("hello"));
    assert_eq!(*lock(&to_tailnet), [server.to_string()]);
    let record = &rig.engine.connections()[0];
    assert_eq!(
        (record.rule.as_ref(), record.rule_payload.as_ref()),
        ("Tailscale", "phone.tail.example")
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_owner_of_a_flow_the_network_takes_is_looked_up_only_when_the_mode_always_does() {
    for (mode, lookups) in [("strict", 0), ("always", 1)] {
        let (tailnet, to_tailnet) = upstream_socks().await;
        let owners = super::find_process::Owners::new();
        let build = |config| {
            Engine::with_mesh(
                config,
                Arc::new(Tailnet {
                    loopback: false,
                    subnets: true,
                }),
            )
        };
        let rig = Rig::built(tempfile::tempdir().unwrap(), build, owners.clone());
        rig.apply(&format!(
            "find-process-mode: {mode}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - PROCESS-NAME,curl,REJECT\n  - MATCH,REJECT\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let _stream = socks_to(rig.mixed, PHONE, 80).await;
        assert!(eventually(|| lock(&to_tailnet).len() == 1).await, "{mode}");
        assert_eq!(owners.lookups(), lookups, "{mode}");
        rig.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flow_of_a_config_without_the_policy_is_not_taken_when_the_next_config_has_it() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let dns = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let ask = dns.local_addr().unwrap();
    let rig = joined();
    let config = |proxies: &str| {
        format!(
            "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{ask}']\n{proxies}rules:\n  - IP-CIDR,203.0.113.0/24,REJECT\n  - MATCH,DIRECT\n"
        )
    };
    rig.apply(&config("")).await.unwrap();
    rig.engine.start_listeners().await;

    let mut held = socks_to(rig.mixed, "late.tail.example", echo.port()).await;
    let mut query = [0u8; 512];
    let (len, from) = timeout(PATIENCE, dns.recv_from(&mut query))
        .await
        .unwrap()
        .unwrap();
    let with_policy = format!(
        "proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n"
    );
    rig.apply(&config(&with_policy)).await.unwrap();

    let mut answer = query[..len].to_vec();
    answer[2..4].copy_from_slice(&[0x81, 0x80]);
    answer[6..8].copy_from_slice(&[0, 1]);
    answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
    dns.send_to(&answer, from).await.unwrap();

    let mut reply = [0u8; 10];
    timeout(PATIENCE, held.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    round_trip(&mut held).await;
    assert!(lock(&to_tailnet).is_empty(), "{:?}", lock(&to_tailnet));

    let _taken = socks_to(rig.mixed, "late.tail.example", echo.port()).await;
    let taken = format!("late.tail.example:{}", echo.port());
    assert!(
        eventually(|| *lock(&to_tailnet) == [taken.clone()]).await,
        "{:?}",
        lock(&to_tailnet)
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_config_without_the_policy_asks_its_own_servers_for_a_name_of_the_network() {
    let (dns, asked) = nameserver(RECORDS).await;
    let listen = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  nameserver: ['udp://{dns}']\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    asking
        .send_to(
            &dns_query("phone.tail.example"),
            (Ipv4Addr::LOCALHOST, listen),
        )
        .await
        .unwrap();
    let mut answer = [0u8; 512];
    timeout(PATIENCE, asking.recv_from(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*lock(&asked), ["phone.tail.example"]);
    rig.engine.shutdown().await;
}

fn lookups_of(rig: &Rig, name: &str) -> usize {
    let asked = |event: &&CoreEvent| matches!(event, CoreEvent::Dns(record) if record.domain == name && record.qtype == "A");
    lock(&rig.events.seen).iter().filter(asked).count()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_the_rules_fail_to_resolve_is_looked_up_once() {
    let (dns, _) = nameserver(RECORDS).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let (hop, to_hop) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nrules:\n  - IP-CIDR,203.0.113.0/24,REJECT\n  - MATCH,hop\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let _stream = socks_to(rig.mixed, "nowhere.example", 80).await;
    assert!(
        eventually(|| *lock(&to_hop) == ["nowhere.example:80"]).await,
        "{:?}",
        lock(&to_hop)
    );
    assert_eq!(lookups_of(&rig, "nowhere.example"), 1);
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flow_taken_for_one_of_a_names_addresses_is_dialed_at_that_address() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let (hop, to_hop) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "hosts: {{many.example: [10.1.0.9, 203.0.113.5]}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nrules:\n  - MATCH,hop\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    const FLOWS: usize = 16;
    let mut held = Vec::new();
    for _ in 0..FLOWS {
        held.push(socks_to(rig.mixed, "many.example", 80).await);
    }
    let dialed = || lock(&to_tailnet).len() + lock(&to_hop).len();
    assert!(eventually(|| dialed() == FLOWS).await, "{}", dialed());
    let taken = lock(&to_tailnet).clone();
    assert!(
        !taken.is_empty(),
        "none of {FLOWS} flows chose the address the network holds"
    );
    assert!(taken.iter().all(|dst| dst == "10.1.0.9:80"), "{taken:?}");
    let claimed = || {
        let records = rig.engine.connections();
        let claimed: Vec<_> = records
            .iter()
            .filter(|r| r.rule.as_ref() == "Tailscale")
            .collect();
        (claimed.len() == taken.len()).then_some(claimed.iter().all(|r| is_the_subnet(r)))
    };
    assert!(eventually(|| claimed().is_some()).await);
    assert_eq!(
        claimed(),
        Some(true),
        "a record shows another address than the dialed one"
    );
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flow_to_an_address_the_network_holds_is_dialed_there_when_its_name_is_restored() {
    let (dns, _) = nameserver(RECORDS).await;
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let listen = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: redir-host\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    asking
        .send_to(&dns_query("mixed.example"), (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    let mut answer = [0u8; 512];
    timeout(PATIENCE, asking.recv_from(&mut answer))
        .await
        .unwrap()
        .unwrap();

    let _stream = socks_to(rig.mixed, "10.1.0.9", 80).await;
    assert!(
        eventually(|| *lock(&to_tailnet) == ["10.1.0.9:80"]).await,
        "{:?}",
        lock(&to_tailnet)
    );
    // The table takes a flow once its dial has succeeded, which the upstream sees before.
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.host.as_str(), "mixed.example");
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
/// The rules' failed lookup is not their DIRECT's: that one asks its own question once, as
/// mihomo's DIRECT resolves again, and its dial asks nothing more.
async fn a_direct_dial_does_not_ask_again_what_its_target_failed_on() {
    let (dns, _) = nameserver(RECORDS).await;
    let (tailnet, _to_tailnet) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - DOMAIN-KEYWORD,plain,DIRECT\n  - IP-CIDR,203.0.113.0/24,REJECT\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    for (name, asked) in [("plain.example", 1), ("ruled.example", 2)] {
        let mut stream = socks_to(rig.mixed, name, 80).await;
        let mut rest = Vec::new();
        let closed = timeout(PATIENCE, stream.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the connection to {name} stayed open");
        assert_eq!(lookups_of(&rig, name), asked, "{name}");
    }

    let client = associate(rig.mixed).await;
    for (name, asked) in [("plain.datagram.example", 1), ("ruled.datagram.example", 2)] {
        let packet = datagram_to(name, 53);
        client.socket.send_to(&packet, client.relay).await.unwrap();
        assert!(
            eventually(|| lookups_of(&rig, name) >= asked).await,
            "{name}"
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(lookups_of(&rig, name), asked, "{name}");
    }
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_only_the_direct_nameserver_knows_is_still_dialed_direct() {
    const KNOWN: &[(&str, &[[u8; 4]])] = &[("inside.example", &[[127, 0, 0, 1]])];
    let (dns, _) = nameserver(RECORDS).await;
    let (direct_dns, asked) = nameserver(KNOWN).await;
    let (tailnet, _to_tailnet) = upstream_socks().await;
    let echo = tcp_echo().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - IP-CIDR,203.0.113.0/24,REJECT\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let mut stream = socks_to(rig.mixed, "inside.example", echo.port()).await;
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    timeout(PATIENCE, stream.read_exact(&mut back))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&back, b"ping");
    assert_eq!(*lock(&asked), ["inside.example"]);
    rig.engine.shutdown().await;
}

/// The lookup made before routing asks for both families and stops waiting for the AAAA
/// answer soon after the A answer. An outbound that dials IPv6 only waits for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lookup_that_stopped_waiting_for_ipv6_does_not_fail_an_ipv6_only_dial() {
    let dns = loopback_nameserver(false, Duration::from_millis(600)).await;
    let (tailnet, _to_tailnet) = upstream_socks().await;
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: true\ndns:\n  enable: true\n  ipv6: true\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: six, type: direct, ip-version: ipv6}}\nrules:\n  - MATCH,six\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let _stream = socks_to(rig.mixed, "late.example", port).await;
    let reached = timeout(PATIENCE, listener.accept()).await;
    assert!(reached.is_ok(), "the dial did not wait for the AAAA answer");
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_datagram_to_a_name_that_resolves_into_a_subnet_goes_to_that_address() {
    let (dns, _) = nameserver(RECORDS).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;

    let client = associate(rig.mixed).await;
    let packet = datagram_to("subnet.example", 53);
    client.socket.send_to(&packet, client.relay).await.unwrap();
    let subnet: SocketAddr = "10.1.0.9:53".parse().unwrap();
    assert!(
        eventually(|| *lock(&relayed) == [subnet]).await,
        "{:?}",
        lock(&relayed)
    );
    rig.engine.shutdown().await;
}

const LOCAL: &[(&str, &[[u8; 4]])] = &[("local.example", &[[127, 0, 0, 1]])];

async fn echoes(stream: &mut TcpStream) {
    let mut reply = [0u8; 10];
    timeout(PATIENCE, stream.read_exact(&mut reply))
        .await
        .unwrap()
        .unwrap();
    round_trip(stream).await;
}

fn is_the_subnet(record: &ConnRecord) -> bool {
    (record.rule.as_ref(), record.rule_payload.as_ref()) == ("Tailscale", "10.1.0.0/16")
        && record.meta.dst_ip == Some(IpAddr::from([10, 1, 0, 9]))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_a_rule_sends_to_a_node_is_not_looked_up_for_the_subnets() {
    let (dns, asked) = nameserver(RECORDS).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let (hop, to_hop) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nrules:\n  - DOMAIN,mixed.example,hop\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let _stream = socks_to(rig.mixed, "mixed.example", 80).await;
    assert!(
        eventually(|| *lock(&to_hop) == ["mixed.example:80"]).await,
        "{:?}",
        lock(&to_hop)
    );
    assert!(lock(&asked).is_empty(), "{:?}", lock(&asked));
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_the_rules_resolve_into_a_subnet_goes_to_the_network() {
    let (dns, asked) = nameserver(RECORDS).await;
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let (hop, to_hop) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\nrules:\n  - IP-CIDR,192.0.2.0/24,hop\n  - MATCH,hop\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "subnet.example", 80).await;
    echoes(&mut stream).await;
    assert_eq!(*lock(&to_tailnet), ["10.1.0.9:80"]);
    assert!(lock(&to_hop).is_empty());
    assert_eq!(*lock(&asked), ["subnet.example"]);
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    assert!(is_the_subnet(&rig.engine.connections()[0]));
    rig.engine.shutdown().await;
}

/// Direct mode and a rule that ends in DIRECT both dial the name, by itself or restored from
/// a fake IP, so the lookup that dial makes takes it into the network, once per name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_name_that_resolves_into_a_subnet_goes_to_the_network() {
    for mode in ["direct", "rule"] {
        let (dns, asked) = nameserver(RECORDS).await;
        let echo = tcp_echo().await;
        let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
        let listen = port_to_bind_later();
        let rig = joined();
        rig.apply(&format!(
            "mode: {mode}\nipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let mut named = socks_to(rig.mixed, "mixed.example", 80).await;
        echoes(&mut named).await;

        let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        asking
            .send_to(&dns_query("mixed.example"), (Ipv4Addr::LOCALHOST, listen))
            .await
            .unwrap();
        let mut answer = [0u8; 512];
        let (len, _) = timeout(PATIENCE, asking.recv_from(&mut answer))
            .await
            .unwrap()
            .unwrap();
        let fake = Ipv4Addr::from(last_a_record(&answer[..len]));
        assert!(fake.octets().starts_with(&[198, 18]), "{mode}: {fake}");
        let mut faked = socks_to(rig.mixed, &fake.to_string(), 80).await;
        echoes(&mut faked).await;

        assert_eq!(*lock(&to_tailnet), ["10.1.0.9:80", "10.1.0.9:80"], "{mode}");
        assert_eq!(*lock(&asked), ["mixed.example"], "{mode}");
        assert!(
            eventually(|| rig.engine.connection_count() == 2).await,
            "{mode}"
        );
        let records = rig.engine.connections();
        assert!(records.iter().all(|record| is_the_subnet(record)), "{mode}");
        rig.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_name_outside_the_subnets_is_looked_up_once() {
    for rules in [
        "MATCH,DIRECT",
        "IP-CIDR,192.0.2.0/24,REJECT\n  - MATCH,DIRECT",
    ] {
        let (dns, asked) = nameserver(LOCAL).await;
        let echo = tcp_echo().await;
        let (tailnet, to_tailnet) = upstream_socks().await;
        let rig = joined();
        rig.apply(&format!(
            "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - {rules}\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let mut stream = socks_to(rig.mixed, "local.example", echo.port()).await;
        echoes(&mut stream).await;
        assert!(lock(&to_tailnet).is_empty(), "{rules}");
        assert_eq!(*lock(&asked), ["local.example"], "{rules}");
        rig.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_subnets_a_direct_name_is_left_to_its_dial() {
    let (dns, asked) = nameserver(LOCAL).await;
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined_to(Tailnet {
        loopback: false,
        subnets: false,
    });
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "local.example", echo.port()).await;
    echoes(&mut stream).await;
    assert_eq!(*lock(&asked), ["local.example"]);
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

/// The dial of a DIRECT name asks the `direct-nameserver`, whatever the rules' servers said.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_name_the_direct_nameserver_puts_in_a_subnet_goes_to_the_network() {
    const PUBLIC: &[(&str, &[[u8; 4]])] = &[("split.example", &[[203, 0, 113, 5]])];
    const INSIDE: &[(&str, &[[u8; 4]])] = &[("split.example", &[[10, 1, 0, 9]])];
    for rule_records in [PUBLIC, &[]] {
        let (dns, _) = nameserver(rule_records).await;
        let (direct_dns, asked) = nameserver(INSIDE).await;
        let echo = tcp_echo().await;
        let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
        let rig = joined();
        rig.apply(&format!(
            "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - IP-CIDR,192.0.2.0/24,REJECT\n  - MATCH,DIRECT\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let mut stream = socks_to(rig.mixed, "split.example", 80).await;
        echoes(&mut stream).await;
        assert_eq!(*lock(&to_tailnet), ["10.1.0.9:80"], "{rule_records:?}");
        assert_eq!(*lock(&asked), ["split.example"], "{rule_records:?}");
        assert!(eventually(|| rig.engine.connection_count() == 1).await);
        assert!(is_the_subnet(&rig.engine.connections()[0]));
        rig.engine.shutdown().await;
    }
}

/// A name whose answer changes with every question (TTL 0) is sent to the answer it was
/// judged on, which its dial does not ask for again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_name_is_sent_to_the_answer_it_was_judged_on() {
    let (dns, asked) = nameserver_by(|_, before| match before {
        0 => (vec![IpAddr::from([127, 0, 0, 1])], 0),
        _ => (vec![IpAddr::from([10, 1, 0, 9])], 0),
    })
    .await;
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "shifting.example", echo.port()).await;
    echoes(&mut stream).await;
    assert_eq!(*lock(&asked), ["shifting.example"]);
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_smart_group_that_falls_back_to_direct_takes_a_subnet_name_into_the_network() {
    let closed = || {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let (dns, asked) = nameserver(RECORDS).await;
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: dead, type: socks5, server: 127.0.0.1, port: {}}}\n  - {{name: d, type: direct}}\nproxy-groups:\n  - {{name: s, type: smart, proxies: [dead, d], url: 'http://127.0.0.1:{}/', interval: 0}}\nrules:\n  - DOMAIN,mixed.example,s\n  - MATCH,REJECT\n",
        closed(),
        closed()
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "mixed.example", 80).await;
    echoes(&mut stream).await;
    assert_eq!(*lock(&to_tailnet), ["10.1.0.9:80"]);
    assert_eq!(*lock(&asked), ["mixed.example"]);
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    assert!(is_the_subnet(&rig.engine.connections()[0]));
    rig.engine.shutdown().await;
}

/// The rules resolve on the main servers; the datagram goes where the DIRECT servers say.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_datagram_to_a_direct_name_goes_where_the_direct_nameserver_says() {
    const PUBLIC: &[(&str, &[[u8; 4]])] = &[("split.example", &[[203, 0, 113, 5]])];
    const INSIDE: &[(&str, &[[u8; 4]])] = &[("split.example", &[[10, 1, 0, 9]])];
    let (dns, _) = nameserver(PUBLIC).await;
    let (direct_dns, asked) = nameserver(INSIDE).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - IP-CIDR,192.0.2.0/24,REJECT\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let client = associate(rig.mixed).await;
    let packet = datagram_to("split.example", 53);
    client.socket.send_to(&packet, client.relay).await.unwrap();
    let subnet: SocketAddr = "10.1.0.9:53".parse().unwrap();
    assert!(
        eventually(|| *lock(&relayed) == [subnet]).await,
        "{:?}",
        lock(&relayed)
    );
    assert_eq!(*lock(&asked), ["split.example"]);
    rig.engine.shutdown().await;
}

/// A redir-host flow already carries the real address its name was answered with; that
/// address is the one sent to, and the name is not looked up again for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_datagram_to_a_mapped_address_is_sent_there_without_a_lookup() {
    const MAPPED: &[(&str, &[[u8; 4]])] = &[("mapped.example", &[[203, 0, 113, 7]])];
    const INSIDE: &[(&str, &[[u8; 4]])] = &[("mapped.example", &[[10, 1, 0, 9]])];
    let (dns, _) = nameserver(MAPPED).await;
    let (direct_dns, asked) = nameserver(INSIDE).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let listen = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: redir-host\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    asking
        .send_to(&dns_query("mapped.example"), (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    let mut answer = [0u8; 512];
    timeout(PATIENCE, asking.recv_from(&mut answer))
        .await
        .unwrap()
        .unwrap();

    let client = associate(rig.mixed).await;
    let mut packet = vec![0, 0, 0, 1, 203, 0, 113, 7, 0, 53];
    packet.extend_from_slice(b"datagram");
    client.socket.send_to(&packet, client.relay).await.unwrap();
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.host.as_str(), "mapped.example");
    assert_eq!(record.meta.dst_ip, Some(IpAddr::from([203, 0, 113, 7])));
    assert_ne!(record.rule.as_ref(), "Tailscale");
    assert!(lock(&relayed).is_empty(), "{:?}", lock(&relayed));
    assert!(lock(&asked).is_empty(), "{:?}", lock(&asked));
    rig.engine.shutdown().await;
}

#[cfg(feature = "script")]
/// With IPv6 off a dial never tries an AAAA answer, so a subnet address there does not take
/// the flow into the network: the A answer is dialed from the device. A DNS script answers
/// both families whatever the switch says. The record names the address dialed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_the_dial_would_not_try_does_not_take_a_flow_into_the_network() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined();
    let resources = rig.home.path().join("mitm/resources");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(
        resources.join("both.js"),
        "$done({addresses: ['127.0.0.1', 'fd7a:115c:a1e0::9'], ttl: 60});",
    )
    .unwrap();
    rig.apply(&format!(
        "ipv6: false\nhosts:\n  dual.example: script:both\ndns:\n  enable: true\n  ipv6: false\nmitm:\n  enable: true\n  script:\n    - both = type=dns,script-path=both.js\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "dual.example", echo.port()).await;
    echoes(&mut stream).await;
    assert!(lock(&to_tailnet).is_empty(), "{:?}", lock(&to_tailnet));
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.dst_ip, Some(IpAddr::from([127, 0, 0, 1])));
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_name_the_direct_nameserver_cannot_resolve_is_asked_once() {
    let (dns, _) = nameserver(RECORDS).await;
    let (direct_dns, asked) = nameserver(&[]).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "nowhere.example", 80).await;
    let mut rest = Vec::new();
    let closed = timeout(PATIENCE, stream.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "the connection stayed open");
    assert_eq!(*lock(&asked), ["nowhere.example"]);
    assert!(lock(&to_tailnet).is_empty());
    rig.engine.shutdown().await;
}

/// The rules resolve on the main servers and DIRECT asks its own: a datagram goes where
/// DIRECT's servers say whether or not the network has subnet routes, and its record says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subnet_route_elsewhere_does_not_move_a_direct_datagram() {
    const PUBLIC: &[(&str, &[[u8; 4]])] = &[("split.example", &[[203, 0, 113, 5]])];
    const DEVICE: &[(&str, &[[u8; 4]])] = &[("split.example", &[[127, 0, 0, 1]])];
    for subnets in [false, true] {
        let (dns, _) = nameserver(PUBLIC).await;
        let (direct_dns, _) = nameserver(DEVICE).await;
        let (port, reached, _) = both_loopbacks().await;
        let rig = joined_to(Tailnet {
            loopback: false,
            subnets,
        });
        rig.apply(&format!(
            "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\n  direct-nameserver: ['udp://{direct_dns}']\nrules:\n  - IP-CIDR,192.0.2.0/24,REJECT\n  - MATCH,DIRECT\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let client = associate(rig.mixed).await;
        let packet = datagram_to("split.example", port);
        client.socket.send_to(&packet, client.relay).await.unwrap();
        assert!(
            eventually(|| reached.load(Ordering::SeqCst) == 1).await,
            "subnets: {subnets}"
        );
        assert!(eventually(|| rig.engine.connection_count() == 1).await);
        let record = &rig.engine.connections()[0];
        assert_eq!(record.meta.dst_ip, Some(IpAddr::from([127, 0, 0, 1])));
        rig.engine.shutdown().await;
    }
}

/// An inbound that names DIRECT is taken at its word: a name answered inside an accepted
/// subnet is dialed from the device, where the same flow under `MATCH,DIRECT` goes to the
/// network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_direct_keeps_a_name_the_network_would_take() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let (dns, _) = nameserver(RECORDS).await;
    let named = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nlisteners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(named, "subnet.example", echo.port()).await;
    stream.write_all(b"ping").await.unwrap();
    let mut rest = Vec::new();
    let closed = timeout(PATIENCE, stream.read_to_end(&mut rest)).await;
    assert!(closed.is_ok(), "the dial from the device stayed open");
    assert!(lock(&to_tailnet).is_empty(), "{:?}", lock(&to_tailnet));
    let mut stream = socks_to(rig.mixed, "subnet.example", echo.port()).await;
    echoes(&mut stream).await;
    assert_eq!(lock(&to_tailnet).len(), 1);
    rig.engine.shutdown().await;
}

/// The rules' lookup hands a flow to the network only for an accepted subnet route: a name
/// that answers with a peer's address goes on through the rules, with or without a route
/// elsewhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rules_lookup_of_a_peers_address_does_not_take_a_flow() {
    const PEER: &[(&str, &[[u8; 4]])] = &[("peer.example", &[[100, 64, 0, 2]])];
    for subnets in [false, true] {
        let (dns, _) = nameserver(PEER).await;
        let (tailnet, to_tailnet) = upstream_socks().await;
        let rig = joined_to(Tailnet {
            loopback: false,
            subnets,
        });
        rig.apply(&format!(
            "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - IP-CIDR,{PHONE}/32,REJECT\n  - MATCH,DIRECT\n"
        ))
        .await
        .unwrap();
        rig.engine.start_listeners().await;
        let mut stream = socks_to(rig.mixed, "peer.example", 80).await;
        let mut rest = Vec::new();
        let closed = timeout(PATIENCE, stream.read_to_end(&mut rest)).await;
        assert!(closed.is_ok(), "the rejected connection stayed open");
        assert!(
            lock(&to_tailnet).is_empty(),
            "{subnets}: {:?}",
            lock(&to_tailnet)
        );
        rig.engine.shutdown().await;
    }
}

/// A DIRECT stream's record names the address that answered, not the first one tried.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_streams_record_names_the_address_that_answered() {
    const TWO: &[(&str, &[[u8; 4]])] = &[("two.example", &[[255, 255, 255, 255], [127, 0, 0, 1]])];
    let echo = tcp_echo().await;
    let (dns, _) = nameserver(TWO).await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(rig.mixed, "two.example", echo.port()).await;
    echoes(&mut stream).await;
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.dst_ip, Some(IpAddr::from([127, 0, 0, 1])));
    rig.engine.shutdown().await;
}

/// An inbound that names DIRECT to an address the network holds is carried by the network, and
/// its record names that address, not the network's server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_direct_records_the_held_address_it_was_carried_to() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let named = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "listeners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(named, PHONE, echo.port()).await;
    echoes(&mut stream).await;
    assert_eq!(lock(&to_tailnet).len(), 1);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.dst_ip, Some(PHONE.parse().unwrap()));
    rig.engine.shutdown().await;
}

/// An inbound that names DIRECT to a name the network holds is carried there by name; the
/// network's server, which resolves it, is not the address its record names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_direct_to_a_held_name_records_no_address_for_a_remote_answer() {
    let echo = tcp_echo().await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let named = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "listeners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let mut stream = socks_to(named, "phone.tail.example", echo.port()).await;
    echoes(&mut stream).await;
    let carried = lock(&to_tailnet).clone();
    assert_eq!(carried, [format!("phone.tail.example:{}", echo.port())]);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.dst_ip, None);
    rig.engine.shutdown().await;
}

/// A network that holds `late.example` only once told to, after the rules' DNS has answered it.
struct Late(std::sync::atomic::AtomicBool);

#[async_trait]
impl MeshClaims for Late {
    fn name(&self, host: &str) -> NameClaim {
        match host == "late.example" && self.0.load(Ordering::SeqCst) {
            true => NameClaim::Yes,
            false => NameClaim::No,
        }
    }

    fn addr(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn subnet(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

/// A name restored from the address the rules' DNS gave for it, then carried by name to a node
/// that resolves it, records no address: the one it came with is not the one reached.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_direct_records_no_address_a_restored_name_came_with() {
    let echo = tcp_echo().await;
    let (dns, _) = nameserver(&[("late.example", &[[203, 0, 113, 7]])]).await;
    let (tailnet, to_tailnet) = upstream_socks_to(Some(echo.port())).await;
    let (listen, named) = (port_to_bind_later(), port_to_bind_later());
    let late = Arc::new(Late(std::sync::atomic::AtomicBool::new(false)));
    let mesh = late.clone();
    let build = move |config| Engine::with_mesh(config, mesh);
    let rig = Rig::built(
        tempfile::tempdir().unwrap(),
        build,
        Arc::new(NativePlatform::new()),
    );
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: redir-host\n  nameserver: ['udp://{dns}']\nlisteners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let query = dns_query("late.example");
    asking
        .send_to(&query, (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    let mut answer = [0u8; 512];
    let got = timeout(Duration::from_secs(5), asking.recv_from(&mut answer)).await;
    let (len, _) = got.expect("the rules' DNS did not answer").unwrap();
    assert_eq!(last_a_record(&answer[..len]), [203, 0, 113, 7]);
    late.0.store(true, Ordering::SeqCst);
    let mut stream = socks_to(named, "203.0.113.7", echo.port()).await;
    echoes(&mut stream).await;
    let carried = lock(&to_tailnet).clone();
    assert_eq!(carried, [format!("late.example:{}", echo.port())]);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.meta.dst_ip, None);
    rig.engine.shutdown().await;
}

/// An inbound that names DIRECT sends a datagram to an address the network holds through the
/// network, as its streams go, while a name it looks up into a subnet is still sent from the
/// device.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inbound_that_names_direct_sends_a_datagram_to_a_held_address_through_the_network() {
    let (dns, _) = nameserver(RECORDS).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let named = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nlisteners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let by_name = associate(named).await;
    let packet = datagram_to("subnet.example", 54);
    by_name
        .socket
        .send_to(&packet, by_name.relay)
        .await
        .unwrap();
    let subnet = IpAddr::from([10, 1, 0, 9]);
    let sent = || {
        rig.engine
            .connections()
            .iter()
            .any(|r| r.meta.dst_ip == Some(subnet))
    };
    assert!(
        eventually(sent).await,
        "the datagram to the name was not sent"
    );
    let mut clients = Vec::new();
    for ip in [[100, 64, 0, 2], [10, 1, 0, 9]] {
        let client = associate(named).await;
        let mut literal = vec![0, 0, 0, 1];
        literal.extend_from_slice(&ip);
        literal.extend_from_slice(&53u16.to_be_bytes());
        literal.extend_from_slice(b"datagram");
        client.socket.send_to(&literal, client.relay).await.unwrap();
        clients.push(client);
    }
    let held: [SocketAddr; 2] = [
        "100.64.0.2:53".parse().unwrap(),
        "10.1.0.9:53".parse().unwrap(),
    ];
    let both = || held.iter().all(|dst| lock(&relayed).contains(dst));
    assert!(eventually(both).await, "{:?}", lock(&relayed));
    let relayed = lock(&relayed).clone();
    assert_eq!(relayed.len(), 2, "{relayed:?}");
    rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_client_of_an_inbound_that_names_direct_sends_to_a_name_then_a_held_address_apart() {
    sends_to_a_name_and_a_held_address_apart(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_client_of_an_inbound_that_names_direct_sends_to_a_held_address_then_a_name_apart() {
    sends_to_a_name_and_a_held_address_apart(false).await;
}

async fn sends_to_a_name_and_a_held_address_apart(name_first: bool) {
    let (dns, _) = nameserver(&[("here.example", &[[127, 0, 0, 1]])]).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let here = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let named = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nlisteners:\n  - {{name: in-direct, type: mixed, listen: 127.0.0.1, port: {named}, proxy: DIRECT}}\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - MATCH,REJECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let client = associate(named).await;
    let by_name = datagram_to("here.example", here.local_addr().unwrap().port());
    let mut to_phone = vec![0, 0, 0, 1, 100, 64, 0, 2];
    to_phone.extend_from_slice(&53u16.to_be_bytes());
    to_phone.extend_from_slice(b"to-phone");
    let phone: SocketAddr = format!("{PHONE}:53").parse().unwrap();
    let mut buf = [0u8; 64];
    for by_name_now in [name_first, !name_first] {
        if by_name_now {
            client.socket.send_to(&by_name, client.relay).await.unwrap();
            let got = timeout(Duration::from_secs(5), here.recv_from(&mut buf)).await;
            let (len, _) = got
                .expect("the datagram to the name did not arrive")
                .unwrap();
            assert_eq!(&buf[..len], b"datagram");
        } else {
            client
                .socket
                .send_to(&to_phone, client.relay)
                .await
                .unwrap();
            let carried = || lock(&relayed).contains(&phone);
            assert!(eventually(carried).await, "{:?}", lock(&relayed));
        }
    }
    let relayed = lock(&relayed).clone();
    assert_eq!(relayed, [phone], "name first: {name_first}");
    rig.engine.shutdown().await;
}

/// Only a literal address is matched against every address the network holds; a name's
/// answer is matched against its accepted subnet routes, so a peer's address stays DIRECT.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_datagram_to_a_name_answered_with_a_peers_address_stays_on_the_device() {
    const PEER: &[(&str, &[[u8; 4]])] = &[("peer.example", &[[100, 64, 0, 2]])];
    let (dns, _) = nameserver(PEER).await;
    let relayed = Arc::new(Mutex::new(Vec::new()));
    let seen = relayed.clone();
    let tailnet = socks_udp_relay(move |dst| lock(&seen).push(dst)).await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}, udp: true}}\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let client = associate(rig.mixed).await;
    let packet = datagram_to("peer.example", 9);
    client.socket.send_to(&packet, client.relay).await.unwrap();
    assert!(eventually(|| rig.engine.connection_count() == 1).await);
    let record = &rig.engine.connections()[0];
    assert_eq!(record.rule.as_ref(), "Match");
    assert_eq!(record.meta.dst_ip, Some(IpAddr::from([100, 64, 0, 2])));
    assert!(lock(&relayed).is_empty(), "{:?}", lock(&relayed));
    rig.engine.shutdown().await;
}

/// A `direct` node with `smux` hands the name to its mux, not to a dial from the device: the
/// name is not looked up here and not taken into the network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direct_node_with_smux_leaves_a_name_to_its_mux() {
    let (dns, asked) = nameserver(RECORDS).await;
    let (tailnet, to_tailnet) = upstream_socks().await;
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {tailnet}}}\n  - {{name: MUXED, type: direct, smux: {{enabled: true}}}}\nrules:\n  - MATCH,MUXED\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let _stream = socks_to(rig.mixed, "subnet.example", 80).await;
    let mux = "sp.mux.sing-box.arpa";
    assert!(
        eventually(|| lock(&asked).iter().any(|name| name == mux)).await,
        "{:?}",
        lock(&asked)
    );
    assert!(!lock(&asked).iter().any(|name| name == "subnet.example"));
    assert!(lock(&to_tailnet).is_empty(), "{:?}", lock(&to_tailnet));
    rig.engine.shutdown().await;
}

/// A datagram whose name was looked up but whose session never opened lists no address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_datagram_whose_session_fails_lists_no_address_it_looked_up() {
    let (dns, asked) = nameserver(RECORDS).await;
    let closed = port_to_bind_later();
    let rig = joined();
    rig.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://{dns}']\nproxies:\n  - {{name: DOWN, type: socks5, server: 127.0.0.1, port: {closed}, udp: true}}\nrules:\n  - MATCH,DOWN\n"
    ))
    .await
    .unwrap();
    rig.engine.start_listeners().await;
    let client = associate(rig.mixed).await;
    let packet = datagram_to("public.example", 53);
    client.socket.send_to(&packet, client.relay).await.unwrap();
    let failed = || {
        lock(&rig.events.seen).iter().find_map(|event| match event {
            CoreEvent::Request(record) if record.failure.get().is_some() => Some(record.clone()),
            _ => None,
        })
    };
    assert!(eventually(|| failed().is_some()).await);
    assert_eq!(*lock(&asked), ["public.example"]);
    assert_eq!(failed().unwrap().meta.dst_ip, None);
    rig.engine.shutdown().await;
}
