use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::time::Duration;

use concord_common::{CoreEvent, CoreOptions, ResourcePhase};
use concord_platform::NativePlatform;
use concord_test_support::port_to_bind_later;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

use super::source::{OwnProfile, Requested};
use super::*;

struct NoEvents;

impl EventSink for NoEvents {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _event: CoreEvent) {}
}

impl Engine {
    pub(crate) async fn lock_state_for_test(&self) -> tokio::sync::MutexGuard<'_, Option<Applied>> {
        self.state.lock().await
    }

    pub(crate) async fn lock_tun_for_test(&self) -> tokio::sync::MutexGuard<'_, TunSlot> {
        self.tun.lock().await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_applies_release_the_runtimes_they_replace() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let mut replaced = Vec::new();
    for round in 0..3 {
        let config = format!(
            "proxies:\n  - {{name: n{round}, type: socks5, server: 127.0.0.1, port: 1}}\n\
             rules:\n  - MATCH,n{round}\n"
        );
        std::fs::write(home.path().join("config.yaml"), config).unwrap();
        engine
            .setup(SetupRequest {
                source: crate::ProfileSource::Working,
                selected: BTreeMap::new(),
                options: CoreOptions::default(),
            })
            .await
            .unwrap();
        replaced.push(Arc::downgrade(&engine.runtime().unwrap()));
    }
    let current = replaced.pop().unwrap();
    let released = tokio::time::timeout(Duration::from_secs(10), async {
        while replaced.iter().any(|old| old.upgrade().is_some()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "a runtime an apply replaced is still held after ten seconds"
    );
    assert!(current.upgrade().is_some());
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hosts_memory_budget_stands_over_the_profiles_and_under_the_hosts_options() {
    let (engine, _port, _home) = running_as(
        Engine::new(EngineConfig {
            host: crate::HostProfile::ios(),
            ..quiet_config()
        }),
        "memory-limit: 536870912\nmemory-safety-margin: 1048576\nrules:\n  - MATCH,DIRECT\n",
    )
    .await;
    let state = engine.lock_state_for_test().await;
    let applied = state.as_ref().unwrap();
    let started = engine.watchdog_config_for(applied);
    assert!(started.enabled);
    assert_eq!(
        (started.memory_limit, started.safety_margin),
        (44 << 20, 6 << 20)
    );
    let patched = engine.watchdog_config_for_options(
        &CoreOptions {
            memory_limit: Some(30 << 20),
            ..Default::default()
        },
        applied,
    );
    assert_eq!(patched.memory_limit, 30 << 20);
    assert_eq!(patched.safety_margin, 6 << 20);
    drop(state);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_runs_no_mitm_applies_an_enabled_section_as_off() {
    for runs in [true, false] {
        let engine = Engine::new(EngineConfig {
            host: crate::HostProfile {
                mitm: runs,
                ..crate::HostProfile::native()
            },
            ..quiet_config()
        });
        let (engine, _port, _home) =
            running_as(engine, "mitm:\n  enable: true\nrules:\n  - MATCH,DIRECT\n").await;
        let compiled = engine
            .mitm
            .current_mitm()
            .is_some_and(|mitm| mitm.memory_usage(false).is_some());
        assert_eq!(compiled, runs);
        assert_eq!(engine.capabilities().features.mitm, runs);
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn the_loopback_guard_is_on_where_the_host_profile_says() {
    for loopback_guard in [true, false] {
        let engine = Engine::new(EngineConfig {
            host: crate::HostProfile {
                loopback_guard,
                ..crate::HostProfile::native()
            },
            ..quiet_config()
        });
        assert_eq!(engine.shared.loopback.is_some(), loopback_guard);
        engine.shutdown().await;
    }
}

#[tokio::test]
async fn a_panicked_holder_of_the_answer_token_still_lets_first_loads_wait() {
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    concord_test_support::poison(&engine.answered);
    let answering = engine.hold_first_loads();
    let held = lock(&engine.answered).clone();
    assert!(!held.is_cancelled(), "the next apply's first loads wait");
    drop(answering);
    assert!(held.is_cancelled());
}

#[tokio::test]
async fn a_system_dns_update_sent_before_shutdown_has_landed_when_it_returns() {
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine.update_system_dns("192.0.2.1:53".to_string());
    engine.shutdown().await;
    assert_eq!(
        lock(&engine.runtime_settings).system_dns,
        Some(vec!["192.0.2.1:53".parse().unwrap()])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn of_two_system_dns_updates_the_later_stays_whichever_task_runs_first() {
    let engine = bare_engine();
    // Spawned from the only worker, the second update's task takes its LIFO slot and runs first.
    let updates = tokio::spawn({
        let engine = engine.clone();
        async move {
            engine.update_system_dns("192.0.2.1:53".to_string());
            engine.update_system_dns("192.0.2.2:53".to_string());
        }
    });
    updates.await.unwrap();
    engine.shutdown().await;
    assert_eq!(
        lock(&engine.runtime_settings).system_dns,
        Some(vec!["192.0.2.2:53".parse().unwrap()])
    );
}

#[tokio::test]
#[allow(
    clippy::disallowed_methods,
    reason = "external DNS clients and a silent upstream for the lifecycle test"
)]
async fn shutdown_releases_dns_sockets_and_streams_before_reinit() {
    let upstream = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = SocketAddr::from(([127, 0, 0, 1], port_to_bind_later()));
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let config = format!(
        "dns:\n  enable: true\n  listen: {address}\n  nameserver:\n    - {}\nrules:\n  - MATCH,DIRECT\n",
        upstream.local_addr().unwrap()
    );
    std::fs::write(home.path().join("config.yaml"), config).unwrap();
    let home_dir = home.path().to_str().unwrap();
    let request = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: BTreeMap::new(),
        options: CoreOptions::default(),
    };
    engine.init_async(home_dir, 0).await.unwrap();
    engine.setup(request()).await.unwrap();
    engine.start_listeners().await;
    assert!(engine.faults.list().is_empty());

    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_query =
        b"\x12\x34\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07udpwait\x04test\x00\x00\x01\x00\x01";
    udp.send_to(udp_query, address).await.unwrap();
    let mut received = [0; 512];
    tokio::time::timeout(Duration::from_secs(10), upstream.recv_from(&mut received))
        .await
        .unwrap()
        .unwrap();
    let mut tcp = TcpStream::connect(address).await.unwrap();
    let tcp_query =
        b"\x56\x78\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07tcpwait\x04test\x00\x00\x01\x00\x01";
    tcp.write_u16(u16::try_from(tcp_query.len()).unwrap())
        .await
        .unwrap();
    tcp.write_all(tcp_query).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), upstream.recv_from(&mut received))
        .await
        .unwrap()
        .unwrap();

    tokio::time::timeout(Duration::from_secs(10), engine.shutdown())
        .await
        .expect("shutdown waited for an unanswered DNS query");
    let rebound_udp = UdpSocket::bind(address).await.unwrap();
    let rebound_tcp = TcpListener::bind(address).await.unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), tcp.read(&mut received))
            .await
            .unwrap()
            .unwrap(),
        0,
        "a DNS stream outlived shutdown"
    );
    drop((rebound_udp, rebound_tcp));
    engine.init_async(home_dir, 0).await.unwrap();
    engine.setup(request()).await.unwrap();
    engine.start_listeners().await;
    assert!(engine.faults.list().is_empty());
    assert_eq!(
        UdpSocket::bind(address).await.unwrap_err().kind(),
        std::io::ErrorKind::AddrInUse
    );
    engine.shutdown().await;
}

#[derive(Default)]
struct GeoPhases(StdMutex<Vec<ResourcePhase>>);

impl EventSink for GeoPhases {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::Resource(update) = event {
            lock(&self.0).push(update.phase);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_a_geo_update_in_flight_and_frees_its_claim() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let home = tempfile::tempdir().unwrap();
    let phases = Arc::new(GeoPhases::default());
    let engine = Engine::new(EngineConfig {
        sink: phases.clone(),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let home_dir = home.path().to_str().unwrap();
    engine.init_async(home_dir, 0).await.unwrap();
    let config =
        format!("geox-url:\n  asn: http://127.0.0.1:{port}/asn\nrules:\n  - MATCH,DIRECT\n");
    std::fs::write(home.path().join("config.yaml"), config).unwrap();
    engine
        .setup(SetupRequest {
            source: crate::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();
    engine.geo_update("ASN").unwrap();
    let (mut download, _) = tokio::time::timeout(Duration::from_secs(10), server.accept())
        .await
        .unwrap()
        .unwrap();
    let mut request = [0; 1024];
    let _ = download.read(&mut request).await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), engine.shutdown())
        .await
        .expect("shutdown waited out the download");
    assert!(
        matches!(lock(&phases.0).last(), Some(ResourcePhase::Failed(_))),
        "the update was still running when shutdown returned"
    );
    engine.init_async(home_dir, 0).await.unwrap();
    assert!(engine.geo_update("ASN").is_ok());
    engine.shutdown().await;
}

pub(super) fn quiet_config() -> EngineConfig {
    EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    }
}

pub(super) fn bare_engine() -> Arc<Engine> {
    Engine::new(quiet_config())
}

#[tokio::test]
async fn shutdown_stops_the_proxy_tasks_and_waits_for_their_teardown() {
    let engine = bare_engine();
    let tasks = engine.shared.proxy_tasks.tasks();
    let torn_down = Arc::new(AtomicBool::new(false));
    tasks.spawn(std::future::pending());
    tasks.spawn_detached(std::future::pending());
    tasks.spawn_to_end({
        let (tasks, torn_down) = (tasks.clone(), torn_down.clone());
        async move {
            tasks.stopped().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            torn_down.store(true, Ordering::SeqCst);
        }
    });
    engine.shutdown().await;
    assert!(torn_down.load(Ordering::SeqCst));
    assert!(engine.tasks.is_empty());
    let next = engine.shared.proxy_tasks.tasks();
    let (ran, done) = tokio::sync::oneshot::channel();
    next.spawn(async move {
        let _ = ran.send(());
    });
    assert!(
        done.await.is_ok(),
        "a config built after shutdown starts stopped"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_returns_at_its_bound_when_a_task_never_ends() {
    let engine = bare_engine();
    engine
        .shared
        .proxy_tasks
        .tasks()
        .spawn_to_end(std::future::pending());
    let started = tokio::time::Instant::now();
    engine.shutdown().await;
    let took = started.elapsed();
    assert!(
        (SHUTDOWN_GRACE..SHUTDOWN_GRACE + Duration::from_secs(1)).contains(&took),
        "{took:?}"
    );
    assert_eq!(engine.tasks.len(), 1);
}

#[tokio::test]
async fn configured_follows_applied_through_home_switch_and_teardown() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    assert!(engine.is_configured());

    let new_home = tempfile::tempdir().unwrap();
    engine
        .init_async(new_home.path().to_str().unwrap(), 1)
        .await
        .unwrap();
    let applied_stop = engine.state.lock().await.as_ref().unwrap().stop.clone();
    assert!(
        engine.is_configured(),
        "switching home preserves the applied config"
    );

    let (release, held) = tokio::sync::oneshot::channel::<()>();
    engine.own.spawn_to_end(async move {
        let _ = held.await;
    });
    let teardown = engine.own.spawn_independent({
        let engine = engine.clone();
        async move { engine.shutdown().await }
    });
    tokio::time::timeout(Duration::from_secs(10), applied_stop.cancelled())
        .await
        .expect("teardown retires the applied config");
    assert!(!teardown.is_finished());
    let configured_during_teardown = engine.is_configured();
    drop(release);
    teardown.await.unwrap();

    assert!(
        !configured_during_teardown,
        "the retired config is no longer in force"
    );
    assert_eq!(engine.is_configured(), engine.state.lock().await.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(
    clippy::disallowed_methods,
    reason = "an echo origin and a silent DNS upstream outside the core"
)]
async fn shutdown_leaves_no_task_of_a_live_flow_a_resolver_or_a_group_running() {
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = origin.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = origin.accept().await {
            tokio::spawn(async move {
                let mut buf = [0; 64];
                while let Ok(n) = stream.read(&mut buf).await {
                    if n == 0 || stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let upstream = silent.local_addr().unwrap();
    let (engine, port, _home) = running(&format!(
        "dns:\n  enable: true\n  nameserver:\n    - {upstream}\n\
         proxy-groups:\n  - {{name: g, type: url-test, proxies: [DIRECT], url: 'http://{target}/', interval: 60}}\n\
         rules:\n  - MATCH,g\n"
    ))
    .await;
    let (mut client, _) = socks(port, 1, target).await;
    client.write_all(b"ping").await.unwrap();
    let mut echoed = [0; 4];
    client.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"ping");
    assert!(!engine.tasks.is_empty());

    let started = tokio::time::Instant::now();
    engine.shutdown().await;
    assert!(engine.tasks.is_empty(), "{} tasks left", engine.tasks.len());
    assert!(
        started.elapsed() < SHUTDOWN_GRACE,
        "{:?}",
        started.elapsed()
    );
}

/// An engine started from `config` plus a free mixed port, with its listeners up.
pub(super) async fn running(config: &str) -> (Arc<Engine>, u16, tempfile::TempDir) {
    running_as(bare_engine(), config).await
}

/// As [`running`], for an engine the test built.
pub(super) async fn running_as(
    engine: Arc<Engine>,
    config: &str,
) -> (Arc<Engine>, u16, tempfile::TempDir) {
    let port = port_to_bind_later();
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {port}\n{config}"),
    )
    .unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    engine.start_listeners().await;
    (engine, port, home)
}

/// The profile an apply would install from `source`, read as the apply reads it.
async fn staged(
    engine: &Engine,
    home: &Arc<HomeDir>,
    source: ProfileSource,
) -> Option<concord_config::Profile> {
    let ticket = engine.life_ticket().unwrap();
    let Ok((Requested::Profile(own), _)) = engine.read_source(ticket, source).await else {
        return None;
    };
    let OwnProfile {
        input: candidate::Input::Profile(source),
        ..
    } = own
    else {
        return None;
    };
    match apply::read_profile(&engine.shared, home, *source, false).await {
        Ok(Ok(apply::Read { profile, .. })) => Some(profile),
        _ => None,
    }
}

pub(super) fn setup_request() -> SetupRequest {
    SetupRequest {
        source: crate::ProfileSource::Working,
        selected: BTreeMap::new(),
        options: CoreOptions::default(),
    }
}

const UNBUILDABLE: &str = "mixed-port: 0\ngeox-url:\n  mmdb: http://127.0.0.1:1/country.mmdb\n\
                           tls:\n  custom-certificates: [not a certificate]\n\
                           rules:\n  - GEOIP,CN,DIRECT\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_that_owns_its_profile_keeps_running_the_one_a_rejected_profile_would_replace() {
    let engine = bare_engine();
    engine.set_profile_controller(true);
    let (engine, port, home) = running_as(engine, "rules:\n  - MATCH,DIRECT\n").await;
    let working = std::fs::read(home.path().join("config.yaml")).unwrap();

    let rejected = engine
        .setup(SetupRequest {
            source: ProfileSource::Text(UNBUILDABLE.into()),
            ..setup_request()
        })
        .await;
    assert!(
        matches!(
            rejected,
            Err(Failure::ConfigRejected {
                fell_back: false,
                ..
            })
        ),
        "{rejected:?}"
    );
    assert_eq!(
        engine.general().await.unwrap().mixed_port,
        port,
        "the rejected profile replaced the running one"
    );
    assert_eq!(
        std::fs::read(home.path().join("config.yaml")).unwrap(),
        working
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_fails_to_build_is_not_saved_as_the_working_one() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let working = std::fs::read(home.path().join("config.yaml")).unwrap();

    let rejected = engine
        .setup(SetupRequest {
            source: ProfileSource::Text(UNBUILDABLE.into()),
            ..setup_request()
        })
        .await;
    assert!(
        matches!(rejected, Err(Failure::ConfigRejected { .. })),
        "{rejected:?}"
    );
    assert!(
        engine.general().await.unwrap().fell_back,
        "a host gets the built-in default"
    );
    assert_eq!(
        std::fs::read(home.path().join("config.yaml")).unwrap(),
        working,
        "the profile that was rejected was saved as the working one"
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_fails_to_build_leaves_geo_urls_user_agent_and_trust_in_force() {
    let (engine, _, home) = running(
        "global-ua: in-force\ngeox-url:\n  mmdb: http://a.test/country.mmdb\nrules:\n  - MATCH,DIRECT\n",
    )
    .await;
    let identity = engine.shared.fetcher.identity.load_full();
    let urls = engine.shared.geo.urls.load_full();
    assert_eq!(identity.user_agent, "in-force");
    assert_eq!(urls.mmdb, "http://a.test/country.mmdb");
    std::fs::write(
        home.path().join("config.yaml"),
        "global-ua: rejected\ngeox-url:\n  mmdb: http://127.0.0.1:1/country.mmdb\n\
         tls:\n  custom-certificates: [not a certificate]\n\
         rules:\n  - GEOIP,CN,DIRECT\n",
    )
    .unwrap();
    let home_dir = engine.home().unwrap();
    let profile = staged(&engine, &home_dir, ProfileSource::Working)
        .await
        .unwrap();
    let built = apply::build(
        &engine.shared,
        None,
        &home_dir,
        profile,
        &Arc::new(SelectionStore::new()),
        &CoreOptions::default(),
    )
    .await;
    assert!(built.is_err(), "the country database cannot be downloaded");
    assert!(Arc::ptr_eq(
        &engine.shared.fetcher.identity.load_full(),
        &identity
    ));
    assert!(Arc::ptr_eq(&engine.shared.geo.urls.load_full(), &urls));
    engine.shutdown().await;
}

/// Sends a SOCKS5 request for `target` with `command` (1 connect, 3 UDP associate) and returns
/// the stream with the address the reply binds.
pub(super) async fn socks(port: u16, command: u8, target: SocketAddr) -> (TcpStream, SocketAddr) {
    let mut client = socks_request(port, command, target).await;
    let mut reply = [0; 10];
    client.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0);
    let bound = SocketAddr::from((
        [reply[4], reply[5], reply[6], reply[7]],
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    (client, bound)
}

/// A client that has sent its SOCKS5 request; a CONNECT hears back once its dial is done.
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn socks_request(port: u16, command: u8, target: SocketAddr) -> TcpStream {
    let SocketAddr::V4(v4) = target else {
        panic!("IPv4 expected")
    };
    let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0; 2];
    client.read_exact(&mut method).await.unwrap();
    let mut request = vec![5, command, 0, 1];
    request.extend_from_slice(&v4.ip().octets());
    request.extend_from_slice(&v4.port().to_be_bytes());
    client.write_all(&request).await.unwrap();
    client
}

/// An engine routing everything to a SOCKS5 node that takes each connection and never answers,
/// so a flow stays in its dial; the receiver hears each dial arrive.
async fn dialing_a_silent_node() -> (
    Arc<Engine>,
    u16,
    mpsc::UnboundedReceiver<()>,
    tempfile::TempDir,
) {
    let silent = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = silent.local_addr().unwrap().port();
    let (arrived, dials) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream);
            let _ = arrived.send(());
        }
    });
    let (engine, port, home) = running(&format!(
        "proxies:\n  - {{name: silent, type: socks5, server: 127.0.0.1, port: {node}, udp: true}}\n\
         rules:\n  - MATCH,silent\n"
    ))
    .await;
    (engine, port, dials, home)
}

async fn shuts_down_promptly(engine: &Arc<Engine>) {
    assert!(!engine.tasks.is_empty());
    let started = tokio::time::Instant::now();
    engine.shutdown().await;
    assert!(engine.tasks.is_empty(), "{} tasks left", engine.tasks.len());
    assert!(
        started.elapsed() < SHUTDOWN_GRACE / 2,
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_a_tcp_flow_still_dialing_its_node() {
    let (engine, port, mut dials, _home) = dialing_a_silent_node().await;
    let mut client = socks_request(port, 1, SocketAddr::from(([192, 0, 2, 1], 80))).await;
    tokio::time::timeout(Duration::from_secs(5), dials.recv())
        .await
        .unwrap();
    shuts_down_promptly(&engine).await;
    let mut rest = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(1), client.read_to_end(&mut rest)).await;
    assert!(
        matches!(read, Ok(Ok(0)) | Ok(Err(_))),
        "a flow ended unanswered left {rest:?}: {read:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn shutdown_ends_a_udp_flow_still_associating_with_its_node() {
    let (engine, port, mut dials, _home) = dialing_a_silent_node().await;
    let (_control, relay) = socks(port, 3, SocketAddr::from(([0, 0, 0, 0], 0))).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut packet = vec![0, 0, 0, 1, 192, 0, 2, 1, 0, 53];
    packet.extend_from_slice(b"datagram");
    socket.send_to(&packet, relay).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), dials.recv())
        .await
        .unwrap();
    shuts_down_promptly(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn shutdown_closes_a_connection_still_in_its_handshake() {
    let (engine, port, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.write_all(&[5]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    shuts_down_promptly(&engine).await;
    let mut rest = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(1), client.read(&mut rest)).await;
    assert!(
        matches!(read, Ok(Ok(0) | Err(_))),
        "the connection stayed open: {read:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_reload_and_rule_stats_toggle_stay_in_step() {
    use concord_common::{Address, FlowMeta, InboundInfo, InboundKind, Network, RouteState};
    use concord_rules::{MatchCtx, Step};

    let flow = FlowMeta {
        dscp: 0,
        network: Network::Tcp,
        inbound: InboundInfo::new(InboundKind::Socks5),
        src: "127.0.0.1:12345".parse().unwrap(),
        dst: Address::Socket("127.0.0.1:443".parse().unwrap()),
    };
    let state = RouteState::seed(&flow.dst);
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let write_cfg = |round: usize| {
        let config = format!("rules:\n  - DOMAIN,r{round}.example.test,DIRECT\n  - MATCH,DIRECT\n");
        std::fs::write(home.path().join("config.yaml"), config).unwrap();
    };
    write_cfg(0);
    engine
        .setup(SetupRequest {
            source: crate::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
        .await
        .unwrap();

    for expected_end in [true, false] {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let eng_bg = engine.clone();
        let toggler = std::thread::spawn(move || {
            let mut next = !expected_end;
            while !stop_bg.load(Ordering::Relaxed) {
                eng_bg.set_rule_stats_enabled(next);
                next = !next;
            }
            eng_bg.set_rule_stats_enabled(expected_end);
        });
        for round in 1..=8 {
            write_cfg(round);
            engine
                .setup(SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: BTreeMap::new(),
                    options: CoreOptions::default(),
                })
                .await
                .unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        toggler.join().unwrap();

        let runtime = engine.runtime().unwrap();
        let mut run = runtime.program.start();
        let step = run.step(&flow, &state, &MatchCtx::new(&runtime.geo));
        assert!(matches!(
            step,
            Step::Candidate {
                target: "DIRECT",
                ..
            }
        ));
        let _ = run.finish();
        assert_eq!(engine.rules()[1].hit_count, u64::from(expected_end));
    }

    shuts_down_promptly(&engine).await;
}

#[cfg(unix)]
fn minimal_geosite_bytes() -> Vec<u8> {
    // GeoSiteList { entry: [GeoSiteEntry { country_code: "CN", domain: [Domain { type: 2, value: "baidu.com" }] }] }
    let mut domain = vec![0x08, 0x02, 0x12, 9];
    domain.extend_from_slice(b"baidu.com");
    let mut entry = vec![0x0a, 2, b'C', b'N', 0x12, domain.len() as u8];
    entry.extend_from_slice(&domain);
    let mut list = vec![0x0a, entry.len() as u8];
    list.extend_from_slice(&entry);
    list
}

pub(crate) fn minimal_mmdb_bytes() -> Vec<u8> {
    fn ctrl(out: &mut Vec<u8>, kind: u8, size: usize) {
        let (ext, bits) = if kind > 7 { (kind - 7, 0) } else { (0, kind) };
        out.push((bits << 5) | (size as u8));
        if kind > 7 {
            out.push(ext);
        }
    }
    fn s(out: &mut Vec<u8>, text: &str) {
        ctrl(out, 2, text.len());
        out.extend_from_slice(text.as_bytes());
    }
    fn uint(out: &mut Vec<u8>, kind: u8, val: u64) {
        let bytes: Vec<u8> = val
            .to_be_bytes()
            .into_iter()
            .skip_while(|b| *b == 0)
            .collect();
        ctrl(out, kind, bytes.len());
        out.extend_from_slice(&bytes);
    }

    // 1 node (6 bytes for 24-bit records pointing to node_count=1 = empty) + 16-byte separator.
    let mut out = vec![0, 0, 1, 0, 0, 1];
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(b"\xAB\xCD\xEFMaxMind.com");
    ctrl(&mut out, 7, 9);
    s(&mut out, "binary_format_major_version");
    uint(&mut out, 5, 2);
    s(&mut out, "binary_format_minor_version");
    uint(&mut out, 5, 0);
    s(&mut out, "build_epoch");
    uint(&mut out, 9, 1);
    s(&mut out, "database_type");
    s(&mut out, "GeoLite2-Country");
    s(&mut out, "description");
    ctrl(&mut out, 7, 1);
    s(&mut out, "en");
    s(&mut out, "test");
    s(&mut out, "ip_version");
    uint(&mut out, 5, 4);
    s(&mut out, "languages");
    ctrl(&mut out, 11, 1);
    s(&mut out, "en");
    s(&mut out, "node_count");
    uint(&mut out, 6, 1);
    s(&mut out, "record_size");
    uint(&mut out, 5, 24);
    out
}

fn fake_ip_resolver(engine: &Engine, ipv6: bool) -> Arc<concord_dns::Resolver> {
    use concord_dns::{NoRules, Resolver, ResolverDeps};

    let profile = concord_config::load_str(
        "dns:\n  enable: true\n  enhanced-mode: fake-ip\n  ipv6: true\n  \
         fake-ip-range6: fdfe:dcba:9876::1/64\n  nameserver: [127.0.0.1]\n",
        &Default::default(),
    )
    .unwrap();
    let upstreams = engine.shared.tunnel.dns_upstreams();
    Resolver::new(
        &profile.dns,
        &profile.hosts,
        ResolverDeps {
            sockets: engine.shared.sockets.clone(),
            trust: concord_tls::TrustStore::new(&[], Vec::new()),
            events: engine.shared.events.clone(),
            platform: engine.shared.platform.clone(),
            rules: Arc::new(NoRules),
            dialer: upstreams.general(),
            sock_opts: Default::default(),
            ipv6,
            store_fake_ip: true,
            cache_entries: None,
            tasks: engine.shared.proxy_tasks.tasks(),
            scripts: engine.shared.scripts.clone(),
            mesh: None,
            own_dialer: upstreams.own(),
        },
    )
    .unwrap()
}

fn allocate_in_each_pool(dns: &concord_dns::Resolver, host: &str) -> Vec<std::net::IpAddr> {
    let pools = dns.fake_ip_pools();
    pools.map(|(_, pool)| pool.lookup(host).unwrap()).collect()
}

fn look_back_in_each_pool(
    dns: &concord_dns::Resolver,
    ips: &[std::net::IpAddr],
) -> Vec<Option<String>> {
    let pools = dns.fake_ip_pools().zip(ips);
    pools.map(|((_, pool), &ip)| pool.look_back(ip)).collect()
}

#[tokio::test]
async fn a_restore_saves_what_is_pending_into_the_home_it_came_from() {
    use crate::fake_ip_store::{self, FakeIpStore};

    let engine = Engine::new(quiet_config());
    let resolver = || fake_ip_resolver(&engine, true);
    let both = |host: &str| vec![Some(host.to_string()); 2];
    let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [from, to] = dirs
        .each_ref()
        .map(|dir| Arc::new(HomeDir::new(dir.path())));
    let kept = resolver();
    let held = allocate_in_each_pool(&kept, "kept.test");
    for (name, pool) in kept.fake_ip_pools() {
        to.write_atomic(to.join(name), &pool.pending().unwrap().1)
            .unwrap();
    }

    let store = Arc::new(FakeIpStore::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let saving = resolver();
    let pending = allocate_in_each_pool(&saving, "pending.test");
    fake_ip_store::start(
        store.clone(),
        &engine.shared.proxy_tasks.tasks(),
        from.clone(),
        saving,
        stop.clone(),
    );
    tokio::task::yield_now().await;

    let restored = resolver();
    store.restore(&to, restored.fake_ip_pools().collect());
    assert_eq!(look_back_in_each_pool(&restored, &held), both("kept.test"));
    let written = resolver();
    store.restore(&from, written.fake_ip_pools().collect());
    let read = look_back_in_each_pool(&written, &pending);
    assert_eq!(read, both("pending.test"));
    stop.cancel();
}

#[tokio::test]
async fn a_restore_reads_only_the_pools_it_is_handed_after_the_saver_wrote_them() {
    use crate::fake_ip_store::{self, FakeIpStore};

    let engine = Engine::new(quiet_config());
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let store = Arc::new(FakeIpStore::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let saving = fake_ip_resolver(&engine, true);
    let pending = allocate_in_each_pool(&saving, "pending.test");
    let tasks = engine.shared.proxy_tasks.tasks();
    fake_ip_store::start(store.clone(), &tasks, home.clone(), saving, stop.clone());
    tokio::task::yield_now().await;

    let next = fake_ip_resolver(&engine, true);
    store.restore(&home, next.fake_ip_pools().skip(1).collect());

    let read = look_back_in_each_pool(&next, &pending);
    assert_eq!(read, [None, Some("pending.test".to_string())]);
    stop.cancel();
}

#[tokio::test]
async fn a_saver_retired_has_made_its_last_write_before_the_next_one_starts() {
    use crate::fake_ip_store::{self, FakeIpStore};

    let engine = Engine::new(quiet_config());
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let store = Arc::new(FakeIpStore::default());
    let start = |dns| {
        let stop = tokio_util::sync::CancellationToken::new();
        let tasks = engine.shared.proxy_tasks.tasks();
        let (store, home) = (store.clone(), home.clone());
        fake_ip_store::start(store, &tasks, home, dns, stop.clone());
        stop
    };
    let read = |ips: &[std::net::IpAddr]| {
        let read = fake_ip_resolver(&engine, true);
        for (name, pool) in read.fake_ip_pools() {
            if let Ok(bytes) = std::fs::read(dir.path().join(name)) {
                pool.restore(&bytes);
            }
        }
        look_back_in_each_pool(&read, ips)
    };
    let old = fake_ip_resolver(&engine, true);
    let held = allocate_in_each_pool(&old, "old.test");
    let old = start(old);
    old.cancel();
    store.retire().await;
    let both = Some("old.test".to_string());
    assert_eq!(read(&held), [both.clone(), both]);

    let new = fake_ip_resolver(&engine, false);
    let moved = allocate_in_each_pool(&new, "new.test");
    let new = start(new);
    new.cancel();
    store.retire().await;
    let expected = [Some("new.test".to_string()), Some("old.test".to_string())];
    assert_eq!(read(&[moved[0], held[1]]), expected);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elevated_engine_geo_store_and_file_digest_reject_links_while_unprivileged_allows_symlinks()
{
    use std::os::unix::fs::{MetadataExt, symlink};

    use concord_rules::geo::GeoFile;

    use crate::resources::file_digest;

    let mmdb = minimal_mmdb_bytes();
    let geosite = minimal_geosite_bytes();

    // 1. Unprivileged Engine::init_async keeps symlink support (e.g. Nix store / shared system dirs).
    let shared = tempfile::tempdir().unwrap();
    let unpriv_dir = tempfile::tempdir().unwrap();
    std::fs::write(shared.path().join("Country.mmdb"), &mmdb).unwrap();
    std::fs::write(shared.path().join("GeoSite.dat"), &geosite).unwrap();
    symlink(
        shared.path().join("Country.mmdb"),
        unpriv_dir.path().join("Country.mmdb"),
    )
    .unwrap();
    symlink(
        shared.path().join("GeoSite.dat"),
        unpriv_dir.path().join("GeoSite.dat"),
    )
    .unwrap();

    let unpriv_engine = Engine::new(EngineConfig {
        sink: Arc::new(concord_common::NullSink),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    unpriv_engine
        .init_async(unpriv_dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    assert!(
        unpriv_engine.shared.geo.store.ensure(GeoFile::Mmdb).is_ok(),
        "unprivileged mode must allow symlinked Country.mmdb"
    );
    assert!(
        unpriv_engine
            .shared
            .geo
            .store
            .site_slot("cn")
            .unwrap()
            .matches("www.baidu.com"),
        "unprivileged mode must allow symlinked GeoSite.dat"
    );
    let unpriv_home = unpriv_engine.home().unwrap();
    assert!(
        file_digest(
            &unpriv_home,
            &unpriv_dir.path().join("Country.mmdb"),
            concord_common::budget::DEFAULT_GEO_LIMIT,
        )
        .unwrap()
        .is_some()
    );
    unpriv_engine.shutdown().await;

    // 2. Elevated Engine::init_with_home rejects hard-linked & symlinked Country.mmdb / GeoSite.dat.
    let elev_dir = tempfile::tempdir().unwrap();
    let meta = std::fs::metadata(elev_dir.path()).unwrap();
    let elev_engine = Engine::new(EngineConfig {
        sink: Arc::new(concord_common::NullSink),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    elev_engine
        .init_with_home(
            HomeDir::with_owner(elev_dir.path(), meta.uid(), meta.gid()),
            0,
        )
        .await
        .unwrap();
    let elev_home = elev_engine.home().unwrap();

    // Hard links inside home must be rejected by both GeoStore openers and file_digest.
    std::fs::write(elev_dir.path().join("orig.mmdb"), &mmdb).unwrap();
    std::fs::hard_link(
        elev_dir.path().join("orig.mmdb"),
        elev_dir.path().join("Country.mmdb"),
    )
    .unwrap();
    std::fs::write(elev_dir.path().join("orig.dat"), &geosite).unwrap();
    std::fs::hard_link(
        elev_dir.path().join("orig.dat"),
        elev_dir.path().join("GeoSite.dat"),
    )
    .unwrap();
    assert!(
        elev_engine.shared.geo.store.ensure(GeoFile::Mmdb).is_err(),
        "elevated GeoStore must reject hard-linked Country.mmdb"
    );
    assert!(
        elev_engine.shared.geo.store.site_slot("cn").is_err(),
        "elevated GeoStore must reject hard-linked GeoSite.dat"
    );
    assert!(
        file_digest(
            &elev_home,
            &elev_dir.path().join("Country.mmdb"),
            concord_common::budget::DEFAULT_GEO_LIMIT,
        )
        .is_err(),
        "elevated file_digest must reject hard link"
    );

    // Symlinks to external dir must also be rejected when elevated.
    std::fs::remove_file(elev_dir.path().join("Country.mmdb")).unwrap();
    std::fs::remove_file(elev_dir.path().join("GeoSite.dat")).unwrap();
    symlink(
        shared.path().join("Country.mmdb"),
        elev_dir.path().join("Country.mmdb"),
    )
    .unwrap();
    symlink(
        shared.path().join("GeoSite.dat"),
        elev_dir.path().join("GeoSite.dat"),
    )
    .unwrap();
    assert!(elev_engine.shared.geo.store.ensure(GeoFile::Mmdb).is_err());
    assert!(elev_engine.shared.geo.store.site_slot("cn").is_err());
    assert!(
        file_digest(
            &elev_home,
            &elev_dir.path().join("Country.mmdb"),
            concord_common::budget::DEFAULT_GEO_LIMIT,
        )
        .is_err()
    );

    // Single-link regular files inside home succeed when elevated.
    std::fs::remove_file(elev_dir.path().join("Country.mmdb")).unwrap();
    std::fs::remove_file(elev_dir.path().join("GeoSite.dat")).unwrap();
    std::fs::write(elev_dir.path().join("Country.mmdb"), &mmdb).unwrap();
    std::fs::write(elev_dir.path().join("GeoSite.dat"), &geosite).unwrap();
    assert!(elev_engine.shared.geo.store.ensure(GeoFile::Mmdb).is_ok());
    assert!(
        elev_engine
            .shared
            .geo
            .store
            .site_slot("cn")
            .unwrap()
            .matches("www.baidu.com")
    );
    assert!(
        file_digest(
            &elev_home,
            &elev_dir.path().join("Country.mmdb"),
            concord_common::budget::DEFAULT_GEO_LIMIT,
        )
        .unwrap()
        .is_some()
    );
    elev_engine.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elevated_engine_callers_reject_hard_links_and_symlink_parents() {
    use std::os::unix::fs::{MetadataExt, symlink};

    use concord_config::provider::{RuleBehavior, RuleFormat, RuleProviderDef, RuleSource};
    use concord_rules::RuleSetStore;

    use crate::resources::RuleProviders;

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let meta = std::fs::metadata(dir.path()).unwrap();
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(concord_common::NullSink),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_with_home(HomeDir::with_owner(dir.path(), meta.uid(), meta.gid()), 0)
        .await
        .unwrap();
    let home = engine.home().unwrap();

    let cfg_yaml = "proxies:\n  - name: p1\n    type: socks5\n    server: 1.2.3.4\n    port: 1080\nrules:\n  - MATCH,DIRECT\n";
    let ext_cfg = outside.path().join("ext.yaml");
    std::fs::write(&ext_cfg, cfg_yaml).unwrap();
    std::fs::write(dir.path().join("orig_cfg.yaml"), cfg_yaml).unwrap();
    std::fs::hard_link(
        dir.path().join("orig_cfg.yaml"),
        dir.path().join("config.yaml"),
    )
    .unwrap();

    // 1. An apply refuses an external source, a hard-linked source and a hard-linked config.yaml.
    assert!(
        staged(
            &engine,
            &home,
            ProfileSource::Whole {
                path: ext_cfg.to_string_lossy().into_owned(),
            }
        )
        .await
        .is_none(),
        "an apply must refuse an external source when elevated"
    );
    assert!(
        staged(
            &engine,
            &home,
            ProfileSource::Whole {
                path: dir
                    .path()
                    .join("config.yaml")
                    .to_string_lossy()
                    .into_owned(),
            }
        )
        .await
        .is_none(),
        "an apply must refuse a hard-linked source when elevated"
    );
    assert!(
        staged(&engine, &home, ProfileSource::Working)
            .await
            .is_none(),
        "an apply must refuse a hard-linked config.yaml when elevated"
    );

    // 2. proxy.definition rejects hard-linked config.yaml and reads single-link config.yaml; only
    // a core that owns its profile reads one there.
    engine.set_profile_controller(true);
    assert!(
        engine.proxy_definition("p1".into()).await.is_err(),
        "proxy_definition must reject hard-linked config.yaml when elevated"
    );
    std::fs::remove_file(dir.path().join("config.yaml")).unwrap();
    std::fs::write(dir.path().join("config.yaml"), cfg_yaml).unwrap();
    assert!(
        engine
            .proxy_definition("p1".into())
            .await
            .unwrap()
            .is_some()
    );
    engine.set_profile_controller(false);

    // 3. apply::module_texts rejects hard-linked module file.
    let mitm_dir = dir.path().join("mitm");
    std::fs::create_dir_all(&mitm_dir).unwrap();
    std::fs::write(dir.path().join("orig.sgmodule"), "#!name=m\n").unwrap();
    std::fs::hard_link(
        dir.path().join("orig.sgmodule"),
        mitm_dir.join("hard.sgmodule"),
    )
    .unwrap();
    let cfg_with_mod =
        "mitm:\n  modules:\n    - name: m\n      path: hard.sgmodule\nrules:\n  - MATCH,DIRECT\n";
    std::fs::write(dir.path().join("config.yaml"), cfg_with_mod).unwrap();
    let profile = staged(&engine, &home, ProfileSource::Working)
        .await
        .unwrap();
    assert!(
        matches!(
            profile.modules.first().and_then(|m| m.problem.as_ref()),
            Some(concord_config::mitm::modules::ModuleProblem::Unreadable { .. })
        ),
        "hard-linked MITM module must be unreadable: {:?}",
        profile.modules
    );

    // 4. ModuleResources::open ignores hard-linked module-resources.json and reads single-link.
    {
        use crate::engine::mitm::ModuleResources;
        let store_dir = tempfile::tempdir().unwrap();
        let store_meta = std::fs::metadata(store_dir.path()).unwrap();
        let store_home = Arc::new(HomeDir::with_owner(
            store_dir.path(),
            store_meta.uid(),
            store_meta.gid(),
        ));
        let store_mitm_dir = store_dir.path().join("mitm");
        let managed = store_dir
            .path()
            .join(concord_config::mitm::modules::MANAGED_DIR);
        std::fs::create_dir_all(&managed).unwrap();
        let name = concord_config::mitm::modules::stored_name("https://a.test/x", b"x-body");
        std::fs::write(managed.join(&name), b"x-body").unwrap();
        let index_file = store_mitm_dir.join("module-resources.json");
        let index_body =
            format!(r#"{{"version":2,"urls":{{"https://a.test/x":{{"file":"{name}"}}}}}}"#);
        std::fs::write(store_dir.path().join("orig_index.json"), &index_body).unwrap();
        std::fs::hard_link(store_dir.path().join("orig_index.json"), &index_file).unwrap();
        let hard_store = ModuleResources::open(super::mitm::StoreHandles {
            home: store_home.clone(),
            fetcher: engine.shared.fetcher.clone(),
            events: engine.ordered_events.clone(),
            table: engine.table.clone(),
            io_tasks: engine.shared.proxy_tasks.tasks(),
            gate: Arc::default(),
        });
        assert_eq!(
            hard_store.stored("https://a.test/x"),
            None,
            "ModuleResources::open must reject hard-linked module-resources.json when elevated"
        );
        drop(hard_store);
        std::fs::remove_file(&index_file).unwrap();
        std::fs::write(&index_file, &index_body).unwrap();
        // The open that could not read the index swept the file it named.
        std::fs::write(managed.join(&name), b"x-body").unwrap();
        let ok_store = ModuleResources::open(super::mitm::StoreHandles {
            home: store_home,
            fetcher: engine.shared.fetcher.clone(),
            events: engine.ordered_events.clone(),
            table: engine.table.clone(),
            io_tasks: engine.shared.proxy_tasks.tasks(),
            gate: Arc::default(),
        });
        let expected = format!("managed/{name}");
        assert_eq!(
            ok_store.stored("https://a.test/x").as_deref(),
            Some(expected.as_str())
        );
        drop(ok_store);
    }

    // 5. ruleSet.compile rejects hard-linked local file and reads single-link file.
    let rules_dir = dir.path().join("providers/rules");
    std::fs::create_dir_all(&rules_dir).unwrap();
    let rule_body = "payload:\n  - example.com\n";
    std::fs::write(dir.path().join("orig_rules.yaml"), rule_body).unwrap();
    std::fs::hard_link(
        dir.path().join("orig_rules.yaml"),
        rules_dir.join("hard.yaml"),
    )
    .unwrap();
    std::fs::write(rules_dir.join("ok.yaml"), rule_body).unwrap();
    assert!(
        engine.compile_rule_set("hard.yaml", "").await.is_err(),
        "compile_rule_set must reject hard link when elevated"
    );
    assert!(engine.compile_rule_set("ok.yaml", "").await.is_ok());

    // 6. RuleProviders initial/pull reject hard-linked file and post-init symlink-parent swap.
    let rp_sub = dir.path().join("rp/sub");
    std::fs::create_dir_all(&rp_sub).unwrap();
    std::fs::write(rp_sub.join("list.yaml"), rule_body).unwrap();
    let def = RuleProviderDef {
        name: "rp1".into(),
        behavior: Some(RuleBehavior::Domain),
        format: Some(RuleFormat::Yaml),
        source: RuleSource::File {
            path: "rp/sub/list.yaml".into(),
        },
        interval: 0,
        fallback: Vec::new(),
        path_in_bundle: String::new(),
        raw: Default::default(),
    };
    let rp_store = Arc::new(RuleSetStore::new());
    let make_providers = || {
        RuleProviders::new(
            vec![def.clone()],
            &rp_store,
            &engine.shared.geo,
            home.clone(),
            engine.shared.fetcher.clone(),
            Arc::new(concord_common::NullSink),
            engine.shared.route.clone(),
        )
        .unwrap()
    };
    let providers = make_providers();
    let fresh_hardlink = make_providers();
    let fresh_symlink = make_providers();
    assert!(providers.initial(&providers.list[0]).await.is_ok());
    assert!(providers.pull(&providers.list[0]).await.is_ok());

    // Replace target with a hard link after RuleProviders::new.
    std::fs::remove_file(rp_sub.join("list.yaml")).unwrap();
    std::fs::hard_link(dir.path().join("orig_rules.yaml"), rp_sub.join("list.yaml")).unwrap();
    assert!(
        fresh_hardlink
            .initial(&fresh_hardlink.list[0])
            .await
            .is_err(),
        "RuleProviders::initial must reject hard link when elevated"
    );
    assert!(
        providers.pull(&providers.list[0]).await.is_err(),
        "RuleProviders::pull must reject hard link when elevated"
    );

    // Replace parent directory with a symlink to outside after RuleProviders::new.
    std::fs::remove_dir_all(&rp_sub).unwrap();
    std::fs::write(outside.path().join("list.yaml"), rule_body).unwrap();
    symlink(outside.path(), &rp_sub).unwrap();
    assert!(
        fresh_symlink.initial(&fresh_symlink.list[0]).await.is_err(),
        "RuleProviders::initial must reject post-init symlink parent swap"
    );
    assert!(
        providers.pull(&providers.list[0]).await.is_err(),
        "RuleProviders::pull must reject post-init symlink parent swap"
    );

    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "loopback test client and server")]
async fn inbound_https_forward_uses_installed_trust_and_ignores_failed_candidate_build() {
    use tokio_rustls::TlsAcceptor;

    type Seen = Arc<StdMutex<Vec<String>>>;

    async fn start_https(body: &'static str) -> (u16, String, tokio::task::JoinHandle<()>, Seen) {
        let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params.key_usages = vec![rcgen::KeyUsagePurpose::KeyCertSign];
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, body);
        let ca_key = rcgen::KeyPair::generate().unwrap();
        let pem = ca_params.self_signed(&ca_key).unwrap().pem();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let leaf_key = rcgen::KeyPair::generate().unwrap();
        let leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".to_string()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();
        let tls_cfg = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Seen::default();
        let started = std::time::Instant::now();
        let record = {
            let seen = seen.clone();
            move |conn: usize, what: String| {
                let at = started.elapsed().as_millis();
                lock(&seen).push(format!("#{conn} +{at}ms {what}"));
            }
        };
        let task = tokio::spawn(async move {
            let mut conn = 0;
            while let Ok((socket, peer)) = listener.accept().await {
                conn += 1;
                record(conn, format!("accepted {peer}"));
                let acceptor = acceptor.clone();
                let record = record.clone();
                tokio::spawn(async move {
                    let mut tls = match acceptor.accept(socket).await {
                        Ok(tls) => tls,
                        Err(err) => return record(conn, format!("TLS handshake failed: {err}")),
                    };
                    record(conn, "TLS handshake done".into());
                    let mut head = Vec::new();
                    let mut buf = [0u8; 512];
                    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut buf).await {
                            Ok(0) => {
                                let read = head.len();
                                return record(conn, format!("EOF after {read} request bytes"));
                            }
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                            Err(err) => return record(conn, format!("request read failed: {err}")),
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let wrote = tls.write_all(resp.as_bytes()).await;
                    let closed = tls.shutdown().await;
                    record(
                        conn,
                        format!("response written: {wrote:?}, closed: {closed:?}"),
                    );
                });
            }
        });
        (port, pem, task, seen)
    }

    fn yaml_with_cert(pem: &str, extra: &str) -> String {
        let indented: String = pem.lines().map(|line| format!("      {line}\n")).collect();
        format!("tls:\n  custom-certificates:\n    - |\n{indented}{extra}")
    }

    async fn proxy_https_get(step: &str, proxy_port: u16, target_port: u16, seen: &Seen) -> String {
        let started = std::time::Instant::now();
        let fail = |phase: String| -> ! {
            panic!(
                "{step}: GET https://127.0.0.1:{target_port}/ through 127.0.0.1:{proxy_port} \
                 {phase} at +{}ms; the target saw {:#?}",
                started.elapsed().as_millis(),
                lock(seen)
            )
        };
        let mut client = match TcpStream::connect(("127.0.0.1", proxy_port)).await {
            Ok(client) => client,
            Err(err) => fail(format!("could not connect to the proxy: {err}")),
        };
        let connected = started.elapsed().as_millis();
        let req = format!(
            "GET https://127.0.0.1:{target_port}/ HTTP/1.1\r\n\
             Host: 127.0.0.1:{target_port}\r\n\
             Connection: close\r\n\r\n"
        );
        if let Err(err) = client.write_all(req.as_bytes()).await {
            fail(format!(
                "connected in {connected}ms, request write failed: {err}"
            ));
        }
        let mut out = Vec::new();
        let outcome =
            tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut out)).await;
        let read = out.len();
        match outcome {
            Err(_) => fail(format!(
                "connected in {connected}ms, read timed out after {read} bytes"
            )),
            Ok(Err(err)) => fail(format!(
                "connected in {connected}ms, read failed after {read} bytes: {err}"
            )),
            Ok(Ok(0)) => fail(format!("connected in {connected}ms, EOF with no response")),
            Ok(Ok(_)) => String::from_utf8_lossy(&out).into_owned(),
        }
    }

    let (p1, pem1, srv1, seen1) = start_https("from-ca1").await;
    let (p2, pem2, srv2, seen2) = start_https("from-ca2").await;

    let (engine, proxy_port, home) =
        running(&yaml_with_cert(&pem1, "rules:\n  - MATCH,DIRECT\n")).await;
    // The engine reads the OS roots once, at its first handshake. With every engine of a full run
    // reading them at once that took over 5 s, which the GETs' budget is not meant to measure.
    let trust = engine.shared.trust.for_custom(Vec::new());
    tokio::task::spawn_blocking(move || trust.anchors().len())
        .await
        .unwrap();

    let ok1 = proxy_https_get("first install, CA 1", proxy_port, p1, &seen1).await;
    assert!(
        ok1.contains("200 OK") && ok1.ends_with("from-ca1"),
        "{ok1:?}"
    );
    let bad2 = proxy_https_get("first install, CA 2", proxy_port, p2, &seen2).await;
    assert!(
        bad2.starts_with("HTTP/1.1 502 Bad Gateway"),
        "untrusted CA 2 unexpectedly accepted: {bad2:?}"
    );

    // Build a failing candidate config carrying CA 2 (warming TrustCache without installing).
    let failing_yaml = yaml_with_cert(
        &pem2,
        &format!(
            "mixed-port: {proxy_port}\n\
             geox-url:\n  mmdb: http://127.0.0.1:1/country.mmdb\n\
             rules:\n  - GEOIP,CN,DIRECT\n"
        ),
    );
    std::fs::write(home.path().join("config.yaml"), failing_yaml).unwrap();
    let home_dir = engine.home().unwrap();
    let profile = staged(&engine, &home_dir, ProfileSource::Working)
        .await
        .unwrap();
    let built = apply::build(
        &engine.shared,
        None,
        &home_dir,
        profile,
        &Arc::new(SelectionStore::new()),
        &CoreOptions::default(),
    )
    .await;
    assert!(built.is_err(), "candidate build must fail");

    // Re-reconciling listeners on the installed generation must still use CA 1, not CA 2.
    engine.start_listeners().await;
    let still_ok1 = proxy_https_get("after failed build, CA 1", proxy_port, p1, &seen1).await;
    assert!(
        still_ok1.contains("200 OK") && still_ok1.ends_with("from-ca1"),
        "installed CA 1 must survive failed candidate build: {still_ok1:?}"
    );
    let still_bad2 = proxy_https_get("after failed build, CA 2", proxy_port, p2, &seen2).await;
    assert!(
        still_bad2.starts_with("HTTP/1.1 502 Bad Gateway"),
        "failed candidate CA 2 leaked into running listeners: {still_bad2:?}"
    );

    // Installing a valid generation with CA 2 switches the inbound TLS dialer to CA 2.
    let gen2_yaml = yaml_with_cert(
        &pem2,
        &format!("mixed-port: {proxy_port}\nrules:\n  - MATCH,DIRECT\n"),
    );
    std::fs::write(home.path().join("config.yaml"), gen2_yaml).unwrap();
    engine.setup(setup_request()).await.unwrap();
    let ok2 = proxy_https_get("second install, CA 2", proxy_port, p2, &seen2).await;
    assert!(
        ok2.contains("200 OK") && ok2.ends_with("from-ca2"),
        "{ok2:?}"
    );
    let bad1 = proxy_https_get("second install, CA 1", proxy_port, p1, &seen1).await;
    assert!(
        bad1.starts_with("HTTP/1.1 502 Bad Gateway"),
        "replaced CA 1 still trusted: {bad1:?}"
    );

    srv1.abort();
    srv2.abort();
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_profile_file_changes_nothing() {
    let (engine, port, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let empty = home.path().join("empty.yaml");
    std::fs::write(&empty, "").unwrap();

    let file = engine
        .read_profile_file(empty.to_str().unwrap().to_string())
        .await
        .unwrap();
    let refused = engine
        .setup(SetupRequest {
            source: ProfileSource::File(file),
            ..setup_request()
        })
        .await;
    assert!(matches!(refused, Err(Failure::Config(_))), "{refused:?}");
    assert_eq!(engine.general().await.unwrap().mixed_port, port);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_read_before_the_home_switched_is_refused() {
    let (engine, port, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let profile = home.path().join("next.yaml");
    std::fs::write(&profile, "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n").unwrap();
    let file = engine
        .read_profile_file(profile.to_str().unwrap().to_string())
        .await
        .unwrap();
    let other = tempfile::tempdir().unwrap();
    engine
        .init_async(other.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let refused = engine
        .setup(SetupRequest {
            source: ProfileSource::File(file),
            ..setup_request()
        })
        .await;

    assert!(
        matches!(&refused, Err(failure) if failure.to_string().contains("the home changed")),
        "{refused:?}"
    );
    assert_eq!(engine.general().await.unwrap().mixed_port, port);
    assert!(!other.path().join("config.yaml").exists());
    engine.shutdown().await;
}

pub(super) const STORED_FAKE_IP: &str = "dns:
  enable: true
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  nameserver: [127.0.0.1:1]
profile:
  store-fake-ip: true
rules:
  - MATCH,DIRECT
";

fn fake_ip_of(runtime: &concord_tunnel::Runtime, host: &str) -> std::net::IpAddr {
    let (_, pool) = runtime.dns.fake_ip_pools().next().unwrap();
    pool.lookup(host).unwrap()
}

fn fake_host_of(runtime: &concord_tunnel::Runtime, ip: std::net::IpAddr) -> Option<String> {
    let (_, pool) = runtime.dns.fake_ip_pools().next().unwrap();
    pool.look_back(ip)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fake_ip_the_replaced_resolver_hands_out_is_not_given_to_another_name() {
    let (engine, _, _home) = running(STORED_FAKE_IP).await;
    let old = engine.runtime().unwrap();
    engine.setup(setup_request()).await.unwrap();
    let new = engine.runtime().unwrap();

    let late = fake_ip_of(&old, "late.example");
    let next = fake_ip_of(&new, "next.example");

    assert_ne!(late, next);
    assert_eq!(fake_host_of(&new, late).as_deref(), Some("late.example"));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_left_and_taken_again_before_an_apply_keeps_its_pool() {
    let (engine, _, home) = running(MEMORY_FAKE_IP).await;
    let old = engine.runtime().unwrap();
    let other = tempfile::tempdir().unwrap();
    for dir in [&other, &home] {
        let path = dir.path().to_str().unwrap();
        engine.init_async(path, 0).await.unwrap();
    }
    engine.setup(setup_request()).await.unwrap();
    let new = engine.runtime().unwrap();

    let late = fake_ip_of(&old, "late.example");

    assert_eq!(fake_host_of(&new, late).as_deref(), Some("late.example"));
    engine.shutdown().await;
}

async fn written(file: std::path::PathBuf) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !file.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{} was not written", file.display()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fake_ips_carried_into_another_home_are_written_there_whole() {
    let (engine, port, home) = running(STORED_FAKE_IP).await;
    let carried = fake_ip_of(&engine.runtime().unwrap(), "carried.example");
    let other = tempfile::tempdir().unwrap();
    std::fs::write(
        other.path().join("config.yaml"),
        format!("mixed-port: {port}\n{STORED_FAKE_IP}"),
    )
    .unwrap();
    let other_path = other.path().to_str().unwrap().to_string();
    engine.init_async(&other_path, 0).await.unwrap();
    engine.setup(setup_request()).await.unwrap();
    written(home.path().join("fake-ip.cache")).await;
    engine.shutdown().await;
    written(other.path().join("fake-ip.cache")).await;

    let restarted = bare_engine();
    restarted.init_async(&other_path, 0).await.unwrap();
    restarted.setup(setup_request()).await.unwrap();

    let found = fake_host_of(&restarted.runtime().unwrap(), carried);
    assert_eq!(found.as_deref(), Some("carried.example"));
    restarted.shutdown().await;
}

const MEMORY_FAKE_IP: &str = "dns:
  enable: true
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  nameserver: [127.0.0.1:1]
rules:
  - MATCH,DIRECT
";

async fn reapply(engine: &Arc<Engine>, home: &std::path::Path, config: &str) {
    std::fs::write(home.join("config.yaml"), config).unwrap();
    engine.setup(setup_request()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resolver_of_another_home_shares_no_pool() {
    let (engine, _, _home) = running(MEMORY_FAKE_IP).await;
    let old = engine.runtime().unwrap();
    fake_ip_of(&old, "carried.example");
    let other = tempfile::tempdir().unwrap();
    let path = other.path().to_str().unwrap();
    engine.init_async(path, 0).await.unwrap();
    reapply(&engine, other.path(), MEMORY_FAKE_IP).await;
    let new = engine.runtime().unwrap();

    let late = fake_ip_of(&old, "late.example");

    assert_eq!(fake_host_of(&new, late), None);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_shares_the_pool_however_an_earlier_home_stored_it() {
    let (engine, _, _home) = running(STORED_FAKE_IP).await;
    let other = tempfile::tempdir().unwrap();
    let path = other.path().to_str().unwrap();
    engine.init_async(path, 0).await.unwrap();
    reapply(&engine, other.path(), MEMORY_FAKE_IP).await;
    let old = engine.runtime().unwrap();
    reapply(&engine, other.path(), MEMORY_FAKE_IP).await;
    let new = engine.runtime().unwrap();

    let late = fake_ip_of(&old, "late.example");

    assert_eq!(fake_host_of(&new, late).as_deref(), Some("late.example"));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_family_switched_back_on_reads_its_own_file() {
    let config = |ipv6: bool| {
        format!(
            "ipv6: true
dns:
  enable: true
  ipv6: {ipv6}
  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  fake-ip-range6: fdfe:dcba:9876::1/64
  nameserver: [127.0.0.1:1]
profile:
  store-fake-ip: true
rules:
  - MATCH,DIRECT
"
        )
    };
    let pool = |runtime: &concord_tunnel::Runtime, family: usize, host: Option<&str>| {
        let (_, pool) = runtime.dns.fake_ip_pools().nth(family).unwrap();
        host.map(|host| pool.lookup(host).unwrap())
    };
    let (engine, _, home) = running(&config(true)).await;
    let both = engine.runtime().unwrap();
    pool(&both, 0, Some("four.example"));
    let six = pool(&both, 1, Some("six.example")).unwrap();
    let (_, six_pool) = both.dns.fake_ip_pools().nth(1).unwrap();
    for n in 0..60_000 {
        six_pool.lookup(&format!("filler{n}.example")).unwrap();
    }
    reapply(&engine, home.path(), &config(false)).await;
    assert!(home.path().join("fake-ip6.cache").exists());

    reapply(&engine, home.path(), &config(true)).await;

    let again = engine.runtime().unwrap();
    let (_, restored) = again.dns.fake_ip_pools().nth(1).unwrap();
    assert_eq!(restored.look_back(six).as_deref(), Some("six.example"));
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pool_handed_none_of_the_old_mappings_reads_its_file() {
    let elsewhere = MEMORY_FAKE_IP.replace("198.18.0.1/16", "10.99.0.1/16");
    let (engine, _, home) = running(STORED_FAKE_IP).await;
    let stored = fake_ip_of(&engine.runtime().unwrap(), "stored.example");
    reapply(&engine, home.path(), &elsewhere).await;
    written(home.path().join("fake-ip.cache")).await;
    fake_ip_of(&engine.runtime().unwrap(), "elsewhere.example");

    reapply(&engine, home.path(), STORED_FAKE_IP).await;

    let back = engine.runtime().unwrap();
    assert_eq!(
        fake_host_of(&back, stored).as_deref(),
        Some("stored.example")
    );
    engine.shutdown().await;
}

fn dual_stack_listening(listen: &str, ipv6: bool, store: bool) -> String {
    let listen = if listen.is_empty() {
        String::new()
    } else {
        format!("  listen: {listen}\n")
    };
    format!(
        "ipv6: true
dns:
  enable: true
  ipv6: {ipv6}
{listen}  enhanced-mode: fake-ip
  fake-ip-range: 198.18.0.1/16
  fake-ip-range6: fdfe:dcba:9876::1/64
  nameserver: [127.0.0.1:1]
profile:
  store-fake-ip: {store}
rules:
  - MATCH,DIRECT
"
    )
}

/// Asks the DNS listener at `port` for a new name each time until `done`, and returns each
/// fake address it was given, of the IPv6 family or the IPv4 one.
#[expect(clippy::disallowed_methods, reason = "loopback test UDP client")]
async fn fake_ips_until(
    port: u16,
    done: Arc<std::sync::atomic::AtomicBool>,
    ipv6: bool,
) -> Vec<(String, std::net::IpAddr)> {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut answered = Vec::new();
    let mut buf = [0u8; 512];
    let mut n = 0u32;
    while !done.load(Ordering::SeqCst) {
        n += 1;
        let name = format!("n{n}.example.com");
        let mut query = (n as u16).to_be_bytes().to_vec();
        query.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.') {
            query.push(u8::try_from(label.len()).unwrap());
            query.extend_from_slice(label.as_bytes());
        }
        query.extend_from_slice(&[0, 0, if ipv6 { 28 } else { 1 }, 0, 1]);
        socket.send_to(&query, ("127.0.0.1", port)).await.unwrap();
        let received = tokio::time::timeout(Duration::from_millis(100), socket.recv_from(&mut buf));
        let Ok(Ok((len, _))) = received.await else {
            continue;
        };
        if buf[..2] != (n as u16).to_be_bytes() {
            continue;
        }
        if let Some(ip) = fake_ip_in(&buf[..len], ipv6) {
            answered.push((name, ip));
        }
    }
    answered
}

fn fake_ip_in(answer: &[u8], ipv6: bool) -> Option<std::net::IpAddr> {
    if answer.get(7) != Some(&1) {
        return None;
    }
    let ip = if ipv6 {
        <[u8; 16]>::try_from(&answer[answer.len() - 16..]).map(std::net::IpAddr::from)
    } else {
        <[u8; 4]>::try_from(&answer[answer.len() - 4..]).map(std::net::IpAddr::from)
    }
    .ok()?;
    let prefix = if ipv6 { "fdfe:" } else { "198.18." };
    ip.to_string().starts_with(prefix).then_some(ip)
}

/// One query that is answered before anything is replaced.
#[expect(clippy::disallowed_methods, reason = "loopback test UDP client")]
async fn fake_ip_once(port: u16, name: &str, ipv6: bool) -> std::net::IpAddr {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut query = vec![0xbe, 0xef, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(u8::try_from(label.len()).unwrap());
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, if ipv6 { 28 } else { 1 }, 0, 1]);
    socket.send_to(&query, ("127.0.0.1", port)).await.unwrap();
    let mut buf = [0u8; 512];
    let (len, _) = tokio::time::timeout(Duration::from_secs(5), socket.recv_from(&mut buf))
        .await
        .expect("the DNS listener did not answer")
        .unwrap();
    assert_eq!(buf[..2], [0xbe, 0xef]);
    fake_ip_in(&buf[..len], ipv6).expect("a fake address")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_query_the_replaced_dns_takes_has_its_address_in_the_last_snapshot() {
    let (port, moved) = (port_to_bind_later(), port_to_bind_later());
    let at = |port: u16| format!("127.0.0.1:{port}");
    let scenarios = [
        (
            "v6 off, listener kept",
            dual_stack_listening(&at(port), false, true),
            false,
            true,
        ),
        (
            "v6 off, listener moved",
            dual_stack_listening(&at(moved), false, true),
            false,
            true,
        ),
        (
            "v6 off, listener closed",
            dual_stack_listening("", false, true),
            false,
            true,
        ),
        (
            "store off, v6 off",
            dual_stack_listening(&at(port), false, false),
            false,
            true,
        ),
        (
            "dns off",
            "rules:\n  - MATCH,DIRECT\n".to_string(),
            false,
            true,
        ),
        (
            "another home and back",
            dual_stack_listening(&at(port), false, true),
            true,
            true,
        ),
        (
            "v6 only, v4 dropped",
            dual_stack_listening(&at(port), true, true)
                .replace("fake-ip-range: 198.18.0.1/16", "fake-ip-range: \"\""),
            false,
            false,
        ),
    ];
    for (label, replacement, elsewhere, ipv6) in scenarios {
        let both = dual_stack_listening(&at(port), true, true);
        let (engine, _, home) = running(&both).await;
        let before = engine.runtime().unwrap();
        let (file, pool) = before.dns.fake_ip_pools().nth(usize::from(ipv6)).unwrap();
        for n in 0..60_000 {
            pool.lookup(&format!("filler{n}.example.com")).unwrap();
        }
        let network = pool.network();
        let settled = fake_ip_once(port, "settled.example.com", ipv6).await;
        let done = Arc::new(AtomicBool::new(false));
        let asking = tokio::spawn(fake_ips_until(port, done.clone(), ipv6));
        tokio::time::sleep(Duration::from_millis(100)).await;
        let other = tempfile::tempdir().unwrap();
        if elsewhere {
            engine
                .init_async(other.path().to_str().unwrap(), 0)
                .await
                .unwrap();
            reapply(&engine, other.path(), &replacement).await;
            engine
                .init_async(home.path().to_str().unwrap(), 0)
                .await
                .unwrap();
        } else {
            reapply(&engine, home.path(), &replacement).await;
        }
        done.store(true, Ordering::SeqCst);
        let answered = asking.await.unwrap();
        let written = concord_dns::FakeIpPool::with_size(network, 1 << 16).unwrap();
        assert!(
            written.restore(&std::fs::read(home.path().join(file)).unwrap()),
            "{label}: {file} was not written"
        );
        assert_eq!(
            written.look_back(settled).as_deref(),
            Some("settled.example.com"),
            "{label}: {file} lacks an address answered before the switch"
        );

        reapply(&engine, home.path(), &both).await;

        let back = engine.runtime().unwrap();
        let (_, pool) = back.dns.fake_ip_pools().nth(usize::from(ipv6)).unwrap();
        assert_eq!(
            pool.look_back(settled).as_deref(),
            Some("settled.example.com"),
            "{label}: {settled}"
        );
        assert!(!answered.is_empty(), "{label}: nothing was answered");
        // Queries go one at a time, so only the last can still have been in flight on the old
        // config when the switch took place and be answered after its final snapshot.
        for (name, ip) in &answered[..answered.len() - 1] {
            let found = pool.look_back(*ip);
            assert_eq!(found.as_deref(), Some(name.as_str()), "{label}: {ip}");
        }
        engine.shutdown().await;
    }
}

/// Returns once the proxy listener at `port` picks `method` of the two, no login (0) or a login
/// (2), offered to a client.
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn until_listener_picks(port: u16, method: u8) {
    let picked = async {
        loop {
            if let Ok(mut client) = TcpStream::connect(("127.0.0.1", port)).await {
                client.write_all(&[5, 2, 0, 2]).await.unwrap();
                let mut chosen = [0u8; 2];
                if client.read_exact(&mut chosen).await.is_ok() && chosen == [5, method] {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), picked)
        .await
        .unwrap_or_else(|_| panic!("the listener never picked method {method}"));
}

/// Applies `config` while the TUN slot is held. The listeners are handed over before
/// `reconcile_tun` waits on that slot, and the commit's disk work comes after it, so until the
/// slot is let go a listener can have switched while nothing has been written.
async fn reapply_held_at_tun<'a>(
    engine: &'a Arc<Engine>,
    home: &std::path::Path,
    config: String,
) -> (
    tokio::sync::MutexGuard<'a, super::tun::TunSlot>,
    tokio::task::JoinHandle<()>,
) {
    let held = engine.tun.lock().await;
    let reapplying = tokio::spawn({
        let engine = engine.clone();
        let home = home.to_path_buf();
        async move { reapply(&engine, &home, &config).await }
    });
    (held, reapplying)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listener_takes_a_tightened_login_before_the_mitm_index_is_written() {
    let modules = |listed: usize| {
        let scripts: String = (0..listed)
            .map(|n| {
                let pad = "x".repeat(1000);
                format!("S{n} = type=generic, script-path=http://127.0.0.1:1/{n}.js?{pad}\\n")
            })
            .collect();
        format!(
            "mitm:\n  enable: true\n  modules:\n    - name: m\n      text: \"[Script]\\n{scripts}\"\n"
        )
    };
    let (engine, port, home) =
        running(&format!("{}rules:\n  - MATCH,DIRECT\n", modules(400))).await;
    let index = home.path().join("mitm/module-resources.json");
    let before = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&index)
                && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
                && json["urls"]
                    .as_object()
                    .is_some_and(|urls| urls.len() == 400)
            {
                return text.len() as u64;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the index was written");
    let tightened = format!(
        "mixed-port: {port}\nauthentication: [\"user:pass\"]\n{}rules:\n  - MATCH,DIRECT\n",
        modules(399)
    );
    let (held, reapplying) = reapply_held_at_tun(&engine, home.path(), tightened).await;

    until_listener_picks(port, 2).await;
    assert_eq!(
        std::fs::metadata(&index).unwrap().len(),
        before,
        "the index was written before the listener took the login"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(20), reapplying)
        .await
        .unwrap()
        .unwrap();
    let written = std::fs::read_to_string(&index).unwrap();
    assert!((written.len() as u64) < before);
    let json: serde_json::Value = serde_json::from_str(&written).unwrap();
    assert_eq!(json["urls"].as_object().map(|urls| urls.len()), Some(399));
    engine.shutdown().await;
}

#[derive(Default)]
struct Picks(std::sync::Mutex<Vec<(u64, Origin, String)>>);

impl concord_common::EventSink for Picks {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::State(state) = event {
            let what = match state.change {
                concord_common::Change::Applied => "applied".to_string(),
                concord_common::Change::Selected { group, proxy } => format!("{group}={proxy}"),
                _ => return,
            };
            concord_common::sync::lock(&self.0).push((state.seq, state.origin, what));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selection_change_of_a_config_taken_over_is_not_reported_after_the_one_that_took_over() {
    use concord_group::SelectionStore;

    let picks = Arc::new(Picks::default());
    let engine = Engine::new(EngineConfig {
        sink: picks.clone(),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let groups = "proxy-groups:\n  - {name: G, type: select, proxies: [DIRECT, REJECT]}\n";
    let (engine, port, home) = running_as(engine, groups).await;
    let old = engine.outbounds().unwrap();
    reapply(
        &engine,
        home.path(),
        &format!("mixed-port: {port}\n{groups}rules:\n  - MATCH,G\n"),
    )
    .await;
    let current = engine.outbounds().unwrap();
    assert!(!Arc::ptr_eq(&old, &current));

    let report = |outbounds: &Arc<concord_group::Outbounds>| {
        let store = Arc::new(SelectionStore::new());
        store.set("G", "REJECT");
        store.revoke(&Arc::from("G"));
        let stop = CancellationToken::new();
        let task = tokio::spawn(super::proxies::report_selection_changes(
            store,
            outbounds.clone(),
            engine.shared.tunnel.clone(),
            engine.intent.clone(),
            engine.ordered_events.clone(),
            stop.clone(),
        ));
        (task, stop)
    };
    // The token of the config taken over is cancelled late, after its saver has been handed over.
    let (stale, _held) = report(&old);
    tokio::time::timeout(Duration::from_secs(10), stale)
        .await
        .expect("the change of a config taken over was not dropped")
        .unwrap();
    let (live, stop) = report(&current);
    tokio::time::timeout(Duration::from_secs(10), async {
        while !concord_common::sync::lock(&picks.0)
            .iter()
            .any(|(_, origin, what)| *origin == Origin::Core && what == "G=")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the change of the config in force was reported");
    stop.cancel();
    live.await.unwrap();

    let seen = concord_common::sync::lock(&picks.0).clone();
    let applied = seen
        .iter()
        .rev()
        .find(|(_, _, what)| what == "applied")
        .unwrap()
        .0;
    let cores: Vec<_> = seen
        .iter()
        .filter(|(_, origin, _)| *origin == Origin::Core)
        .collect();
    assert_eq!(cores.len(), 1, "{seen:?}");
    assert!(cores[0].0 > applied, "{seen:?}");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_listener_takes_the_new_config_before_the_old_saver_has_written() {
    let guarded = format!("authentication: [\"user:pass\"]\n{STORED_FAKE_IP}");
    let (engine, port, home) = running(&guarded).await;
    let runtime = engine.runtime().unwrap();
    let (_, pool) = runtime.dns.fake_ip_pools().next().unwrap();
    for n in 0..60_000 {
        pool.lookup(&format!("filler{n}.example.com")).unwrap();
    }
    let cache = home.path().join("fake-ip.cache");
    let before = std::fs::metadata(&cache).ok().map(|meta| meta.len());
    let (held, reapplying) = reapply_held_at_tun(
        &engine,
        home.path(),
        format!("mixed-port: {port}\n{STORED_FAKE_IP}"),
    )
    .await;

    until_listener_picks(port, 0).await;
    let stored = |cache: &std::path::Path| std::fs::metadata(cache).ok().map(|meta| meta.len());
    assert_eq!(
        stored(&cache),
        before,
        "the old saver wrote before the listener dropped the login"
    );
    drop(held);
    tokio::time::timeout(Duration::from_secs(20), reapplying)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(stored(&cache), before, "the old saver did not write");
    engine.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_apply_still_reading_its_file_holds_up_no_shutdown() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let fifo = home.path().join("profile.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let apply = tokio::spawn({
        let engine = engine.clone();
        let source = ProfileSource::Whole {
            path: fifo.to_str().unwrap().to_string(),
        };
        async move {
            engine
                .setup(SetupRequest {
                    source,
                    ..setup_request()
                })
                .await
        }
    });
    // Opening the write end returns once the apply has opened the read end.
    let writer =
        tokio::task::spawn_blocking(move || std::fs::OpenOptions::new().write(true).open(fifo))
            .await
            .unwrap()
            .unwrap();

    let stopped = tokio::time::timeout(Duration::from_secs(10), engine.shutdown()).await;
    drop(writer);

    stopped.expect("the shutdown waited for the apply's file");
    let refused = apply.await.unwrap();
    assert!(refused.is_err(), "{refused:?}");
}

fn vmess_listeners(name: &str, extra: &str) -> String {
    format!(
        "listeners:
  - name: {name}
    type: vmess
    listen: 127.0.0.1
    port: 1
    users:
      - uuid: b831381d-6324-4d53-ad4f-8cda48b30811
        alterId: 0
{extra}"
    )
}

async fn replays_of(
    engine: &Engine,
    keep: concord_proxy::server::Keep,
) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
    engine.state.lock().await.as_ref()?.carried.replays(&keep)
}

#[tokio::test]
async fn a_listeners_replays_last_as_long_as_the_config_names_it() {
    let engine = bare_engine();
    let home = tempfile::tempdir().unwrap();
    let path = home.path().to_str().unwrap();
    engine.init_async(path, 0).await.unwrap();
    let replays = |name: &str| replays_of(&engine, concord_proxy::server::Keep::Named(name.into()));
    let unreadable = "    certificate: missing.crt\n    private-key: missing.key\n";

    reapply(&engine, home.path(), &vmess_listeners("first", "")).await;
    let kept = replays("first").await.unwrap();
    reapply(&engine, home.path(), &vmess_listeners("first", unreadable)).await;
    reapply(&engine, home.path(), &vmess_listeners("first", "")).await;
    assert!(Arc::ptr_eq(&replays("first").await.unwrap(), &kept));

    let unread = vmess_listeners("first", "").replace("type: vmess", "type: sudoku");
    reapply(&engine, home.path(), &unread).await;
    assert!(Arc::ptr_eq(&replays("first").await.unwrap(), &kept));

    reapply(&engine, home.path(), &vmess_listeners("second", "")).await;
    assert!(replays("first").await.is_none());
    reapply(&engine, home.path(), &vmess_listeners("first", "")).await;
    assert!(!Arc::ptr_eq(&replays("first").await.unwrap(), &kept));

    let default = || {
        replays_of(
            &engine,
            concord_proxy::server::Keep::Default("vmess-config"),
        )
    };
    let url = "vmess-config: vmess://1:b831381d-6324-4d53-ad4f-8cda48b30811@127.0.0.1:1\n";
    reapply(&engine, home.path(), url).await;
    let kept = default().await.unwrap();
    reapply(&engine, home.path(), "vmess-config: vmess://1:u@nowhere\n").await;
    assert!(Arc::ptr_eq(&default().await.unwrap(), &kept));
    reapply(&engine, home.path(), "vmess-config: ''\n").await;
    assert!(default().await.is_none());
    engine.shutdown().await;
}

/// The certificate a QUIC listener on `port` presents, whatever it is signed by.
async fn quic_certificate(port: u16) -> Vec<u8> {
    #[derive(Debug)]
    struct AnyCertificate;

    impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
        fn verify_server_cert(
            &self,
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &[rustls::pki_types::CertificateDer<'_>],
            _: &rustls::pki_types::ServerName<'_>,
            _: &[u8],
            _: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _: &[u8],
            _: &rustls::pki_types::CertificateDer<'_>,
            _: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    let mut crypto = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(AnyCertificate))
    .with_no_client_auth();
    crypto.alpn_protocols = vec![b"h3".to_vec()];
    let mut endpoint = quinn::Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
    endpoint.set_default_client_config(quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(crypto).unwrap(),
    )));
    let connecting = endpoint
        .connect(SocketAddr::from(([127, 0, 0, 1], port)), "localhost")
        .unwrap();
    let conn = tokio::time::timeout(Duration::from_secs(10), connecting)
        .await
        .expect("the QUIC handshake timed out")
        .expect("the QUIC handshake failed");
    let certificates = conn
        .peer_identity()
        .unwrap()
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .unwrap();
    conn.close(0u32.into(), b"");
    certificates[0].to_vec()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_listener_keeps_its_certificate_across_reloads_but_not_into_the_next_lifetime() {
    let tuic = |port: u16| {
        format!(
            "listeners:\n  - name: t\n    type: tuic\n    listen: 127.0.0.1\n    port: {port}\n    \
             users:\n      b831381d-6324-4d53-ad4f-8cda48b30811: pw\nrules:\n  - MATCH,DIRECT\n"
        )
    };
    let engine = bare_engine();
    let first = tempfile::tempdir().unwrap();
    let port = concord_test_support::port_to_bind_later();
    engine
        .init_async(first.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    reapply(&engine, first.path(), &tuic(port)).await;
    engine.start_listeners().await;
    let served = quic_certificate(port).await;
    reapply(
        &engine,
        first.path(),
        &format!("mode: direct\n{}", tuic(port)),
    )
    .await;
    assert_eq!(
        quic_certificate(port).await,
        served,
        "a reload changed the listener's certificate"
    );

    engine.shutdown().await;
    let second = tempfile::tempdir().unwrap();
    let port = concord_test_support::port_to_bind_later();
    engine
        .init_async(second.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    reapply(&engine, second.path(), &tuic(port)).await;
    engine.start_listeners().await;
    assert_ne!(
        quic_certificate(port).await,
        served,
        "the next lifetime took the certificate of the one before"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn a_delay_test_before_any_config_names_the_url_it_would_have_tested() {
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(concord_common::NullSink),
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::new()),
    });
    let result = engine
        .prepare_delay("  ", Default::default(), 0)
        .run(&concord_group::DelayTarget::Named, "n")
        .await;
    assert_eq!(
        (result.url.as_str(), result.value),
        (concord_group::DEFAULT_TEST_URL, -2)
    );
}

/// A directory where the module index belongs makes every write of it fail.
pub(super) fn block_index(index: &std::path::Path) -> std::path::PathBuf {
    let aside = index.with_extension("aside");
    std::fs::rename(index, &aside).unwrap();
    std::fs::create_dir(index).unwrap();
    aside
}

pub(super) fn unblock_index(index: &std::path::Path, aside: &std::path::Path) {
    std::fs::remove_dir(index).unwrap();
    std::fs::rename(aside, index).unwrap();
}

#[tokio::test]
async fn a_rule_set_of_undeclared_behavior_serves_as_an_ip_list() {
    let (engine, _, home) = running(
        "sniffer:\n  enable: true\n  sniff: {HTTP: {}}\n  skip-dst-address: ['rule-set:any']\n\
         rule-providers:\n  any: {type: file, path: any.list}\n\
         rules:\n  - MATCH,DIRECT\n",
    )
    .await;
    let view = || engine.providers().get("any").unwrap();
    assert_eq!((view().behavior, view().format), ("", ""));
    std::fs::write(home.path().join("any.list"), "10.0.0.0/8\n").unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while (view().behavior, view().format, view().count) != ("ipcidr", "text", 1) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the file is read as ipcidr");
}

#[tokio::test]
async fn inspecting_a_rule_set_names_its_type_and_compiles_nothing() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let rules = home.path().join("providers/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("ips"), "10.0.0.0/8\n").unwrap();
    let info = engine.inspect_rule_set("ips", "").await.unwrap();
    assert_eq!((info.behavior, info.format), ("ipcidr", "text"));
    assert!(!rules.join("ips.mrs").exists());
    assert!(engine.inspect_rule_set("../ips", "").await.is_err());
}

#[tokio::test]
async fn provider_definition_follows_the_live_winner_and_its_published_content() {
    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    let config = "proxies: [{name: same, type: direct}]
proxy-providers:
  p:
    type: file
    path: p.yaml
    override: {proxy-name: [{pattern: '^n-.+$', target: same}]}
proxy-groups: [{name: g, type: select, use: [p]}]
";
    let body = "proxies:
  - {name: n-a, type: zerotier}
  - {name: n-b, type: socks5, server: 192.0.2.1, port: 1080}
";
    let file = home.path().join("p.yaml");
    std::fs::write(home.path().join("config.yaml"), config).unwrap();
    std::fs::write(&file, body).unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup(setup_request()).await.unwrap();
    let out = engine.outbounds().unwrap();
    let provider = out.provider("p").unwrap();
    provider.initial().await.unwrap();
    let winner = out.node("same").unwrap();
    assert_eq!(winner.provider().map(AsRef::as_ref), Some("p"));
    let definition = || engine.proxy_definition("same".into());
    assert_eq!(definition().await.unwrap().unwrap()["server"], "192.0.2.1");
    let changed = body.replace("192.0.2.1", "192.0.2.2");
    std::fs::write(&file, &changed).unwrap();
    assert!(definition().await.unwrap().is_none());
    provider.side_load(changed.into_bytes()).await.unwrap();
    assert_eq!(definition().await.unwrap().unwrap()["server"], "192.0.2.2");
    std::fs::remove_file(file).unwrap();
    assert!(definition().await.unwrap().is_none());
    engine.shutdown().await;
}

#[test]
fn memory_stats_take_metrics_from_the_owner() {
    let owner = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tasks = Tasks::new(
        Default::default(),
        Default::default(),
        owner.handle().clone(),
    );
    let caller = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let _enter = caller.enter();
    assert_eq!(tasks.metrics().num_workers(), 2);
}

#[tokio::test]
async fn memory_stats_require_a_live_initialized_engine() {
    let engine = bare_engine();
    assert!(engine.extended_memory_stats(true).await.is_none());
    let home = tempfile::tempdir().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let guard = engine.tun.lock().await;
    let stats = engine.extended_memory_stats(true).await.unwrap();
    assert!(stats.detail.unwrap().tun.is_none());
    let detail = stats.detail.unwrap();
    assert!(detail.dns.is_none());
    assert!(detail.geo.is_none());
    assert!(detail.providers.is_none());
    assert!(stats.program_estimated_bytes.is_none());
    assert!(stats.main_table_bytes.is_none());
    drop(guard);
    engine.shutdown().await;
    assert!(engine.extended_memory_stats(true).await.is_none());
}

#[tokio::test]
async fn memory_stats_follow_the_live_tun_generation() {
    use super::commit_tests::until;
    use concord_tun::testing::{FakeDevice, fake_device, start_fake, start_fake_device};
    use concord_tun::{Device, TunOptions};
    use std::io;
    use std::task::{Context, Poll};

    struct TestDevice(FakeDevice);
    impl Device for TestDevice {
        fn poll_recv(&self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
            match self.0.poll_recv(cx, buf) {
                Poll::Ready(Ok(1)) => Poll::Ready(Err(io::Error::other("device closed"))),
                other => other,
            }
        }
        fn poll_send(&self, cx: &mut Context<'_>, packet: &[u8]) -> Poll<io::Result<usize>> {
            self.0.poll_send(cx, packet)
        }
    }
    let engine = bare_engine();
    let home = tempfile::tempdir().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let options = TunOptions::default();
    let (device, net) = fake_device(8, 2048);
    let starting = start_fake_device(&options, Default::default(), TestDevice(device)).unwrap();
    let mut slot = engine.tun.lock().await;
    slot.admit(starting).await.unwrap();
    assert!(net.inject(&[0; 20]));
    until("TUN did not read the packet", || {
        slot.stats().is_some_and(|s| s.rx_packets == 1)
    })
    .await;
    let first = slot.stats().unwrap();
    drop(slot);
    let stats = engine.extended_memory_stats(true).await.unwrap();
    assert_eq!(stats.detail.unwrap().tun, Some(first));
    let mut slot = engine.tun.lock().await;
    assert_eq!(slot.stats(), Some(first));
    assert!(net.inject(&[0]));
    until("ended TUN is still reported", || slot.stats().is_none()).await;
    slot.close().await;
    assert!(slot.stats().is_none());
    slot.admit(start_fake(&options, Default::default()).unwrap())
        .await
        .unwrap();
    assert_eq!(slot.stats().unwrap().rx_packets, 0);
    slot.close().await;
    drop(slot);
    engine.shutdown().await;
}
