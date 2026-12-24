use std::sync::atomic::AtomicU8;

use concord_engine::OutboundIpResult;

use super::*;

const BODY: &str = "203.0.113.7";

/// An address source behind two SOCKS nodes that deliver to it whatever they are asked for.
struct Exit {
    rig: Rig,
    url: String,
    port: u16,
    hits: Arc<AtomicUsize>,
    proxies: String,
}

impl Exit {
    async fn new(host: &str) -> Exit {
        let (server, hits) = http_server(HashMap::from([("/ip", BODY)])).await;
        let port = server.port();
        let (n1, _) = upstream_socks_to(Some(port)).await;
        let (n2, _) = upstream_socks_to(Some(port)).await;
        Exit {
            rig: Rig::new(),
            url: format!("http://{host}:{port}/ip"),
            port,
            hits,
            proxies: format!(
                "proxies:\n  - {{name: n1, type: socks5, server: 127.0.0.1, port: {n1}}}\n  \
                 - {{name: n2, type: socks5, server: 127.0.0.1, port: {n2}}}\n"
            ),
        }
    }

    async fn apply(&self, rest: &str) {
        let config = format!("{}{rest}", self.proxies);
        self.rig.apply(&config).await.unwrap();
    }

    async fn ask(&self, reuse: Option<&OutboundIpResult>) -> OutboundIpResult {
        let token = reuse.and_then(|answer| answer.route.clone());
        let urls = vec![self.url.clone()];
        let engine = &self.rig.engine;
        engine
            .probe_outbound_ip(String::new(), urls, 5000, token)
            .await
    }

    async fn asked(&self, reuse: Option<&OutboundIpResult>, chains: &[&str]) -> OutboundIpResult {
        let before = self.hits.load(Ordering::SeqCst);
        let answer = self.ask(reuse).await;
        assert!(!answer.reused, "{answer:?}");
        assert_eq!(answer.body, BODY, "{answer:?}");
        assert_eq!(answer.chains, chains, "{answer:?}");
        assert_eq!(self.hits.load(Ordering::SeqCst), before + 1);
        answer
    }

    async fn reused(&self, earlier: &OutboundIpResult) {
        let before = self.hits.load(Ordering::SeqCst);
        let answer = self.ask(Some(earlier)).await;
        assert!(answer.reused, "{answer:?}");
        assert_eq!(answer.route, earlier.route);
        assert_eq!(answer.core_epoch, earlier.core_epoch);
        assert_eq!(self.hits.load(Ordering::SeqCst), before);
    }

    async fn select(&self, group: &str, member: &str) {
        let before = self.rig.engine.route_view().stamp.version;
        assert!(self.rig.engine.select(group, member).await.unwrap().changed);
        assert!(eventually(|| self.rig.engine.route_view().stamp.version > before).await);
    }

    fn home(&self) -> String {
        format!(
            "proxy-groups:\n  - {{name: G, type: select, proxies: [n1, n2]}}\n  \
             - {{name: Other, type: select, proxies: [n1, n2]}}\n\
             rules:\n  - DST-PORT,{},G\n  - MATCH,Other\n",
            self.port
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unrelated_switch_keeps_the_answer_and_one_on_the_chain_asks_again() {
    let exit = Exit::new("127.0.0.1").await;
    exit.apply(&exit.home()).await;
    let first = exit.asked(None, &["n1", "G"]).await;

    exit.select("Other", "n2").await;
    exit.reused(&first).await;

    exit.select("G", "n2").await;
    let second = exit.asked(Some(&first), &["n2", "G"]).await;
    exit.select("Other", "n1").await;
    exit.reused(&second).await;
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_set_update_beside_an_unrelated_switch_asks_again() {
    let exit = Exit::new("127.0.0.1").await;
    let (sets, _) = http_server(HashMap::from([("/r.txt", "DST-PORT,1\n")])).await;
    exit.apply(&format!(
        "rule-providers:\n  local:\n    type: http\n    behavior: classical\n    format: text\n    \
         url: http://{sets}/r.txt\n    path: rules/r.txt\n\
         proxy-groups:\n  - {{name: G, type: select, proxies: [n1]}}\n  \
         - {{name: H, type: select, proxies: [n2]}}\n  \
         - {{name: Other, type: select, proxies: [n1, n2]}}\n\
         rules:\n  - DST-PORT,{},DIRECT\n  - RULE-SET,local,H\n  - DST-PORT,{},G\n  - MATCH,Other\n",
        sets.port(),
        exit.port
    ))
    .await;
    exit.rig.engine.start_listeners().await;
    assert!(wait_loaded(&exit.rig, "local").await);
    let first = exit.asked(None, &["n1", "G"]).await;

    let providers = exit.rig.engine.providers();
    let content = format!("DST-PORT,{}\n", exit.port);
    let (loaded, ()) = tokio::join!(
        providers.side_load("local", content),
        exit.select("Other", "n2")
    );
    loaded.unwrap();
    exit.asked(Some(&first), &["n2", "H"]).await;
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_group_that_passed_the_target_on_asks_again_once_it_takes_it() {
    let exit = Exit::new("127.0.0.1").await;
    exit.apply(&format!(
        "proxy-groups:\n  - {{name: G, type: select, proxies: [PASS, n1]}}\n\
         rules:\n  - DST-PORT,{0},G\n  - DST-PORT,{0},n2\n  - MATCH,REJECT\n",
        exit.port
    ))
    .await;
    let first = exit.asked(None, &["n2"]).await;

    exit.select("G", "n1").await;
    exit.asked(Some(&first), &["n1", "G"]).await;
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chain_whose_walk_does_not_fix_the_exit_offers_nothing_to_reuse() {
    for kind in ["smart", "load-balance"] {
        let exit = Exit::new("127.0.0.1").await;
        exit.apply(&format!(
            "proxy-groups:\n  - {{name: S, type: {kind}, proxies: [n1], lazy: true, interval: 0, \
             url: 'http://127.0.0.1:{0}/ip'}}\n  - {{name: G, type: select, proxies: [S]}}\n\
             rules:\n  - MATCH,G\n",
            port_to_bind_later()
        ))
        .await;
        let urls = vec![exit.url.clone()];
        let answer = exit
            .rig
            .engine
            .probe_outbound_ip(String::new(), urls, 5000, None)
            .await;
        assert_eq!(answer.body, BODY, "{kind}: {answer:?}");
        assert_eq!(answer.chains, ["n1", "S", "G"], "{kind}: {answer:?}");
        assert_eq!(answer.route, None, "{kind}");
        exit.rig.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_dialed_through_a_group_asks_again() {
    let mut exit = Exit::new("127.0.0.1").await;
    exit.proxies = exit
        .proxies
        .replacen("type: socks5", "dialer-proxy: Carrier, type: socks5", 1);
    exit.apply(
        "proxy-groups:\n  - {name: Carrier, type: select, proxies: [DIRECT, REJECT]}\n\
         rules:\n  - MATCH,n1\n",
    )
    .await;
    let first = exit.asked(None, &["n1"]).await;

    exit.select("Carrier", "REJECT").await;
    let again = exit.ask(Some(&first)).await;
    assert!(!again.reused && again.error.is_some(), "{again:?}");
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_that_took_a_rematch_asks_again() {
    let mut exit = Exit::new("127.0.0.1").await;
    exit.proxies
        .push_str("  - {name: again, type: rematch, target-rematch-name: next}\n");
    exit.apply(
        "proxy-groups:\n  - {name: Pick, type: select, proxies: [again]}\n  \
         - {name: Other, type: select, proxies: [n1, n2]}\n\
         rules:\n  - REMATCH-NAME,next,n1\n  - MATCH,Pick\n",
    )
    .await;
    let first = exit.asked(None, &["n1"]).await;

    exit.select("Other", "n2").await;
    exit.asked(Some(&first), &["n1"]).await;
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_asks_again() {
    let exit = Exit::new("127.0.0.1").await;
    exit.apply(&exit.home()).await;
    let first = exit.asked(None, &["n1", "G"]).await;

    exit.apply(&exit.home()).await;
    let second = exit.asked(Some(&first), &["n1", "G"]).await;
    assert!(second.core_epoch > first.core_epoch);
    exit.rig.engine.shutdown().await;
}

/// Answers every A question with `10.<net>.0.1`, `net` as it is when the question arrives.
async fn nameserver(net: Arc<AtomicU8>, queries: Arc<AtomicUsize>) -> SocketAddr {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf).await {
            queries.fetch_add(1, Ordering::SeqCst);
            let end = 12 + buf[12..len].iter().position(|byte| *byte == 0).unwrap() + 5;
            let found = buf[end - 3] == 1;
            let mut answer = buf[..end].to_vec();
            answer[2..4].copy_from_slice(&[0x81, 0x80]);
            answer[6..12].copy_from_slice(&[0, u8::from(found), 0, 0, 0, 0]);
            if found {
                let net = net.load(Ordering::SeqCst);
                answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                answer.extend_from_slice(&[10, net, 0, 1]);
            }
            let _ = socket.send_to(&answer, from).await;
        }
    });
    addr
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_that_resolves_into_another_rule_asks_again() {
    let exit = Exit::new("probe.test").await;
    let net = Arc::new(AtomicU8::new(1));
    let dns = nameserver(net.clone(), Arc::default()).await;
    exit.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  use-hosts: false\n  use-system-hosts: false\n  \
         nameserver: ['udp://{dns}']\n\
         proxy-groups:\n  - {{name: Other, type: select, proxies: [n1, n2]}}\n\
         rules:\n  - IP-CIDR,10.1.0.0/16,n1\n  - IP-CIDR,10.2.0.0/16,n2\n  - MATCH,REJECT\n"
    ))
    .await;
    let first = exit.asked(None, &["n1"]).await;

    exit.select("Other", "n2").await;
    exit.reused(&first).await;

    net.store(2, Ordering::SeqCst);
    exit.rig.engine.clear_dns_cache();
    exit.asked(None, &["n2"]).await;
    exit.asked(Some(&first), &["n2"]).await;
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_route_that_would_need_dns_asks_in_full_and_sends_no_query() {
    let exit = Exit::new("probe.test").await;
    let queries = Arc::new(AtomicUsize::new(0));
    let dns = nameserver(Arc::new(AtomicU8::new(1)), queries.clone()).await;
    exit.apply(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  use-hosts: false\n  use-system-hosts: false\n  \
         nameserver: ['udp://{dns}']\n\
         rules:\n  - IP-CIDR,127.0.0.0/8,n2,no-resolve\n  - IP-CIDR,10.1.0.0/16,n1\n  - MATCH,REJECT\n"
    ))
    .await;
    let first = exit.asked(None, &["n1"]).await;
    exit.reused(&first).await;

    exit.rig.engine.clear_dns_cache();
    let before = queries.load(Ordering::SeqCst);
    let urls = vec![
        format!("http://127.0.0.1:{}/ip", exit.port),
        exit.url.clone(),
    ];
    let engine = &exit.rig.engine;
    let answer = engine
        .probe_outbound_ip(String::new(), urls, 5000, first.route.clone())
        .await;
    assert!(!answer.reused && answer.error.is_none(), "{answer:?}");
    assert_eq!(answer.chains, ["n2"], "{answer:?}");
    assert_eq!(queries.load(Ordering::SeqCst), before);
    exit.rig.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_is_asked_again_half_an_hour_after_it_was_measured() {
    let exit = Exit::new("127.0.0.1").await;
    exit.apply(&exit.home()).await;
    let first = exit.asked(None, &["n1", "G"]).await;
    let aged = |minutes: u64| {
        let mut token: serde_json::Value =
            serde_json::from_str(first.route.as_deref().unwrap()).unwrap();
        let now = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap();
        token[3] = (now.as_secs() - minutes * 60).into();
        OutboundIpResult {
            route: Some(token.to_string()),
            core_epoch: first.core_epoch,
            ..OutboundIpResult::default()
        }
    };

    exit.reused(&aged(29)).await;
    exit.asked(Some(&aged(31)), &["n1", "G"]).await;
    exit.rig.engine.shutdown().await;
}
