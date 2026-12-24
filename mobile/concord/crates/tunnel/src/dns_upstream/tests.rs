use super::*;
use crate::runtime::Tunnel;
use crate::sniff::{Dispatcher, DispatcherConfig};
use crate::table::ConnTable;
use crate::udp::tests::lifecycle::{GateOutbound, test_runtime_with_profile};
use concord_common::NullSink;
use concord_net::LoopbackGuard;

struct Bootstrap;

#[async_trait]
impl UpstreamLookup for Bootstrap {
    async fn lookup(&self, target: &Address) -> io::Result<Address> {
        Ok(Address::new("192.0.2.2", target.port()))
    }
}

#[tokio::test]
async fn a_mixed_hosts_answer_never_leaves_an_l3_upstream_a_name() {
    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let leaf = GateOutbound::direct(true);
    let profile = concord_config::load_str(
        "hosts: {ns.test: [192.0.2.1, 198.18.0.9]}
dns: {enable: true, enhanced-mode: fake-ip, fake-ip-range: 198.18.0.1/16, nameserver: [192.0.2.3]}",
        &Default::default(),
    )
    .unwrap();
    let runtime = test_runtime_with_profile(
        &tunnel,
        tunnel.inner(),
        leaf.clone(),
        Dispatcher::new(DispatcherConfig::default()),
        profile,
    );
    assert!(runtime.dns.is_fake_ip("198.18.0.9".parse().unwrap()));
    let dialer = runtime.upstreams.general().upgrade().unwrap().begin();
    let target = Address::new("ns.test", 853);
    let usable = [
        Address::new("192.0.2.1", 853),
        Address::new("192.0.2.2", 853),
    ];
    for _ in 0..128 {
        let _ = dialer.connect("DIRECT", &target, &Bootstrap).await;
        let dst = lock(&leaf.targets).pop().unwrap();
        assert!(usable.contains(&dst), "{dst:?}");
    }
}

async fn retry_through_direct(target: Address) -> Address {
    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let direct = GateOutbound::direct(true);
    let profile = concord_config::load_str(
        "dns: {enable: true, enhanced-mode: redir-host, nameserver: [192.0.2.3]}
proxies: [{name: remote, type: socks5, server: 192.0.2.3, port: 1080}]
proxy-groups: [{name: smart, type: smart, proxies: [remote, DIRECT], url: 'http://a.test/'}]",
        &Default::default(),
    )
    .unwrap();
    let runtime = test_runtime_with_profile(
        &tunnel,
        tunnel.inner(),
        direct.clone(),
        Dispatcher::new(DispatcherConfig::default()),
        profile,
    );
    let dialer = runtime.upstreams.general().upgrade().unwrap().begin();
    if let Some(ip) = target.ip() {
        runtime.dns.insert_host_by_ip(ip, "ns.test");
    }
    let _ = dialer.connect("smart", &target, &Bootstrap).await;
    let mut targets = lock(&direct.targets);
    assert_eq!(targets.len(), 1);
    targets.pop().unwrap()
}

#[tokio::test]
async fn smart_retry_through_direct_bootstraps_the_upstream_name() {
    let dst = retry_through_direct(Address::new("ns.test", 853)).await;
    assert_eq!(dst, Address::new("192.0.2.2", 853));
}

#[tokio::test]
async fn smart_retry_through_direct_keeps_an_upstream_address_with_a_mapping() {
    let target = Address::new("192.0.2.1", 853);
    assert_eq!(retry_through_direct(target.clone()).await, target);
}

#[tokio::test]
async fn a_failed_bootstrap_leaves_the_next_smart_member_its_turn() {
    struct FailedBootstrap(OnceLock<Address>);

    #[async_trait]
    impl UpstreamLookup for FailedBootstrap {
        async fn lookup(&self, target: &Address) -> io::Result<Address> {
            self.0.set(target.clone()).unwrap();
            Err(io::ErrorKind::TimedOut.into())
        }
    }

    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let direct = GateOutbound::direct(true);
    let profile = concord_config::load_str(
        "proxies:
  - {name: first, type: socks5, server: 192.0.2.3, port: 1080}
  - {name: last, type: socks5, server: 192.0.2.4, port: 1080}
proxy-groups: [{name: smart, type: smart, proxies: [first, DIRECT, last], url: 'http://a.test/'}]",
        &Default::default(),
    )
    .unwrap();
    let runtime = test_runtime_with_profile(
        &tunnel,
        tunnel.inner(),
        direct.clone(),
        Dispatcher::new(DispatcherConfig::default()),
        profile,
    );
    let dialer = runtime.upstreams.general().upgrade().unwrap().begin();
    let target = Address::new("ns.test", 853);
    let lookup = FailedBootstrap(OnceLock::new());
    let err = dialer
        .connect("smart", &target, &lookup)
        .await
        .err()
        .unwrap();
    assert_eq!(lookup.0.get(), Some(&target));
    assert!(lock(&direct.targets).is_empty());
    assert_eq!(err.to_string(), "udp-only gate last");
}

#[tokio::test]
async fn a_node_asked_for_the_joined_networks_own_lookup_is_barred_from_the_network() {
    let table = ConnTable::new(Arc::new(NullSink), crate::test_tasks());
    let tunnel =
        Tunnel::with_udp_flows(table, LoopbackGuard::new(false), crate::test_tasks(), None);
    let profile = concord_config::load_str(
        "proxies: [{name: et, type: socks5, server: 192.0.2.3, port: 1080}]",
        &Default::default(),
    )
    .unwrap();
    let runtime = test_runtime_with_profile(
        &tunnel,
        tunnel.inner(),
        GateOutbound::direct(true),
        Dispatcher::new(DispatcherConfig::default()),
        profile,
    );
    let general = runtime.upstreams.general().upgrade().unwrap().begin();
    assert_eq!(general.exchange_node("et", b"q").await.unwrap(), b"");
    let own = runtime.upstreams.own().upgrade().unwrap().begin();
    assert_eq!(
        own.exchange_node("et", b"q").await.unwrap(),
        concord_common::mesh::TAILSCALE.as_bytes()
    );
}
