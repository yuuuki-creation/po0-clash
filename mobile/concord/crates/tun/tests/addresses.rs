#![cfg(target_os = "linux")]

mod support;

use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use concord_common::Tasks;
use concord_tun::{Congestion, DeviceSource, DnsHijack, Prefix, TunDeps, TunOptions, TunRunner};
use support::channel_sink;
use tokio::net::UdpSocket;
use tokio::time::timeout;

const NAME: &str = "concord-addr";

struct Echo;

#[async_trait]
impl DnsHijack for Echo {
    async fn answer(&self, query: &[u8]) -> Option<Vec<u8>> {
        Some(query.to_vec())
    }
}

fn prefixes(list: &[(&str, u8)]) -> Vec<Prefix> {
    list.iter()
        .filter_map(|(addr, len)| Prefix::new(addr.parse().unwrap(), *len))
        .collect()
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn every_prefix_is_on_the_interface_and_its_dns_address_hijacked() {
    let options = TunOptions {
        device: Some(NAME.to_owned()),
        inet4_address: prefixes(&[("10.200.0.1", 30), ("10.201.0.1", 30)]),
        inet6_address: prefixes(&[("fd00:200::1", 126), ("fd00:201::1", 126)]),
        ..TunOptions::default()
    };
    let (sink, _tcp, _udp) = channel_sink();
    let deps = TunDeps {
        sink,
        dns: Some(Arc::new(Echo)),
        congestion: Congestion::Cubic,
        exclusion: None,
        address_sets: None,
        tasks: Tasks::current(Default::default(), Default::default()),
    };
    let runner = TunRunner::start(&options, DeviceSource::Create, deps)
        .wait()
        .await
        .unwrap();
    let shown = Command::new("ip")
        .args(["-o", "addr", "show", "dev", NAME])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout);
    for addr in [
        "10.200.0.1/30",
        "10.201.0.1/30",
        "fd00:200::1/126",
        "fd00:201::1/126",
    ] {
        assert!(shown.contains(addr), "{addr} is not on {NAME}: {shown}");
    }
    for server in [
        "10.200.0.2:53",
        "10.201.0.2:53",
        "[fd00:200::2]:53",
        "[fd00:201::2]:53",
    ] {
        let any = if server.starts_with('[') {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        #[allow(
            clippy::disallowed_methods,
            reason = "a client of the interface under test"
        )]
        let socket = UdpSocket::bind(any).await.unwrap();
        socket.send_to(b"query", server).await.unwrap();
        let mut buf = [0; 64];
        let (n, from) = timeout(Duration::from_secs(5), socket.recv_from(&mut buf))
            .await
            .unwrap_or_else(|_| panic!("no hijacked answer from {server}"))
            .unwrap();
        assert_eq!(
            (&buf[..n], from.to_string()),
            (&b"query"[..], server.to_owned())
        );
    }
    runner.stop().await;
}

#[tokio::test]
#[ignore = "needs root in a network namespace of its own; creates a TUN interface"]
async fn a_repeated_prefix_does_not_fail_the_start() {
    let name = "concord-addr2";
    let options = TunOptions {
        device: Some(name.to_owned()),
        inet4_address: prefixes(&[("10.202.0.1", 30), ("10.202.0.1", 30)]),
        inet6_address: prefixes(&[("fd00:202::1", 126), ("fd00:202::1", 126)]),
        ..TunOptions::default()
    };
    let (sink, _tcp, _udp) = channel_sink();
    let deps = TunDeps {
        sink,
        dns: None,
        congestion: Congestion::Cubic,
        exclusion: None,
        address_sets: None,
        tasks: Tasks::current(Default::default(), Default::default()),
    };
    let runner = TunRunner::start(&options, DeviceSource::Create, deps)
        .wait()
        .await
        .unwrap();
    let shown = Command::new("ip")
        .args(["-o", "addr", "show", "dev", name])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout);
    for addr in ["10.202.0.1/30", "fd00:202::1/126"] {
        assert!(shown.contains(addr), "{addr} is not on {name}: {shown}");
    }
    runner.stop().await;
}
