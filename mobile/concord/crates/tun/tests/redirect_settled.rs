#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "test setup and assertions")]

mod support;

use std::process::Command;

use concord_common::Tasks;
use concord_tun::{
    Backend, Congestion, DeviceSource, Marks, Prefix, RedirectOptions, TunDeps, TunOptions,
    TunRunner,
};
use support::channel_sink;

fn run(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The only test of its binary: the variable it sets is the whole process's.
#[test]
#[ignore = "needs root in network and mount namespaces of its own, ip and nft"]
#[allow(
    unsafe_code,
    reason = "what the host's probe answers is changed through the environment"
)]
fn a_generation_redirects_as_settled_when_the_host_answers_differently_by_then() {
    let netns = |pid: &str| std::fs::read_link(format!("/proc/{pid}/ns/net")).unwrap();
    assert_ne!(netns("self"), netns("1"), "run under `unshare -n -m`");
    run("ip", &["link", "set", "lo", "up"]);
    assert_eq!(concord_tun::redirect_backend(), Backend::Nftables);
    let options = TunOptions {
        device: Some("concord-nat".to_owned()),
        auto_route: true,
        inet4_address: vec![Prefix::parse("198.18.0.1/30").unwrap()],
        auto_redirect: concord_tun::settle(
            true,
            0,
            || Backend::Nftables,
            || Ok(RedirectOptions::Mark(Marks::default())),
        )
        .unwrap(),
        ..TunOptions::default()
    };
    // SAFETY: no other test runs in this process, and the runtime is built after this.
    unsafe { std::env::set_var("DISABLE_NFTABLES", "1") };
    assert_ne!(concord_tun::redirect_backend(), Backend::Nftables);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let tables = runtime.block_on(async {
        let (sink, _tcp, _udp) = channel_sink();
        let deps = TunDeps {
            sink,
            dns: None,
            congestion: Congestion::Cubic,
            exclusion: None,
            address_sets: None,
            tasks: Tasks::current(Default::default(), Default::default()),
        };
        let starting = TunRunner::start(&options, DeviceSource::Create, deps);
        let runner = starting.wait().await.unwrap();
        let tables = run("nft", &["list", "tables"]);
        runner.stop().await;
        tables
    });
    assert!(
        tables.lines().any(|table| table == "table inet concord"),
        "settled on nftables, and running without its table: {tables}"
    );
}
