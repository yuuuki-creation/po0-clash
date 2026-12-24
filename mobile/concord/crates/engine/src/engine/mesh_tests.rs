//! The connections a joined network makes for itself, to its control and relay servers. They
//! are what brings the network up, so the network neither takes them, carries them, nor is
//! asked for a name on their way.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Weak;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::mesh::{MeshClaims, NameClaim, Refused};
use concord_common::{Address, CoreError};
use concord_dns::{RESPECT_RULES, UpstreamDialer, UpstreamLookup, UpstreamTunnel};
use concord_test_support::{port_to_bind_later, tcp_echo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;

use super::tests::{quiet_config, running, running_as, setup_request};
use super::*;

/// A group's settings under which two failed dials would make it test its members.
const TESTED: &str = "url: 'http://127.0.0.1:9/', max-failed-times: 2, lazy: true";

#[derive(Default)]
struct Tailnet {
    asked: AtomicUsize,
}

#[async_trait]
impl MeshClaims for Tailnet {
    fn name(&self, host: &str) -> NameClaim {
        match host.ends_with(".tail.example") {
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
        self.asked.fetch_add(1, Ordering::SeqCst);
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

/// A server that closes whatever reaches it, and how many connections did.
pub(super) async fn closing() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let reached = Arc::new(AtomicUsize::new(0));
    let count = reached.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            drop(stream);
        }
    });
    (port, reached)
}

/// A nameserver for which every name is this device.
pub(super) async fn nameserver() -> u16 {
    let open = Arc::new(Semaphore::new(Semaphore::MAX_PERMITS));
    held_nameserver(open).await.0
}

/// As [`nameserver`], answering a question once `open` has a permit for it, and how many
/// questions reached it.
#[expect(clippy::disallowed_methods, reason = "a server outside the core")]
pub(super) async fn held_nameserver(open: Arc<Semaphore>) -> (u16, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf).await {
            count.fetch_add(1, Ordering::SeqCst);
            open.acquire().await.unwrap().forget();
            let name_end = buf[12..len].iter().position(|byte| *byte == 0);
            let end = 12 + name_end.unwrap_or(0) + 5;
            let is_a = buf.get(end - 4..end - 2) == Some(&[0, 1]);
            let mut answer = buf[..end].to_vec();
            answer[2..4].copy_from_slice(&[0x81, 0x80]);
            answer[6..12].copy_from_slice(&[0, u8::from(is_a), 0, 0, 0, 0]);
            if is_a {
                answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                answer.extend_from_slice(&Ipv4Addr::LOCALHOST.octets());
            }
            let _ = socket.send_to(&answer, from).await;
        }
    });
    (port, asked)
}

/// The dialers a query of the config in force would take, for the resolver and for the
/// network's own lookups.
fn dialers(engine: &Engine) -> (Arc<dyn UpstreamDialer>, Arc<dyn UpstreamDialer>) {
    let runtime = engine.runtime().unwrap();
    let begin = |tunnel: Weak<dyn UpstreamTunnel>| tunnel.upgrade().unwrap().begin();
    (
        begin(runtime.upstreams.general()),
        begin(runtime.upstreams.own()),
    )
}

pub(super) async fn until(what: &str, met: impl Fn() -> bool) {
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !met() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    assert!(waited.await.is_ok(), "{what}");
}

async fn joined(tailnet: &Arc<Tailnet>, config: &str) -> (Arc<Engine>, u16, tempfile::TempDir) {
    let engine = Engine::with_mesh(quiet_config(), tailnet.clone());
    running_as(engine, config).await
}

/// Answers a name with itself, so the tunnel routes and dials the name.
struct Unresolved;

#[async_trait::async_trait]
impl UpstreamLookup for Unresolved {
    async fn lookup(&self, target: &Address) -> std::io::Result<Address> {
        Ok(target.clone())
    }
}

fn tail_name(host: &str, port: u16) -> Address {
    Address::Domain(format!("{host}.tail.example").into(), port)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_the_network_makes_for_itself_stays_out_of_the_network() {
    let echo = tcp_echo().await;
    let (policy, carried) = closing().await;
    let (hop, hopped) = closing().await;
    let dns = nameserver().await;
    let tailnet = Arc::new(Tailnet::default());
    let (engine, _, _home) = joined(
        &tailnet,
        &format!(
            "hosts: {{echo.tail.example: 127.0.0.1}}\n\
             dns: {{enable: true, nameserver: ['127.0.0.1:{dns}']}}\n\
             proxies:\n  \
             - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {policy}, udp: true}}\n  \
             - {{name: hop, type: socks5, server: hop.tail.example, port: {hop}}}\n\
             rules:\n  - MATCH,DIRECT\n"
        ),
    )
    .await;
    let target = tail_name("echo", echo.port());
    let seen = || {
        (
            carried.load(Ordering::SeqCst),
            hopped.load(Ordering::SeqCst),
            tailnet.asked.load(Ordering::SeqCst),
        )
    };
    let (core, own) = dialers(&engine);

    assert!(
        core.connect(RESPECT_RULES, &target, &Unresolved)
            .await
            .is_err()
    );
    assert_eq!(seen(), (1, 0, 0), "the network takes its name");
    assert!(core.connect("hop", &target, &Unresolved).await.is_err());
    assert_eq!(
        seen(),
        (2, 0, 0),
        "the network carries a node to its server"
    );
    assert!(core.bind_udp(RESPECT_RULES, &target).await.is_err());
    assert_eq!(
        seen(),
        (3, 0, 0),
        "the network takes a datagram to its name"
    );

    let mut stream = own
        .connect(RESPECT_RULES, &target, &Unresolved)
        .await
        .unwrap();
    stream.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
    assert!(own.connect("hop", &target, &Unresolved).await.is_err());
    assert_eq!(seen(), (3, 1, 0));
    assert!(own.bind_udp(RESPECT_RULES, &target).await.is_ok());
    assert_eq!(seen(), (3, 1, 0));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_the_network_makes_for_itself_is_refused_the_networks_policy() {
    let (policy, carried) = closing().await;
    let (far, reached) = closing().await;
    let tailnet = Arc::new(Tailnet::default());
    let (engine, _, _home) = joined(
        &tailnet,
        &format!(
            "proxies:\n  \
             - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {policy}, udp: true}}\n  \
             - {{name: far, type: socks5, server: 127.0.0.1, port: {far}, udp: true, dialer-proxy: pick}}\n\
             proxy-groups:\n  - {{name: pick, type: select, proxies: [TAILSCALE]}}\n  \
             - {{name: quick, type: url-test, proxies: [TAILSCALE, far], {TESTED}}}\n  \
             - {{name: back, type: fallback, proxies: [far, TAILSCALE], {TESTED}}}\n\
             rules:\n  - DOMAIN,ruled.example,TAILSCALE\n  - DOMAIN,grouped.example,pick\n  \
             - MATCH,DIRECT\n"
        ),
    )
    .await;
    let (core, own) = dialers(&engine);
    let name = |host: &str| Address::Domain(host.into(), 80);
    let asks = [
        (RESPECT_RULES, name("ruled.example")),
        (RESPECT_RULES, name("grouped.example")),
        ("TAILSCALE", name("control.example")),
        ("pick", name("control.example")),
        ("far", name("control.example")),
        ("quick", name("control.example")),
        ("back", name("control.example")),
    ];

    let barred = |refused: Option<std::io::Error>| {
        let refused = refused.expect("refused");
        let barred = matches!(CoreError::of(&refused), Some(CoreError::BarredNode(_)));
        assert!(barred, "{refused}");
    };
    let refuse_all = || async {
        for (via, target) in &asks {
            barred(own.connect(via, target, &Unresolved).await.err());
            barred(own.bind_udp(via, target).await.err());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        carried.load(Ordering::SeqCst)
    };
    let probed = refuse_all().await;
    assert_eq!(
        refuse_all().await,
        probed,
        "only the groups' own tests reach the policy's server"
    );
    assert_eq!(reached.load(Ordering::SeqCst), 0);

    for (via, target) in &asks {
        let before = carried.load(Ordering::SeqCst);
        let _ = core.connect(via, target, &Unresolved).await;
        assert!(carried.load(Ordering::SeqCst) > before, "{via} {target}");
    }
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resolvers_upstream_is_dialed_in_the_config_the_resolver_belongs_to() {
    let echo = tcp_echo().await;
    let (policy, carried) = closing().await;
    let (before, to_before) = closing().await;
    let (after, to_after) = closing().await;
    let tailnet = Arc::new(Tailnet::default());
    let config = |hop: u16, rest: &str| {
        format!(
            "hosts: {{echo.tail.example: 127.0.0.1}}\n\
             proxies:\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\n{rest}\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    let (engine, mixed, home) = joined(&tailnet, &config(before, "")).await;
    let old_runtime = engine.runtime().unwrap();
    let (old, _) = dialers(&engine);

    let policy =
        format!("  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {policy}}}\n");
    let next = format!("mixed-port: {mixed}\n{}", config(after, &policy));
    std::fs::write(home.path().join("config.yaml"), next).unwrap();
    engine.setup(setup_request()).await.unwrap();
    let (new, _) = dialers(&engine);
    assert!(!Arc::ptr_eq(&old_runtime, &engine.runtime().unwrap()));
    let target = tail_name("echo", echo.port());
    let seen = || {
        let count = |counter: &Arc<AtomicUsize>| counter.load(Ordering::SeqCst);
        (count(&to_before), count(&to_after), count(&carried))
    };

    assert!(old.connect("hop", &target, &Unresolved).await.is_err());
    assert_eq!(seen(), (1, 0, 0), "the node of the config before");
    assert!(
        old.connect(RESPECT_RULES, &target, &Unresolved)
            .await
            .is_ok()
    );
    assert_eq!(
        seen(),
        (1, 0, 0),
        "the config before has no policy for the network"
    );

    assert!(new.connect("hop", &target, &Unresolved).await.is_err());
    assert!(
        new.connect(RESPECT_RULES, &target, &Unresolved)
            .await
            .is_err()
    );
    assert_eq!(
        seen(),
        (1, 1, 1),
        "the node and the network's policy of the config after"
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn production_mesh_follows_engine_lifecycle_and_wires_tailscale_builtin() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = |extra: &str| {
        format!(
            "mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n{extra}\
             proxies:\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: 9}}\n\
             proxy-groups:\n  - {{name: all, type: select, include-all-proxies: true}}\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg("")).unwrap();
    let engine = Engine::new(quiet_config());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();

    assert!(engine.shared.mesh.configured());
    assert!(
        !engine.shared.mesh.running(),
        "mesh must wait for start_listeners"
    );
    let runtime = engine.runtime().unwrap();
    assert!(runtime.outbounds.node("TAILSCALE").is_some());
    let all = runtime.outbounds.group("all").unwrap();
    let names: Vec<String> = all
        .listing(&all.members())
        .into_iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(
        names,
        vec!["hop".to_string()],
        "TAILSCALE must stay out of include-all"
    );

    engine.start_listeners().await;
    assert!(engine.shared.mesh.configured());

    // Re-applying with unchanged mesh.tailscale keeps the mesh configured without resetting it.
    std::fs::write(
        dir.path().join("config.yaml"),
        format!("{}\nlog-level: debug\n", cfg("")),
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(engine.shared.mesh.configured());

    // Removing mesh.tailscale clears it immediately.
    std::fs::write(dir.path().join("config.yaml"), "rules:\n  - MATCH,DIRECT\n").unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(!engine.shared.mesh.configured());
    assert!(!engine.shared.mesh.running());
    assert!(
        engine
            .runtime()
            .unwrap()
            .outbounds
            .node("TAILSCALE")
            .is_none()
    );

    // Restoring mesh.tailscale while running configures it again; stop_listeners stops it.
    std::fs::write(dir.path().join("config.yaml"), cfg("    hostname: box\n")).unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(engine.shared.mesh.configured());
    engine.stop_listeners().await;
    assert!(engine.shared.mesh.configured());
    assert!(!engine.shared.mesh.running());

    engine.shutdown().await;
}

#[tokio::test]
async fn mesh_state_dir_enforces_protected_home_confinement() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(quiet_config());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    for bad in [
        "mitm",
        "mitm/sub",
        "database.sqlite",
        "shared_preferences.json",
        ".",
        "../outside",
    ] {
        std::fs::write(
            dir.path().join("config.yaml"),
            format!("mesh:\n  tailscale:\n    enable: true\n    state-dir: {bad}\nrules:\n  - MATCH,DIRECT\n"),
        )
        .unwrap();
        let err = engine.setup(setup_request()).await.unwrap_err();
        assert!(
            err.to_string().contains("mesh.tailscale.state-dir"),
            "{bad}: {err}"
        );
    }

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link-dir")).unwrap();
        std::fs::write(
            dir.path().join("config.yaml"),
            "mesh:\n  tailscale:\n    enable: true\n    state-dir: link-dir\nrules:\n  - MATCH,DIRECT\n",
        )
        .unwrap();
        let err = engine.setup(setup_request()).await.unwrap_err();
        assert!(
            err.to_string().contains("mesh.tailscale.state-dir"),
            "symlink: {err}"
        );
    }

    std::fs::write(
        dir.path().join("config.yaml"),
        "mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-node\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(dir.path().join("ts-node").is_dir());
    engine.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn mesh_state_dir_rejects_both_lexical_and_canonical_symlinked_home_root() {
    let parent = tempfile::tempdir().unwrap();
    let real_home = parent.path().join("real-home");
    std::fs::create_dir(&real_home).unwrap();
    let link_home = parent.path().join("link-home");
    std::os::unix::fs::symlink(&real_home, &link_home).unwrap();

    let engine = Engine::new(quiet_config());
    engine
        .init_async(link_home.to_str().unwrap(), 0)
        .await
        .unwrap();

    let canonical_real = std::fs::canonicalize(&real_home).unwrap();
    for bad in [
        link_home.to_string_lossy().into_owned(),
        canonical_real.to_string_lossy().into_owned(),
        ".".to_string(),
        "sub/..".to_string(),
    ] {
        std::fs::write(
            link_home.join("config.yaml"),
            format!("mesh:\n  tailscale:\n    enable: true\n    state-dir: '{bad}'\nrules:\n  - MATCH,DIRECT\n"),
        )
        .unwrap();
        let err = engine.setup(setup_request()).await.unwrap_err();
        assert!(
            err.to_string().contains("mesh.tailscale.state-dir"),
            "{bad}: {err}"
        );
    }

    std::fs::write(
        link_home.join("config.yaml"),
        "mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-sub\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(real_home.join("ts-sub").is_dir());
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_reload_keeps_old_runtime_claims_intact_and_stages_new_profile_claims() {
    let (up1_port, up1_asked, srv1) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 11)).await;
    let (up2_port, up2_asked, srv2) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 22)).await;

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ts1")).unwrap();
    std::fs::write(
        dir.path().join("ts1").join(concord_mesh::SUFFIXES_FILE),
        r#"["oldcorp.example"]"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("ts2")).unwrap();
    std::fs::write(
        dir.path().join("ts2").join(concord_mesh::SUFFIXES_FILE),
        r#"["newcorp.example"]"#,
    )
    .unwrap();

    let cfg1 = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up1_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts1\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), cfg1).unwrap();
    let engine = Engine::new(quiet_config());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    let rt1 = engine.runtime().unwrap();

    // Reload to a different mesh node (ts2): staging profile 2 must NOT disturb rt1's claims.
    let cfg2 = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up2_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts2\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), cfg2).unwrap();
    engine.setup(setup_request()).await.unwrap();
    let rt2 = engine.runtime().unwrap();

    use concord_common::{HostResolver, Initiator, IpVersion};
    // rt1 was retired by reload to ts2: its remembered suffix must immediately fail with
    // NotConnected instead of hanging or leaking to profile 1 upstream.
    let old_err = tokio::time::timeout(
        Duration::from_secs(1),
        rt1.dns
            .lookup("db.oldcorp.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await
    .expect("retired runtime must not hang waiting on unsettled oldcorp.example")
    .expect_err("retired runtime must fail instead of falling through to profile 1 upstream");
    assert_eq!(old_err.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(up1_asked.load(Ordering::SeqCst), 0);

    // rt2's own claims hold newcorp.example (never leaked to up2).
    let new_wait = tokio::time::timeout(
        Duration::from_millis(80),
        rt2.dns
            .lookup("db.newcorp.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await;
    assert!(
        new_wait.is_err(),
        "new runtime must hold remembered newcorp.example before startup settles"
    );
    assert_eq!(up2_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    srv1.abort();
    srv2.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_mesh_same_config_reload_settles_without_hanging() {
    let (up_port, up_asked, srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 33)).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ts-fail")).unwrap();
    std::fs::write(
        dir.path().join("ts-fail").join(concord_mesh::SUFFIXES_FILE),
        r#"["corp.example"]"#,
    )
    .unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-fail\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = Engine::new(quiet_config());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    // Wait for initial startup to reach Failed (libconcord_tsnet absent in unit test).
    tokio::time::timeout(Duration::from_secs(3), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial mesh startup did not enter Failed state");

    // Reload the exact same config: slot 2 adopts slot 1's frozen remembered suffix (`corp.example`),
    // fails startup, and enters `Sealed` without hanging — refusing `db.corp.example` fail-closed
    // (`up_asked == 0`) while unrelated names still resolve through the profile upstream (§13.7).
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    engine.setup(setup_request()).await.unwrap();

    let rt = engine.runtime().unwrap();
    use concord_common::{HostResolver, Initiator, IpVersion};
    let err = tokio::time::timeout(
        Duration::from_secs(3),
        rt.dns
            .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await
    .expect("lookup hung after same-config reload from Failed state")
    .expect_err("Sealed slot must fail closed on frozen remembered suffix");
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    let found = tokio::time::timeout(
        Duration::from_secs(3),
        rt.dns
            .lookup("public.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await
    .expect("unrelated lookup hung")
    .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(192, 0, 2, 33)]);
    assert!(up_asked.load(Ordering::SeqCst) >= 1);

    engine.shutdown().await;
    srv.abort();
}

struct StubTailnetDns {
    slot: concord_mesh::test_support::TestSlotClaims,
    answers: StdMutex<std::collections::HashMap<String, Option<Ipv4Addr>>>,
    asked: StdMutex<Vec<String>>,
}

impl StubTailnetDns {
    fn new(answers: &[(&str, Option<Ipv4Addr>)]) -> Arc<Self> {
        let map = answers.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        Arc::new(Self {
            slot: concord_mesh::test_support::TestSlotClaims::new(),
            answers: StdMutex::new(map),
            asked: StdMutex::new(Vec::new()),
        })
    }
}

fn parse_qname(query: &[u8]) -> (String, usize) {
    let mut pos = 12;
    let mut labels = Vec::new();
    while pos < query.len() {
        let len = query[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        labels.push(String::from_utf8_lossy(&query[pos..pos + len]).to_ascii_lowercase());
        pos += len;
    }
    (labels.join("."), pos + 4)
}

fn dns_a_reply(query: &[u8], answer: Option<Ipv4Addr>) -> Vec<u8> {
    let (_, qend) = parse_qname(query);
    let mut out = Vec::with_capacity(qend + 16);
    out.extend_from_slice(&query[..2]);
    let flags: u16 = if answer.is_some() { 0x8180 } else { 0x8183 };
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    let ancount: u16 = u16::from(answer.is_some());
    out.extend_from_slice(&ancount.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&query[12..qend]);
    if let Some(ip) = answer {
        out.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        out.extend_from_slice(&ip.octets());
    }
    out
}

#[async_trait]
impl MeshClaims for StubTailnetDns {
    fn name(&self, host: &str) -> NameClaim {
        self.slot.claims().name(host)
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        self.slot.claims().addr(ip)
    }

    fn subnet(&self, ip: IpAddr) -> Option<Arc<str>> {
        self.slot.claims().subnet(ip)
    }

    fn has_subnets(&self) -> bool {
        self.slot.claims().has_subnets()
    }

    fn completions(&self, host: &str) -> Vec<String> {
        self.slot.claims().completions(host)
    }

    async fn answer(&self, _host: &str, query: &[u8]) -> std::io::Result<Vec<u8>> {
        let (name, _) = parse_qname(query);
        lock(&self.asked).push(name.clone());
        let ip = lock(&self.answers).get(&name).copied().flatten();
        Ok(dns_a_reply(query, ip))
    }

    async fn settled(&self) {
        self.slot.claims().settled().await;
    }
}

pub(super) async fn udp_dns_stub(
    ip: Ipv4Addr,
) -> (u16, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    recording_dns_stub(ip, |_| {}).await
}

#[expect(clippy::disallowed_methods, reason = "a server outside the core")]
async fn recording_dns_stub(
    ip: Ipv4Addr,
    record: impl Fn(&[u8]) + Send + 'static,
) -> (u16, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = sock.local_addr().unwrap().port();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let task = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, from)) = sock.recv_from(&mut buf).await {
            record(&buf[..n]);
            count.fetch_add(1, Ordering::SeqCst);
            let reply = dns_a_reply(&buf[..n], Some(ip));
            let _ = sock.send_to(&reply, from).await;
        }
    });
    (port, asked, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Go/cgo toolchain; run by `cargo xtask check-go`"]
#[expect(
    clippy::disallowed_methods,
    reason = "loopback DNS server outside the core"
)]
async fn direct_system_dials_query_only_the_requested_family() {
    let lib = build_and_load_ctstest_tsnet();
    let v6 = TcpListener::bind(("::1", 0)).await.unwrap();
    let v4 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port6 = v6.local_addr().unwrap().port();
    let port4 = v4.local_addr().unwrap().port();
    let dns = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let local = dns.local_addr().unwrap();
    let asked = Arc::new(StdMutex::new(Vec::new()));
    let queries = asked.clone();
    let srv = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok((n, from)) = dns.recv_from(&mut buf).await {
            let (host, end) = parse_qname(&buf[..n]);
            let qtype = u16::from_be_bytes(buf[end - 4..end - 2].try_into().unwrap());
            lock(&queries).push((host, qtype));
            let mut reply = dns_a_reply(&buf[..n], Some(Ipv4Addr::LOCALHOST));
            let socket = dns.clone();
            tokio::spawn(async move {
                if qtype == 28 {
                    reply.truncate(end);
                    reply.extend_from_slice(&[0xc0, 0x0c, 0, 28, 0, 1, 0, 0, 0, 60, 0, 16]);
                    reply.extend_from_slice(&std::net::Ipv6Addr::LOCALHOST.octets());
                    // A dual lookup returns the immediate A before this AAAA arrives.
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                let _ = socket.send_to(&reply, from).await;
            });
        }
    });
    let starter: concord_mesh::test_support::TestNodeStarter = Arc::new(move |start, tasks, _| {
        Box::pin(async move { concord_mesh::test_support::spawn_library(start, lib, &tasks) })
    });
    let dir = tempfile::tempdir().unwrap();
    let control_url = format!(
        "https://ctstest.invalid/exit-filter?dropped=127.0.0.1:1&kept=127.0.0.1:2&exit=127.0.0.1:3&tcp6={port6}&tcp4={port4}"
    );
    std::fs::write(
        dir.path().join("config.yaml"),
        format!(
            r#"ipv6: true
dns:
  enable: true
  ipv6: true
  ipv6-timeout: 100
  nameserver: [rcode://refused]
  proxy-server-nameserver: [{local}]
mesh:
  tailscale:
    enable: true
    state-dir: ts-ffi
    ephemeral: true
    control-url: "{control_url}"
rules:
  - MATCH,DIRECT
"#
        ),
    )
    .unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    let accepted = tokio::time::timeout(Duration::from_secs(5), async {
        v6.accept().await.unwrap();
        v4.accept().await.unwrap();
    })
    .await;
    engine.shutdown().await;
    srv.abort();
    let asked = lock(&asked);
    assert!(
        accepted.is_ok(),
        "expected tcp6 and tcp4 connections, DNS queries: {asked:?}"
    );
    assert_eq!(
        *asked,
        [
            ("relay6.test".to_string(), 28),
            ("relay4.test".to_string(), 1)
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires Go/cgo toolchain; run by `cargo xtask check-go`"]
async fn exit_node_filtered_split_route_hands_back_to_concord_dns() {
    let lib = build_and_load_ctstest_tsnet();
    let (concord_port, concord_asked, concord_srv) =
        udp_dns_stub(Ipv4Addr::new(192, 0, 2, 77)).await;
    let (dropped_port, dropped_asked, dropped_srv) = udp_dns_stub(Ipv4Addr::new(10, 5, 0, 1)).await;
    let (kept_port, kept_asked, kept_srv) = udp_dns_stub(Ipv4Addr::new(10, 5, 0, 2)).await;
    let (exit_port, exit_asked, exit_srv) = udp_dns_stub(Ipv4Addr::new(203, 0, 113, 39)).await;

    let starter: concord_mesh::test_support::TestNodeStarter = Arc::new(move |start, tasks, _| {
        Box::pin(async move { concord_mesh::test_support::spawn_library(start, lib, &tasks) })
    });
    let dir = tempfile::tempdir().unwrap();
    let control_url = format!(
        "https://ctstest.invalid/exit-filter?dropped=127.0.0.1:{dropped_port}&kept=127.0.0.1:{kept_port}&exit=127.0.0.1:{exit_port}"
    );
    std::fs::write(
        dir.path().join("config.yaml"),
        format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{concord_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-ffi\n    ephemeral: true\n    control-url: \"{control_url}\"\n\
             rules:\n  - MATCH,DIRECT\n"
        ),
    )
    .unwrap();

    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    // Wait for real Go attachDNSConfigHook -> digestLoop -> C FFI CTS_EVENT_NETMAP ->
    // Rust concord_tsnet::on_event -> Bridge::event(Event::Netmap) -> Tailnet::update.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.shared.mesh.snapshot();
            if snap.digest.running()
                && snap.digest.dns.forward.iter().any(|s| s == "corp.example")
                && snap.digest.dns.forward.iter().any(|s| s == "keep.example")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial FFI netmap digest did not arrive in Rust Tailnet");

    let rt = engine.runtime().unwrap();
    use concord_common::{HostResolver, Initiator, IpVersion};
    let before_corp = rt
        .dns
        .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(before_corp.v4, [Ipv4Addr::new(10, 5, 0, 1)]);
    assert_eq!(dropped_asked.load(Ordering::SeqCst), 1);
    assert_eq!(concord_asked.load(Ordering::SeqCst), 0);
    assert_eq!(exit_asked.load(Ordering::SeqCst), 0);

    let before_keep = rt
        .dns
        .lookup("db.keep.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(before_keep.v4, [Ipv4Addr::new(10, 5, 0, 2)]);
    assert_eq!(kept_asked.load(Ordering::SeqCst), 1);
    assert_eq!(concord_asked.load(Ordering::SeqCst), 0);
    assert_eq!(exit_asked.load(Ordering::SeqCst), 0);

    // Trigger real ipnlocal EditPrefs(ExitNodeID) over production MeshControl::set_exit_node -> FFI cts_control.
    // This runs dnsConfigForNetmap + useWithExitNodeRoutes -> manager.Set -> attachDNSConfigHook
    // -> digestLoop -> CTS_EVENT_NETMAP -> Rust on_event -> Bridge -> Tailnet.
    concord_common::mesh::MeshControl::set_exit_node(&*engine.shared.mesh, "exit-node-1")
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snap = engine.shared.mesh.snapshot();
            if snap.digest.exit_node == "exit-node-1"
                && !snap.digest.dns.forward.iter().any(|s| s == "corp.example")
                && snap.digest.dns.forward.iter().any(|s| s == "keep.example")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("filtered FFI netmap digest did not arrive in Rust Tailnet");

    // Filtered split route (corp.example) must hand back to Concord DNS only; dropped split server
    // and tailnet exit default resolver must receive 0 new queries.
    let after_corp = rt
        .dns
        .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(after_corp.v4, [Ipv4Addr::new(192, 0, 2, 77)]);
    assert!(concord_asked.load(Ordering::SeqCst) >= 1);
    assert_eq!(dropped_asked.load(Ordering::SeqCst), 1);
    assert_eq!(exit_asked.load(Ordering::SeqCst), 0);

    // Retained split route (keep.example) still resolves through mesh FFI; Concord DNS and tailnet
    // default resolver receive 0 queries for it.
    let concord_before_keep = concord_asked.load(Ordering::SeqCst);
    let after_keep = rt
        .dns
        .lookup("db.keep.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(after_keep.v4, [Ipv4Addr::new(10, 5, 0, 2)]);
    assert_eq!(kept_asked.load(Ordering::SeqCst), 2);
    assert_eq!(concord_asked.load(Ordering::SeqCst), concord_before_keep);
    assert_eq!(exit_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    concord_srv.abort();
    dropped_srv.abort();
    kept_srv.abort();
    exit_srv.abort();
}

fn engine_with_mesh_starter(
    config: EngineConfig,
    starter: concord_mesh::test_support::TestNodeStarter,
) -> Arc<Engine> {
    Engine::build_with(config, None, move |platform, tasks| {
        concord_mesh::test_support::mesh_with_starter(platform, tasks, starter)
    })
}

async fn pause_setup_after_stage(
    engine: &Arc<Engine>,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<Result<(), Failure>>,
) {
    let (staged_tx, staged_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    *lock(&engine.pause_after_setup_read_before_prepare) = Some((staged_tx, resume_rx));
    let reload = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    staged_rx
        .await
        .expect("reload dropped before post-stage pause");
    (resume_tx, reload)
}

fn build_and_load_ctstest_tsnet() -> concord_mesh::test_support::TestLibrary {
    concord_mesh::test_support::build_and_load_ctstest_library().unwrap()
}

fn encode_dns_a_query(id: u16, host: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + host.len());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    out.extend_from_slice(&[0; 6]);
    for label in host.trim_end_matches('.').split('.') {
        out.push(u8::try_from(label.len()).unwrap());
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&1u16.to_be_bytes()); // Type A
    out.extend_from_slice(&1u16.to_be_bytes()); // Class IN
    out
}

#[expect(
    clippy::disallowed_methods,
    reason = "test client UDP query to dns.listen"
)]
async fn udp_query_a(server: std::net::SocketAddr, host: &str) -> Ipv4Addr {
    let sock = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let query = encode_dns_a_query(0x4242, host);
    sock.send_to(&query, server).await.unwrap();
    let mut buf = [0u8; 512];
    let (n, _) = tokio::time::timeout(Duration::from_secs(3), sock.recv_from(&mut buf))
        .await
        .expect("UDP DNS reply timed out")
        .unwrap();
    assert!(n >= 16, "short DNS reply: {n} bytes");
    let rcode = buf[3] & 0x0f;
    assert_eq!(rcode, 0, "unexpected DNS rcode {rcode} for {host}");
    let ancount = u16::from_be_bytes([buf[6], buf[7]]);
    assert!(ancount >= 1, "expected at least one A answer for {host}");
    Ipv4Addr::new(buf[n - 4], buf[n - 3], buf[n - 2], buf[n - 1])
}

async fn start_mesh_dns_listener<T>(
    dir: &std::path::Path,
    prepare: impl Fn() -> (Arc<Engine>, T),
    config: impl Fn(u16) -> String,
    ports: impl Iterator<Item = u16>,
) -> (Arc<Engine>, u16, T) {
    for port in ports.take(8) {
        std::fs::write(dir.join("config.yaml"), config(port)).unwrap();
        let (candidate, fixture) = prepare();
        candidate
            .init_async(dir.to_str().unwrap(), 0)
            .await
            .unwrap();
        candidate.setup(setup_request()).await.unwrap();
        candidate.start_listeners().await;
        if candidate.dns_server.lock().await.is_some() {
            return (candidate, port, fixture);
        }
        let faults = candidate.faults.list();
        assert!(
            faults.iter().any(|f| {
                f.service == crate::faults::Service::Dns && f.kind == std::io::ErrorKind::AddrInUse
            }),
            "dns.listen failed to bind for a non-AddrInUse reason: {faults:?}"
        );
        // A failed candidate must release its fixture's channels before closing its node.
        drop(fixture);
        candidate.shutdown().await;
    }
    panic!("dns.listen hit AddrInUse on all candidate ports");
}

fn stub_mesh_dns_engine() -> (Arc<Engine>, ()) {
    use concord_mesh::test_support::spawn_stub;

    let starter: concord_mesh::test_support::TestNodeStarter = Arc::new(|start, tasks, _| {
        Box::pin(async move { Ok(spawn_stub(start, &tasks, None, None, Box::new(())).0) })
    });
    (engine_with_mesh_starter(quiet_config(), starter), ())
}

fn mesh_dns_profile(port: u16, hosts: &str, dns: &str) -> String {
    format!(
        "hosts: {{{hosts}}}
dns:
  enable: true
  listen: 127.0.0.1:{port}
  enhanced-mode: fake-ip
  use-hosts: true
  {dns}
mesh:
  tailscale:
    enable: true
    ephemeral: true
    control-url: https://headscale.example
rules: ['MATCH,DIRECT']
"
    )
}

async fn mesh_control_ips(engine: &Engine) -> Vec<IpAddr> {
    use concord_common::{Initiator, IpVersion};
    let runtime = engine.runtime().unwrap();
    runtime
        .dns
        .outside_mesh()
        .lookup("control.example", IpVersion::Ipv4, Initiator::Proxy)
        .await
        .unwrap()
        .v4
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_skips_the_dns_script_that_answers_on_the_listener() {
    let main = Ipv4Addr::new(192, 0, 2, 10);
    let (upstream, hits, server) = udp_dns_stub(main).await;
    let dir = tempfile::tempdir().unwrap();
    let resources = dir.path().join("mitm/resources");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(
        resources.join("pick.js"),
        "$done({addresses: ['192.0.2.11'], ttl: 60});",
    )
    .unwrap();
    let (engine, port, ()) = start_mesh_dns_listener(
        dir.path(),
        stub_mesh_dns_engine,
        |port| {
            let mut profile = mesh_dns_profile(
                port,
                "control.example: script:pick",
                &format!(
                    "nameserver: [127.0.0.1:{upstream}]
  proxy-server-nameserver: [udp://127.0.0.1:{port}]"
                ),
            );
            profile.push_str(
                "mitm:\n  enable: true\n  script:\n    - pick = type=dns,script-path=pick.js\n",
            );
            profile
        },
        std::iter::repeat_with(port_to_bind_later),
    )
    .await;
    assert_eq!(mesh_control_ips(&engine).await, [IpAddr::V4(main)]);
    assert_eq!(
        udp_query_a((Ipv4Addr::LOCALHOST, port).into(), "control.example").await,
        Ipv4Addr::new(192, 0, 2, 11)
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_follows_a_hosts_alias_after_proxy_policy() {
    check_mesh_alias(|port, default, target| {
        format!(
            "nameserver-policy:
    real-control.example: [{target}]
  proxy-server-nameserver: [127.0.0.1:{default}]
  proxy-server-nameserver-policy:
    control.example: [udp://127.0.0.1:{port}]"
        )
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_main_policy_can_ask_the_listener_without_a_proxy_group() {
    check_mesh_alias(|port, _, target| {
        format!(
            "nameserver-policy:
    control.example: [udp://127.0.0.1:{port}]
    real-control.example: [{target}]"
        )
    })
    .await;
}

#[expect(clippy::disallowed_methods, reason = "a server outside the core")]
async fn check_mesh_alias(policy: impl Fn(u16, u16, SocketAddr) -> String) {
    let (default, hits, server) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 10)).await;
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target = socket.local_addr().unwrap();
    let expected = Ipv4Addr::new(192, 0, 2, 11);
    let question = tokio::spawn(async move {
        let mut buf = [0; 4096];
        let (n, peer) = socket.recv_from(&mut buf).await.unwrap();
        let reply = dns_a_reply(&buf[..n], Some(expected));
        socket.send_to(&reply, peer).await.unwrap();
        parse_qname(&buf[..n]).0
    });
    let dir = tempfile::tempdir().unwrap();
    let (engine, _, ()) = start_mesh_dns_listener(
        dir.path(),
        stub_mesh_dns_engine,
        |port| {
            mesh_dns_profile(
                port,
                "control.example: real-control.example",
                &format!(
                    "fake-ip-filter: [real-control.example]
  nameserver: [127.0.0.1:{default}]
  {}",
                    policy(port, default, target)
                ),
            )
        },
        std::iter::repeat_with(port_to_bind_later),
    )
    .await;
    assert_eq!(mesh_control_ips(&engine).await, [IpAddr::V4(expected)]);
    assert_eq!(question.await.unwrap(), "real-control.example");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    engine.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_bootstrap_can_still_ask_the_listener_for_a_static_host() {
    let expected = Ipv4Addr::new(192, 0, 2, 10);
    let (upstream, hits, server) = udp_dns_stub(expected).await;
    let dir = tempfile::tempdir().unwrap();
    let (engine, port, ()) = start_mesh_dns_listener(
        dir.path(),
        stub_mesh_dns_engine,
        |port| {
            mesh_dns_profile(
                port,
                "bootstrap.example: 127.0.0.1",
                &format!(
                    "default-nameserver: [udp://127.0.0.1:{port}]
  nameserver: [rcode://refused]
  proxy-server-nameserver: [udp://bootstrap.example:{upstream}]"
                ),
            )
        },
        std::iter::repeat_with(port_to_bind_later),
    )
    .await;
    assert_eq!(
        udp_query_a((Ipv4Addr::LOCALHOST, port).into(), "bootstrap.example").await,
        Ipv4Addr::LOCALHOST
    );
    assert_eq!(mesh_control_ips(&engine).await, [IpAddr::V4(expected)]);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_still_dials_another_server_after_bind_failure() {
    let expected = Ipv4Addr::new(192, 0, 2, 20);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let question = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = vec![0; usize::from(stream.read_u16().await.unwrap())];
        stream.read_exact(&mut buf).await.unwrap();
        let reply = dns_a_reply(&buf, Some(expected));
        stream
            .write_u16(u16::try_from(reply.len()).unwrap())
            .await
            .unwrap();
        stream.write_all(&reply).await.unwrap();
        parse_qname(&buf).0
    });
    let (default, hits, server) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 10)).await;
    let dir = tempfile::tempdir().unwrap();
    let config = mesh_dns_profile(
        port,
        "",
        &format!(
            "nameserver: [127.0.0.1:{default}]
  proxy-server-nameserver: [tcp://127.0.0.1:{port}]"
        ),
    );
    std::fs::write(dir.path().join("config.yaml"), config).unwrap();
    let (engine, ()) = stub_mesh_dns_engine();
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    assert!(engine.faults.list().iter().any(
        |f| f.service == crate::faults::Service::Dns && f.kind == std::io::ErrorKind::AddrInUse
    ));
    assert_eq!(mesh_control_ips(&engine).await, [IpAddr::V4(expected)]);
    assert_eq!(question.await.unwrap(), "control.example");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    engine.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_keeps_fake_answers_on_the_listener() {
    use concord_common::{Initiator, IpVersion};

    let real = Ipv4Addr::new(192, 0, 2, 10);
    let (upstream, asked, server) = udp_dns_stub(real).await;
    let (policy, matched, policy_server) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 11)).await;
    let dir = tempfile::tempdir().unwrap();
    let (engine, port, ()) = start_mesh_dns_listener(
        dir.path(),
        stub_mesh_dns_engine,
        |port| {
            mesh_dns_profile(
                port,
                "pinned.example: 192.0.2.12",
                &format!(
                    "nameserver: [127.0.0.1:{upstream}]
  nameserver-policy:
    headscale.example: [127.0.0.1:{policy}]
  proxy-server-nameserver: [udp://127.0.0.1:{port}]"
                ),
            )
        },
        std::iter::repeat_with(port_to_bind_later),
    )
    .await;
    let runtime = engine.runtime().unwrap();
    let listener = (Ipv4Addr::LOCALHOST, port).into();
    let own = runtime.dns.outside_mesh();
    for (host, expected) in [
        ("control.example", real),
        ("headscale.example", Ipv4Addr::new(192, 0, 2, 11)),
        ("derp.example", real),
        ("pinned.example", Ipv4Addr::new(192, 0, 2, 12)),
    ] {
        if host != "pinned.example" {
            let fake = udp_query_a(listener, host).await;
            assert!(runtime.dns.is_fake_ip(fake.into()), "{host}: {fake}");
        }
        let found = own
            .lookup(host, IpVersion::Ipv4, Initiator::Proxy)
            .await
            .unwrap();
        assert_eq!(found.v4, [IpAddr::V4(expected)], "{host}");
    }
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_eq!(matched.load(Ordering::SeqCst), 1);
    engine.setup(setup_request()).await.unwrap();
    assert_eq!(mesh_control_ips(&engine).await, [IpAddr::V4(real)]);
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    engine.shutdown().await;
    server.abort();
    policy_server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_reload_binds_dns_exchange_dns_listen_and_tailscale_outbound_per_generation() {
    use concord_common::mesh::TAILSCALE;
    use concord_common::{DialCx, HostResolver, Initiator, IpVersion, PacketBuf};
    use concord_mesh::test_support::{StubDnsHandler, TestNodeStarter, spawn_stub};
    use std::future::poll_fn;

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 99)).await;

    let asked_a = Arc::new(AtomicUsize::new(0));
    let asked_b = Arc::new(AtomicUsize::new(0));
    let packets_a = Arc::new(AtomicUsize::new(0));
    let packets_b = Arc::new(AtomicUsize::new(0));

    let starter: TestNodeStarter = {
        let (aa, ab, pa, pb) = (
            asked_a.clone(),
            asked_b.clone(),
            packets_a.clone(),
            packets_b.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (aa, ab, pa, pb) = (aa.clone(), ab.clone(), pa.clone(), pb.clone());
            Box::pin(async move {
                let is_b = start.config().contains("ts-b");
                let (sentinel_ip, peer_ip, asked, packets) = if is_b {
                    (Ipv4Addr::new(100, 64, 20, 2), "100.64.20.2", ab, pb)
                } else {
                    (Ipv4Addr::new(100, 64, 10, 1), "100.64.10.1", aa, pa)
                };
                let dns_handler: StubDnsHandler = Arc::new(move |id, query, bridge| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    let reply = dns_a_reply(query, Some(sentinel_ip));
                    bridge.dns_answer(id, Ok(&reply));
                    true
                });
                let (node, bridge) = spawn_stub(
                    start,
                    &tasks,
                    Some(packets),
                    Some(dns_handler),
                    Box::new(()),
                );
                bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                let digest = serde_json::json!({
                    "state": "Running",
                    "self": {"id": "s", "addrs": ["100.64.0.1"]},
                    "peers": [{"id": "p", "name": "peer", "addrs": [peer_ip]}],
                    "dns": {"forward": ["corp.example"]}
                })
                .to_string();
                bridge.emit_netmap(&digest);
                Ok(node)
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg_for = |state_dir: &str, listen_port: u16| {
        format!(
            "dns:\n  enable: true\n  listen: 127.0.0.1:{listen_port}\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: {state_dir}\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    let (engine, dns_listen_port, ()) = start_mesh_dns_listener(
        dir.path(),
        || {
            (
                engine_with_mesh_starter(quiet_config(), starter.clone()),
                (),
            )
        },
        |port| cfg_for("ts-a", port),
        std::iter::repeat_with(concord_test_support::port_to_bind_later),
    )
    .await;
    let dns_listen_addr: std::net::SocketAddr = (Ipv4Addr::LOCALHOST, dns_listen_port).into();

    let wait_node_ready = |expected_peer: Ipv4Addr| {
        let engine = engine.clone();
        async move {
            let mut watch = engine.shared.mesh.watch();
            let peer_ip = IpAddr::V4(expected_peer);
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let _ = watch.borrow_and_update();
                    let snap = engine.shared.mesh.snapshot();
                    if snap.digest.running()
                        && snap.digest.dns.forward.iter().any(|s| s == "corp.example")
                        && snap.digest.peers.iter().any(|p| p.addrs.contains(&peer_ip))
                    {
                        break;
                    }
                    watch
                        .changed()
                        .await
                        .expect("mesh watch closed before netmap became ready");
                }
            })
            .await
            .expect("mesh generation did not publish running netmap");
        }
    };

    wait_node_ready(Ipv4Addr::new(100, 64, 10, 1)).await;

    // Before reload: dns.listen and TAILSCALE outbound both hit Node A only.
    assert_eq!(
        udp_query_a(dns_listen_addr, "db.corp.example").await,
        Ipv4Addr::new(100, 64, 10, 1)
    );
    assert!(asked_a.load(Ordering::SeqCst) >= 1);
    assert_eq!(asked_b.load(Ordering::SeqCst), 0);

    let rt_a = engine.runtime().unwrap();
    let concord_group::Node::Leaf(leaf_a) = rt_a.outbounds.node(TAILSCALE).unwrap() else {
        panic!("TAILSCALE must be a leaf outbound");
    };
    let ob_a = leaf_a.outbound().clone();
    let env_a = rt_a.outbounds.env();
    let dial_a = DialCx::new(&env_a, Initiator::Direct, None);
    let peer_a = Address::Socket("100.64.10.1:53".parse().unwrap());
    let sess_a = ob_a.associate(&dial_a, &peer_a).await.unwrap();
    let mut pkt = PacketBuf::from_slice(b"hi-a");
    poll_fn(|c| sess_a.poll_send_with(c, None, &mut pkt, &peer_a))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while packets_a.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node A did not receive outbound packet");
    assert_eq!(packets_b.load(Ordering::SeqCst), 0);

    // Live reload A -> B on the same dns.listen port and same claimed suffix corp.example.
    std::fs::write(
        dir.path().join("config.yaml"),
        cfg_for("ts-b", dns_listen_port),
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    wait_node_ready(Ipv4Addr::new(100, 64, 20, 2)).await;

    // After reload: dns.listen serves Node B's sentinel IP.
    assert_eq!(
        udp_query_a(dns_listen_addr, "db.corp.example").await,
        Ipv4Addr::new(100, 64, 20, 2)
    );
    assert!(asked_b.load(Ordering::SeqCst) >= 1);

    // Old runtime A and old TAILSCALE outbound A must fail with retired error and NEVER touch Node B.
    let asked_b_before = asked_b.load(Ordering::SeqCst);
    let packets_b_before = packets_b.load(Ordering::SeqCst);
    let old_dns = rt_a
        .dns
        .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("retired runtime A must not query Node B");
    assert_eq!(old_dns.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(asked_b.load(Ordering::SeqCst), asked_b_before);

    let old_connect = ob_a
        .connect(&dial_a, &Address::Socket("100.64.20.2:80".parse().unwrap()))
        .await
        .err()
        .expect("retired TAILSCALE outbound A must fail");
    assert_eq!(old_connect.kind(), std::io::ErrorKind::NotConnected);

    let old_resolve = ob_a
        .resolve_udp(&dial_a, "db.corp.example")
        .await
        .expect("retired outbound A still claims corp.example")
        .unwrap_err();
    assert_eq!(old_resolve.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(asked_b.load(Ordering::SeqCst), asked_b_before);
    assert_eq!(packets_b.load(Ordering::SeqCst), packets_b_before);

    // New runtime B's TAILSCALE outbound talks only to Node B.
    let asked_a_before = asked_a.load(Ordering::SeqCst);
    let packets_a_before = packets_a.load(Ordering::SeqCst);
    let rt_b = engine.runtime().unwrap();
    let concord_group::Node::Leaf(leaf_b) = rt_b.outbounds.node(TAILSCALE).unwrap() else {
        panic!("TAILSCALE must be a leaf outbound");
    };
    let ob_b = leaf_b.outbound().clone();
    let env_b = rt_b.outbounds.env();
    let dial_b = DialCx::new(&env_b, Initiator::Direct, None);
    let resolved_b = ob_b
        .resolve_udp(&dial_b, "db.corp.example")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved_b.addr, IpAddr::V4(Ipv4Addr::new(100, 64, 20, 2)));
    let peer_b = Address::Socket("100.64.20.2:53".parse().unwrap());
    let sess_b = ob_b.associate(&dial_b, &peer_b).await.unwrap();
    let mut pkt_b = PacketBuf::from_slice(b"hi-b");
    poll_fn(|c| sess_b.poll_send_with(c, None, &mut pkt_b, &peer_b))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while packets_b.load(Ordering::SeqCst) == packets_b_before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node B did not receive outbound packet");
    assert_eq!(asked_a.load(Ordering::SeqCst), asked_a_before);
    assert_eq!(packets_a.load(Ordering::SeqCst), packets_a_before);

    // Reverse window: a staged profile C before reconcile must wait on its own slot, never touching Node B.
    let asked_b_before_c = asked_b.load(Ordering::SeqCst);
    let packets_b_before_c = packets_b.load(Ordering::SeqCst);
    let staged_c = engine
        .shared
        .mesh
        .stage(
            &concord_config::mesh::TailscaleMesh {
                ephemeral: true,
                ..Default::default()
            },
            &dir.path().join("ts-c"),
            &[],
            None,
        )
        .await
        .unwrap();
    let dial_c = DialCx::new(
        &env_b,
        Initiator::Direct,
        Some(tokio::time::Instant::now() + Duration::from_millis(60)),
    );
    let c_err = staged_c
        .outbound
        .connect(&dial_c, &Address::Socket("100.64.20.2:80".parse().unwrap()))
        .await
        .err()
        .unwrap();
    assert_eq!(c_err.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(asked_b.load(Ordering::SeqCst), asked_b_before_c);
    assert_eq!(packets_b.load(Ordering::SeqCst), packets_b_before_c);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_async_failed_same_config_reload_keeps_remembered_suffix_waiting_until_new_digest() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 44)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));
    let entered_attempt2 = Arc::new(tokio::sync::Notify::new());
    let release_attempt2 = Arc::new(tokio::sync::Notify::new());
    let bridge2_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));

    let starter: TestNodeStarter = {
        let (att, b1, ent2, rel2, b2) = (
            attempt.clone(),
            bridge1_slot.clone(),
            entered_attempt2.clone(),
            release_attempt2.clone(),
            bridge2_slot.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, ent2, rel2, b2) = (
                att.clone(),
                b1.clone(),
                ent2.clone(),
                rel2.clone(),
                b2.clone(),
            );
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    ent2.notify_one();
                    rel2.notified().await;
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 30, 3)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-retry\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    // Wait for attempt 1 to settle and persist remembered suffix `corp.example`.
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if lock(&bridge1_slot).is_some()
                && engine
                    .shared
                    .mesh
                    .snapshot()
                    .digest
                    .dns
                    .forward
                    .iter()
                    .any(|s| s == "corp.example")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("attempt 1 did not settle");

    // Simulate Go async CTS_EVENT_FAILED while Mesh remains in State::Running with launch.alive() == false.
    lock(&bridge1_slot)
        .as_ref()
        .unwrap()
        .emit_failed("control plane disconnected");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Go Event::Failed did not propagate to Mesh::error");

    // Reload the exact same config: attempt 2 enters starter and blocks on release_attempt2.
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered_attempt2.notified())
        .await
        .expect("same-config reload did not retry after Go Event::Failed");

    let rt2 = engine.runtime().unwrap();
    let lookup_task = tokio::spawn({
        let dns = rt2.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });

    // While 2nd startup is blocked, remembered suffix must stay waiting with 0 profile upstream queries.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !lookup_task.is_finished(),
        "remembered suffix leaked to upstream instead of waiting during retry after Event::Failed"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Unblock 2nd startup and deliver its running netmap digest -> waiting lookup resolves via mesh.
    release_attempt2.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("attempt 2 bridge was not created");
    let bridge2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    bridge2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    bridge2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let found = tokio::time::timeout(Duration::from_secs(3), lookup_task)
        .await
        .expect("waiting lookup did not unblock after new netmap digest")
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 30, 3)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retired_unsettled_generation_unblocks_dns_wait_with_not_connected_and_zero_upstream_queries()
 {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 55)).await;
    let asked_a = Arc::new(AtomicUsize::new(0));
    let asked_b = Arc::new(AtomicUsize::new(0));
    let bridge_a_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let started_b = Arc::new(AtomicUsize::new(0));

    let starter: TestNodeStarter = {
        let (aa, ab, ba, sb) = (
            asked_a.clone(),
            asked_b.clone(),
            bridge_a_slot.clone(),
            started_b.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (aa, ab, ba, sb) = (aa.clone(), ab.clone(), ba.clone(), sb.clone());
            Box::pin(async move {
                if start.config().contains("ts-b") {
                    let dns_handler: StubDnsHandler = Arc::new(move |id, query, bridge| {
                        ab.fetch_add(1, Ordering::SeqCst);
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 20, 2)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    sb.fetch_add(1, Ordering::SeqCst);
                    Ok(node)
                } else {
                    // Real callback-capable Node A left unsettled (`Starting`), so it can emit
                    // late `Event::Failed` and `Event::Netmap` callbacks even after retirement.
                    let dns_handler: StubDnsHandler = Arc::new(move |id, query, bridge| {
                        aa.fetch_add(1, Ordering::SeqCst);
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 10, 1)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&ba) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ts-a")).unwrap();
    std::fs::write(
        dir.path().join("ts-a").join(concord_mesh::SUFFIXES_FILE),
        r#"["corp.example"]"#,
    )
    .unwrap();
    let cfg_for = |state_dir: &str| {
        format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: {state_dir}\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("ts-a")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge_a_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("node A stub bridge was not created");
    let bridge_a = lock(&bridge_a_slot).as_ref().unwrap().clone();

    // Capture A's runtime while `corp.example` is Unsettled and block a lookup in settled().
    let rt_a = engine.runtime().unwrap();
    let lookup_a = tokio::spawn({
        let dns = rt_a.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!lookup_a.is_finished(), "lookup on unsettled A should wait");
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Replace A with B (retiring A), then fire late Go callbacks (`Failed` + empty `Stopped`
    // `Netmap`) from A BEFORE re-checking A's claims. `Retired` must absorb and discard both.
    std::fs::write(dir.path().join("config.yaml"), cfg_for("ts-b")).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while started_b.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("node B did not start");

    bridge_a.emit_failed("late go stop error after retirement");
    bridge_a.emit_netmap(r#"{"state":"Stopped","self":{"id":"s"}}"#);

    let err_a = tokio::time::timeout(Duration::from_secs(1), lookup_a)
        .await
        .expect("retired unsettled lookup hung until DNS_TIMEOUT")
        .unwrap()
        .expect_err("retired unsettled lookup must fail instead of falling through");
    assert_eq!(err_a.kind(), std::io::ErrorKind::NotConnected);

    // Post-retirement re-check barrier: a brand-new lookup on retired `rt_a` AFTER late A
    // callbacks must STILL fail with NotConnected (zero queries to A, B, or profile upstream).
    let post_err = tokio::time::timeout(
        Duration::from_secs(1),
        rt_a.dns
            .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await
    .expect("post-retirement re-check hung")
    .expect_err("late callbacks wiped retired A's claims and leaked to profile upstream");
    assert_eq!(post_err.kind(), std::io::ErrorKind::NotConnected);

    assert_eq!(asked_a.load(Ordering::SeqCst), 0);
    assert_eq!(asked_b.load(Ordering::SeqCst), 0);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_async_failed_between_stage_and_reconcile_keeps_remembered_suffix_waiting() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 66)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));
    let bridge2_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));

    let starter: TestNodeStarter = {
        let (att, b1, b2) = (attempt.clone(), bridge1_slot.clone(), bridge2_slot.clone());
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, b2) = (att.clone(), b1.clone(), b2.clone());
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 40, 4)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-stage-race\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if lock(&bridge1_slot).is_some()
                && engine
                    .shared
                    .mesh
                    .snapshot()
                    .digest
                    .dns
                    .forward
                    .iter()
                    .any(|s| s == "corp.example")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("attempt 1 did not settle");

    let rt1 = engine.runtime().unwrap();

    // Hold `intent` mutex so `Engine::setup` pauses strictly after `apply::build` (`stage`) and
    // strictly before `mesh.reconcile` + `tunnel.install`.
    let (hold_reconcile, reload_task) = pause_setup_after_stage(&engine).await;

    // Deliver Go async Event::Failed AND a late empty Stopped NETMAP AFTER `stage` and BEFORE
    // `mesh.reconcile`: `PendingRestart` must discard the late digest and keep remembered suffixes
    // waiting.
    let bridge1 = lock(&bridge1_slot).as_ref().unwrap().clone();
    bridge1.emit_failed("control plane lost mid-reload");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("mid-reload failure did not publish Failed phase");
    bridge1.emit_netmap(r#"{"state":"Stopped","self":{"id":"s"}}"#);

    // Queries on the active runtime (same slot) must stay waiting (Unsettled) with 0 upstream
    // leaks while reconcile is still held.
    let lookup_task = tokio::spawn({
        let dns = rt1.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !lookup_task.is_finished(),
        "remembered suffix leaked to profile upstream between stage and reconcile after Event::Failed"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Release reconcile -> ensure_running detects !launch.alive() and restarts attempt 2 on the
    // same slot; the waiting lookup follows the slot-level watch to the new Tailnet.
    drop(hold_reconcile);
    reload_task.await.unwrap().unwrap();

    tokio::time::timeout(Duration::from_secs(3), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reconcile did not start attempt 2 after post-stage Event::Failed");
    let bridge2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    bridge2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    bridge2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let found = tokio::time::timeout(Duration::from_secs(3), lookup_task)
        .await
        .expect("waiting lookup did not unblock after attempt 2 settled")
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 40, 4)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconcile_stalled_past_dns_deadline_fails_without_upstream_leak() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 71)).await;
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let attempt = Arc::new(AtomicUsize::new(0));

    let starter: TestNodeStarter = {
        let (att, b1) = (attempt.clone(), bridge1_slot.clone());
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1) = (att.clone(), b1.clone());
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                if n == 1 {
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    *lock(&b1) = Some(bridge);
                }
                Ok(node)
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-stall-deadline\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(3), async {
        while !engine
            .shared
            .mesh
            .snapshot()
            .digest
            .dns
            .forward
            .iter()
            .any(|s| s == "corp.example")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("attempt 1 did not settle");

    let rt1 = engine.runtime().unwrap();
    let (hold_reconcile, reload_task) = pause_setup_after_stage(&engine).await;

    let bridge1 = lock(&bridge1_slot).as_ref().unwrap().clone();
    bridge1.emit_failed("mid-reload failure");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("mid-reload failure did not publish Failed phase");
    bridge1.emit_netmap(r#"{"state":"Stopped","self":{"id":"s"}}"#);

    // Keep reconcile stalled past the full 5s DNS_TIMEOUT: lookup must end in TimedOut
    // with ZERO queries sent to the profile upstream.
    let err = tokio::time::timeout(
        Duration::from_secs(8),
        rt1.dns
            .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct),
    )
    .await
    .expect("lookup did not terminate after DNS_TIMEOUT")
    .expect_err("stalled PendingRestart lookup leaked to profile upstream");
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    drop(hold_reconcile);
    reload_task.await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while attempt.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("reconcile did not restart attempt 2 after stall released");

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starter_sync_error_and_early_go_failed_across_stage_never_leak_and_always_restart() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    // Case A: sync starter error arrives AFTER `stage` reused `State::Starting` slot.
    {
        let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 72)).await;
        let attempt = Arc::new(AtomicUsize::new(0));
        let entered1 = Arc::new(tokio::sync::Notify::new());
        let fail1 = Arc::new(tokio::sync::Notify::new());
        let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

        let starter: TestNodeStarter = {
            let (att, e1, f1, b2) = (
                attempt.clone(),
                entered1.clone(),
                fail1.clone(),
                bridge2_slot.clone(),
            );
            Arc::new(move |start, tasks, _cancel| {
                let (att, e1, f1, b2) = (att.clone(), e1.clone(), f1.clone(), b2.clone());
                Box::pin(async move {
                    let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        e1.notify_one();
                        f1.notified().await;
                        Err(std::io::Error::other("sync starter failed after stage"))
                    } else {
                        let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                            let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 51, 1)));
                            bridge.dns_answer(id, Ok(&reply));
                            true
                        });
                        let (node, bridge) =
                            spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                        *lock(&b2) = Some(bridge);
                        Ok(node)
                    }
                })
            })
        };

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ts-sync-after")).unwrap();
        std::fs::write(
            dir.path()
                .join("ts-sync-after")
                .join(concord_mesh::SUFFIXES_FILE),
            r#"["corp.example"]"#,
        )
        .unwrap();
        let cfg = format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-sync-after\n\
             rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
        let engine = engine_with_mesh_starter(quiet_config(), starter);
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;

        tokio::time::timeout(Duration::from_secs(2), entered1.notified())
            .await
            .expect("attempt 1 did not enter starter");
        let rt1 = engine.runtime().unwrap();
        let (hold_reconcile, reload) = pause_setup_after_stage(&engine).await;

        // Now let attempt 1 fail synchronously while reconcile is still held.
        fail1.notify_one();
        tokio::time::timeout(Duration::from_secs(2), async {
            while engine.shared.mesh.error().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("attempt 1 sync failure did not record");

        let lookup = tokio::spawn({
            let dns = rt1.dns.clone();
            async move {
                dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            !lookup.is_finished(),
            "sync starter error after stage leaked remembered suffix to profile upstream"
        );
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        drop(hold_reconcile);
        reload.await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while lock(&bridge2_slot).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("reconcile did not start attempt 2 after post-stage sync starter error");
        let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
        b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
        b2.emit_netmap(
            &serde_json::json!({
                "state": "Running",
                "self": {"id": "s", "addrs": ["100.64.0.1"]},
                "dns": {"forward": ["corp.example"]}
            })
            .to_string(),
        );
        let found = tokio::time::timeout(Duration::from_secs(2), lookup)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 51, 1)]);
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        engine.shutdown().await;
        up_srv.abort();
    }

    // Case B (sync starter error BEFORE stage), Case C1 (Go Failed before Launch registration,
    // `ensure_running` enters `State::Starting` first), and Case C2 (Go Failed before Launch
    // registration, `run_start` rejects `RegisterLaunch` before `ensure_running`).
    #[derive(Clone, Copy)]
    enum Mode {
        SyncBeforeStage,
        EarlyFailedReconcileFirst,
        EarlyFailedRegisterFirst,
    }
    for mode in [
        Mode::SyncBeforeStage,
        Mode::EarlyFailedReconcileFirst,
        Mode::EarlyFailedRegisterFirst,
    ] {
        let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 73)).await;
        let attempt = Arc::new(AtomicUsize::new(0));
        let failed_emitted = Arc::new(tokio::sync::Notify::new());
        let release_starter1 = Arc::new(tokio::sync::Notify::new());
        let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

        let starter: TestNodeStarter = {
            let (att, fe, rel1, b2) = (
                attempt.clone(),
                failed_emitted.clone(),
                release_starter1.clone(),
                bridge2_slot.clone(),
            );
            Arc::new(move |start, tasks, _cancel| {
                let (att, fe, rel1, b2) = (att.clone(), fe.clone(), rel1.clone(), b2.clone());
                Box::pin(async move {
                    let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        if matches!(mode, Mode::SyncBeforeStage) {
                            Err(std::io::Error::other("sync starter failed before stage"))
                        } else {
                            let (node, bridge) =
                                spawn_stub(start, &tasks, None, None, Box::new(()));
                            fe.notify_one();
                            rel1.notified().await;
                            bridge.emit_failed("go failed before launch registration");
                            fe.notify_one();
                            rel1.notified().await;
                            Ok(node)
                        }
                    } else {
                        let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                            let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 52, 2)));
                            bridge.dns_answer(id, Ok(&reply));
                            true
                        });
                        let (node, bridge) =
                            spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                        *lock(&b2) = Some(bridge);
                        Ok(node)
                    }
                })
            })
        };

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ts-sync-before")).unwrap();
        std::fs::write(
            dir.path()
                .join("ts-sync-before")
                .join(concord_mesh::SUFFIXES_FILE),
            r#"["corp.example"]"#,
        )
        .unwrap();
        let cfg = format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-sync-before\n\
             rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
        let engine = engine_with_mesh_starter(quiet_config(), starter);
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;

        if matches!(mode, Mode::SyncBeforeStage) {
            tokio::time::timeout(Duration::from_secs(2), async {
                while engine.shared.mesh.error().is_none() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("attempt 1 sync failure before stage did not settle");
        } else {
            tokio::time::timeout(Duration::from_secs(2), failed_emitted.notified())
                .await
                .expect("attempt 1 did not pause inside starter");
        }

        let rt1 = engine.runtime().unwrap();
        let (hold_reconcile, reload) = pause_setup_after_stage(&engine).await;

        if !matches!(mode, Mode::SyncBeforeStage) {
            release_starter1.notify_one();
            tokio::time::timeout(Duration::from_secs(2), failed_emitted.notified())
                .await
                .expect("attempt 1 did not emit early Go Failed");
            if matches!(mode, Mode::EarlyFailedRegisterFirst) {
                // Let `run_start` return and attempt `RegisterLaunch` BEFORE `ensure_running`.
                release_starter1.notify_one();
                tokio::time::timeout(Duration::from_secs(2), async {
                    while engine.shared.mesh.error().is_none() {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .expect("run_start did not reject Launch and move Mesh to Failed");
            }
        }

        let lookup = if matches!(mode, Mode::SyncBeforeStage) {
            // Slot 1 had already Failed before `stage`, so `stage` created fresh slot 2 for `rt2`;
            // release `hold_reconcile` so `mesh.reconcile` + `tunnel.install(rt2)` atomically install
            // slot 2, then verify `rt2.dns` waits for attempt 2 with 0 profile upstream queries.
            drop(hold_reconcile);
            reload.await.unwrap().unwrap();
            let rt2 = engine.runtime().unwrap();
            let lookup = tokio::spawn({
                let dns = rt2.dns.clone();
                async move {
                    dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                        .await
                }
            });
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(
                !lookup.is_finished(),
                "remembered suffix leaked to profile upstream"
            );
            assert_eq!(up_asked.load(Ordering::SeqCst), 0);
            lookup
        } else {
            let lookup = tokio::spawn({
                let dns = rt1.dns.clone();
                async move {
                    dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                        .await
                }
            });
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert!(
                !lookup.is_finished(),
                "remembered suffix leaked to profile upstream"
            );
            assert_eq!(up_asked.load(Ordering::SeqCst), 0);

            drop(hold_reconcile);
            reload.await.unwrap().unwrap();
            if matches!(mode, Mode::EarlyFailedReconcileFirst) {
                release_starter1.notify_one();
            }
            lookup
        };

        tokio::time::timeout(Duration::from_secs(2), async {
            while lock(&bridge2_slot).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("reconcile did not start attempt 2 (PendingRestart orphaned!)");
        let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
        b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
        b2.emit_netmap(
            &serde_json::json!({
                "state": "Running",
                "self": {"id": "s", "addrs": ["100.64.0.1"]},
                "dns": {"forward": ["corp.example"]}
            })
            .to_string(),
        );

        let found = tokio::time::timeout(Duration::from_secs(2), lookup)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 52, 2)]);
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        engine.shutdown().await;
        up_srv.abort();
    }
}

#[tokio::test]
async fn short_name_misses_first_search_domain_hits_second_without_concord_leak() {
    let (concord_port, concord_asked, server) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 88)).await;
    let stub = StubTailnetDns::new(&[
        ("app.first.example", None),
        ("app.second.example", Some(Ipv4Addr::new(100, 64, 0, 9))),
        ("box.first.example", None),
        ("box.second.example", Some(Ipv4Addr::new(100, 64, 0, 10))),
    ]);
    let digest = serde_json::json!({
        "state": "Running",
        "self": {"id": "s", "addrs": ["100.64.0.1"]},
        "peers": [
            {"id": "p1", "name": "box", "dns_name": "box.second.example", "addrs": ["100.64.0.10"]}
        ],
        "dns": {
            "search": ["first.example", "second.example"],
            "forward": ["first.example", "second.example"]
        }
    })
    .to_string();
    stub.slot.apply_netmap(&digest, &[]);

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.yaml"),
        format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{concord_port}\n\
             proxies:\n  - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: 1}}\n\
             rules:\n  - MATCH,DIRECT\n"
        ),
    )
    .unwrap();
    let engine = Engine::with_mesh(quiet_config(), stub.clone());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();

    let rt = engine.runtime().unwrap();
    use concord_common::{HostResolver, Initiator, IpVersion};
    let found = rt
        .dns
        .lookup("app", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 0, 9)]);
    assert_eq!(
        *lock(&stub.asked),
        vec!["app.first.example", "app.second.example"]
    );
    assert_eq!(concord_asked.load(Ordering::SeqCst), 0);

    // Local-only search domains also try the first domain, miss, and hit the second peer.
    let local_digest = serde_json::json!({
        "state": "Running",
        "self": {"id": "s", "addrs": ["100.64.0.1"]},
        "peers": [
            {"id": "p1", "name": "box", "dns_name": "box.second.example", "addrs": ["100.64.0.10"]}
        ],
        "dns": {
            "search": ["first.example", "second.example"],
            "local": ["first.example", "second.example"]
        }
    })
    .to_string();
    stub.slot.apply_netmap(&local_digest, &[]);
    lock(&stub.asked).clear();
    let found_peer = rt
        .dns
        .lookup("box", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(found_peer.v4, [Ipv4Addr::new(100, 64, 0, 10)]);
    assert_eq!(
        *lock(&stub.asked),
        vec!["box.first.example", "box.second.example"]
    );
    assert_eq!(concord_asked.load(Ordering::SeqCst), 0);

    // Unclaimed first search domain (absent from both local and forward) is skipped completely
    // so only the claimed second search domain is queried and 0 queries leak to Concord DNS.
    let unclaimed_first = serde_json::json!({
        "state": "Running",
        "self": {"id": "s", "addrs": ["100.64.0.1"]},
        "dns": {
            "search": ["unclaimed.example", "second.example"],
            "forward": ["second.example"]
        }
    })
    .to_string();
    stub.slot.apply_netmap(&unclaimed_first, &[]);
    lock(&stub.asked).clear();
    let found_unclaimed = rt
        .dns
        .lookup("app", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert_eq!(found_unclaimed.v4, [Ipv4Addr::new(100, 64, 0, 9)]);
    assert_eq!(*lock(&stub.asked), vec!["app.second.example"]);
    assert_eq!(concord_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn go_failed_between_bridge_publishes_restarts_and_seals_late_starting_digest() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    // Part A: Freeze `Bridge::event(Event::Failed)` strictly between its two publishes
    // (`slot.apply(SlotEvent::Failed)` and `phase.send_replace(Phase::Failed)`), then run
    // same-config reload `reconcile` in `State::Starting`. `ensure_running` must NOT disarm
    // the lease and return; it must immediately restart Attempt 2 with 0 upstream queries.
    {
        let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 81)).await;
        let attempt = Arc::new(AtomicUsize::new(0));
        let bridge1_ready = Arc::new(tokio::sync::Notify::new());
        let release_starter1 = Arc::new(tokio::sync::Notify::new());
        let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
        let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

        let starter: TestNodeStarter = {
            let (att, b1r, rel1, b1, b2) = (
                attempt.clone(),
                bridge1_ready.clone(),
                release_starter1.clone(),
                bridge1_slot.clone(),
                bridge2_slot.clone(),
            );
            Arc::new(move |start, tasks, _cancel| {
                let (att, b1r, rel1, b1, b2) = (
                    att.clone(),
                    b1r.clone(),
                    rel1.clone(),
                    b1.clone(),
                    b2.clone(),
                );
                Box::pin(async move {
                    let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                        *lock(&b1) = Some(bridge);
                        b1r.notify_one();
                        rel1.notified().await;
                        Ok(node)
                    } else {
                        let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                            let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 61, 1)));
                            bridge.dns_answer(id, Ok(&reply));
                            true
                        });
                        let (node, bridge) =
                            spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                        *lock(&b2) = Some(bridge);
                        Ok(node)
                    }
                })
            })
        };

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ts-midway")).unwrap();
        std::fs::write(
            dir.path()
                .join("ts-midway")
                .join(concord_mesh::SUFFIXES_FILE),
            r#"["corp.example"]"#,
        )
        .unwrap();
        let cfg = format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-midway\n\
             rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
        let engine = engine_with_mesh_starter(quiet_config(), starter);
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;

        tokio::time::timeout(Duration::from_secs(2), bridge1_ready.notified())
            .await
            .expect("attempt 1 did not create stub bridge");
        let bridge1 = lock(&bridge1_slot).as_ref().unwrap().clone();

        let rt1 = engine.runtime().unwrap();
        let (hold_reconcile, reload) = pause_setup_after_stage(&engine).await;

        // `Event::Failed` commits atomically while `hold_reconcile` keeps `reconcile` parked
        // and starter 1 is still parked before `RegisterLaunch`.
        bridge1.emit_failed("early go failure");
        tokio::time::timeout(Duration::from_secs(2), async {
            while engine.shared.mesh.error().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("early go failure did not publish Failed phase");

        let lookup = tokio::spawn({
            let dns = rt1.dns.clone();
            async move {
                dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                    .await
            }
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!lookup.is_finished(), "early failure leaked to upstream");
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        drop(hold_reconcile);
        reload.await.unwrap().unwrap();
        release_starter1.notify_one();

        tokio::time::timeout(Duration::from_secs(2), async {
            while lock(&bridge2_slot).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("reconcile failed to restart attempt 2 at midway Bridge barrier");
        let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
        b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
        b2.emit_netmap(
            &serde_json::json!({
                "state": "Running",
                "self": {"id": "s", "addrs": ["100.64.0.1"]},
                "dns": {"forward": ["corp.example"]}
            })
            .to_string(),
        );

        let found = tokio::time::timeout(Duration::from_secs(2), lookup)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 61, 1)]);
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        engine.shutdown().await;
        up_srv.abort();
    }

    // Part B: After an unleased `Failed` settles a generation to `Settled`, a late `Starting`
    // NETMAP digest from the independent digestLoop must be rejected by the generation seal
    // and never revert `claims` back to `Unsettled`.
    {
        let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 82)).await;
        let bridge_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
        let starter: TestNodeStarter = {
            let bs = bridge_slot.clone();
            Arc::new(move |start, tasks, _cancel| {
                let bs = bs.clone();
                Box::pin(async move {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    *lock(&bs) = Some(bridge);
                    Ok(node)
                })
            })
        };

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ts-seal")).unwrap();
        std::fs::write(
            dir.path().join("ts-seal").join(concord_mesh::SUFFIXES_FILE),
            r#"["corp.example"]"#,
        )
        .unwrap();
        let cfg = format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-seal\n\
             rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
        let engine = engine_with_mesh_starter(quiet_config(), starter);
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;

        tokio::time::timeout(Duration::from_secs(2), async {
            while lock(&bridge_slot).is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("stub bridge did not start");
        let bridge = lock(&bridge_slot).as_ref().unwrap().clone();
        bridge.emit_failed("unleased node failure");
        tokio::time::timeout(Duration::from_secs(2), async {
            while engine.shared.mesh.error().is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("unleased node failure did not publish Failed phase");
        // Late `Starting` digest from digestLoop must be dropped by the generation seal.
        bridge.emit_netmap(r#"{"state":"Starting","self":{"id":"s"}}"#);

        assert_eq!(
            engine.shared.mesh.name("db.corp.example"),
            concord_common::mesh::NameClaim::No,
            "late Starting digest after unleased Failed reverted claims back to Unsettled"
        );
        tokio::time::timeout(Duration::from_millis(200), engine.shared.mesh.settled())
            .await
            .expect("sealed failed generation must remain immediately settled");
        assert_eq!(
            engine.shared.mesh.snapshot().digest.state,
            "Stopped",
            "late Starting digest must not regress snapshot view"
        );
        assert!(!engine.shared.mesh.running());
        assert_eq!(
            engine.shared.mesh.error().as_deref(),
            Some("unleased node failure")
        );
        assert_eq!(up_asked.load(Ordering::SeqCst), 0);

        engine.shutdown().await;
        up_srv.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_in_memory_suffixes_survive_same_slot_restart_without_upstream_leak() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 83)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let entered2 = Arc::new(tokio::sync::Notify::new());
    let release2 = Arc::new(tokio::sync::Notify::new());

    let starter: TestNodeStarter = {
        let (att, b1, b2, e2, r2) = (
            attempt.clone(),
            bridge1_slot.clone(),
            bridge2_slot.clone(),
            entered2.clone(),
            release2.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, b2, e2, r2) =
                (att.clone(), b1.clone(), b2.clone(), e2.clone(), r2.clone());
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    e2.notify_one();
                    r2.notified().await;
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 62, 2)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    // `ephemeral: true` => `remembered = None` (suffixes exist ONLY in memory!).
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while !engine
            .shared
            .mesh
            .snapshot()
            .digest
            .dns
            .forward
            .iter()
            .any(|s| s == "corp.example")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ephemeral attempt 1 did not settle");

    let rt1 = engine.runtime().unwrap();
    let (hold_reconcile, reload) = pause_setup_after_stage(&engine).await;

    lock(&bridge1_slot)
        .as_ref()
        .unwrap()
        .emit_failed("ephemeral control dropped");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("ephemeral failure did not publish Failed phase");
    let pre_lookup = tokio::spawn({
        let dns = rt1.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });

    // Release reconcile so `SlotEvent::Start` swaps in a fresh `Tailnet` with `remembered = None`
    // while attempt 2 starter is still paused. Both pre-existing and newly arriving lookups MUST
    // inherit `corp.example` in memory and wait with 0 profile upstream queries.
    drop(hold_reconcile);
    reload.await.unwrap().unwrap();
    let rt2 = engine.runtime().unwrap();
    tokio::time::timeout(Duration::from_secs(2), entered2.notified())
        .await
        .expect("ephemeral attempt 2 did not enter starter");

    let post_lookup = tokio::spawn({
        let dns = rt2.dns.clone();
        async move {
            dns.lookup("api.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !pre_lookup.is_finished(),
        "ephemeral pre-reconcile waiter leaked to profile upstream after Start"
    );
    assert!(
        !post_lookup.is_finished(),
        "ephemeral post-Start lookup leaked to profile upstream"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    release2.notify_one();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ephemeral attempt 2 did not create bridge");
    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let f1 = tokio::time::timeout(Duration::from_secs(2), pre_lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let f2 = tokio::time::timeout(Duration::from_secs(2), post_lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(f1.v4, [Ipv4Addr::new(100, 64, 62, 2)]);
    assert_eq!(f2.v4, [Ipv4Addr::new(100, 64, 62, 2)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn register_launch_rejection_blocks_second_starter_until_old_node_drop_completes() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    struct BlockingDrop {
        entered: std::sync::mpsc::Sender<()>,
        release: StdMutex<std::sync::mpsc::Receiver<()>>,
    }
    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            let _ = self.entered.send(());
            let _ = lock(&self.release).recv();
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 84)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let starter2_entered = Arc::new(AtomicUsize::new(0));
    let bridge1_ready = Arc::new(tokio::sync::Notify::new());
    let release_starter1 = Arc::new(tokio::sync::Notify::new());
    let (drop_entered_tx, drop_entered_rx) = std::sync::mpsc::channel::<()>();
    let (drop_release_tx, drop_release_rx) = std::sync::mpsc::channel::<()>();
    let drop_slot = Arc::new(StdMutex::new(Some((drop_entered_tx, drop_release_rx))));
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

    let starter: TestNodeStarter = {
        let (att, s2e, b1r, rel1, dslot, b1, b2) = (
            attempt.clone(),
            starter2_entered.clone(),
            bridge1_ready.clone(),
            release_starter1.clone(),
            drop_slot.clone(),
            bridge1_slot.clone(),
            bridge2_slot.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (att, s2e, b1r, rel1, dslot, b1, b2) = (
                att.clone(),
                s2e.clone(),
                b1r.clone(),
                rel1.clone(),
                dslot.clone(),
                b1.clone(),
                b2.clone(),
            );
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (entered, release) = lock(&dslot).take().unwrap();
                    let guard = BlockingDrop {
                        entered,
                        release: StdMutex::new(release),
                    };
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(guard));
                    *lock(&b1) = Some(bridge);
                    b1r.notify_one();
                    rel1.notified().await;
                    Ok(node)
                } else {
                    s2e.fetch_add(1, Ordering::SeqCst);
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 63, 3)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ts-reg-drain")).unwrap();
    std::fs::write(
        dir.path()
            .join("ts-reg-drain")
            .join(concord_mesh::SUFFIXES_FILE),
        r#"["corp.example"]"#,
    )
    .unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-reg-drain\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), bridge1_ready.notified())
        .await
        .expect("attempt 1 did not create stub bridge");
    let start1_rx = engine
        .shared
        .mesh
        .active_starting_receipt()
        .expect("attempt 1 must have a Starting receipt while blocked in starter 1");
    assert!(
        !start1_rx.is_empty(),
        "attempt 1 Starting receipt must be unfinished while starter 1 is running"
    );
    let bridge1 = lock(&bridge1_slot).as_ref().unwrap().clone();

    let rt1 = engine.runtime().unwrap();
    let (hold_reconcile, reload) = pause_setup_after_stage(&engine).await;

    // Signal EVERY receipt on which StartTask 2 parks in `DirReceipts::admit`.
    let (wait_draining_tx, wait_draining_rx) =
        std::sync::mpsc::channel::<tokio_util::task::TaskTracker>();
    engine
        .shared
        .mesh
        .set_on_wait_draining_hook(Some(Arc::new(move |pending_rx| {
            let _ = wait_draining_tx.send(pending_rx.clone());
        })));

    // Single-commit `SlotEvent::Fail` moves the slot to `Failed(PendingRestart)` and records
    // attempt 1's single unified receipt (`start1_rx`) in `DirReceipts` before starter 1 returns.
    bridge1.emit_failed("early failure before RegisterLaunch");
    drop_entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("attempt 1 supervisor did not dispatch BlockingDrop after Exited cancelled stop");
    assert!(
        !start1_rx.is_empty(),
        "unified attempt 1 receipt must stay unfinished while BlockingDrop is held"
    );

    let lookup = tokio::spawn({
        let dns = rt1.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });

    // Release starter 1 (RegisterLaunch rejects without touching DirReceipts) and release reconcile.
    release_starter1.notify_one();
    drop(hold_reconcile);
    reload.await.unwrap().unwrap();

    let pending_rx = wait_draining_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second StartTask did not reach Poll::Pending on start1_rx in wait_stopped");
    assert!(
        tokio_util::task::TaskTracker::ptr_eq(&pending_rx, &start1_rx),
        "second StartTask must wait directly on attempt 1's unified CloseTicket receipt"
    );
    engine.shared.mesh.set_on_wait_draining_hook(None);
    assert!(
        !start1_rx.is_empty(),
        "attempt 1 receipt must stay Pending while BlockingDrop release barrier is unreleased"
    );
    assert!(
        engine.shared.mesh.running(),
        "reconcile must advance slot to Starting for attempt 2"
    );
    assert_eq!(engine.shared.mesh.error(), None);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        starter2_entered.load(Ordering::SeqCst),
        0,
        "second starter entered same state-dir before rejected Launch finished dropping"
    );
    assert!(!lookup.is_finished());
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Release node 1's drop -> receipt completes, starter 2 runs and settles.
    let _ = drop_release_tx.send(());
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second starter did not run after rejected Launch finished dropping");
    assert_eq!(starter2_entered.load(Ordering::SeqCst), 1);
    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let found = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 63, 3)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retired_in_flight_query_paused_before_recheck_absorbs_late_callbacks() {
    use concord_common::mesh::{MeshClaims, NameClaim};
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_config::mesh::TailscaleMesh;
    use concord_dns::{NoRules, Resolver, ResolverDeps};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    struct RecheckBarrierClaims {
        inner: Arc<dyn MeshClaims>,
        entered_settled: Arc<tokio::sync::Notify>,
        woke_on_retire: Arc<tokio::sync::Notify>,
        allow_recheck: Arc<tokio::sync::Notify>,
        pause_once: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl MeshClaims for RecheckBarrierClaims {
        fn name(&self, host: &str) -> NameClaim {
            self.inner.name(host)
        }
        fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
            self.inner.addr(ip)
        }
        fn subnet(&self, ip: IpAddr) -> Option<Arc<str>> {
            self.inner.subnet(ip)
        }
        fn has_subnets(&self) -> bool {
            self.inner.has_subnets()
        }
        fn completions(&self, host: &str) -> Vec<String> {
            self.inner.completions(host)
        }
        async fn answer(&self, host: &str, query: &[u8]) -> std::io::Result<Vec<u8>> {
            self.inner.answer(host, query).await
        }
        async fn settled(&self) {
            if self.pause_once.swap(false, Ordering::SeqCst) {
                self.entered_settled.notify_one();
                self.inner.settled().await;
                self.woke_on_retire.notify_one();
                self.allow_recheck.notified().await;
            } else {
                self.inner.settled().await;
            }
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 85)).await;
    let asked_a = Arc::new(AtomicUsize::new(0));
    let asked_b = Arc::new(AtomicUsize::new(0));
    let bridge_a_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let started_b = Arc::new(AtomicUsize::new(0));

    let starter: TestNodeStarter = {
        let (aa, ab, ba, sb) = (
            asked_a.clone(),
            asked_b.clone(),
            bridge_a_slot.clone(),
            started_b.clone(),
        );
        Arc::new(move |start, tasks, _cancel| {
            let (aa, ab, ba, sb) = (aa.clone(), ab.clone(), ba.clone(), sb.clone());
            Box::pin(async move {
                if start.config().contains("ts-b") {
                    let dns_handler: StubDnsHandler = Arc::new(move |id, query, bridge| {
                        ab.fetch_add(1, Ordering::SeqCst);
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 20, 2)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    sb.fetch_add(1, Ordering::SeqCst);
                    Ok(node)
                } else {
                    let dns_handler: StubDnsHandler = Arc::new(move |id, query, bridge| {
                        aa.fetch_add(1, Ordering::SeqCst);
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 10, 1)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&ba) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let dir_a = dir.path().join("ts-a");
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::write(
        dir_a.join(concord_mesh::SUFFIXES_FILE),
        r#"["corp.example"]"#,
    )
    .unwrap();
    let cfg_for = |state_dir: &str| {
        format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: {state_dir}\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("ts-a")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge_a_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("node A bridge did not start");
    let bridge_a = lock(&bridge_a_slot).as_ref().unwrap().clone();

    // Acquire a `ScopedClaims` handle to Node A's live slot, then drop the temporary stage lease
    // so Node A is in its normal running/unsettled state with zero active stage leases.
    let home = Arc::new(concord_platform::HomeDir::new(dir.path()));
    let confined_a = home.confine_profile_subdir("ts-a").unwrap();
    let cfg_a = TailscaleMesh {
        state_dir: "ts-a".into(),
        ..Default::default()
    };
    let file_a: Arc<dyn concord_common::mesh::StateFile> =
        Arc::new(crate::mesh_state::HomeFile::new(
            home.clone(),
            confined_a.join(concord_mesh::SUFFIXES_FILE),
        ));
    let staged_a = engine
        .shared
        .mesh
        .stage(&cfg_a, &confined_a, &[], Some(file_a))
        .await
        .unwrap();
    let claims_a = staged_a.claims;
    drop(staged_a.token);

    let entered_settled = Arc::new(tokio::sync::Notify::new());
    let woke_on_retire = Arc::new(tokio::sync::Notify::new());
    let allow_recheck = Arc::new(tokio::sync::Notify::new());
    let barrier_claims = Arc::new(RecheckBarrierClaims {
        inner: claims_a,
        entered_settled: entered_settled.clone(),
        woke_on_retire: woke_on_retire.clone(),
        allow_recheck: allow_recheck.clone(),
        pause_once: std::sync::atomic::AtomicBool::new(true),
    });

    let profile_a = concord_config::load_str(&cfg_for("ts-a"), &Default::default()).unwrap();
    let upstreams = engine.shared.tunnel.dns_upstreams();
    let resolver_a = Resolver::new(
        &profile_a.dns,
        &profile_a.hosts,
        ResolverDeps {
            sockets: engine.shared.sockets.clone(),
            trust: concord_tls::TrustStore::new(&[], Vec::new()),
            events: engine.shared.events.clone(),
            platform: engine.shared.platform.clone(),
            rules: Arc::new(NoRules),
            dialer: upstreams.general(),
            sock_opts: Default::default(),
            ipv6: false,
            store_fake_ip: false,
            cache_entries: None,
            tasks: engine.shared.proxy_tasks.tasks(),
            scripts: engine.shared.scripts.clone(),
            mesh: Some(barrier_claims),
            own_dialer: upstreams.own(),
        },
    )
    .unwrap();

    // Start the in-flight query and deterministically wait until it enters `settled()`.
    let in_flight = tokio::spawn({
        let resolver_a = resolver_a.clone();
        async move {
            resolver_a
                .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), entered_settled.notified())
        .await
        .expect("in-flight query never entered settled()");

    // Replace A with B (retiring A), then wait until the EXACT SAME in-flight query wakes from
    // `settled()` and is paused strictly BEFORE re-checking `mesh.name(host)`.
    std::fs::write(dir.path().join("config.yaml"), cfg_for("ts-b")).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), woke_on_retire.notified())
        .await
        .expect("in-flight query did not wake on retirement");
    tokio::time::timeout(Duration::from_secs(2), async {
        while started_b.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("node B did not start");

    // Fire BOTH late A callbacks while the in-flight query is paused right before re-checking.
    bridge_a.emit_failed("late A failed before in-flight recheck");
    bridge_a.emit_netmap(r#"{"state":"Stopped","self":{"id":"s"}}"#);

    // Release the SAME in-flight query to perform its post-retirement `name()` re-check.
    allow_recheck.notify_one();
    let in_flight_err = tokio::time::timeout(Duration::from_secs(1), in_flight)
        .await
        .expect("in-flight query hung after recheck release")
        .unwrap()
        .expect_err("in-flight query leaked to profile upstream after late callbacks");
    assert_eq!(in_flight_err.kind(), std::io::ErrorKind::NotConnected);

    // Control: a fresh query after the late callbacks also fails with NotConnected.
    let fresh_err = resolver_a
        .lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("fresh query on retired A leaked to profile upstream");
    assert_eq!(fresh_err.kind(), std::io::ErrorKind::NotConnected);

    assert_eq!(asked_a.load(Ordering::SeqCst), 0);
    assert_eq!(asked_b.load(Ordering::SeqCst), 0);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_explicit_stop_and_start_preserves_in_memory_suffixes_without_upstream_leak() {
    use concord_common::mesh::{MeshClaims, NameClaim};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    struct BlockingDrop {
        entered: std::sync::mpsc::Sender<()>,
        release: StdMutex<std::sync::mpsc::Receiver<()>>,
    }
    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            let _ = self.entered.send(());
            let _ = lock(&self.release).recv();
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 86)).await;
    let prepare = || {
        let attempt = Arc::new(AtomicUsize::new(0));
        let (drop_entered_tx, drop_entered_rx) = std::sync::mpsc::channel::<()>();
        let (drop_release_tx, drop_release_rx) = std::sync::mpsc::channel::<()>();
        let drop_slot = Arc::new(StdMutex::new(Some((drop_entered_tx, drop_release_rx))));
        let starter2_entered = Arc::new(tokio::sync::Notify::new());
        let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

        let starter: TestNodeStarter = {
            let (att, dslot, s2e, b2) = (
                attempt.clone(),
                drop_slot.clone(),
                starter2_entered.clone(),
                bridge2_slot.clone(),
            );
            Arc::new(move |start, tasks, _cancel| {
                let (att, dslot, s2e, b2) = (att.clone(), dslot.clone(), s2e.clone(), b2.clone());
                Box::pin(async move {
                    let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                    if n == 1 {
                        let (entered, release) = lock(&dslot).take().unwrap();
                        let guard = BlockingDrop {
                            entered,
                            release: StdMutex::new(release),
                        };
                        let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(guard));
                        bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                        bridge.emit_netmap(
                            &serde_json::json!({
                                "state": "Running",
                                "self": {"id": "s", "addrs": ["100.64.0.1"]},
                                "dns": {"forward": ["corp.example"]}
                            })
                            .to_string(),
                        );
                        Ok(node)
                    } else {
                        s2e.notify_one();
                        let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                            let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 64, 4)));
                            bridge.dns_answer(id, Ok(&reply));
                            true
                        });
                        let (node, bridge) =
                            spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                        *lock(&b2) = Some(bridge);
                        Ok(node)
                    }
                })
            })
        };
        (
            engine_with_mesh_starter(quiet_config(), starter),
            (
                drop_entered_rx,
                drop_release_tx,
                starter2_entered,
                bridge2_slot,
            ),
        )
    };

    let dir = tempfile::tempdir().unwrap();
    let config = |dns_listen_port| {
        format!(
            "dns:\n  enable: true\n  listen: 127.0.0.1:{dns_listen_port}\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n\
         rules:\n  - MATCH,DIRECT\n"
        )
    };
    let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let occupied_port = occupied.local_addr().unwrap().port();
    let ports = std::iter::once(occupied_port).chain(std::iter::repeat_with(
        concord_test_support::port_to_bind_later,
    ));
    let (
        engine,
        dns_listen_port,
        (drop_entered_rx, drop_release_tx, starter2_entered, bridge2_slot),
    ) = start_mesh_dns_listener(dir.path(), prepare, config, ports).await;
    assert_ne!(dns_listen_port, occupied_port);
    drop(occupied);
    let dns_listen_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, dns_listen_port));

    tokio::time::timeout(Duration::from_secs(2), async {
        while !engine
            .shared
            .mesh
            .snapshot()
            .digest
            .dns
            .forward
            .iter()
            .any(|s| s == "corp.example")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ephemeral attempt 1 did not settle");

    // Phase 1: Real `stop_listeners()` blocked on old node's drop; wait for the exact Stop
    // publish point on `watch` before reading the lock-free view and querying the DNS engine.
    let mut stop_watch = engine.shared.mesh.watch();
    let stop_task = tokio::spawn({
        let engine = engine.clone();
        async move { engine.stop_listeners().await }
    });
    drop_entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("stop_listeners did not begin dropping old node");
    tokio::time::timeout(Duration::from_secs(2), stop_watch.changed())
        .await
        .expect("Stop did not publish updated view before blocking on drop")
        .unwrap();
    // `halt()` preserves authority & snapshot while revoking the gate synchronously BEFORE
    // `set_running(false)` and `drained().await`: `db.corp.example` remains claimed (`Yes`)
    // and fails closed without reaching the profile upstream (`up_asked == 0`).
    assert!(!engine.shared.mesh.running());
    assert_eq!(engine.shared.mesh.name("db.corp.example"), NameClaim::Yes);
    assert!(engine.dns_server.lock().await.is_some());
    let runtime = engine.runtime().unwrap();
    let query = encode_dns_a_query(0x4242, "db.corp.example");
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        runtime
            .dns
            .handle_query_udp(&query, concord_common::Initiator::Direct),
    )
    .await
    .expect("the halted mesh must refuse the query without waiting for drain")
    .unwrap();
    assert_eq!(reply[3] & 0x0f, 2, "the halted mesh must return SERVFAIL");
    assert_eq!(
        up_asked.load(Ordering::SeqCst),
        0,
        "ephemeral suffix leaked to profile upstream during blocked stop_listeners"
    );

    let _ = drop_release_tx.send(());
    tokio::time::timeout(Duration::from_secs(2), stop_task)
        .await
        .expect("stop_listeners did not finish after old node drop completed")
        .unwrap();
    assert_eq!(engine.shared.mesh.name("api.corp.example"), NameClaim::Yes);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Phase 2: Real `start_listeners()` starts the new mesh generation.
    let start_task = tokio::spawn({
        let engine = engine.clone();
        async move { engine.start_listeners().await }
    });
    tokio::time::timeout(Duration::from_secs(2), starter2_entered.notified())
        .await
        .expect("start_listeners must start the new mesh generation");
    assert!(engine.shared.mesh.running());

    tokio::time::timeout(Duration::from_secs(2), start_task)
        .await
        .expect("start_listeners did not finish")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("start_listeners did not create attempt 2 bridge");

    let during_start =
        tokio::spawn(async move { udp_query_a(dns_listen_addr, "api.corp.example").await });
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.shared.mesh.wait_for_settled_waiters(1),
    )
    .await
    .expect("DNS query must wait for the new generation's digest");
    assert!(
        !during_start.is_finished(),
        "real dns.listen query leaked to profile upstream before attempt 2 first digest"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let ip = tokio::time::timeout(Duration::from_secs(2), during_start)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ip, Ipv4Addr::new(100, 64, 64, 4));
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_failed_before_stage_then_same_config_reload_waits_without_upstream_leak() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 87)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

    let starter: TestNodeStarter = {
        let (att, b1, b2) = (attempt.clone(), bridge1_slot.clone(), bridge2_slot.clone());
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, b2) = (att.clone(), b1.clone(), b2.clone());
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    bridge.emit_netmap(
                        &serde_json::json!({
                            "state": "Running",
                            "self": {"id": "s", "addrs": ["100.64.0.1"]},
                            "dns": {"forward": ["corp.example"]}
                        })
                        .to_string(),
                    );
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 65, 5)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    ephemeral: true\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while !engine
            .shared
            .mesh
            .snapshot()
            .digest
            .dns
            .forward
            .iter()
            .any(|s| s == "corp.example")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ephemeral attempt 1 did not settle");

    // Fail the node BEFORE staging a reload (no active stage lease -> slot 1 becomes Failed/Settled).
    lock(&bridge1_slot)
        .as_ref()
        .unwrap()
        .emit_failed("pre-stage ephemeral failure");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("pre-stage ephemeral failure did not publish Failed phase");
    assert!(!engine.shared.mesh.running());
    assert!(engine.shared.mesh.error().is_some());

    // Same-config reload allocates a NEW slot in `Mesh::stage` because slot 1 is unhealthy.
    // The new slot MUST inherit `corp.example` by config identity and wait before first digest.
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("same-config reload after pre-stage failure did not start attempt 2");

    let rt2 = engine.runtime().unwrap();
    let lookup = tokio::spawn({
        let dns = rt2.dns.clone();
        async move {
            dns.lookup("db.corp.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !lookup.is_finished(),
        "ephemeral suffix leaked to profile upstream on fresh slot after pre-stage failure"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["corp.example"]}
        })
        .to_string(),
    );

    let found = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 65, 5)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slot_rebuild_with_pending_suffix_write_keeps_profile_upstream_dns_at_zero() {
    use std::os::unix::fs::PermissionsExt;

    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    struct RestorePerms(std::path::PathBuf);
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 88)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

    let starter: TestNodeStarter = {
        let (att, b1, b2) = (attempt.clone(), bridge1_slot.clone(), bridge2_slot.clone());
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, b2) = (att.clone(), b1.clone(), b2.clone());
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 66, 6)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("ts-rebuild-suf");
    std::fs::create_dir_all(&state_dir).unwrap();
    let suf_file = state_dir.join(concord_mesh::SUFFIXES_FILE);
    std::fs::write(&suf_file, r#"["old-disk.example"]"#).unwrap();
    let cfg = format!(
        "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
         mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-rebuild-suf\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(dir.path().join("config.yaml"), &cfg).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge1_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let b1 = lock(&bridge1_slot).as_ref().unwrap().clone();

    // Make `state_dir` read-only so real disk persistence of `fresh-priv.example` FAILS and
    // observe the ACTUAL write-failure event (never estimating with a timer).
    let (write_res_tx, write_res_rx) = std::sync::mpsc::channel::<bool>();
    let write_res_tx = StdMutex::new(write_res_tx);
    engine
        .shared
        .mesh
        .set_on_suffix_write_result_hook(Some(Arc::new(move |ok| {
            let _ = lock(&write_res_tx).send(ok);
        })));
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let _restore = RestorePerms(state_dir.clone());
    b1.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b1.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["fresh-priv.example"]}
        })
        .to_string(),
    );
    assert!(
        !write_res_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("real suffix write failure event never fired"),
        "read-only state_dir must fail suffix persistence"
    );
    assert_eq!(
        std::fs::read_to_string(&suf_file).unwrap(),
        r#"["old-disk.example"]"#,
        "disk must still hold stale old-disk.example when write fails"
    );

    // Fail slot 1 (sealing it) and reload same config so Mesh constructs a fresh slot 2 on the
    // same `state_dir`. Restore directory permissions so slot 2 can retry persistence later.
    b1.emit_failed("slot 1 failed before disk write succeeded");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("slot 1 failure did not publish Failed phase");
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("rebuilt slot 2 did not start");

    // Before slot 2 emits its first netmap, query `db.fresh-priv.example`: shared `SuffixStore`
    // must keep it `Unsettled` so ZERO queries leak to the profile upstream!
    let rt2 = engine.runtime().unwrap();
    let lookup = tokio::spawn({
        let dns = rt2.dns.clone();
        async move {
            dns.lookup("db.fresh-priv.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.shared.mesh.wait_for_settled_waiters(1),
    )
    .await
    .expect("real resolver lookup did not enter mesh.settled() wait");
    assert!(
        !lookup.is_finished(),
        "fresh-priv.example leaked to profile upstream after slot rebuild while disk still held old-disk.example"
    );
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["fresh-priv.example"]}
        })
        .to_string(),
    );

    let found = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 66, 6)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    assert!(
        write_res_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("slot 2 retry suffix write event never fired"),
        "slot 2 must succeed persisting fresh-priv.example once dir permissions are restored"
    );
    assert_eq!(
        std::fs::read_to_string(&suf_file).unwrap(),
        r#"["fresh-priv.example"]"#
    );

    engine.shutdown().await;
    up_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_dir_identity_change_waits_for_old_node_stop_and_keeps_profile_upstream_dns_at_zero() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, StubDnsHandler, TestNodeStarter, spawn_stub};

    struct BlockingDrop {
        entered: std::sync::mpsc::Sender<()>,
        release: StdMutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            let _ = self.entered.send(());
            if let Some(rx) = lock(&self.release).take() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 77)).await;
    let attempt = Arc::new(AtomicUsize::new(0));
    let bridge1_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let bridge2_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));
    let (drop1_entered_tx, drop1_entered_rx) = std::sync::mpsc::channel();
    let (drop1_release_tx, drop1_release_rx) = std::sync::mpsc::channel();
    let drop1_tx_slot = Arc::new(StdMutex::new(Some(drop1_entered_tx)));
    let drop1_rx_slot = Arc::new(StdMutex::new(Some(drop1_release_rx)));

    let starter: TestNodeStarter = {
        let (att, b1, b2, d_tx, d_rx) = (
            attempt.clone(),
            bridge1_slot.clone(),
            bridge2_slot.clone(),
            drop1_tx_slot,
            drop1_rx_slot,
        );
        Arc::new(move |start, tasks, _cancel| {
            let (att, b1, b2, d_tx, d_rx) = (
                att.clone(),
                b1.clone(),
                b2.clone(),
                d_tx.clone(),
                d_rx.clone(),
            );
            Box::pin(async move {
                let n = att.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    let guard = BlockingDrop {
                        entered: lock(&d_tx).take().unwrap(),
                        release: StdMutex::new(lock(&d_rx).take()),
                    };
                    let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(guard));
                    *lock(&b1) = Some(bridge);
                    Ok(node)
                } else {
                    let dns_handler: StubDnsHandler = Arc::new(|id, query, bridge| {
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 77, 7)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) =
                        spawn_stub(start, &tasks, None, Some(dns_handler), Box::new(()));
                    *lock(&b2) = Some(bridge);
                    Ok(node)
                }
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    // Seed disk with a DIFFERENT suffix than A's live in-memory `fresh-a.example` so B's real
    // resolver waiting on `svc.fresh-a.example` proves live handover claims (not stale disk).
    let ts_dir = dir.path().join("ts-same-dir");
    std::fs::create_dir_all(&ts_dir).unwrap();
    std::fs::write(
        ts_dir.join(concord_mesh::SUFFIXES_FILE),
        r#"["old-disk.example"]"#,
    )
    .unwrap();
    let cfg_for = |hostname: &str| {
        format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    hostname: {hostname}\n    state-dir: ts-same-dir\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-a")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge1_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let b1 = lock(&bridge1_slot).as_ref().unwrap().clone();
    b1.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b1.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["fresh-a.example"]}
        })
        .to_string(),
    );
    // Wait until A's async persistence finishes flushing `fresh-a.example` to disk, then pin the
    // on-disk file back to `old-disk.example` BEFORE staging B so disk and A's live memory are
    // deterministically distinct when B stages.
    let suffixes_path = ts_dir.join(concord_mesh::SUFFIXES_FILE);
    tokio::time::timeout(Duration::from_secs(2), async {
        while std::fs::read_to_string(&suffixes_path).ok().as_deref()
            != Some(r#"["fresh-a.example"]"#)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node A did not flush fresh-a.example to disk before handover");
    std::fs::write(&suffixes_path, r#"["old-disk.example"]"#).unwrap();
    assert_eq!(
        std::fs::read_to_string(&suffixes_path).unwrap(),
        r#"["old-disk.example"]"#,
        "on-disk suffixes must differ from A's live fresh-a.example before B stages"
    );

    // Reload with DIFFERENT hostname on the SAME canonical state-dir (§13.7 T1):
    // `stage(B)` is side-effect-free; `setup(B)` succeeds immediately, retires A, installs `rt_B`
    // with A's frozen claims adopted, and parks B's `run_start` in `DirReceipts::admit` until A's
    // `BlockingDrop` completes!
    let (wait_tx, wait_rx) = std::sync::mpsc::channel();
    let wait_tx = StdMutex::new(wait_tx);
    engine
        .shared
        .mesh
        .set_on_wait_draining_hook(Some(Arc::new(move |_| {
            let _ = lock(&wait_tx).send(());
        })));
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-b")).unwrap();
    tokio::time::timeout(Duration::from_secs(2), engine.setup(setup_request()))
        .await
        .expect("T1: setup(B) must return promptly without blocking on A's stop")
        .unwrap();
    drop1_entered_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("same-dir identity change commit(B) did not stop node A");
    wait_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("B's run_start did not park in DirReceipts::admit waiting on node A's receipt");
    assert_eq!(
        attempt.load(Ordering::SeqCst),
        1,
        "node B must NOT start Go while node A's receipt is pending"
    );

    // While A is still stopping and B has not started, B's `rt_B` already holds A's frozen claims
    // (`fresh-a.example`) and keeps profile upstream DNS count at ZERO.
    let rt_b = engine.runtime().unwrap();
    let lookup = tokio::spawn({
        let dns = rt_b.dns.clone();
        async move {
            dns.lookup("svc.fresh-a.example", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.shared.mesh.wait_for_settled_waiters(1),
    )
    .await
    .expect("real resolver lookup did not park in mesh.settled() before B's first digest");
    assert!(!lookup.is_finished());
    assert_eq!(
        up_asked.load(Ordering::SeqCst),
        0,
        "profile upstream DNS must receive zero queries while B awaits A's receipt"
    );

    let _ = drop1_release_tx.send(());
    engine.shared.mesh.set_on_wait_draining_hook(None);
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge2_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node B did not start after node A stopped");

    let b2 = lock(&bridge2_slot).as_ref().unwrap().clone();
    b2.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b2.emit_netmap(
        &serde_json::json!({
            "state": "Running",
            "self": {"id": "s", "addrs": ["100.64.0.1"]},
            "dns": {"forward": ["fresh-a.example"]}
        })
        .to_string(),
    );
    let found = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(found.v4, [Ipv4Addr::new(100, 64, 77, 7)]);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    engine.shutdown().await;
    up_srv.abort();
}

/// §13.7 ⑤.2 & ⑤.11:
/// - `mesh.reconcile` executes before `tunnel.install(rt_B)` inside the synchronous install block:
///   R1 holding `rt_A` in the window sees `Frozen`/`Refuse` (zero upstream leak), and R2 loading
///   `rt_B` immediately after `install` sees `Guarded`/`Wait` with `adopt` already applied.
/// - When unconfirmed B fails and enters `Sealed`, real `mesh_owner` routing (`RESPECT_RULES`)
///   sends BOTH bare IP `10.99.0.42` and non-tailnet domain `app.public.test` (resolving into A's
///   frozen subnet `10.99.0.0/24`) to `TAILSCALE` -> `AddrNotAvailable` with 0 `MATCH` hits.
/// - Same-identity healthy reload reuses the slot without freezing or restarting.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::await_holding_lock,
    reason = "held on the test's own thread to stop the commit inside its synchronous install"
)]
async fn reader_between_mesh_reconcile_and_install_and_frozen_subnet_routing_v5_2_v5_11() {
    use concord_common::mesh::TAILSCALE;
    use concord_common::{DialCx, HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 55)).await;
    let (fallback_port, fallback_hits) = closing().await;
    let starts = Arc::new(AtomicUsize::new(0));
    let bridge_b_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));
    let bridge_c_slot: Arc<std::sync::Mutex<Option<StubBridge>>> =
        Arc::new(std::sync::Mutex::new(None));

    let starts_cb = starts.clone();
    let b_slot_cb = bridge_b_slot.clone();
    let c_slot_cb = bridge_c_slot.clone();
    let starter: TestNodeStarter = Arc::new(move |start, tasks, _cancel| {
        let n = starts_cb.fetch_add(1, Ordering::SeqCst) + 1;
        let b_slot = b_slot_cb.clone();
        let c_slot = c_slot_cb.clone();
        Box::pin(async move {
            let (launch, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
            if n == 1 {
                bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                bridge.emit_netmap(
                    &serde_json::json!({
                        "state": "Running",
                        "self": {"id": "a", "addrs": ["100.64.0.1"]},
                        "peers": [{
                            "id": "p",
                            "name": "gw",
                            "addrs": ["100.64.0.2"],
                            "routes": ["10.99.0.0/24"]
                        }],
                        "dns": {
                            "forward": ["a.example"],
                            "extra": [{"name": "solo.a.test", "type": "A", "value": "100.64.0.9"}]
                        }
                    })
                    .to_string(),
                );
            } else if n == 2 {
                // Node B stays unconfirmed (no netmap yet) so R2 observes Guarded/Wait, then
                // fails to enter Sealed.
                *lock(&b_slot) = Some(bridge);
            } else {
                bridge.emit_addrs(r#"{"ipv4":"100.64.0.3"}"#);
                bridge.emit_netmap(
                    &serde_json::json!({
                        "state": "Running",
                        "self": {"id": "c", "addrs": ["100.64.0.3"]},
                        "peers": [{"id": "pc", "name": "box", "addrs": ["100.64.0.4"]}]
                    })
                    .to_string(),
                );
                *lock(&c_slot) = Some(bridge);
            }
            Ok(launch)
        })
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg_for = |hostname: &str, state_dir: &str| {
        format!(
            "port: 0\nmode: rule\n\
             proxies:\n  - {{name: fallback, type: socks5, server: 127.0.0.1, port: {fallback_port}}}\n\
             hosts:\n  'app.public.test': '10.99.0.42'\n\
             dns:\n  enable: true\n  use-hosts: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    hostname: {hostname}\n    state-dir: {state_dir}\n    ephemeral: true\n\
             rules:\n  - MATCH,fallback\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-a", "ts-a")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.snapshot().digest.state != "Running" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node A did not reach Running");

    let rt_a = engine.runtime().unwrap();
    let concord_group::Node::Leaf(leaf_a) = rt_a.outbounds.node(TAILSCALE).unwrap() else {
        panic!("TAILSCALE must be a leaf outbound");
    };
    let ob_a = leaf_a.outbound().clone();
    let env_a = rt_a.outbounds.env();
    let dial_a = DialCx::new(&env_a, Initiator::Direct, None);

    // The install takes `runtime_settings` between `mesh.reconcile(B)` and `tunnel.install(rt_B)`.
    let held = lock(&engine.runtime_settings);
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-b", "ts-b")).unwrap();
    let reload_b = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    super::commit_tests::until("setup(B) did not reconcile the mesh", || {
        engine.shared.mesh.snapshot().digest.state != "Running"
    })
    .await;

    // R1 holding rt_A in the window sees A Frozen/Refuse on peer, subnet, host record, and suffix.
    let err_peer = ob_a
        .connect(&dial_a, &Address::Socket("100.64.0.2:80".parse().unwrap()))
        .await
        .err()
        .expect("R1 must refuse A's peer IP");
    assert_eq!(err_peer.kind(), std::io::ErrorKind::AddrNotAvailable);
    let err_subnet = ob_a
        .connect(&dial_a, &Address::Socket("10.99.0.42:80".parse().unwrap()))
        .await
        .err()
        .expect("R1 must refuse A's subnet IP");
    assert_eq!(err_subnet.kind(), std::io::ErrorKind::AddrNotAvailable);
    let err_host = rt_a
        .dns
        .lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("R1 must refuse A's independent host record");
    assert_eq!(err_host.kind(), std::io::ErrorKind::NotConnected);
    let err_suf = rt_a
        .dns
        .lookup("db.a.example", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("R1 must refuse A's suffix");
    assert_eq!(err_suf.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Release install: R2 immediately sees rt_B with A's frozen claims already adopted (Guarded).
    drop(held);
    reload_b.await.unwrap().unwrap();
    let rt_b = engine.runtime().unwrap();
    let mesh_b = rt_b.mesh.as_ref().expect("rt_B must carry mesh claims");
    assert_eq!(mesh_b.name("solo.a.test"), NameClaim::Guarded);
    assert!(mesh_b.addr("100.64.0.2".parse().unwrap()).is_some());
    assert!(mesh_b.has_subnets());

    // Fail B before confirm -> B enters Sealed with empty B snapshot.
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridge_b_slot).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node B did not spawn");
    let b_bridge = lock(&bridge_b_slot).as_ref().unwrap().clone();
    b_bridge.emit_failed("b startup failed");
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node B did not publish Sealed error");

    // §13.7 ⑤.11: through real `mesh_owner` (`RESPECT_RULES`), BOTH bare IP and non-tailnet
    // domain resolving into A's frozen subnet route to TAILSCALE and fail with AddrNotAvailable
    // (0 hits to MATCH fallback).
    let (core, _own) = dialers(&engine);
    let ip_err = core
        .connect(
            RESPECT_RULES,
            &Address::Socket("10.99.0.42:80".parse().unwrap()),
            &Unresolved,
        )
        .await
        .err()
        .expect("bare IP in frozen subnet must be refused");
    assert_eq!(ip_err.kind(), std::io::ErrorKind::AddrNotAvailable);
    let dom_err = core
        .connect(
            RESPECT_RULES,
            &Address::Domain("app.public.test".into(), 80),
            &Unresolved,
        )
        .await
        .err()
        .expect("domain resolving into frozen subnet must be refused");
    assert_eq!(dom_err.kind(), std::io::ErrorKind::AddrNotAvailable);
    assert_eq!(
        fallback_hits.load(Ordering::SeqCst),
        0,
        "frozen subnet traffic must never fall through to MATCH/DIRECT"
    );
    let host_sealed = rt_b
        .dns
        .lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("sealed B must refuse A's host record");
    assert_eq!(host_sealed.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    // Same-identity healthy reload reuses the running slot without freezing or extra start.
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-c", "ts-c")).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.snapshot().digest.state != "Running" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node C did not reach Running");
    let starts_before_reuse = starts.load(Ordering::SeqCst);
    let rt_c1 = engine.runtime().unwrap();
    engine.setup(setup_request()).await.unwrap();
    let rt_c2 = engine.runtime().unwrap();
    assert_eq!(
        starts.load(Ordering::SeqCst),
        starts_before_reuse,
        "same-identity healthy reload must reuse slot without restarting"
    );
    assert!(
        rt_c1
            .mesh
            .as_ref()
            .unwrap()
            .addr("100.64.0.4".parse().unwrap())
            .is_some()
    );
    assert!(
        rt_c2
            .mesh
            .as_ref()
            .unwrap()
            .addr("100.64.0.4".parse().unwrap())
            .is_some()
    );

    engine.shutdown().await;
    up_srv.abort();
}

/// §13.7 ⑤.7 (a)-(f) (T1, T2, T3):
/// - Node A's `cts_stop` stalls past `STOP_TIMEOUT` (10 s) when same-dir Node B is applied:
///   `setup(B)` returns `Ok(())` immediately, without falling back to the default.
/// - (a) B's admission times out -> B enters `Sealed { StopTimedOut }` with 0 Go starts.
/// - (b)(c) A's Go exits; `stop_listeners` is a no-op on `Sealed` and `drained()` returns.
/// - (d) `start_listeners` (`StartCurrent`) is rejected by `Sealed` (0 starts); A's peer IP and
///   independent host record remain refused with 0 profile upstream queries.
/// - (e) Re-applying the SAME config B adopts the frozen set, passes admission, starts B, and
///   confirms cleanly.
/// - (f) An unrelated directory D is unaffected while another directory is stuck.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_dir_timeout_handover_seals_and_blocks_start_current_until_reapply_v5_7() {
    use concord_common::mesh::TAILSCALE;
    use concord_common::{DialCx, HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, TestNodeStarter, spawn_stub};

    struct BlockingDrop {
        entered: Option<std::sync::mpsc::Sender<()>>,
        release: Option<std::sync::mpsc::Receiver<()>>,
    }

    impl Drop for BlockingDrop {
        fn drop(&mut self) {
            if let Some(tx) = self.entered.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release.take() {
                let _ = rx.recv_timeout(Duration::from_secs(20));
            }
        }
    }

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::LOCALHOST).await;
    let (fb_port, fb_asked, fb_srv) = udp_dns_stub(Ipv4Addr::LOCALHOST).await;
    let (match_port, match_hits) = closing().await;
    let starts = Arc::new(AtomicUsize::new(0));
    let (drop_a_ent_tx, drop_a_ent_rx) = std::sync::mpsc::channel();
    let (drop_a_rel_tx, drop_a_rel_rx) = std::sync::mpsc::channel();
    let drop_a_slot = Arc::new(StdMutex::new(Some(BlockingDrop {
        entered: Some(drop_a_ent_tx),
        release: Some(drop_a_rel_rx),
    })));
    let bridge_b_slot: Arc<StdMutex<Option<StubBridge>>> = Arc::new(StdMutex::new(None));

    let starts_cb = starts.clone();
    let drop_a_cb = drop_a_slot.clone();
    let b_slot_cb = bridge_b_slot.clone();
    let starter: TestNodeStarter = Arc::new(move |start, tasks, _cancel| {
        let n = starts_cb.fetch_add(1, Ordering::SeqCst) + 1;
        let drop_a = drop_a_cb.clone();
        let b_slot = b_slot_cb.clone();
        Box::pin(async move {
            let guard: Box<dyn Send + 'static> = if n == 1 {
                Box::new(lock(&drop_a).take().unwrap())
            } else {
                Box::new(())
            };
            let (launch, bridge) = spawn_stub(start, &tasks, None, None, guard);
            if n == 1 {
                bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                bridge.emit_netmap(
                    &serde_json::json!({
                        "state": "Running",
                        "self": {"id": "a", "addrs": ["100.64.0.1"]},
                        "peers": [{"id": "pa", "name": "box-a", "addrs": ["100.64.0.2"]}],
                        "dns": {
                            "extra": [{"name": "only-a.corp", "type": "A", "value": "100.64.0.9"}]
                        }
                    })
                    .to_string(),
                );
            } else {
                bridge.emit_addrs(r#"{"ipv4":"100.64.0.10"}"#);
                bridge.emit_netmap(
                    &serde_json::json!({
                        "state": "Running",
                        "self": {"id": "b", "addrs": ["100.64.0.10"]},
                        "peers": [{"id": "pb", "name": "box-b", "addrs": ["100.64.0.11"]}]
                    })
                    .to_string(),
                );
                *lock(&b_slot) = Some(bridge);
            }
            Ok(launch)
        })
    });

    let dir = tempfile::tempdir().unwrap();
    let cfg_for = |hostname: &str, state_dir: &str| {
        format!(
            "port: 0\nmode: rule\n\
             dns:\n  enable: true\n  ipv6: false\n  nameserver:\n    - 127.0.0.1:{up_port}\n  fallback:\n    - 127.0.0.1:{fb_port}\n  fallback-filter:\n    domain: [fallback.test]\n\
             mesh:\n  tailscale:\n    enable: true\n    hostname: {hostname}\n    state-dir: {state_dir}\n    ephemeral: true\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-a", "ts-same")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.snapshot().digest.state != "Running" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("node A did not reach Running");
    assert_eq!(starts.load(Ordering::SeqCst), 1);

    // Apply same-dir B while A's `BlockingDrop` stalls > 10 s: `setup(B)` returns Ok(()) promptly.
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-b", "ts-same")).unwrap();
    tokio::time::timeout(Duration::from_secs(2), engine.setup(setup_request()))
        .await
        .expect("T3: setup(B) must return promptly without waiting on A's cts_stop")
        .unwrap();
    drop_a_ent_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("node A did not enter BlockingDrop");

    // (a) Wait for B's admission to pass STOP_TIMEOUT (10 s) and publish Sealed{StopTimedOut}.
    tokio::time::timeout(Duration::from_secs(13), async {
        while engine.shared.mesh.error().is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("B did not publish StopTimedOut after STOP_TIMEOUT");
    let err_msg = engine.shared.mesh.error().unwrap();
    assert!(
        err_msg.contains("timed out"),
        "expected StopTimedOut reason, got: {err_msg}"
    );
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "B must not start Go on timeout"
    );

    let runtime = engine.runtime().unwrap();
    let (core, _) = dialers(&engine);
    let old_name = "only-a.corp";
    let lookup = runtime
        .dns
        .lookup(old_name, IpVersion::Ipv4, Initiator::Direct)
        .await;
    let route = core
        .connect(
            RESPECT_RULES,
            &Address::Domain(old_name.into(), match_port),
            &Unresolved,
        )
        .await;
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);
    assert_eq!(fb_asked.load(Ordering::SeqCst), 0);
    assert_eq!(match_hits.load(Ordering::SeqCst), 0);
    assert!(route.is_err());
    assert_eq!(lookup.unwrap_err().kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(
        runtime.mesh.as_ref().unwrap().name(old_name),
        NameClaim::Yes
    );

    // (b)(c) Release A's Go stop; `stop_listeners` + `drained()` returns; B stays unstarted.
    drop_a_rel_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(3), engine.stop_listeners())
        .await
        .expect("stop_listeners hung after A released");

    // (d) `start_listeners` (`StartCurrent`) MUST NOT start Sealed B; A's claims stay refused.
    engine.start_listeners().await;
    assert!(
        engine.shared.mesh.active_starting_receipt().is_none(),
        "Sealed slot must not spawn a Starting attempt on StartCurrent"
    );
    assert!(!engine.shared.mesh.running());
    engine.shared.mesh.drained().await;
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "Sealed slot must reject StartCurrent with zero Go starts"
    );
    let rt_sealed = engine.runtime().unwrap();
    let concord_group::Node::Leaf(leaf_b) = rt_sealed.outbounds.node(TAILSCALE).unwrap() else {
        panic!("TAILSCALE must be a leaf outbound");
    };
    let ob_b = leaf_b.outbound().clone();
    let env_b = rt_sealed.outbounds.env();
    let dial_b = DialCx::new(&env_b, Initiator::Direct, None);
    let peer_err = ob_b
        .connect(&dial_b, &Address::Socket("100.64.0.2:80".parse().unwrap()))
        .await
        .err()
        .expect("A's peer must still be refused after StartCurrent on Sealed B");
    assert_eq!(peer_err.kind(), std::io::ErrorKind::AddrNotAvailable);
    let host_err = rt_sealed
        .dns
        .lookup("only-a.corp", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect_err("A's host record must still be refused after StartCurrent on Sealed B");
    assert_eq!(host_err.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);

    let (core, _) = dialers(&engine);
    let ordinary = Address::Domain("ordinary.test".into(), match_port);
    drop(
        core.connect(RESPECT_RULES, &ordinary, &Unresolved)
            .await
            .unwrap(),
    );
    until("ordinary flow reached MATCH", || {
        match_hits.load(Ordering::SeqCst) > 0
    })
    .await;
    assert!(up_asked.load(Ordering::SeqCst) > 0);

    rt_sealed
        .dns
        .lookup("fallback.test", IpVersion::Ipv4, Initiator::Direct)
        .await
        .unwrap();
    assert!(fb_asked.load(Ordering::SeqCst) > 0);

    // (e) Re-apply the SAME config B -> new slot adopts frozen claims, passes admission, starts
    //     B, and confirms cleanly.
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.snapshot().digest.state != "Running" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("re-applying same config B did not start and confirm");
    assert_eq!(starts.load(Ordering::SeqCst), 2);
    assert!(engine.shared.mesh.error().is_none());

    // (f) Applying config D on a different state-dir succeeds cleanly.
    std::fs::write(
        dir.path().join("config.yaml"),
        cfg_for("node-d", "ts-other"),
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while starts.load(Ordering::SeqCst) < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("different-dir D did not start");

    engine.shutdown().await;
    up_srv.abort();
    fb_srv.abort();
}

/// §13.7 ⑤.2 (r16 #2): a request that waited on an inherited `Guarded` handover claim (`solo.a.test`)
/// which B does not claim upon confirm MUST fail on BOTH real `Resolver` (zero upstream & fallback)
/// and real `RESPECT_RULES` (zero MATCH/DIRECT), while subsequent new requests route normally.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn waited_handover_name_withdrawn_on_confirm_fails_without_profile_dns_or_match_v5_2() {
    use concord_common::{Address, HostResolver, Initiator, IpVersion};
    use concord_mesh::test_support::{StubBridge, TestNodeStarter, spawn_stub};

    let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::LOCALHOST).await;
    let (fb_port, fb_asked, fb_srv) = udp_dns_stub(Ipv4Addr::new(198, 51, 100, 22)).await;
    let match_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let match_port = match_listener.local_addr().unwrap().port();
    let match_hits = Arc::new(AtomicUsize::new(0));
    let match_srv = tokio::spawn({
        let hits = match_hits.clone();
        async move {
            while let Ok((_stream, _)) = match_listener.accept().await {
                hits.fetch_add(1, Ordering::SeqCst);
            }
        }
    });

    let bridges: Arc<StdMutex<Vec<StubBridge>>> = Arc::new(StdMutex::new(Vec::new()));
    let starter: TestNodeStarter = {
        let bridges = bridges.clone();
        Arc::new(move |start, tasks, _cancel| {
            let bridges = bridges.clone();
            Box::pin(async move {
                let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
                lock(&bridges).push(bridge);
                Ok(node)
            })
        })
    };

    let dir = tempfile::tempdir().unwrap();
    let cfg_for = |hostname: &str| {
        format!(
            "dns:\n  enable: true\n  ipv6: false\n  nameserver:\n    - 127.0.0.1:{up_port}\n  fallback:\n    - 127.0.0.1:{fb_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    hostname: {hostname}\n    state-dir: ts-v52\n\
             rules:\n  - MATCH,DIRECT\n"
        )
    };
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-a")).unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;

    // 1. Start and confirm A claiming `solo.a.test`.
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridges).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let b_a = lock(&bridges)[0].clone();
    b_a.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    b_a.emit_netmap(
        r#"{"state":"Running","self":{"id":"a","addrs":["100.64.0.1"]},"dns":{"extra":[{"name":"solo.a.test","type":"A","value":"100.64.0.9"}]}}"#,
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while engine.shared.mesh.snapshot().digest.state != "Running" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();

    // 2. Handover to B (same state-dir, different hostname): `rt_B` guards `solo.a.test`.
    std::fs::write(dir.path().join("config.yaml"), cfg_for("node-b")).unwrap();
    engine.setup(setup_request()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while lock(&bridges).len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let rt_b = engine.runtime().unwrap();
    assert_eq!(
        rt_b.mesh.as_ref().unwrap().name("solo.a.test"),
        NameClaim::Guarded
    );

    // 3. Park THREE real callers on `solo.a.test` before B confirms:
    //    (a) Resolver::lookup, (b) Resolver::handle_query, (c) RESPECT_RULES connect!
    let lookup_task = tokio::spawn({
        let dns = rt_b.dns.clone();
        async move {
            dns.lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
                .await
        }
    });
    let mut query_bytes = vec![
        0x12, 0x34, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    for label in ["solo", "a", "test"] {
        query_bytes.push(label.len() as u8);
        query_bytes.extend_from_slice(label.as_bytes());
    }
    query_bytes.extend_from_slice(&[0x00, 0x00, 0x01, 0x00, 0x01]);
    let handle_query_task = tokio::spawn({
        let dns = rt_b.dns.clone();
        async move { dns.handle_query(&query_bytes, Initiator::App).await }
    });
    let (core, _own) = dialers(&engine);
    let route_task = tokio::spawn({
        let core = core.clone();
        async move {
            core.connect(
                RESPECT_RULES,
                &Address::Domain("solo.a.test".into(), match_port),
                &Unresolved,
            )
            .await
        }
    });
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.shared.mesh.wait_for_settled_waiters(3),
    )
    .await
    .expect("all 3 callers (lookup, handle_query, RESPECT_RULES) must park in settled()");

    // 4. Confirm B WITHOUT `solo.a.test`.
    let b_b = lock(&bridges)[1].clone();
    b_b.emit_addrs(r#"{"ipv4":"100.64.0.2"}"#);
    b_b.emit_netmap(
        r#"{"state":"Running","self":{"id":"b","addrs":["100.64.0.2"]},"dns":{"extra":[{"name":"solo.b.test","type":"A","value":"100.64.0.10"}]}}"#,
    );

    // 5. All 3 original in-flight requests MUST FAIL with ZERO upstream, ZERO fallback, ZERO MATCH!
    let lookup_err = tokio::time::timeout(Duration::from_secs(2), lookup_task)
        .await
        .unwrap()
        .unwrap()
        .expect_err("waited handover lookup must fail when B confirms without h");
    assert_eq!(lookup_err.kind(), std::io::ErrorKind::NotConnected);

    let reply_bytes = tokio::time::timeout(Duration::from_secs(2), handle_query_task)
        .await
        .unwrap()
        .unwrap()
        .expect("handle_query returns wire ServFail");
    assert_eq!(reply_bytes[3] & 0x0f, 2, "expected DNS RCODE=ServFail (2)");

    let route_err = tokio::time::timeout(Duration::from_secs(2), route_task)
        .await
        .unwrap()
        .unwrap()
        .err()
        .expect("waited RESPECT_RULES flow must fail instead of falling through to MATCH");
    assert_eq!(route_err.kind(), std::io::ErrorKind::NotConnected);
    assert_eq!(up_asked.load(Ordering::SeqCst), 0);
    assert_eq!(fb_asked.load(Ordering::SeqCst), 0);
    assert_eq!(match_hits.load(Ordering::SeqCst), 0);

    // 6. Brand-new requests AFTER B confirmed see `NameClaim::No` immediately and route via profile!
    let fresh_dns = rt_b
        .dns
        .lookup("solo.a.test", IpVersion::Ipv4, Initiator::Direct)
        .await
        .expect("new lookup after B confirmed must use profile upstream");
    assert_eq!(fresh_dns.v4, vec![Ipv4Addr::LOCALHOST]);
    assert!(up_asked.load(Ordering::SeqCst) >= 1);

    let fresh_conn = core
        .connect(
            RESPECT_RULES,
            &Address::Domain("solo.a.test".into(), match_port),
            &Unresolved,
        )
        .await
        .expect(
            "new RESPECT_RULES flow for withdrawn name after confirm must route via MATCH/DIRECT",
        );
    drop(fresh_conn);
    tokio::time::timeout(Duration::from_secs(2), async {
        while match_hits.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("new RESPECT_RULES flow must reach MATCH/DIRECT listener");

    match_srv.abort();
    engine.shutdown().await;
    up_srv.abort();
    fb_srv.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stale_mesh_candidate_is_refused_before_the_commit_has_any_effect() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.yaml"),
        "mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-a\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    // An entry the next profile, which lists no module, would drop from the index.
    let index = dir.path().join("mitm/module-resources.json");
    let name = concord_config::mitm::modules::stored_name("https://stale-mesh.test/m.js", b"m");
    let managed = dir.path().join(concord_config::mitm::modules::MANAGED_DIR);
    std::fs::create_dir_all(&managed).unwrap();
    std::fs::write(managed.join(&name), b"m").unwrap();
    std::fs::write(
        &index,
        format!(r#"{{"version":2,"urls":{{"https://stale-mesh.test/m.js":{{"file":"{name}"}}}}}}"#),
    )
    .unwrap();
    let engine = Engine::new(quiet_config());
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    let runtime = engine.runtime().unwrap();
    let seq = *engine.intent.lock().await;
    let index_bytes = std::fs::read(&index).unwrap();
    let watchdog_config = engine.watchdog_config();
    std::fs::write(
        dir.path().join("config.yaml"),
        "mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-a\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();

    let (resume, setup) = pause_setup_after_stage(&engine).await;
    assert_eq!(
        engine
            .shared
            .mesh
            .reconcile(concord_mesh::ReconcileGoal::Clear)
            .await,
        concord_mesh::ReconcileOutcome::Applied,
        "a mesh commit behind the setup's back makes its staged candidate stale"
    );
    resume.send(()).unwrap();

    let err = tokio::time::timeout(Duration::from_secs(5), setup)
        .await
        .unwrap()
        .unwrap()
        .expect_err("a stale mesh candidate refuses the whole commit");
    assert!(err.to_string().contains("stale"), "unexpected error: {err}");
    assert_eq!(*engine.intent.lock().await, seq, "nothing was published");
    assert!(
        Arc::ptr_eq(&engine.runtime().unwrap(), &runtime),
        "the runtime in force is untouched"
    );
    assert_eq!(
        std::fs::read(&index).unwrap(),
        index_bytes,
        "the index was not written"
    );
    assert_eq!(
        engine.watchdog_config(),
        watchdog_config,
        "the active watchdog configuration is untouched"
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_faults_name_a_mesh_node_that_failed_until_a_config_without_it() {
    let starter: concord_mesh::test_support::TestNodeStarter =
        Arc::new(|_, _, _| Box::pin(async { Err(std::io::Error::other("no tailnet here")) }));
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ts")).unwrap();
    std::fs::write(
        dir.path().join("config.yaml"),
        "mixed-port: 0\nmesh:\n  tailscale:\n    enable: true\n    state-dir: ts\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let engine = engine_with_mesh_starter(quiet_config(), starter);
    engine
        .init_async(dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    let mesh = |engine: &Engine| {
        engine
            .faults()
            .into_iter()
            .find(|fault| fault.service == crate::faults::Service::Mesh)
    };
    let fault = tokio::time::timeout(Duration::from_secs(10), async {
        let mut changes = engine.shared.mesh.watch();
        loop {
            if let Some(fault) = mesh(&engine) {
                break fault;
            }
            if changes.changed().await.is_err() {
                changes = engine.shared.mesh.watch();
            }
        }
    })
    .await
    .expect("the faults never named the failed mesh node");
    assert!(
        fault.message.contains("no tailnet here"),
        "{}",
        fault.message
    );

    std::fs::write(
        dir.path().join("config.yaml"),
        "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(mesh(&engine).is_none(), "the failure outlived its node");
    engine.shutdown().await;
}

/// A session the core opens for itself to a name sends its datagrams for that name to the
/// address the session was made for: the name is not looked up again, so an answer that
/// changes in between cannot move them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "a receiver outside the core")]
async fn the_cores_own_datagrams_to_a_name_go_where_their_session_was_made_for() {
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = receiver.local_addr().unwrap().port();
    let (dns, asked) = moving_nameserver().await;
    let (engine, _, _home) = running(&format!(
        "ipv6: false\ndns:\n  enable: true\n  ipv6: false\n  nameserver: ['udp://127.0.0.1:{dns}']\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await;
    let (general, _) = dialers(&engine);
    let target = Address::Domain("moving.example".into(), port);
    let session = general.bind_udp(RESPECT_RULES, &target).await.unwrap();
    let mut packet = concord_common::PacketBuf::from_slice(b"datagram");
    concord_common::send_packet(session.as_ref(), &mut packet, &target)
        .await
        .unwrap();
    let mut buf = [0u8; 16];
    let got = tokio::time::timeout(Duration::from_secs(5), receiver.recv_from(&mut buf)).await;
    let (len, _) = got
        .expect("the datagram missed the address its session was made for")
        .unwrap();
    assert_eq!(&buf[..len], b"datagram");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// Every name is this device for the first question and a documentation address after, with
/// answers not to be kept.
#[expect(clippy::disallowed_methods, reason = "a server outside the core")]
async fn moving_nameserver() -> (u16, Arc<AtomicUsize>) {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        while let Ok((len, from)) = socket.recv_from(&mut buf).await {
            let ip = match count.fetch_add(1, Ordering::SeqCst) {
                0 => Ipv4Addr::LOCALHOST,
                _ => Ipv4Addr::new(192, 0, 2, 1),
            };
            let mut reply = dns_a_reply(&buf[..len], Some(ip));
            let ttl = reply.len() - 10;
            reply[ttl..ttl + 4].fill(0);
            let _ = socket.send_to(&reply, from).await;
        }
    });
    (port, asked)
}

/// A network whose only claim is one accepted subnet route.
struct Routed;

#[async_trait]
impl MeshClaims for Routed {
    fn name(&self, _host: &str) -> NameClaim {
        NameClaim::No
    }

    fn addr(&self, ip: IpAddr) -> Option<Arc<str>> {
        (ip == IpAddr::from([10, 1, 0, 9])).then(|| Arc::from("10.1.0.0/16"))
    }

    fn subnet(&self, ip: IpAddr) -> Option<Arc<str>> {
        self.addr(ip)
    }

    fn has_subnets(&self) -> bool {
        true
    }

    async fn answer(&self, _host: &str, _query: &[u8]) -> std::io::Result<Vec<u8>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    async fn settled(&self) {}
}

/// A session the core opens for itself to a name the rules send DIRECT is prepared like any
/// flow's: a name answered inside an accepted subnet goes to the network.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cores_own_datagrams_to_a_name_inside_a_subnet_go_through_the_network() {
    let (policy, carried) = closing().await;
    let (dns, _, _answering) = udp_dns_stub(Ipv4Addr::new(10, 1, 0, 9)).await;
    let engine = Engine::with_mesh(quiet_config(), Arc::new(Routed));
    let (engine, _, _home) = running_as(
        engine,
        &format!(
            "dns: {{enable: true, ipv6: false, nameserver: ['127.0.0.1:{dns}']}}\n\
             proxies:\n  \
             - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {policy}, udp: true}}\n\
             rules:\n  - MATCH,DIRECT\n"
        ),
    )
    .await;
    let (core, _) = dialers(&engine);
    let target = Address::Domain("inside.example".into(), 53);
    let _ = core.bind_udp(RESPECT_RULES, &target).await;
    assert_eq!(carried.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
}

/// A session the core opens for itself through DIRECT to an address the network holds goes
/// through the network, as a flow's does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_cores_own_datagrams_through_direct_to_a_held_address_go_through_the_network() {
    let (policy, carried) = closing().await;
    let engine = Engine::with_mesh(quiet_config(), Arc::new(Routed));
    let (engine, _, _home) = running_as(
        engine,
        &format!(
            "proxies:\n  \
             - {{name: TAILSCALE, type: socks5, server: 127.0.0.1, port: {policy}, udp: true}}\n\
             rules:\n  - MATCH,REJECT\n"
        ),
    )
    .await;
    let (core, _) = dialers(&engine);
    let target = Address::Socket(SocketAddr::from(([10, 1, 0, 9], 53)));
    let _ = core.bind_udp("DIRECT", &target).await;
    assert_eq!(carried.load(Ordering::SeqCst), 1);
    engine.shutdown().await;
}

/// A session the core opens for itself to a name's fake address sends its datagrams for that
/// address where the name was prepared to go, not to the fake address.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "a receiver outside the core")]
async fn the_cores_own_datagrams_to_a_fake_address_go_where_its_name_was_prepared_for() {
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = receiver.local_addr().unwrap().port();
    let (dns, _) = moving_nameserver().await;
    let asking = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let listen = SocketAddr::from((Ipv4Addr::LOCALHOST, port_to_bind_later()));
    let (engine, mixed, _home) = running(&format!(
        "ipv6: false\ndns:\n  enable: true\n  listen: {listen}\n  ipv6: false\n  enhanced-mode: fake-ip\n  fake-ip-range: 198.18.0.1/16\n  nameserver: ['udp://127.0.0.1:{dns}']\nrules:\n  - MATCH,DIRECT\n"
    ))
    .await;
    let mut query = vec![0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in ["moving", "example"] {
        query.push(label.len() as u8);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, 1, 0, 1]);
    asking.send_to(&query, listen).await.unwrap();
    let mut answer = [0u8; 512];
    let (len, _) = tokio::time::timeout(Duration::from_secs(5), asking.recv_from(&mut answer))
        .await
        .unwrap_or_else(|_| {
            panic!(
                "no answer from the DNS listener at {listen} (mixed port {mixed}); faults: {:?}",
                engine.faults()
            )
        })
        .unwrap();
    let fake = IpAddr::from(<[u8; 4]>::try_from(&answer[len - 4..len]).unwrap());
    assert_eq!(
        fake.to_string().split('.').take(2).collect::<Vec<_>>(),
        ["198", "18"]
    );
    let (general, _) = dialers(&engine);
    let target = Address::Socket(std::net::SocketAddr::new(fake, port));
    let session = general.bind_udp(RESPECT_RULES, &target).await.unwrap();
    let mut packet = concord_common::PacketBuf::from_slice(b"datagram");
    concord_common::send_packet(session.as_ref(), &mut packet, &target)
        .await
        .unwrap();
    let mut buf = [0u8; 16];
    let got = tokio::time::timeout(Duration::from_secs(5), receiver.recv_from(&mut buf)).await;
    let (len, _) = got.expect("the datagram went to the fake address").unwrap();
    assert_eq!(&buf[..len], b"datagram");
}

const CLAIMED_NETMAP: &str = r#"{"state":"Running","self":{"id":"s","addrs":["100.64.0.1"]},"peers":[{"id":"p","name":"peer","addrs":["100.64.0.9"]}],"dns":{"forward":["mesh.test"]}}"#;
const WITHDRAWN_NETMAP: &str = r#"{"state":"Running","self":{"id":"s","addrs":["100.64.0.1"]},"peers":[{"id":"p","name":"peer","addrs":["100.64.0.9"]}]}"#;
const CLAIMED_HOST: &str = "private.mesh.test";

/// An engine joined to a stub node whose netmap claims `mesh.test`, with the profile's server
/// and the network's resolver counting what they are asked.
struct ClaimRig {
    engine: Arc<Engine>,
    bridges: Arc<StdMutex<Vec<concord_mesh::test_support::StubBridge>>>,
    up_asked: Arc<AtomicUsize>,
    mesh_asked: Arc<AtomicUsize>,
    up_srv: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl ClaimRig {
    /// `stack_up` says whether the node brings its stack up as it starts; without it the
    /// network claims the name while it has no stack to answer it on.
    async fn new(extra: &str, stack_up: bool) -> ClaimRig {
        use concord_mesh::test_support::{StubDnsHandler, TestNodeStarter, spawn_stub};

        let (up_port, up_asked, up_srv) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 99)).await;
        let mesh_asked = Arc::new(AtomicUsize::new(0));
        let bridges: Arc<StdMutex<Vec<_>>> = Arc::default();
        let starter: TestNodeStarter = {
            let (bridges, mesh_asked) = (bridges.clone(), mesh_asked.clone());
            Arc::new(move |start, tasks, _cancel| {
                let (bridges, mesh_asked) = (bridges.clone(), mesh_asked.clone());
                Box::pin(async move {
                    let dns: StubDnsHandler = Arc::new(move |id, query, bridge| {
                        mesh_asked.fetch_add(1, Ordering::SeqCst);
                        let reply = dns_a_reply(query, Some(Ipv4Addr::new(100, 64, 0, 9)));
                        bridge.dns_answer(id, Ok(&reply));
                        true
                    });
                    let (node, bridge) = spawn_stub(start, &tasks, None, Some(dns), Box::new(()));
                    if stack_up {
                        bridge.emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
                    }
                    bridge.emit_netmap(CLAIMED_NETMAP);
                    lock(&bridges).push(bridge);
                    Ok(node)
                })
            })
        };
        let dir = tempfile::tempdir().unwrap();
        let cfg = format!(
            "dns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{up_port}\n\
             mesh:\n  tailscale:\n    enable: true\n    state-dir: ts-plan\n\
             {extra}rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(dir.path().join("config.yaml"), cfg).unwrap();
        let engine = engine_with_mesh_starter(quiet_config(), starter);
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;
        let rig = ClaimRig {
            engine,
            bridges,
            up_asked,
            mesh_asked,
            up_srv,
            _dir: dir,
        };
        rig.until_claim(NameClaim::Yes).await;
        rig
    }

    async fn until_claim(&self, claim: NameClaim) {
        let mesh = self.engine.runtime().unwrap().mesh.clone().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while mesh.name(CLAIMED_HOST) != claim {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the network's claim never became {claim:?}"));
    }

    async fn withdraw(&self) {
        lock(&self.bridges)[0].emit_netmap(WITHDRAWN_NETMAP);
        self.until_claim(NameClaim::No).await;
    }

    fn bring_stack_up(&self) {
        lock(&self.bridges)[0].emit_addrs(r#"{"ipv4":"100.64.0.1"}"#);
    }

    /// The saved plan for a request to `dst`, with `sniffed` as the name the rules saw.
    async fn plan(
        &self,
        dst: &str,
        sniffed: Option<&str>,
    ) -> (
        concord_common::intercept::Route,
        concord_common::intercept::UpstreamRequest,
    ) {
        use concord_common::intercept::{FlowName, InterceptFlow, UpstreamRequest};
        use concord_common::mesh::TAILSCALE;
        use concord_common::{ConnTiming, FlowMeta, InboundInfo, InboundKind, Network};

        let flow = InterceptFlow {
            meta: FlowMeta {
                dscp: 0,
                network: Network::Tcp,
                inbound: InboundInfo::new(InboundKind::Socks5),
                src: "127.0.0.1:40000".parse().unwrap(),
                dst: Address::Domain(dst.into(), 80),
            },
            name: FlowName::new(Some(dst.into()), sniffed.map(Into::into)),
            dst_ip: None,
            port: 80,
            timing: ConnTiming::default(),
            dns_queries: Vec::new(),
        };
        let request = UpstreamRequest {
            flow,
            hold: false,
            http: None,
        };
        let dialer = self.engine.shared.tunnel.upstream_dialer();
        let route = dialer.route(&request).await.unwrap();
        assert_eq!(&route.chain[..], [Arc::from(TAILSCALE)]);
        (route, request)
    }

    /// How many queries the profile's server and the network's resolver were asked.
    async fn finish(self) -> (usize, usize) {
        self.engine.shutdown().await;
        self.up_srv.abort();
        let asked = |count: &AtomicUsize| count.load(Ordering::SeqCst);
        (asked(&self.up_asked), asked(&self.mesh_asked))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_udp_via_the_group_keeps_the_original_peer_on_withdrawal() {
    node_udp(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_udp_automatic_carrier_keeps_the_original_peer_on_withdrawal() {
    node_udp(Some("")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_udp_explicit_carrier_keeps_the_original_peer_on_withdrawal() {
    node_udp(Some(", dialer-proxy: TAILSCALE")).await;
}

async fn node_udp(relay: Option<&str>) {
    use concord_common::mesh::TAILSCALE;
    use concord_common::{DialCx, Initiator, PacketBuf, send_packet};

    let extra = relay.map(|via| format!(
        "proxies: [{{name: relay, type: ss, server: 100.64.0.9, port: 4000, cipher: aes-128-gcm, password: secret, udp: true{via}}}]\n"
    ));
    let rig = ClaimRig::new(extra.as_deref().unwrap_or_default(), true).await;
    let env = rig.engine.runtime().unwrap().outbounds.env();
    let cx = DialCx::new(&env, Initiator::Other, None);
    let (via, peer) = if relay.is_some() {
        ("relay", Address::new("192.0.2.1", 53))
    } else {
        (TAILSCALE, Address::new("100.64.0.9", 123))
    };
    let session = env.nodes.associate_via(via, &cx, &peer).await.unwrap();
    let send = async |dst: &Address| {
        send_packet(&*session, &mut PacketBuf::from_slice(b"query"), dst).await
    };
    send(&peer).await.unwrap();
    lock(&rig.bridges)[0].emit_netmap(
        r#"{"state":"Running","self":{"id":"s","addrs":["100.64.0.1"]},"exit_node":"exit"}"#,
    );
    rig.until_claim(NameClaim::No).await;
    if relay.is_none() {
        send(&peer.with_port(124)).await.unwrap();
    }
    assert_eq!(
        send(&peer).await.unwrap_err().kind(),
        std::io::ErrorKind::AddrNotAvailable
    );
    session.close();
    assert_eq!(rig.finish().await, (0, 0));
}

/// Routes a request for `dst`, with `sniffed` as the name the rules saw, to the network for the
/// name it claims, withdraws the name, then dials the saved plan. Returns the dial's error and how
/// many queries the profile's server and the network's resolver were asked.
async fn withdrawn_saved_plan(
    extra: &str,
    dst: &str,
    sniffed: Option<&str>,
) -> (std::io::Error, usize, usize) {
    let rig = ClaimRig::new(extra, true).await;
    let (route, request) = rig.plan(dst, sniffed).await;
    rig.withdraw().await;
    let failure = tokio::time::timeout(Duration::from_secs(10), route.dial(request))
        .await
        .expect("the saved plan settles")
        .err()
        .expect("the saved plan must not dial a withdrawn name");
    let (up, mesh) = rig.finish().await;
    (failure.error, up, mesh)
}

/// The network claims a name before it has a stack, and a saved plan for the name is dialing
/// and waiting for one when the same generation withdraws it: the dial ends refused at that
/// netmap, not at its deadline, and asks no server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_plan_awaiting_the_first_stack_is_refused_when_the_name_is_withdrawn() {
    use std::task::Poll;

    let rig = ClaimRig::new("", false).await;
    let (route, request) = rig.plan(CLAIMED_HOST, None).await;
    let mut dial = std::pin::pin!(route.dial(request));
    assert!(std::future::poll_fn(|cx| Poll::Ready(dial.as_mut().poll(cx).is_pending())).await);
    rig.withdraw().await;
    let failure = tokio::time::timeout(Duration::from_secs(3), dial)
        .await
        .expect("the dial waited on for a stack after the name was withdrawn")
        .err()
        .expect("the saved plan must not dial a withdrawn name");
    assert!(Refused::is(&failure.error), "{}", failure.error);
    assert_eq!(rig.finish().await, (0, 0));
}

/// The same wait for the first stack, with the name kept: the dial goes on once the stack is up
/// and the network answers the name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dial_awaiting_the_first_stack_goes_on_once_it_is_up() {
    use std::task::Poll;

    let rig = ClaimRig::new("", false).await;
    let (general, _) = dialers(&rig.engine);
    let target = Address::Domain(CLAIMED_HOST.into(), 53);
    let mut bind = std::pin::pin!(general.bind_udp(RESPECT_RULES, &target));
    assert!(std::future::poll_fn(|cx| Poll::Ready(bind.as_mut().poll(cx).is_pending())).await);
    rig.bring_stack_up();
    let session = tokio::time::timeout(Duration::from_secs(5), bind)
        .await
        .expect("the dial settles once the stack is up");
    assert!(session.is_ok(), "{:?}", session.err());
    let (up, mesh) = rig.finish().await;
    assert_eq!(up, 0);
    assert!(mesh > 0, "the network was not asked the name");
}

/// A request routed to the network for a name it claimed keeps that claim when its saved plan
/// dials after the network withdrew the name: the dial fails and no profile server is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saved_plan_for_a_claimed_name_fails_after_withdrawal_without_profile_dns() {
    let (error, up, mesh) = withdrawn_saved_plan("", "private.mesh.test", None).await;
    assert!(Refused::is(&error), "{error}");
    assert_eq!((up, mesh), (0, 0));
}

/// The rules saw the sniffed name in lower case while the flow keeps the name it was sent to:
/// both spell the name the network withdrew, so neither reaches the profile's server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claimed_name_spelled_otherwise_for_the_dial_stays_the_networks() {
    let sniffed = Some("private.mesh.test");
    let (error, up, mesh) = withdrawn_saved_plan("", "Private.Mesh.Test.", sniffed).await;
    assert!(Refused::is(&error), "{error}");
    assert_eq!((up, mesh), (0, 0));
}

/// A hosts entry for a name the network claimed does not turn the dial into one to the address,
/// which the network still admits for its peer: the withdrawn name refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_entry_does_not_carry_a_withdrawn_claimed_name_to_its_peer() {
    let hosts = "hosts:\n  'private.mesh.test': '100.64.0.9'\n";
    let (error, up, mesh) = withdrawn_saved_plan(hosts, "private.mesh.test", None).await;
    assert!(Refused::is(&error), "{error}");
    assert_eq!((up, mesh), (0, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_ordinary_proxies_dial_the_same_fake_ips_as_apps() {
    use concord_common::{DialCx, Initiator, SockOpts, SocketFactory};
    #[derive(Default)]
    struct Capture(std::sync::Mutex<Vec<SocketAddr>>);
    #[async_trait]
    impl SocketFactory for Capture {
        async fn connect_tcp(
            &self,
            target: SocketAddr,
            _: &SockOpts,
        ) -> std::io::Result<tokio::net::TcpStream> {
            concord_common::sync::lock(&self.0).push(target);
            Err(std::io::ErrorKind::ConnectionRefused.into())
        }
        fn ip4p(&self, addr: SocketAddr) -> SocketAddr {
            concord_common::sync::lock(&self.0).push(addr);
            addr
        }
        fn bind_udp(&self, _: IpAddr, _: &SockOpts) -> std::io::Result<UdpSocket> {
            Err(std::io::ErrorKind::ConnectionRefused.into())
        }
    }
    for mesh in [false, true] {
        let real = Ipv4Addr::new(192, 0, 2, 10);
        let (upstream, asked, server) = udp_dns_stub(real).await;
        let dir = tempfile::tempdir().unwrap();
        let (engine, port, ()) = start_mesh_dns_listener(
            dir.path(),
            stub_mesh_dns_engine,
            |port| {
                let dns = format!(
                    "nameserver: [127.0.0.1:{upstream}]\n  proxy-server-nameserver: [udp://127.0.0.1:{port}]"
                );
                let profile = mesh_dns_profile(port, "", &dns);
                let profile = if mesh {
                    profile
                } else {
                    profile.replace("tailscale:\n    enable: true", "tailscale:\n    enable: false")
                };
                format!("{profile}\nproxies:\n  - {{name: hop, type: http, server: control.example, port: 8080, ip-version: ipv4}}\n  - {{name: relay, type: ss, server: packet.example, port: 4000, cipher: aes-128-gcm, password: secret, udp: true, ip-version: ipv4}}\n")
            },
            std::iter::repeat_with(port_to_bind_later),
        ).await;
        let rt = engine.runtime().unwrap();
        let concord_group::Node::Leaf(hop) = rt.outbounds.node("hop").unwrap() else {
            panic!()
        };
        let concord_group::Node::Leaf(relay) = rt.outbounds.node("relay").unwrap() else {
            panic!()
        };
        for inner in [mesh, !mesh] {
            let mut env = (*rt.outbounds.env()).clone();
            if inner {
                env.resolver = rt.dns.unscripted();
            }
            let seen = Arc::new(Capture::default());
            env.sockets = seen.clone();
            let cx = DialCx::new(&env, Initiator::Other, None);
            assert!(
                hop.outbound()
                    .connect(&cx, &Address::new("destination.example", 443))
                    .await
                    .is_err()
            );
            let attempts = std::mem::take(&mut *concord_common::sync::lock(&seen.0));
            assert!(
                relay
                    .outbound()
                    .associate(&cx, &Address::new("destination.example", 443))
                    .await
                    .is_err()
            );
            let listener = (Ipv4Addr::LOCALHOST, port).into();
            let fake = udp_query_a(listener, "control.example").await;
            let packet = udp_query_a(listener, "packet.example").await;
            assert!(rt.dns.is_fake_ip(fake.into()) && rt.dns.is_fake_ip(packet.into()));
            assert_eq!(attempts, [SocketAddr::new(fake.into(), 8080)]);
            assert_eq!(
                *concord_common::sync::lock(&seen.0),
                [SocketAddr::new(packet.into(), 4000)]
            );
            assert_eq!(asked.load(Ordering::SeqCst), 0);
        }
        engine.shutdown().await;
        server.abort();
    }
}

type LookupNodes =
    tokio::sync::mpsc::UnboundedReceiver<(bool, concord_mesh::test_support::StubBridge)>;

fn lookup_engine() -> (Arc<Engine>, LookupNodes) {
    use concord_mesh::test_support::{TestNodeStarter, spawn_stub};
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let starter: TestNodeStarter = Arc::new(move |start, tasks, _| {
        let tx = tx.clone();
        Box::pin(async move {
            let config: serde_json::Value = serde_json::from_str(start.config()).unwrap();
            let (node, bridge) = spawn_stub(start, &tasks, None, None, Box::new(()));
            let _ = tx.send((config["via"].as_bool().unwrap(), bridge));
            Ok(node)
        })
    });
    (engine_with_mesh_starter(quiet_config(), starter), rx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_control_headscale_and_derp_use_the_proxy_resolver() {
    for host in ["control.example", "headscale.example", "derp.example"] {
        for via in [false, true] {
            for bound in [false, true] {
                for proxy in [false, true] {
                    for alias in [false, true] {
                        check_node_question(host, via, bound, proxy, alias).await;
                    }
                }
            }
        }
    }
}

async fn check_node_question(host: &'static str, via: bool, bound: bool, proxy: bool, alias: bool) {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut queries) = tokio::sync::mpsc::unbounded_channel();
    let mut servers = Vec::new();
    let mut ports = Vec::new();
    for last in [10, 11, 20, 30] {
        let tx = tx.clone();
        let (port, _, server) = recording_dns_stub(Ipv4Addr::new(192, 0, 2, last), move |q| {
            tx.send((last, parse_qname(q).0)).unwrap();
        })
        .await;
        servers.push(server);
        ports.push(port);
    }
    let [main, policy, external, direct] = ports[..] else {
        unreachable!()
    };
    let profile = |port| {
        let hosts = if alias {
            format!("{host}: target.example")
        } else {
            String::new()
        };
        let upstream = if proxy {
            format!("proxy-server-nameserver: [udp://127.0.0.1:{port}]")
        } else {
            format!("  {host}: [udp://127.0.0.1:{port}]")
        };
        let config = mesh_dns_profile(
            port,
            &hosts,
            &format!(
                "nameserver: [127.0.0.1:{main}]
  direct-nameserver: [127.0.0.1:{direct}]
  nameserver-policy:
    target.example: [127.0.0.1:{policy}]
  {upstream}"
            ),
        );
        let config = format!("ipv6: false\n{config}");
        if via {
            config.replace(
                "ephemeral: true",
                "ephemeral: true\n    dialer-proxy: DIRECT",
            )
        } else {
            config
        }
    };
    let (engine, port, mut rx) = if bound {
        start_mesh_dns_listener(
            dir.path(),
            lookup_engine,
            profile,
            std::iter::repeat_with(port_to_bind_later),
        )
        .await
    } else {
        let (engine, rx) = lookup_engine();
        std::fs::write(dir.path().join("config.yaml"), profile(external)).unwrap();
        engine
            .init_async(dir.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        engine.setup(setup_request()).await.unwrap();
        engine.start_listeners().await;
        assert!(
            engine
                .faults
                .list()
                .iter()
                .any(|f| f.service == crate::faults::Service::Dns
                    && f.kind == std::io::ErrorKind::AddrInUse)
        );
        (engine, external, rx)
    };
    let (configured, bridge) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(configured, via);
    let result = tokio::task::spawn_blocking(move || bridge.lookup(host))
        .await
        .unwrap();
    let expected = match (bound, alias, proxy) {
        (false, _, _) => Some((20, host)),
        (true, true, _) => Some((11, "target.example")),
        (true, false, true) => Some((10, host)),
        (true, false, false) => None,
    };
    assert_eq!(
        result,
        expected.map(|(last, _)| vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))]),
        "{host} via={via} bound={bound} proxy={proxy} alias={alias}"
    );
    assert_eq!(
        queries.try_recv().ok(),
        expected.map(|(last, name)| (last, name.to_owned()))
    );
    let rt = engine.runtime().unwrap();
    if expected.is_none() {
        let error = rt
            .dns
            .outside_mesh()
            .lookup(
                host,
                concord_common::IpVersion::Ipv4,
                concord_common::Initiator::Proxy,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("dns.listen"), "{error}");
    }
    if bound {
        let fake = udp_query_a((Ipv4Addr::LOCALHOST, port).into(), host).await;
        assert!(rt.dns.is_fake_ip(fake.into()));
    }
    assert_eq!(
        queries.try_recv().ok(),
        None,
        "{host} via={via} bound={bound} proxy={proxy} alias={alias}"
    );
    drop(rt);
    engine.shutdown().await;
    for server in servers {
        server.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mesh_self_dns_reload_keeps_ordinary_and_node_answers_separate() {
    use concord_common::{Initiator, IpVersion};
    let (main, hits, server) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 10)).await;
    let (proxy, proxy_hits, other) = udp_dns_stub(Ipv4Addr::new(192, 0, 2, 30)).await;
    let dir = tempfile::tempdir().unwrap();
    let profile = |port, upstream: &str| {
        "ipv6: false\n".to_string()
            + &mesh_dns_profile(
                port,
                "",
                &format!(
                    "nameserver: [127.0.0.1:{main}]
  direct-nameserver: [rcode://refused]
  proxy-server-nameserver: [{upstream}]"
                ),
            )
    };
    let (engine, port, mut rx) = start_mesh_dns_listener(
        dir.path(),
        lookup_engine,
        |p| profile(p, &format!("127.0.0.1:{p}")),
        std::iter::repeat_with(port_to_bind_later),
    )
    .await;
    let (_, bridge) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let node_lookup = |host: &'static str| {
        let bridge = bridge.clone();
        tokio::task::spawn_blocking(move || bridge.lookup(host))
    };
    for (i, host) in ["first.example", "second.example", "concurrent.example"]
        .into_iter()
        .enumerate()
    {
        let runtime = engine.runtime().unwrap();
        let normal = runtime.dns.unscripted();
        let ordinary = || normal.lookup(host, IpVersion::Ipv4, Initiator::Proxy);
        let (ordinary_result, own) = match i {
            0 => (ordinary().await, node_lookup(host).await),
            1 => {
                let own = node_lookup(host).await;
                (ordinary().await, own)
            }
            _ => tokio::join!(ordinary(), node_lookup(host)),
        };
        let fake = udp_query_a((Ipv4Addr::LOCALHOST, port).into(), host).await;
        assert!(runtime.dns.is_fake_ip(fake.into()));
        assert_eq!(ordinary_result.unwrap().v4, [IpAddr::V4(fake)]);
        assert_eq!(ordinary().await.unwrap().v4, [IpAddr::V4(fake)]);
        let own = own.unwrap().unwrap();
        assert_eq!(own, [IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10))]);
        assert_eq!(node_lookup(host).await.unwrap().unwrap(), own);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    for (upstream, last) in [(format!("127.0.0.1:{proxy}"), 30), (String::new(), 10)] {
        std::fs::write(dir.path().join("config.yaml"), profile(port, &upstream)).unwrap();
        engine.setup(setup_request()).await.unwrap();
        let got = node_lookup("first.example").await.unwrap().unwrap();
        assert_eq!(got, [IpAddr::V4(Ipv4Addr::new(192, 0, 2, last))]);
    }
    assert_eq!(hits.load(Ordering::SeqCst), 4);
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
    drop(bridge);
    engine.shutdown().await;
    server.abort();
    other.abort();
}
