#![cfg(target_os = "linux")]

mod support;

use std::process::Command;
use std::sync::Arc;

use async_trait::async_trait;
use concord_common::Tasks;
use concord_tun::{
    Backend, Congestion, DeviceSource, DnsHijack, Marks, Prefix, RedirectOptions, TunDeps,
    TunOptions, TunRunner,
};
use support::channel_sink;

struct Silent;

#[async_trait]
impl DnsHijack for Silent {
    async fn answer(&self, _query: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

async fn chains_with(dns: Option<Arc<dyn DnsHijack>>) -> Vec<String> {
    let options = TunOptions {
        device: Some("concord-nat".to_owned()),
        auto_route: true,
        inet4_address: vec![Prefix::parse("198.18.0.1/30").unwrap()],
        dns_hijack: vec!["203.0.113.10:53".to_owned()],
        auto_redirect: concord_tun::settle(
            true,
            0,
            || Backend::Nftables,
            || Ok(RedirectOptions::Mark(Marks::default())),
        )
        .unwrap(),
        ..TunOptions::default()
    };
    let (sink, _tcp, _udp) = channel_sink();
    let deps = TunDeps {
        sink,
        dns,
        congestion: Congestion::Cubic,
        exclusion: None,
        address_sets: None,
        tasks: Tasks::current(Default::default(), Default::default()),
    };
    let starting = TunRunner::start(&options, DeviceSource::Create, deps);
    let runner = starting.wait().await.unwrap();
    let chains = ["output", "output_udp_icmp", "prerouting"]
        .map(|chain| run("nft", &["list", "chain", "inet", "concord", chain]))
        .to_vec();
    runner.stop().await;
    chains
}

#[tokio::test]
#[ignore = "needs root in network and mount namespaces of its own, ip and nft"]
async fn port_53_is_redirected_only_where_a_dns_handler_answers() {
    let netns = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/net")).unwrap();
    assert_ne!(netns("self"), netns("1"), "run under `unshare -n -m`");
    run("ip", &["link", "set", "lo", "up"]);
    run("nft", &["add", "table", "inet", "concord-probe"]);
    run("nft", &["add", "chain", "inet", "concord-probe", "kept"]);
    let others = run("nft", &["-a", "list", "table", "inet", "concord-probe"]);
    let named = "ip daddr 203.0.113.10";
    let [output, route, prerouting] = chains_with(Some(Arc::new(Silent)))
        .await
        .try_into()
        .unwrap();
    for (chain, action) in [
        (&output, "dnat ip to 198.18.0.2"),
        (&route, "return"),
        (&prerouting, "dnat ip to 198.18.0.2"),
    ] {
        let rule = chain.lines().find(|line| line.contains(named));
        assert!(rule.is_some_and(|rule| rule.contains(action)), "{chain}");
    }
    for chain in chains_with(None).await {
        assert!(!chain.contains("dport 53"), "{chain}");
        assert!(!chain.contains(named), "{chain}");
    }
    let left = run("nft", &["-a", "list", "table", "inet", "concord-probe"]);
    assert_eq!(left, others);
}
