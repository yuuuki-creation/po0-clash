use std::net::SocketAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use concord_common::mesh::{MeshClaims, NameClaim};
use concord_common::sync::lock;
use tokio::sync::Notify;

use super::*;

/// A tailnet that holds `tail.example`, answers its names with 100.64.0.2 and keeps what it was
/// asked. Until `up` it is still coming up and only remembers the suffix.
#[derive(Default)]
struct Tailnet {
    up: AtomicBool,
    came_up: Notify,
    asked: Mutex<Vec<(String, RecordType)>>,
}

impl Tailnet {
    fn running() -> Arc<Tailnet> {
        let tailnet = Arc::new(Tailnet::default());
        tailnet.up.store(true, Ordering::SeqCst);
        tailnet
    }

    fn come_up(&self) {
        self.up.store(true, Ordering::SeqCst);
        self.came_up.notify_waiters();
    }
}

#[async_trait]
impl MeshClaims for Tailnet {
    fn name(&self, host: &str) -> NameClaim {
        let host = host.trim_end_matches('.');
        let held = host.ends_with("tail.example") || host == "phone";
        match (held, self.up.load(Ordering::SeqCst)) {
            (false, _) => NameClaim::No,
            (true, true) => NameClaim::Yes,
            (true, false) => NameClaim::Unsettled,
        }
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        let held = [super::ip("100.64.0.53"), super::ip("100.64.0.2")].contains(&ip);
        held.then(|| Arc::from("peer"))
    }

    fn subnet(&self, _ip: IpAddr) -> Option<Arc<str>> {
        None
    }

    fn completions(&self, host: &str) -> Vec<String> {
        match host.contains('.') {
            true => Vec::new(),
            false => vec![
                format!("{host}.corp.example"),
                format!("{host}.tail.example"),
            ],
        }
    }

    fn has_subnets(&self) -> bool {
        false
    }

    async fn answer(&self, _host: &str, query: &[u8]) -> std::io::Result<Vec<u8>> {
        let req = parse(query);
        let question = req.queries[0].clone();
        lock(&self.asked).push((crate::msg::msg_domain(&req), question.query_type));
        let mut resp = crate::msg::empty_answer(&req);
        resp.metadata.id = req.metadata.id.wrapping_add(1);
        if crate::msg::msg_domain(&req).ends_with("corp.example") {
            resp.metadata.response_code = ResponseCode::NXDomain;
        } else if question.query_type == RecordType::HTTPS
            && question.name.to_utf8().starts_with("ech.")
        {
            resp.answers = https_ech(Some(ECH.to_vec()))(&req).unwrap().answers;
        } else if question.query_type == RecordType::A {
            let ip = Ipv4Addr::new(100, 64, 0, 2);
            resp.answers
                .push(crate::msg::a_record(&question.name, 60, ip));
        }
        Ok(resp.to_vec().unwrap())
    }

    async fn settled(&self) {
        let came_up = self.came_up.notified();
        if !self.up.load(Ordering::SeqCst) {
            came_up.await;
        }
    }
}

fn joined(config: &concord_config::dns::DnsConfig, tailnet: &Arc<Tailnet>) -> Arc<crate::Resolver> {
    let sink = Arc::new(Sink::default());
    let deps = crate::ResolverDeps {
        mesh: Some(tailnet.clone()),
        ..deps(&sink)
    };
    crate::Resolver::new(config, &HostsConfig::default(), deps).unwrap()
}

#[tokio::test]
async fn a_tailnet_name_is_answered_by_the_tailnet_and_no_upstream_sees_it() {
    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let mut cfg = fake_ip_config(server.udp_url());
    cfg.ipv6 = false;
    cfg.nameserver_policy = vec![PolicyEntry {
        key: PolicyKey::Domain("+.tail.example".into()),
        servers: vec![up(&server.udp_url())],
    }];
    let resolver = joined(&cfg, &tailnet);

    let query = query_bytes("phone.tail.example", RecordType::A);
    let reply = parse(&resolver.handle_query(&query, Initiator::App).await.unwrap());
    assert_eq!(first_a(&reply), Some(ip("100.64.0.2")));
    assert_eq!(reply.metadata.id, parse(&query).metadata.id);
    assert!(!resolver.is_fake_ip(ip("100.64.0.2")));
    let text = resolver
        .handle_query(
            &query_bytes("phone.tail.example", RecordType::TXT),
            Initiator::App,
        )
        .await
        .unwrap();
    assert!(parse(&text).answers.is_empty());
    let found = resolver
        .lookup("phone.tail.example", IpVersion::Dual, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(found.v4, vec![ip("100.64.0.2")]);
    assert_eq!(server.hits(), 0);
    assert_eq!(
        *lock(&tailnet.asked),
        [
            ("phone.tail.example".to_string(), RecordType::A),
            ("phone.tail.example".to_string(), RecordType::TXT),
            ("phone.tail.example".to_string(), RecordType::A),
            ("phone.tail.example".to_string(), RecordType::AAAA),
        ]
    );

    assert_eq!(
        first_a(&ask_a(&resolver, "a.fake.test").await),
        Some(ip("198.18.0.4"))
    );
    assert_eq!(lock(&tailnet.asked).len(), 4);
}

#[tokio::test]
async fn a_name_the_tailnet_has_no_address_for_is_not_found_and_stays_inside() {
    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let resolver = joined(&config(&[server.udp_url()]), &tailnet);
    let err = resolver
        .lookup("phone.tail.example", IpVersion::Ipv6, Initiator::App)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("phone.tail.example"), "{err}");
    assert_eq!(server.hits(), 0);
}

#[tokio::test]
async fn hosts_come_before_the_tailnet() {
    let tailnet = Tailnet::running();
    let hosts = HostsConfig {
        entries: vec![HostEntry {
            domain: "phone.tail.example".into(),
            value: ConfigHostValue::Ips(vec![ip("10.0.0.7")]),
        }],
    };
    let sink = Arc::new(Sink::default());
    let deps = crate::ResolverDeps {
        mesh: Some(tailnet.clone()),
        ..deps(&sink)
    };
    let mut cfg = config(&["udp://127.0.0.1:53".to_string()]);
    cfg.use_hosts = true;
    let resolver = crate::Resolver::new(&cfg, &hosts, deps).unwrap();
    assert_eq!(
        first_a(&ask_a(&resolver, "phone.tail.example").await),
        Some(ip("10.0.0.7"))
    );
    assert!(lock(&tailnet.asked).is_empty());
}

#[tokio::test]
async fn a_name_of_a_tailnet_still_coming_up_waits_for_it() {
    let tailnet = Arc::new(Tailnet::default());
    let resolver = joined(&config(&["udp://127.0.0.1:9".to_string()]), &tailnet);
    let asking = tokio::spawn({
        let resolver = resolver.clone();
        async move { ask_a(&resolver, "phone.tail.example").await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!asking.is_finished());
    tailnet.come_up();
    assert_eq!(first_a(&asking.await.unwrap()), Some(ip("100.64.0.2")));
}

#[tokio::test]
async fn the_tailnets_own_lookups_do_not_ask_the_tailnet() {
    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let mut cfg = config(&[server.udp_url()]);
    cfg.ipv6 = false;
    let resolver = joined(&cfg, &tailnet);
    let found = resolver
        .outside_mesh()
        .lookup("control.tail.example", IpVersion::Dual, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(found.v4, vec![ip("10.9.0.1")]);
    assert!(lock(&tailnet.asked).is_empty());
}

fn listening(
    cfg: &concord_config::dns::DnsConfig,
    deps: crate::ResolverDeps,
) -> Arc<crate::Resolver> {
    with_listener(cfg, deps, &HostsConfig::default())
}

fn with_listener(
    cfg: &concord_config::dns::DnsConfig,
    deps: crate::ResolverDeps,
    hosts: &HostsConfig,
) -> Arc<crate::Resolver> {
    let addr = concord_config::net::listen_address(&cfg.listen).unwrap();
    crate::Resolver::replacing(cfg, hosts, deps, None, Some(Arc::new(move || Some(addr)))).unwrap()
}

#[tokio::test]
async fn mesh_self_dns_direct_can_follow_the_main_policy() {
    let listener = serve_tcp(answer_with(Ipv4Addr::new(192, 0, 2, 5))).await;
    let mut cfg = fake_ip_config("rcode://refused".into());
    cfg.listen = listener.addr.to_string();
    cfg.proxy_server_nameserver = vec![up(&listener.tcp_url())];
    cfg.direct_nameserver = cfg.nameserver.clone();
    cfg.direct_nameserver_follow_policy = true;
    cfg.nameserver_policy = vec![PolicyEntry {
        key: PolicyKey::Domain("direct.example".into()),
        servers: vec![up(&listener.tcp_url())],
    }];
    let deps = || wired(&Tailnet::running(), &UdpDialer::new(&[]));
    let resolver = listening(&cfg, deps());
    let unbound = crate::Resolver::new(&cfg, &HostsConfig::default(), deps()).unwrap();
    for view in [resolver.unscripted(), unbound.outside_mesh()] {
        let found = view
            .lookup("direct.example", IpVersion::Ipv4, Initiator::Direct)
            .await
            .unwrap();
        assert_eq!(found.v4, [ip("192.0.2.5")]);
    }
    assert_eq!(listener.hits(), 2);
    let err = resolver
        .outside_mesh()
        .lookup("direct.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("dns.listen"), "{err}");
    let target = serve_tcp(answer_with(Ipv4Addr::new(192, 0, 2, 5))).await;
    cfg.use_hosts = true;
    cfg.nameserver = vec![up(&target.tcp_url())];
    let hosts = HostsConfig {
        entries: vec![HostEntry {
            domain: "direct.example".into(),
            value: ConfigHostValue::Domain("target.example".into()),
        }],
    };
    let resolver = with_listener(&cfg, deps(), &hosts);
    let found = resolver
        .outside_mesh()
        .lookup("direct.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(found.v4, [ip("192.0.2.5")]);
    assert_eq!(target.hits(), 1);
    assert_eq!(listener.hits(), 2);
}

#[tokio::test]
async fn mesh_self_dns_only_redirects_the_matching_proxy_policy_upstream() {
    let main = serve_tcp(answer_with(Ipv4Addr::new(192, 0, 2, 1))).await;
    let other = serve_tcp(answer_with(Ipv4Addr::new(198, 18, 0, 9))).await;
    let listener = serve_tcp(answer_with(Ipv4Addr::new(198, 18, 0, 4))).await;
    let mut cfg = fake_ip_config(main.tcp_url());
    cfg.listen = format!(":{}", listener.addr.port());
    cfg.proxy_server_nameserver = vec![up(&other.tcp_url())];
    cfg.proxy_server_nameserver_policy = vec![PolicyEntry {
        key: PolicyKey::Domain("headscale.example".into()),
        servers: vec![up(&listener.tcp_url())],
    }];
    let resolver = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
    let own = resolver.outside_mesh();
    let lookup = |host| own.lookup(host, IpVersion::Ipv4, Initiator::Proxy);
    assert_eq!(
        lookup("headscale.example").await.unwrap().v4,
        [ip("192.0.2.1")]
    );
    assert_eq!(lookup("derp.example").await.unwrap().v4, [ip("198.18.0.9")]);
    assert_eq!(listener.hits(), 0);
    let ordinary = resolver
        .lookup("headscale.example", IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(ordinary.v4, [ip("198.18.0.4")]);
    cfg.enhanced_mode = EnhancedMode::RedirHost;
    let plain = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
    let ordinary = plain
        .outside_mesh()
        .lookup("headscale.example", IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(ordinary.v4, [ip("198.18.0.4")]);
}

#[tokio::test]
async fn mesh_self_dns_reports_a_recursive_main_and_keeps_other_servers() {
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let mut cfg = fake_ip_config(listener.udp_url());
    cfg.listen = listener.addr.to_string();
    cfg.proxy_server_nameserver = cfg.nameserver.clone();
    let resolver = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
    let err = resolver
        .outside_mesh()
        .lookup("control.example", IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("dns.listen"), "{err}");
    let other = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 2)), Duration::ZERO).await;
    for in_proxy in [true, false] {
        let mut mixed = cfg.clone();
        if in_proxy {
            mixed.proxy_server_nameserver.push(up(&other.udp_url()));
        } else {
            mixed.nameserver.push(up(&other.udp_url()));
        }
        let resolver = listening(&mixed, wired(&Tailnet::running(), &UdpDialer::new(&[])));
        let found = resolver
            .outside_mesh()
            .lookup("control.example", IpVersion::Ipv4, Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(found.v4, [ip("192.0.2.2")]);
    }
    assert_eq!(listener.hits(), 0);
}

#[tokio::test]
async fn mesh_self_dns_does_not_redirect_an_address_at_a_remote_proxy() {
    let proxy = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 3)), Duration::ZERO).await;
    let mut cfg = fake_ip_config("rcode://refused".into());
    cfg.listen = proxy.addr.to_string();
    cfg.proxy_server_nameserver = vec![up(&format!("{}#hop", proxy.udp_url()))];
    let dialer = UdpDialer::new(&["hop"]);
    let deps = crate::ResolverDeps {
        own_dialer: Arc::downgrade(&dialer) as std::sync::Weak<dyn crate::UpstreamTunnel>,
        ..wired(&Tailnet::running(), &UdpDialer::new(&[]))
    };
    let resolver = listening(&cfg, deps);
    let found = resolver
        .outside_mesh()
        .lookup("derp.example", IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(found.v4, [ip("192.0.2.3")]);
    assert_eq!(
        dialer.asked(),
        [("hop".to_string(), Address::Socket(proxy.addr))]
    );
}

#[tokio::test]
async fn an_upstream_on_the_tailnet_is_reached_through_it() {
    let tailnet = Tailnet::running();
    let dialer = UdpDialer::new(&["DIRECT"]);
    let sink = Arc::new(Sink::default());
    let mut deps = deps(&sink);
    deps.mesh = Some(tailnet.clone());
    deps.dialer = Arc::downgrade(&dialer) as std::sync::Weak<dyn crate::UpstreamTunnel>;
    let cfg = config(&[
        "udp://100.64.0.53:53".to_string(),
        "udp://127.0.0.1:9".to_string(),
    ]);
    let resolver = crate::Resolver::new(&cfg, &HostsConfig::default(), deps).unwrap();
    let asking = tokio::spawn(async move { lookup_v4(&resolver, "a.over.test").await });
    let through = concord_test_support::eventually(|| !dialer.asked().is_empty()).await;
    asking.abort();
    assert!(through);
    let on_the_tailnet = (
        "TAILSCALE".to_string(),
        Address::Socket("100.64.0.53:53".parse().unwrap()),
    );
    assert!(dialer.asked().iter().all(|asked| *asked == on_the_tailnet));
}

#[tokio::test]
async fn a_nameserver_list_of_only_tailscale_servers_refuses_and_keeps_off_the_fallback() {
    let fallback = serve_udp(answer_with(Ipv4Addr::new(10, 9, 9, 9)), Duration::ZERO).await;
    for lazy in [false, true] {
        let text = format!(
            "dns:\n  enable: true\n  nameserver: ['ts://office', 'tailscale://office']\n  fallback: ['{}']\n  fallback-lazy-query: {lazy}\n",
            fallback.udp_url()
        );
        let profile = concord_config::load_str(&text, &Default::default()).unwrap();
        let sink = Arc::new(Sink::default());
        let resolver = crate::Resolver::new(&profile.dns, &profile.hosts, deps(&sink)).unwrap();
        assert!(lookup_v4(&resolver, "db.office.example").await.is_err());
        let reply = ask_a(&resolver, "db.office.example").await;
        assert_eq!(reply.metadata.response_code, ResponseCode::Refused);
    }
    assert_eq!(fallback.hits(), 0);
}

#[tokio::test]
async fn each_address_of_a_tcp_upstream_gets_the_carrier_it_needs_and_the_next_is_still_tried() {
    let closed = concord_test_support::free_port();
    let two: Handler = Arc::new(|req| {
        let query = req.queries.first()?;
        let mut resp = crate::msg::empty_answer(req);
        if query.query_type == RecordType::A {
            for ip in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(100, 64, 0, 53)] {
                resp.answers.push(crate::msg::a_record(&query.name, 60, ip));
            }
        }
        Some(resp)
    });
    let bootstrap = serve_udp(two, Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let dialer = UdpDialer::new(&["DIRECT"]);
    let sink = Arc::new(Sink::default());
    let mut deps = deps(&sink);
    deps.mesh = Some(tailnet.clone());
    deps.dialer = Arc::downgrade(&dialer) as std::sync::Weak<dyn crate::UpstreamTunnel>;
    let mut cfg = config(&[format!("tcp://ns.over.test:{closed}")]);
    cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
    cfg.ipv6 = false;
    let resolver = crate::Resolver::new(&cfg, &HostsConfig::default(), deps).unwrap();

    assert!(lookup_v4(&resolver, "a.over.test").await.is_err());
    let on_the_tailnet = (
        "TAILSCALE".to_string(),
        Address::Socket(format!("100.64.0.53:{closed}").parse().unwrap()),
    );
    let connects = lock(&dialer.connects).clone();
    assert!(!connects.is_empty());
    assert!(
        connects.iter().all(|asked| *asked == on_the_tailnet),
        "{connects:?}"
    );
}

fn wired(tailnet: &Arc<Tailnet>, dialer: &Arc<UdpDialer>) -> crate::ResolverDeps {
    let sink = Arc::new(Sink::default());
    crate::ResolverDeps {
        dialer: Arc::downgrade(dialer) as std::sync::Weak<dyn crate::UpstreamTunnel>,
        mesh: Some(tailnet.clone()),
        ..deps(&sink)
    }
}

const ECH: &[u8] = &[0x00, 0x04, 0xfe, 0x0d, 0x00, 0x00];

#[tokio::test]
async fn an_ech_config_of_a_tailnet_name_comes_from_the_tailnets_https_record() {
    let upstream = serve_udp(https_ech(Some(vec![9; 6])), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let resolver = joined(&config(&[upstream.udp_url()]), &tailnet);

    let ech = resolver
        .resolve_ech("ech.tail.example", Initiator::Proxy)
        .await;
    assert_eq!(ech.unwrap(), ECH);
    assert_eq!(upstream.hits(), 0);
}

#[tokio::test]
async fn a_query_by_hand_and_an_ech_lookup_of_a_tailnet_name_stay_inside_too() {
    let upstream = serve_udp(answer_with(Ipv4Addr::new(10, 9, 9, 9)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let resolver = joined(&config(&[upstream.udp_url()]), &tailnet);

    let view = resolver.query("phone.tail.example", "A").await.unwrap();
    assert_eq!(view.answers[0].data, "100.64.0.2");
    let ech = resolver
        .resolve_ech("phone.tail.example", Initiator::Proxy)
        .await;
    assert!(ech.is_err());
    assert_eq!(
        *lock(&tailnet.asked),
        [
            ("phone.tail.example".to_string(), RecordType::A),
            ("phone.tail.example".to_string(), RecordType::HTTPS),
        ]
    );
    assert_eq!(upstream.hits(), 0);
}

#[tokio::test]
async fn a_single_label_is_asked_as_each_name_it_stands_for_and_answered_under_its_own() {
    let upstream = serve_udp(answer_with(Ipv4Addr::new(10, 9, 9, 9)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let resolver = joined(&config(&[upstream.udp_url()]), &tailnet);

    let reply = ask_a(&resolver, "phone").await;
    assert_eq!(first_a(&reply), Some(ip("100.64.0.2")));
    assert_eq!(crate::msg::msg_domain(&reply), "phone");
    assert_eq!(reply.answers[0].name, reply.queries[0].name);
    assert_eq!(
        *lock(&tailnet.asked),
        [
            ("phone.corp.example".to_string(), RecordType::A),
            ("phone.tail.example".to_string(), RecordType::A),
        ]
    );
    assert_eq!(upstream.hits(), 0);
}

#[tokio::test]
async fn an_upstream_named_inside_the_tailnet_is_resolved_and_reached_there() {
    let bootstrap = serve_udp(answer_with(Ipv4Addr::new(10, 9, 9, 9)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let dialer = UdpDialer::new(&["DIRECT"]);
    let port = concord_test_support::free_port();
    let mut cfg = config(&[format!("tcp://ns.tail.example:{port}")]);
    cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
    let resolver =
        crate::Resolver::new(&cfg, &HostsConfig::default(), wired(&tailnet, &dialer)).unwrap();

    assert!(lookup_v4(&resolver, "a.over.test").await.is_err());
    let on_the_tailnet = (
        "TAILSCALE".to_string(),
        Address::Socket(format!("100.64.0.2:{port}").parse().unwrap()),
    );
    let connects = lock(&dialer.connects).clone();
    assert!(!connects.is_empty());
    assert!(
        connects.iter().all(|asked| *asked == on_the_tailnet),
        "{connects:?}"
    );
    assert_eq!(bootstrap.hits(), 0);
}

#[tokio::test]
async fn a_lookup_the_tailnet_makes_for_itself_dials_nothing_through_the_tailnet() {
    let tailnet = Tailnet::running();
    let dialer = UdpDialer::new(&["DIRECT"]);
    let cfg = config(&[
        "udp://100.64.0.53:53".to_string(),
        "tcp://100.64.0.53:53".to_string(),
        "tcp://ns.tail.example:53".to_string(),
    ]);
    let resolver =
        crate::Resolver::new(&cfg, &HostsConfig::default(), wired(&tailnet, &dialer)).unwrap();
    let own = resolver.outside_mesh();
    let lookup = own.lookup("control.example", IpVersion::Ipv4, Initiator::Proxy);
    let _ = tokio::time::timeout(Duration::from_millis(500), lookup).await;
    assert!(dialer.asked().is_empty(), "{:?}", dialer.asked());
    assert!(lock(&dialer.connects).is_empty());
    assert!(lock(&tailnet.asked).is_empty());
}

#[tokio::test]
async fn the_tailnets_own_lookups_reach_a_proxied_or_ruled_server_through_their_own_dialer() {
    let cases = [
        ("tcp://192.0.2.53:53#node", false, "node"),
        ("tcp://192.0.2.53:53", true, crate::RESPECT_RULES),
    ];
    for (server, respect_rules, via) in cases {
        let tailnet = Tailnet::running();
        let (main, own) = (UdpDialer::new(&["node"]), UdpDialer::new(&["node"]));
        let mut cfg = config(&[server.to_string()]);
        cfg.respect_rules = respect_rules;
        let deps = crate::ResolverDeps {
            own_dialer: Arc::downgrade(&own) as std::sync::Weak<dyn crate::UpstreamTunnel>,
            ..wired(&tailnet, &main)
        };
        let resolver = crate::Resolver::new(&cfg, &HostsConfig::default(), deps).unwrap();
        let lookup = resolver.outside_mesh();
        let lookup = lookup.lookup("control.example", IpVersion::Ipv4, Initiator::Proxy);
        let _ = tokio::time::timeout(Duration::from_millis(500), lookup).await;
        assert!(lock(&main.connects).is_empty(), "{via}");
        let dialed = lock(&own.connects).clone();
        assert!(!dialed.is_empty(), "{via}");
        let server: concord_common::Address = "192.0.2.53:53".parse::<SocketAddr>().unwrap().into();
        assert!(
            dialed
                .iter()
                .all(|dial| *dial == (via.to_string(), server.clone())),
            "{dialed:?}"
        );
    }
}

#[tokio::test]
async fn the_tailnets_own_lookup_opens_its_own_connection_to_a_server_already_connected() {
    let (tls, _) = concord_test_support::localhost_tls(rustls::DEFAULT_VERSIONS);
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let accepted = connections.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            accepted.fetch_add(1, Ordering::SeqCst);
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(stream).await {
                    let handler = answer_with(Ipv4Addr::new(10, 9, 0, 1));
                    serve_framed(tls, handler, Arc::new(AtomicUsize::new(0))).await;
                }
            });
        }
    });
    let tailnet = Tailnet::running();
    let mut cfg = config(&[format!("tls://{addr}#skip-cert-verify=true")]);
    cfg.ipv6 = false;
    let resolver = joined(&cfg, &tailnet);
    let own = resolver.outside_mesh();
    let connections = || connections.load(Ordering::SeqCst);

    for name in ["a.example", "b.example"] {
        lookup_v4(&resolver, name).await.unwrap();
    }
    assert_eq!(connections(), 1);
    for name in ["control.example", "relay.example"] {
        own.lookup(name, IpVersion::Ipv4, Initiator::Proxy)
            .await
            .unwrap();
    }
    assert_eq!(connections(), 2);
}

#[tokio::test]
async fn the_tailnets_own_lookups_follow_the_ipv6_switch() {
    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let tailnet = Tailnet::running();
    let resolver = joined(&config(&[server.udp_url()]), &tailnet);
    let own = resolver.outside_mesh();
    let v6_only = || own.lookup("control.example", IpVersion::Ipv6, Initiator::Proxy);

    resolver.set_ipv6(false);
    let refused = v6_only().await.unwrap_err();
    assert!(
        matches!(
            refused.get_ref().and_then(|e| e.downcast_ref()),
            Some(concord_common::CoreError::Ipv6Disabled)
        ),
        "{refused}"
    );
    assert_eq!(server.hits(), 0);

    resolver.set_ipv6(true);
    let _ = v6_only().await;
    assert!(server.hits() > 0);
}

#[tokio::test]
async fn the_tailnets_own_lookups_follow_the_system_servers() {
    let first = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let second = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 2)), Duration::ZERO).await;
    let resolver = joined(&config(&["system://".to_string()]), &Tailnet::running());
    let own = resolver.outside_mesh();
    let lookup = || own.lookup("control.example", IpVersion::Ipv4, Initiator::Proxy);

    resolver.set_system_servers(vec![first.addr]);
    assert_eq!(lookup().await.unwrap().v4, vec![ip("10.9.0.1")]);
    resolver.set_system_servers(vec![second.addr]);
    assert_eq!(lookup().await.unwrap().v4, vec![ip("10.9.0.2")]);
    resolver.set_system_servers(Vec::new());
    assert!(lookup().await.is_err());
}

#[tokio::test]
async fn unsettled_tailnet_past_dns_deadline_returns_timed_out_with_zero_upstream_queries() {
    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let tailnet = Arc::new(Tailnet::default());
    let resolver = joined(&config(&[server.udp_url()]), &tailnet);

    let query = query_bytes("phone.tail.example", RecordType::A);
    let (lookup_res, query_res, ech_res) = tokio::join!(
        resolver.lookup("phone.tail.example", IpVersion::Ipv4, Initiator::Direct),
        resolver.handle_query(&query, Initiator::App),
        resolver.resolve_ech("ech.tail.example", Initiator::Proxy),
    );

    let lookup_err =
        lookup_res.expect_err("unsettled tailnet name must fail with TimedOut past DNS deadline");
    assert_eq!(lookup_err.kind(), std::io::ErrorKind::TimedOut);

    let reply = query_res.expect("handle_query should return SERVFAIL reply on timeout");
    assert_eq!(parse(&reply).metadata.response_code, ResponseCode::ServFail);

    let ech_err =
        ech_res.expect_err("unsettled ECH query must fail with TimedOut past DNS deadline");
    assert_eq!(ech_err.kind(), std::io::ErrorKind::TimedOut);

    assert_eq!(server.hits(), 0);
    assert!(lock(&tailnet.asked).is_empty());
}

#[tokio::test]
async fn post_deadline_empty_view_still_returns_timed_out_with_zero_upstream_queries() {
    struct FlipsToNoAfterFirstCheck {
        calls: AtomicUsize,
    }

    #[async_trait]
    impl MeshClaims for FlipsToNoAfterFirstCheck {
        fn name(&self, _host: &str) -> NameClaim {
            if self.calls.fetch_add(1, Ordering::SeqCst) < 3 {
                NameClaim::Unsettled
            } else {
                NameClaim::No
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
            unreachable!("timed-out unsettled query must not call answer")
        }

        async fn settled(&self) {
            std::future::pending::<()>().await;
        }
    }

    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let claims = Arc::new(FlipsToNoAfterFirstCheck {
        calls: AtomicUsize::new(0),
    });
    let sink = Arc::new(Sink::default());
    let deps = crate::ResolverDeps {
        mesh: Some(claims.clone()),
        ..deps(&sink)
    };
    let resolver =
        crate::Resolver::new(&config(&[server.udp_url()]), &HostsConfig::default(), deps).unwrap();

    let query = query_bytes("phone.tail.example", RecordType::A);
    let (lookup_res, query_res, ech_res) = tokio::join!(
        resolver.lookup("phone.tail.example", IpVersion::Ipv4, Initiator::Direct),
        resolver.handle_query(&query, Initiator::App),
        resolver.resolve_ech("ech.tail.example", Initiator::Proxy),
    );
    assert_eq!(lookup_res.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(
        parse(&query_res.unwrap()).metadata.response_code,
        ResponseCode::ServFail
    );
    assert_eq!(ech_res.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(server.hits(), 0);
    assert_eq!(
        claims.calls.load(Ordering::SeqCst),
        3,
        "holder must not re-read name() after deadline timeout"
    );
}

#[tokio::test]
async fn simultaneous_deadline_and_settled_returns_timed_out_with_zero_upstream_queries() {
    struct SimultaneousSettled {
        settled: AtomicBool,
        parked: AtomicUsize,
        calls: AtomicUsize,
        notify: Notify,
    }

    #[async_trait]
    impl MeshClaims for SimultaneousSettled {
        fn name(&self, _host: &str) -> NameClaim {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.settled.load(Ordering::SeqCst) {
                NameClaim::No
            } else {
                NameClaim::Unsettled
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
            unreachable!("timed-out unsettled query must not call answer")
        }

        async fn settled(&self) {
            let fut = self.notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            self.parked.fetch_add(1, Ordering::SeqCst);
            if !self.settled.load(Ordering::SeqCst) {
                fut.await;
            }
        }
    }

    let server = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let claims = Arc::new(SimultaneousSettled {
        settled: AtomicBool::new(false),
        parked: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
        notify: Notify::new(),
    });
    let sink = Arc::new(Sink::default());
    let deps = crate::ResolverDeps {
        mesh: Some(claims.clone()),
        ..deps(&sink)
    };
    let resolver =
        crate::Resolver::new(&config(&[server.udp_url()]), &HostsConfig::default(), deps).unwrap();

    let query = query_bytes("phone.tail.example", RecordType::A);
    let lookup_task = tokio::spawn({
        let resolver = resolver.clone();
        async move {
            resolver
                .lookup("phone.tail.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    let query_task = tokio::spawn({
        let resolver = resolver.clone();
        async move { resolver.handle_query(&query, Initiator::App).await }
    });
    let ech_task = tokio::spawn({
        let resolver = resolver.clone();
        async move {
            resolver
                .resolve_ech("ech.tail.example", Initiator::Proxy)
                .await
        }
    });

    while claims.parked.load(Ordering::SeqCst) < 3 {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;

    // Block the current_thread runtime past DNS_TIMEOUT, then mark settled + notify before
    // yielding so both `sleep_until(deadline)` and `mesh.settled()` are ready in the same poll.
    std::thread::sleep(crate::resolver::DNS_TIMEOUT + Duration::from_millis(50));
    claims.settled.store(true, Ordering::SeqCst);
    claims.notify.notify_waiters();

    let lookup_res = lookup_task.await.unwrap();
    let query_res = query_task.await.unwrap();
    let ech_res = ech_task.await.unwrap();

    assert_eq!(lookup_res.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(
        parse(&query_res.unwrap()).metadata.response_code,
        ResponseCode::ServFail
    );
    assert_eq!(ech_res.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(server.hits(), 0);
    assert_eq!(
        claims.calls.load(Ordering::SeqCst),
        3,
        "deadline must take priority when settled() becomes ready in the same poll"
    );
}

#[tokio::test]
async fn waited_guarded_name_withdrawn_on_settle_fails_while_cold_start_unsettled_falls_through() {
    struct ToggleClaim {
        initial: NameClaim,
        settled: AtomicBool,
        parked: AtomicUsize,
        notify: Notify,
    }

    #[async_trait]
    impl MeshClaims for ToggleClaim {
        fn name(&self, _host: &str) -> NameClaim {
            if self.settled.load(Ordering::SeqCst) {
                NameClaim::No
            } else {
                self.initial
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
            unreachable!("withdrawn claim must not call answer")
        }

        async fn settled(&self) {
            let fut = self.notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            self.parked.fetch_add(1, Ordering::SeqCst);
            if !self.settled.load(Ordering::SeqCst) {
                fut.await;
            }
        }
    }

    let upstream = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 1)), Duration::ZERO).await;
    let fallback = serve_udp(answer_with(Ipv4Addr::new(10, 9, 0, 2)), Duration::ZERO).await;
    let mut cfg = config(&[upstream.udp_url()]);
    cfg.fallback = vec![up(&fallback.udp_url())];
    cfg.ipv6 = false;

    // 1. Guarded (inherited handover claim) -> withdrawn to No after waiting:
    //    THIS request must fail with ZERO upstream & fallback queries, while a NEW request succeeds.
    let guarded = Arc::new(ToggleClaim {
        initial: NameClaim::Guarded,
        settled: AtomicBool::new(false),
        parked: AtomicUsize::new(0),
        notify: Notify::new(),
    });
    let sink = Arc::new(Sink::default());
    let mut deps_g = deps(&sink);
    deps_g.mesh = Some(guarded.clone());
    let resolver_g = crate::Resolver::new(&cfg, &HostsConfig::default(), deps_g).unwrap();
    let q = query_bytes("solo.a.test", RecordType::A);
    let lookup_task = tokio::spawn({
        let r = resolver_g.clone();
        async move {
            r.lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    let query_task = tokio::spawn({
        let r = resolver_g.clone();
        async move { r.handle_query(&q, Initiator::App).await }
    });
    while guarded.parked.load(Ordering::SeqCst) < 2 {
        tokio::task::yield_now().await;
    }
    guarded.settled.store(true, Ordering::SeqCst);
    guarded.notify.notify_waiters();

    assert_eq!(
        lookup_task.await.unwrap().unwrap_err().kind(),
        std::io::ErrorKind::NotConnected
    );
    assert_eq!(
        parse(&query_task.await.unwrap().unwrap())
            .metadata
            .response_code,
        ResponseCode::ServFail
    );
    assert_eq!(upstream.hits(), 0);
    assert_eq!(fallback.hits(), 0);

    // Subsequent new request sees No immediately on first check -> resolves via profile upstream.
    let fresh = resolver_g
        .lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(fresh.v4, vec![Ipv4Addr::new(10, 9, 0, 1)]);
    assert_eq!(upstream.hits(), 1);

    // 2. Ordinary cold-start Unsettled -> withdrawn to No after waiting: preserves cold-start
    //    semantics and falls through to profile upstream cleanly.
    let cold = Arc::new(ToggleClaim {
        initial: NameClaim::Unsettled,
        settled: AtomicBool::new(false),
        parked: AtomicUsize::new(0),
        notify: Notify::new(),
    });
    let mut deps_c = deps(&sink);
    deps_c.mesh = Some(cold.clone());
    let resolver_c = crate::Resolver::new(&cfg, &HostsConfig::default(), deps_c).unwrap();
    let cold_task = tokio::spawn({
        let r = resolver_c.clone();
        async move {
            r.lookup("old.cold.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    while cold.parked.load(Ordering::SeqCst) < 1 {
        tokio::task::yield_now().await;
    }
    cold.settled.store(true, Ordering::SeqCst);
    cold.notify.notify_waiters();
    let cold_res = cold_task.await.unwrap().unwrap();
    assert_eq!(cold_res.v4, vec![Ipv4Addr::new(10, 9, 0, 1)]);
}

#[tokio::test]
async fn mesh_self_dns_system_default_and_direct_keep_the_wrappers() {
    use hickory_proto::rr::rdata::opt::EdnsCode;
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let main = serve_udp(
        Arc::new(|req| {
            if crate::msg::msg_domain(req) == "ecs.example" {
                req.edns.as_ref()?.option(EdnsCode::Subnet)?;
            }
            answer_with(Ipv4Addr::new(192, 0, 2, 1))(req)
        }),
        Duration::ZERO,
    )
    .await;
    let mut cfg = fake_ip_config(main.udp_url());
    cfg.listen = listener.addr.to_string();
    cfg.direct_nameserver = vec![up(&format!(
        "{}#ecs=192.0.2.0/24&disable-ipv6=true",
        listener.udp_url()
    ))];
    cfg.proxy_server_nameserver = vec![up("system://")];
    cfg.default_nameserver = vec![up(&listener.udp_url())];
    let resolver = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
    resolver.set_system_servers(vec![listener.addr]);
    for (host, source) in [
        ("system.example", Initiator::Proxy),
        ("ecs.example", Initiator::Direct),
    ] {
        let lookup = || {
            resolver
                .own
                .as_ref()
                .unwrap()
                .lookup(host, IpVersion::Ipv4, source)
        };
        let (one, two) = tokio::join!(lookup(), lookup());
        for found in [one, two, lookup().await] {
            assert_eq!(found.unwrap().v4, [ip("192.0.2.1")]);
        }
    }
    assert!(
        resolver
            .own
            .as_ref()
            .unwrap()
            .lookup("disabled.example", IpVersion::Ipv6, Initiator::Direct)
            .await
            .is_err()
    );
    let ordinary = resolver
        .default
        .lookup_v4("bootstrap.example", Initiator::Other)
        .await
        .unwrap();
    assert_eq!(ordinary.v4, [ip("198.18.0.4")]);
    let found = resolver
        .own
        .as_ref()
        .unwrap()
        .default
        .lookup_v4("bootstrap.example", Initiator::Other)
        .await
        .unwrap();
    assert_eq!(found.v4, [ip("192.0.2.1")]);
    assert_eq!(main.hits(), 3);
    assert_eq!(listener.hits(), 1);
    assert!(resolver.find_host_by_ip(ip("192.0.2.1")).is_none());
}

#[tokio::test]
async fn mesh_self_dns_internal_answers_skip_mapping_and_synthesis() {
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let main = serve_udp(
        Arc::new(|req| {
            if req.queries[0].query_type == RecordType::HTTPS {
                return https_ech(Some(ECH.to_vec()))(req);
            }
            let mut resp = crate::msg::empty_answer(req);
            resp.answers.push(crate::msg::aaaa_record(
                &req.queries[0].name,
                60,
                "2001:db8::2".parse().unwrap(),
            ));
            Some(resp)
        }),
        Duration::ZERO,
    )
    .await;
    let mut cfg = fake_ip_config(main.udp_url());
    cfg.listen = listener.addr.to_string();
    cfg.proxy_server_nameserver = vec![up(&listener.udp_url())];
    cfg.use_hosts = true;
    let hosts = HostsConfig {
        entries: vec![HostEntry {
            domain: "fixed.example".into(),
            value: ConfigHostValue::Ips(vec![ip("192.0.2.7")]),
        }],
    };
    for enabled in [true, false] {
        cfg.ipv6 = enabled;
        let resolver = with_listener(
            &cfg,
            wired(&Tailnet::running(), &UdpDialer::new(&[])),
            &hosts,
        );
        let own = resolver.own.as_ref().unwrap();
        let group = own.proxy.as_ref().unwrap();
        let query = query_bytes("v6.example", RecordType::AAAA);
        assert!(
            parse(&resolver.handle_query(&query, Initiator::App).await.unwrap())
                .answers
                .is_empty()
        );
        let answer = group
            .exchange(&parse(&query), Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(answer.answers.len(), usize::from(enabled));
        if enabled {
            assert_eq!(crate::msg::answer_ips(&answer), [ip("2001:db8::2")]);
        }
        assert_eq!(
            own.resolve_ech("ech.example", Initiator::Proxy)
                .await
                .unwrap(),
            ECH
        );
        assert!(own.find_host_by_ip(ip("192.0.2.7")).is_none());
        let fixed = group
            .lookup_v4("fixed.example", Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(fixed.v4, [ip("192.0.2.7")]);
        assert!(resolver.find_host_by_ip(ip("192.0.2.7")).is_none());
        assert!(own.find_host_by_ip(ip("192.0.2.7")).is_none());
        assert_eq!(
            first_a(&ask_a(&resolver, "fixed.example").await),
            Some(ip("192.0.2.7"))
        );
        assert!(resolver.find_host_by_ip(ip("192.0.2.7")).is_some());
    }
    assert_eq!(main.hits(), 3);
    assert_eq!(listener.hits(), 0);
}

#[tokio::test]
async fn mesh_self_dns_real_a_skips_reverse_mapping() {
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let main = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 1)), Duration::ZERO).await;
    let mut cfg = fake_ip_config(main.udp_url());
    cfg.listen = listener.addr.to_string();
    cfg.proxy_server_nameserver = vec![up(&listener.udp_url())];
    let host = "real.example";
    cfg.fake_ip_filter = vec![host.into()];
    let resolver = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
    let own = resolver.own.as_ref().unwrap();
    let real = ip("192.0.2.1");
    let found = own
        .lookup(host, IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap();
    assert_eq!(found.v4, [real]);
    assert_eq!(main.hits(), 1);
    assert!(own.find_host_by_ip(real).is_none());
    assert!(resolver.find_host_by_ip(real).is_none());
    assert_eq!(first_a(&ask_a(&resolver, host).await), Some(real));
    assert_eq!(resolver.find_host_by_ip(real).as_deref(), Some(host));
    assert!(own.find_host_by_ip(real).is_none());
    assert_eq!(main.hits(), 2);
    assert_eq!(listener.hits(), 0);
}

#[tokio::test]
async fn mesh_self_dns_tcp_keeps_the_internal_error() {
    check_tcp_loop(false).await;
}

#[tokio::test]
async fn mesh_self_dns_truncated_udp_keeps_the_internal_error() {
    check_tcp_loop(true).await;
}

async fn check_tcp_loop(truncated: bool) {
    use concord_common::{SockOpts, SocketFactory};
    struct RefuseTcp {
        inner: Arc<dyn SocketFactory>,
        attempts: Mutex<Vec<SocketAddr>>,
    }
    #[async_trait]
    impl SocketFactory for RefuseTcp {
        async fn connect_tcp(
            &self,
            addr: SocketAddr,
            _: &SockOpts,
        ) -> std::io::Result<tokio::net::TcpStream> {
            lock(&self.attempts).push(addr);
            Err(std::io::ErrorKind::ConnectionRefused.into())
        }
        fn bind_udp(
            &self,
            peer: IpAddr,
            opts: &SockOpts,
        ) -> std::io::Result<tokio::net::UdpSocket> {
            self.inner.bind_udp(peer, opts)
        }
    }
    let bootstrap = serve_udp(
        Arc::new(|req| {
            let mut reply = crate::msg::empty_answer(req);
            for addr in [Ipv4Addr::LOCALHOST, Ipv4Addr::new(127, 0, 0, 2)] {
                reply
                    .answers
                    .push(crate::msg::a_record(&req.queries[0].name, 60, addr));
            }
            Some(reply)
        }),
        Duration::ZERO,
    )
    .await;
    let other = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 2)), Duration::ZERO).await;
    for mixed in [false, true] {
        let published = Arc::new(AtomicBool::new(!truncated));
        let publish = published.clone();
        let listener = serve_udp(
            Arc::new(move |req| {
                publish.store(true, Ordering::SeqCst);
                let mut reply = crate::msg::empty_answer(req);
                reply.metadata.truncation = true;
                Some(reply)
            }),
            Duration::ZERO,
        )
        .await;
        let addr = listener.addr;
        let port = addr.port();
        let (main, proxy) = if truncated {
            (listener.udp_url(), format!("udp://ns.example:{port}"))
        } else {
            (format!("tcp://ns.example:{port}"), listener.udp_url())
        };
        let mut cfg = fake_ip_config(main);
        cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
        cfg.proxy_server_nameserver = vec![up(&proxy)];
        if mixed {
            cfg.proxy_server_nameserver.push(up(&other.udp_url()));
        }
        let mut deps = wired(&Tailnet::running(), &UdpDialer::new(&[]));
        deps.ipv6 = false;
        let sockets = Arc::new(RefuseTcp {
            inner: deps.sockets,
            attempts: Mutex::default(),
        });
        deps.sockets = sockets.clone();
        let resolver = crate::Resolver::replacing(
            &cfg,
            &HostsConfig::default(),
            deps,
            None,
            Some(Arc::new(move || {
                published.load(Ordering::SeqCst).then_some(addr)
            })),
        )
        .unwrap();
        let result = resolver
            .outside_mesh()
            .lookup("control.example", IpVersion::Ipv4, Initiator::Proxy)
            .await;
        let attempts = lock(&sockets.attempts);
        if mixed {
            assert_eq!(result.unwrap().v4, [ip("192.0.2.2")]);
        } else {
            assert_eq!(listener.hits(), usize::from(truncated));
            let err = result.unwrap_err();
            assert!(
                err.to_string().contains("dns.listen"),
                "{err}, dials: {attempts:?}"
            );
        }
        assert!(attempts.is_empty(), "{attempts:?}");
    }
}

#[tokio::test]
async fn mesh_self_dns_checks_the_resolved_peer_and_the_tcp_retry() {
    let published = Arc::new(AtomicBool::new(false));
    let publish = published.clone();
    let listener = serve_udp(
        Arc::new(move |req| {
            publish.store(true, Ordering::SeqCst);
            let mut reply = crate::msg::empty_answer(req);
            reply.metadata.truncation = true;
            Some(reply)
        }),
        Duration::ZERO,
    )
    .await;
    let bootstrap = serve_udp(answer_with(Ipv4Addr::LOCALHOST), Duration::ZERO).await;
    let main = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 1)), Duration::ZERO).await;
    let mut cfg = fake_ip_config(main.udp_url());
    cfg.default_nameserver = vec![up(&bootstrap.udp_url())];
    cfg.proxy_server_nameserver = vec![up(&format!(
        "udp://resolver.example:{}",
        listener.addr.port()
    ))];
    let addr = SocketAddr::new(ip("::ffff:127.0.0.1"), listener.addr.port());
    let mut wiring = wired(&Tailnet::running(), &UdpDialer::new(&[]));
    wiring.ipv6 = false;
    let resolver = crate::Resolver::replacing(
        &cfg,
        &HostsConfig::default(),
        wiring,
        None,
        Some(Arc::new(move || {
            published.load(Ordering::SeqCst).then_some(addr)
        })),
    )
    .unwrap();
    for name in ["retry.example", "next.example"] {
        let got = resolver
            .outside_mesh()
            .lookup(name, IpVersion::Ipv4, Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(got.v4, [ip("192.0.2.1")]);
    }
    assert_eq!(listener.hits(), 1);
    assert_eq!(bootstrap.hits(), 1);
    assert_eq!(main.hits(), 2);
}

#[tokio::test]
async fn mesh_self_dns_fallback_and_main_use_the_alias_target() {
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let target = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 1)), Duration::ZERO).await;
    for fallback in [false, true] {
        let mut cfg = fake_ip_config(listener.udp_url());
        cfg.listen = listener.addr.to_string();
        cfg.use_hosts = true;
        if fallback {
            cfg.fallback = cfg.nameserver.clone();
            cfg.nameserver = vec![up("rcode://refused")];
            cfg.fallback_filter.domain = vec!["alias.example".into()];
        }
        cfg.nameserver_policy = vec![PolicyEntry {
            key: PolicyKey::Domain("target.example".into()),
            servers: vec![up(&target.udp_url())],
        }];
        let hosts = HostsConfig {
            entries: vec![HostEntry {
                domain: "alias.example".into(),
                value: ConfigHostValue::Domain("target.example".into()),
            }],
        };
        let resolver = with_listener(
            &cfg,
            wired(&Tailnet::running(), &UdpDialer::new(&[])),
            &hosts,
        );
        let group = &resolver.own.as_ref().unwrap().main;
        let query = parse(&query_bytes("alias.example", RecordType::A));
        let response = group.exchange(&query, Initiator::Proxy).await.unwrap();
        assert_eq!(response.metadata.id, query.metadata.id);
        assert_eq!(response.queries, query.queries);
        assert_eq!(response.metadata.response_code, ResponseCode::NoError);
        assert_eq!(response.answers[0].record_type(), RecordType::CNAME);
        assert_eq!(first_a(&response), Some(ip("192.0.2.1")));
    }
    assert_eq!(listener.hits(), 0);
    assert_eq!(target.hits(), 2);
}

#[tokio::test]
async fn mesh_self_dns_default_cannot_reenter_the_same_main_question() {
    let listener = serve_udp(answer_with(Ipv4Addr::LOCALHOST), Duration::ZERO).await;
    for via in ["", "#DIRECT"] {
        let mut cfg = fake_ip_config(format!("tcp://ns.example:53{via}"));
        cfg.listen = listener.addr.to_string();
        cfg.default_nameserver = vec![up(&listener.udp_url())];
        let dialer = UdpDialer::new(&["DIRECT"]);
        let mut wiring = wired(&Tailnet::running(), &dialer);
        wiring.own_dialer = wiring.dialer.clone();
        wiring.ipv6 = false;
        let resolver = listening(&cfg, wiring);
        let err = resolver
            .outside_mesh()
            .lookup("test.example", IpVersion::Ipv4, Initiator::Rule)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("dns.listen"), "{err}");
        assert!(dialer.connects().is_empty());
    }
    assert_eq!(listener.hits(), 0);
}

#[tokio::test]
async fn mesh_self_dns_routed_dns_still_reaches_the_chosen_dialer() {
    let server = serve_udp(answer_with(Ipv4Addr::new(192, 0, 2, 3)), Duration::ZERO).await;
    for (fragment, via) in [
        ("#DIRECT", "DIRECT"),
        ("#RULES", crate::RESPECT_RULES),
        ("", crate::RESPECT_RULES),
    ] {
        let dialer = UdpDialer::new(&["DIRECT"]);
        let mut cfg = fake_ip_config(format!("{}{fragment}", server.udp_url()));
        cfg.listen = server.addr.to_string();
        cfg.respect_rules = fragment.is_empty();
        let mut deps = wired(&Tailnet::running(), &dialer);
        deps.own_dialer = deps.dialer.clone();
        let resolver = listening(&cfg, deps);
        assert_eq!(
            lookup_v4(resolver.own.as_ref().unwrap(), "routed.example")
                .await
                .unwrap(),
            [ip("192.0.2.3")]
        );
        assert_eq!(
            dialer.asked(),
            [(via.to_owned(), Address::Socket(server.addr))]
        );
    }
    assert_eq!(server.hits(), 3);
}

#[tokio::test]
async fn mesh_self_dns_requires_a_compatible_address_and_port() {
    let external = serve_tcp(answer_with(Ipv4Addr::new(192, 0, 2, 20))).await;
    let main = serve_tcp(answer_with(Ipv4Addr::new(192, 0, 2, 10))).await;
    let mut cfg = fake_ip_config(main.tcp_url());
    cfg.proxy_server_nameserver = vec![up(&external.tcp_url())];
    let port = external.addr.port();
    for addr in [
        format!("127.0.0.1:{}", port - 1),
        format!("127.0.0.2:{port}"),
        format!("[::1]:{port}"),
    ] {
        cfg.listen = addr;
        let resolver = listening(&cfg, wired(&Tailnet::running(), &UdpDialer::new(&[])));
        let found = resolver
            .outside_mesh()
            .lookup("control.example", IpVersion::Ipv4, Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(found.v4, [ip("192.0.2.20")]);
    }
    assert_eq!(main.hits(), 0);
    assert_eq!(external.hits(), 3);
}

#[tokio::test]
async fn mesh_self_dns_a_distinct_question_or_outbound_is_not_a_loop() {
    use concord_common::dial::{DnsHop, THROUGH};
    use hickory_proto::rr::DNSClass;
    let listener = serve_udp(answer_with(Ipv4Addr::new(198, 18, 0, 4)), Duration::ZERO).await;
    let mut cfg = fake_ip_config("rcode://name_error".into());
    cfg.listen = listener.addr.to_string();
    cfg.proxy_server_nameserver = vec![up(&listener.udp_url())];
    cfg.use_hosts = true;
    let hosts = HostsConfig {
        entries: vec![HostEntry {
            domain: "alias.example".into(),
            value: ConfigHostValue::Domain("target.example".into()),
        }],
    };
    let query = parse(&query_bytes("alias.example", RecordType::A));
    let key = |name, kind, class| {
        let mut req = parse(&query_bytes(name, kind));
        req.queries[0].query_class = class;
        Arc::<str>::from(crate::msg::cache_key(&req.queries[0]))
    };
    for hop in [
        DnsHop::Listener(key("other.example", RecordType::A, DNSClass::IN)),
        DnsHop::Listener(key("target.example", RecordType::AAAA, DNSClass::IN)),
        DnsHop::Listener(key("target.example", RecordType::A, DNSClass::CH)),
        DnsHop::Outbound(key("target.example", RecordType::A, DNSClass::IN)),
    ] {
        let resolver = with_listener(
            &cfg,
            wired(&Tailnet::running(), &UdpDialer::new(&[])),
            &hosts,
        );
        let group = resolver.own.as_ref().unwrap().proxy.as_ref().unwrap();
        let reply = THROUGH
            .scope(Arc::from([hop]), group.exchange(&query, Initiator::Proxy))
            .await
            .unwrap();
        assert_eq!(reply.metadata.response_code, ResponseCode::NXDomain);
        assert_eq!(reply.queries, query.queries);
        assert_eq!(reply.metadata.id, query.metadata.id);
        assert_eq!(reply.answers[0].record_type(), RecordType::CNAME);
    }
    assert_eq!(listener.hits(), 0);
}
