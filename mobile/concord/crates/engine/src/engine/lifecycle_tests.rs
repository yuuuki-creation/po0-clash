#![allow(
    clippy::disallowed_methods,
    reason = "clients knocking on the core's ports from outside"
)]

//! What runs in each phase of the core's life: a config applied, the core started, stopped and
//! started again. Only what takes traffic in is the run's: the listeners open with
//! `engine.start` and close with `engine.stop`. `dns.listen` goes with the applied config, as
//! do health checks and provider updates, and a stop leaves established connections alone.
//! A task that comes up with `engine.start` and outlives `engine.stop` fails here.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use concord_common::CoreOptions;
use concord_common::intercept::{FlowName, InterceptFlow, Offer};
use concord_test_support::{port_to_bind_later, tcp_echo};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{sleep, timeout};

use super::mesh_tests::nameserver;
use super::tests::{bare_engine, running, socks};
#[cfg(feature = "script")]
use super::tests::{block_index, unblock_index};
use super::*;

const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
struct Ports {
    mixed: u16,
    dns: u16,
}

/// What the config's own background work has fetched so far.
struct Fetched {
    checks: Arc<AtomicUsize>,
    provider: Arc<AtomicUsize>,
}

impl Fetched {
    async fn goes_on(counter: &AtomicUsize) -> bool {
        let before = counter.load(Ordering::SeqCst);
        timeout(PATIENCE, async {
            while counter.load(Ordering::SeqCst) == before {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    }

    async fn assert_goes_on(&self, phase: &str) {
        assert!(
            Self::goes_on(&self.checks).await,
            "health checks paused: {phase}"
        );
        assert!(
            Self::goes_on(&self.provider).await,
            "provider updates paused: {phase}"
        );
    }
}

/// An HTTP origin that answers every request with `body` and counts them.
async fn counting_origin(body: &'static str) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let counted = counted.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0; 1024];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
            });
        }
    });
    (addr, count)
}

#[derive(Debug, PartialEq)]
struct Listening {
    mixed: bool,
    dns: bool,
}

impl Listening {
    const ALL: Listening = Listening {
        mixed: true,
        dns: true,
    };
    const NONE: Listening = Listening {
        mixed: false,
        dns: false,
    };
    const DNS_ONLY: Listening = Listening {
        mixed: false,
        dns: true,
    };
}

/// An initialized engine whose `config.yaml` opens a mixed port and `dns.listen`, health-checks a
/// url-test group and updates a proxy provider every second.
async fn engine_with_every_service() -> (Arc<Engine>, Ports, Fetched, tempfile::TempDir) {
    let (check_url, checks) = counting_origin("ok").await;
    let (provider_url, provider) =
        counting_origin("proxies:\n  - {name: n, type: socks5, server: 127.0.0.1, port: 1}\n")
            .await;
    let ports = Ports {
        mixed: port_to_bind_later(),
        dns: port_to_bind_later(),
    };
    let home = tempfile::tempdir().unwrap();
    let config = format!(
        "mixed-port: {}\n\
         dns:\n  enable: true\n  listen: 127.0.0.1:{}\n  nameserver:\n    - 127.0.0.1:1\n\
         proxy-providers:\n  p: {{type: http, url: 'http://{provider_url}/p.yaml', path: ./p.yaml, interval: 1}}\n\
         proxy-groups:\n  - {{name: g, type: url-test, proxies: [DIRECT], url: 'http://{check_url}/', interval: 1, lazy: false}}\n\
         rules:\n  - MATCH,DIRECT\n",
        ports.mixed, ports.dns
    );
    std::fs::write(home.path().join("config.yaml"), config).unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let fetched = Fetched { checks, provider };
    (engine, ports, fetched, home)
}

async fn apply(engine: &Arc<Engine>) {
    let request = SetupRequest {
        source: crate::ProfileSource::Working,
        selected: BTreeMap::new(),
        options: CoreOptions::default(),
    };
    timeout(PATIENCE, engine.setup(request))
        .await
        .expect("apply hung")
        .unwrap();
}

async fn accepts(port: u16) -> bool {
    matches!(
        timeout(PATIENCE, TcpStream::connect((Ipv4Addr::LOCALHOST, port))).await,
        Ok(Ok(_))
    )
}

async fn listening(ports: Ports) -> Listening {
    Listening {
        mixed: accepts(ports.mixed).await,
        dns: accepts(ports.dns).await,
    }
}

/// As [`listening`]; when a port answers while the core should not listen, prints that at once,
/// then, within a few seconds and as far as it gets, the sockets `lsof` finds on the ports in any
/// process and the listeners and DNS server the engine says it runs. They are taken after the
/// connect, so a pid is a lead to whose listener answered, not proof. (A test process gets no TCP
/// lines from macOS `netstat`.)
async fn listening_checked(engine: &Arc<Engine>, ports: Ports) -> Listening {
    let seen = listening(ports).await;
    if seen != Listening::NONE {
        eprintln!(
            "a port answered while the core should not listen: pid={} seen={seen:?} mixed={} dns={}",
            std::process::id(),
            ports.mixed,
            ports.dns,
        );
        let gathered = timeout(Duration::from_secs(5), async {
            let sockets = tokio::process::Command::new("/usr/sbin/lsof")
                .arg("-nP")
                .arg(format!("-iTCP:{}", ports.mixed))
                .arg(format!("-iTCP:{}", ports.dns))
                .kill_on_drop(true)
                .output()
                .await
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .unwrap_or_else(|err| format!("lsof: {err}"));
            eprintln!("{sockets}");
            let bound = engine.listeners.bound().await;
            let dns = engine
                .dns_server
                .lock()
                .await
                .as_ref()
                .map(|server| server.address().to_string());
            eprintln!(
                "running={} engine.bound={bound:?} engine.dns={dns:?}",
                engine.is_running()
            );
        })
        .await;
        if gathered.is_err() {
            eprintln!("the rest was not gathered within 5 s");
        }
    }
    seen
}

/// Returns once something besides the holders counted in `held` keeps a clone of `gate`, as a
/// task waiting in `lock_owned` does.
pub(super) async fn wait_for_clone<T>(
    gate: &Arc<tokio::sync::Mutex<T>>,
    held: usize,
) -> Result<(), tokio::time::error::Elapsed> {
    timeout(PATIENCE, async {
        while Arc::strong_count(gate) == held {
            tokio::task::yield_now().await;
        }
    })
    .await
}

/// The engine's task count once it has held still for a while, so a task that only answers a
/// knock or frees memory after an apply is not counted.
async fn settled_tasks(engine: &Engine) -> usize {
    let settle = async {
        let (mut last, mut still) = (engine.tasks.len(), 0);
        loop {
            sleep(Duration::from_millis(20)).await;
            let now = engine.tasks.len();
            if now == last {
                still += 1;
                if still == 10 {
                    return now;
                }
            } else {
                (last, still) = (now, 0);
            }
        }
    };
    timeout(PATIENCE, settle)
        .await
        .expect("the engine's tasks never settled")
}

/// For a test that asserts a port is closed: it runs in a process where no other test starts a
/// child. On macOS a child in its spawn phase may keep a reference to its parent's listener for a
/// while, `FD_CLOEXEC` and `POSIX_SPAWN_CLOEXEC_DEFAULT` notwithstanding, so a listener closed
/// meanwhile may still accept and its port may not bind.
async fn alone(name: &str, test: impl Future<Output = ()>) {
    let name = format!("engine::lifecycle_tests::{name}");
    concord_test_support::in_test_process(&name, test).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_stop_ends_everything_engine_start_began() {
    alone("engine_stop_ends_everything_engine_start_began", async {
        let (engine, ports, fetched, _home) = engine_with_every_service().await;
        apply(&engine).await;
        fetched.assert_goes_on("applied, never started").await;
        let applied = settled_tasks(&engine).await;
        assert_eq!(
            listening_checked(&engine, ports).await,
            Listening::DNS_ONLY,
            "applied, never started"
        );

        timeout(PATIENCE, engine.start_listeners()).await.unwrap();
        assert_eq!(listening(ports).await, Listening::ALL, "started");
        let started = settled_tasks(&engine).await;

        timeout(PATIENCE, engine.stop_listeners()).await.unwrap();
        assert_eq!(
            listening_checked(&engine, ports).await,
            Listening::DNS_ONLY,
            "stopped"
        );
        fetched.assert_goes_on("stopped").await;
        assert_eq!(
            settled_tasks(&engine).await,
            applied,
            "a task engine.start began outlived engine.stop"
        );

        timeout(PATIENCE, engine.start_listeners()).await.unwrap();
        assert_eq!(listening(ports).await, Listening::ALL, "started again");
        assert_eq!(
            settled_tasks(&engine).await,
            started,
            "a second start ran a different set of tasks"
        );
        timeout(PATIENCE, engine.shutdown()).await.unwrap();
        assert_eq!(listening(ports).await, Listening::NONE, "shut down");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_before_the_first_apply_opens_what_the_apply_brings() {
    alone(
        "a_start_before_the_first_apply_opens_what_the_apply_brings",
        async {
            let (engine, ports, _fetched, _home) = engine_with_every_service().await;
            timeout(PATIENCE, engine.start_listeners()).await.unwrap();
            apply(&engine).await;
            assert_eq!(listening(ports).await, Listening::ALL);

            timeout(PATIENCE, engine.stop_listeners()).await.unwrap();
            assert_eq!(listening_checked(&engine, ports).await, Listening::DNS_ONLY);
            timeout(PATIENCE, engine.shutdown()).await.unwrap();
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_stop_leaves_an_established_connection_relaying() {
    let echo = tcp_echo().await;
    let (engine, port, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let (mut client, _) = socks(port, 1, echo).await;
    timeout(PATIENCE, engine.stop_listeners()).await.unwrap();
    client.write_all(b"ping").await.unwrap();
    let mut echoed = [0; 4];
    timeout(PATIENCE, client.read_exact(&mut echoed))
        .await
        .expect("the connection stopped relaying")
        .unwrap();
    assert_eq!(&echoed, b"ping");
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

async fn assert_relay_releases_runtime(config: &str, expected_chain: &[Arc<str>]) {
    async fn round_trip(client: &mut TcpStream, byte: u8) {
        client.write_u8(byte).await.unwrap();
        let echoed = timeout(PATIENCE, client.read_u8())
            .await
            .expect("the connection stopped relaying")
            .unwrap();
        assert_eq!(echoed, byte);
    }

    let (engine, port, home) = running(config).await;
    let old = Arc::downgrade(&engine.runtime().unwrap());
    let (mut client, _) = socks(port, 1, tcp_echo().await).await;
    round_trip(&mut client, 1).await;
    let source = client.local_addr().unwrap();
    assert_eq!(
        engine
            .connections()
            .iter()
            .find(|conn| conn.meta.src == source)
            .unwrap()
            .chains
            .as_ref(),
        expected_chain
    );

    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {port}\nrules:\n  - MATCH,REJECT\n"),
    )
    .unwrap();
    apply(&engine).await;
    super::commit_tests::until("the TCP relay kept the replaced runtime alive", || {
        old.upgrade().is_none()
    })
    .await;
    round_trip(&mut client, 2).await;
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_established_tcp_relay_releases_the_replaced_runtime() {
    assert_relay_releases_runtime("rules:\n  - MATCH,DIRECT\n", &["DIRECT".into()]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_smart_tcp_relay_releases_the_replaced_runtime() {
    let (check_url, _) = counting_origin("ok").await;
    let config = format!(
        "proxy-groups:\n  - {{name: g, type: smart, proxies: [DIRECT], url: 'http://{check_url}/', interval: 0}}\n\
         rules:\n  - MATCH,g\n"
    );
    assert_relay_releases_runtime(&config, &["DIRECT".into(), "g".into()]).await;
}

#[tokio::test]
async fn a_declined_flow_replays_the_prefix_and_dials_with_its_original_runtime() {
    use concord_common::BoxStream;
    use concord_common::intercept::ConnInterceptor;
    use tokio::sync::Notify;

    struct Peek(Notify);

    #[async_trait::async_trait]
    impl ConnInterceptor for Peek {
        async fn offer(
            &self,
            _: &InterceptFlow,
            mut stream: BoxStream,
            mut head: Vec<u8>,
        ) -> Offer {
            self.0.notify_one();
            head.push(stream.read_u8().await.unwrap());
            Offer::Declined {
                stream,
                head: head.into(),
            }
        }

        fn drop_quic(&self, _: &InterceptFlow) -> bool {
            false
        }
    }

    let (engine, port, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let peek = Arc::new(Peek(Notify::new()));
    engine.shared.tunnel.set_interceptor(peek.clone());
    let (mut client, _) = socks(port, 1, tcp_echo().await).await;
    timeout(PATIENCE, peek.0.notified()).await.unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {port}\nrules:\n  - MATCH,REJECT\n"),
    )
    .unwrap();
    apply(&engine).await;
    client.write_all(b"ping").await.unwrap();
    let mut echoed = [0; 4];
    timeout(PATIENCE, client.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"ping");
    engine.shutdown().await;
}

fn serve_mitm(
    engine: &Engine,
    flow: InterceptFlow,
    stream: tokio::io::DuplexStream,
    request: &'static [u8],
) -> tokio::task::JoinHandle<Offer> {
    let interceptor = engine.mitm().interceptor().unwrap();
    tokio::spawn(async move {
        match interceptor
            .offer(&flow, Box::new(stream), request.to_vec())
            .await
        {
            Offer::Serve(session) => {
                session.await;
                Offer::Taken
            }
            other => other,
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_alive_mitm_session_releases_the_replaced_runtime() {
    async fn ping(client: &mut TcpStream) {
        client
            .write_all(b"GET /ping HTTP/1.1\r\nHost: example.test\r\n\r\n")
            .await
            .unwrap();
        let mut reply = Vec::new();
        while !reply.ends_with(b"\r\n\r\npong") {
            assert_ne!(client.read_buf(&mut reply).await.unwrap(), 0, "{reply:?}");
        }
        assert!(reply.starts_with(b"HTTP/1.1 200 "));
    }

    let section = r#"mitm:
  enable: true
  hostname: [192.0.2.1]
  map-local:
    - '^http://example\.test/ping$ data-type=text data="pong"'
"#;
    let (engine, port, home) = running(&format!("{section}rules:\n  - MATCH,REJECT\n")).await;
    let old = Arc::downgrade(&engine.runtime().unwrap());
    let (mut client, _) = socks(port, 1, "192.0.2.1:80".parse().unwrap()).await;
    timeout(PATIENCE, ping(&mut client)).await.unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {port}\n{section}rules:\n  - MATCH,REJECT-DROP\n"),
    )
    .unwrap();
    apply(&engine).await;
    super::commit_tests::until("the MITM session kept the replaced runtime alive", || {
        old.upgrade().is_none()
    })
    .await;
    timeout(PATIENCE, ping(&mut client)).await.unwrap();
    engine.close_all_connections();
    let eof = timeout(PATIENCE, client.read(&mut [0])).await.unwrap();
    assert_eq!(eof.unwrap(), 0);
    engine.shutdown().await;
}

#[tokio::test]
async fn shutdown_releases_dns_udp_and_tcp_ports_before_returning() {
    alone("shutdown_releases_dns_udp_and_tcp_ports_before_returning", async {
        let port = port_to_bind_later();
        let home = tempfile::tempdir().unwrap();
        let config = format!(
            "dns:\n  enable: true\n  listen: 127.0.0.1:{port}\n  nameserver:\n    - 127.0.0.1:1\n\
             rules:\n  - MATCH,DIRECT\n"
        );
        std::fs::write(home.path().join("config.yaml"), config).unwrap();
        let engine = bare_engine();
        engine
            .init_async(home.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        apply(&engine).await;
        timeout(PATIENCE, engine.start_listeners()).await.unwrap();
        assert!(
            engine.faults.list().is_empty(),
            "{:?}",
            engine.faults.list()
        );

        timeout(PATIENCE, engine.stop_listeners()).await.unwrap();
        assert!(accepts(port).await, "a stop leaves dns.listen open");
        timeout(PATIENCE, engine.shutdown()).await.unwrap();
        let addr = (Ipv4Addr::LOCALHOST, port);
        let tcp = std::net::TcpListener::bind(addr)
            .expect("DNS TCP port must be free when shutdown returns");
        let udp = std::net::UdpSocket::bind(addr)
            .expect("DNS UDP port must be free when shutdown returns");
        drop((tcp, udp));
    })
    .await;
}

async fn first_health_check_reaches_a_node_named_through_dns_listen(
    proxy_server_nameserver: impl Fn(u16) -> String,
) {
    let node = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let node_port = node.local_addr().unwrap().port();
    let reached = Arc::new(AtomicUsize::new(0));
    let counted = reached.clone();
    tokio::spawn(async move {
        while let Ok(_connection) = node.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let upstream = nameserver().await;
    let listen = port_to_bind_later();
    let own = proxy_server_nameserver(listen);
    let home = tempfile::tempdir().unwrap();
    let config = format!(
        "dns:\n  enable: true\n  listen: 127.0.0.1:{listen}\n  nameserver:\n    - 127.0.0.1:{upstream}\n  \
         proxy-server-nameserver:\n    - {own}\n\
         proxies:\n  - {{name: n, type: socks5, server: node.test, port: {node_port}}}\n\
         proxy-groups:\n  - {{name: g, type: url-test, proxies: [n], url: 'http://check.test/', interval: 3600, lazy: false}}\n\
         rules:\n  - MATCH,g\n"
    );
    std::fs::write(home.path().join("config.yaml"), config).unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    apply(&engine).await;
    super::mesh_tests::until("the first health check dials the node", || {
        reached.load(Ordering::SeqCst) > 0
    })
    .await;
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_health_check_reaches_a_node_named_through_the_cores_own_dns_listen() {
    first_health_check_reaches_a_node_named_through_dns_listen(|port| format!("127.0.0.1:{port}"))
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_health_check_reaches_a_node_named_through_a_udp_url_to_dns_listen() {
    first_health_check_reaches_a_node_named_through_dns_listen(|port| {
        format!("udp://127.0.0.1:{port}")
    })
    .await;
}

#[tokio::test]
async fn invalid_mitm_limits_reject_apply_without_mutating_active_mitm_or_modules() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountApplied(AtomicUsize);
    impl concord_common::EventSink for CountApplied {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: concord_common::CoreEvent) {
            if matches!(
                event,
                concord_common::CoreEvent::State(concord_common::StateChange {
                    change: concord_common::Change::Applied,
                    ..
                })
            ) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
    }

    let applied_events = Arc::new(CountApplied(AtomicUsize::new(0)));
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::default()),
        sink: applied_events.clone(),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.set_profile_controller(true);

    let good_cfg = "\
mixed-port: 0
mitm:
  enable: true
  hostname:
    - example.test
  map-local:
    - '^http://example\\.test/ping$ data-type=text data=\"pong\"'
  modules:
    - name: mod-a
      text: \"[MITM]\\nhostname = %APPEND% a.test\\n\"
rules:
  - MATCH,DIRECT
";
    let initial_options = CoreOptions {
        test_url: concord_common::TestUrl::new("https://keep.test"),
        mitm_capture: true,
        mitm_trusted_ca: Some("aa:bb:cc".to_string()),
        ..Default::default()
    };
    std::fs::write(home.path().join("config.yaml"), good_cfg).unwrap();
    engine
        .setup(SetupRequest {
            source: crate::ProfileSource::Working,
            selected: Default::default(),
            options: initial_options.clone(),
        })
        .await
        .unwrap();
    timeout(PATIENCE, async {
        while applied_events.0.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Change::Applied delivered by OrderedEvents");
    assert_eq!(applied_events.0.load(Ordering::SeqCst), 1);
    let mods_before: Vec<String> = engine
        .mitm()
        .module_status()
        .unwrap()
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(mods_before, vec!["mod-a".to_string()]);

    // Record a real captured exchange under active MITM before attempting an invalid apply.
    {
        use concord_common::{Address, ConnTiming, FlowMeta, InboundInfo, InboundKind, Network};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (mut client, server) = tokio::io::duplex(4096);
        let req = b"GET /ping HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
        let flow = InterceptFlow {
            meta: FlowMeta {
                network: Network::Tcp,
                inbound: InboundInfo::new(InboundKind::Http),
                src: "127.0.0.1:40000".parse().unwrap(),
                dst: Address::new("example.test", 80),
                dscp: 0,
            },
            name: FlowName::Given("example.test".into()),
            dst_ip: None,
            port: 80,
            timing: ConnTiming::default(),
            dns_queries: Vec::new(),
        };
        let offer = serve_mitm(&engine, flow, server, req);
        let mut resp = Vec::new();
        client.read_to_end(&mut resp).await.unwrap();
        let _ = client.shutdown().await;
        assert!(matches!(offer.await.unwrap(), Offer::Taken));
        assert!(String::from_utf8_lossy(&resp).contains("pong"));
    }
    let before_cap = engine
        .mitm()
        .query(&concord_common::exchange_query::ExchangeQuery::default())
        .unwrap();
    assert!(before_cap.capturing);
    assert_eq!(before_cap.exchanges.len(), 1);

    let bad_cfg = "\
mixed-port: 0
mitm:
  enable: true
  hostname:
    - example.test
  limits:
    script-concurrency: 4
    script-memory: 2
  modules:
    - name: mod-b
      text: \"[MITM]\\nhostname = %APPEND% b.test\\n\"
rules:
  - MATCH,DIRECT
";
    let bad_path = home.path().join("candidate.yaml");
    std::fs::write(&bad_path, bad_cfg).unwrap();
    let err = engine
        .setup(SetupRequest {
            source: crate::ProfileSource::Whole {
                path: bad_path.to_str().unwrap().to_string(),
            },
            selected: Default::default(),
            options: CoreOptions {
                test_url: concord_common::TestUrl::new("https://drop.test"),
                mitm_capture: false,
                mitm_trusted_ca: Some("11:22:33".to_string()),
                ..Default::default()
            },
        })
        .await
        .expect_err(
            "invalid MITM limits must fail apply before writing config.yaml or mutating state",
        );
    assert!(
        matches!(err, crate::error::Failure::InvalidArguments(_)),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        std::fs::read_to_string(home.path().join("config.yaml")).unwrap(),
        good_cfg,
        "rejected base setup must leave prior config.yaml on disk untouched"
    );
    assert_eq!(
        applied_events.0.load(Ordering::SeqCst),
        1,
        "Change::Applied must not be published on rejected MITM limits"
    );
    let mods_after: Vec<String> = engine
        .mitm()
        .module_status()
        .unwrap()
        .into_iter()
        .map(|m| m.name)
        .collect();
    assert_eq!(mods_after, vec!["mod-a".to_string()]);
    let opts_after = engine.shared.options.current.load();
    assert!(opts_after.mitm_capture);
    assert_eq!(opts_after.mitm_trusted_ca.as_deref(), Some("aa:bb:cc"));
    assert_eq!(opts_after.test_url.as_deref(), Some("https://keep.test"));
    assert_eq!(
        engine.mitm().trusted_ca_option().as_deref(),
        Some("aa:bb:cc")
    );
    let after_cap = engine
        .mitm()
        .query(&concord_common::exchange_query::ExchangeQuery::default())
        .unwrap();
    assert!(
        after_cap.capturing,
        "rejected setup must not toggle off active MITM capture"
    );
    assert_eq!(
        after_cap.exchanges.len(),
        1,
        "rejected setup must not clear existing captured exchanges"
    );
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[cfg(feature = "script")]
#[tokio::test]
async fn setup_as_succeeds_while_script_slot_busy_and_isolates_interleaved_module_download() {
    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let res_dir = home.path().join("mitm/resources");
    std::fs::create_dir_all(&res_dir).unwrap();
    std::fs::write(
        res_dir.join("slow.js"),
        "setTimeout(() => $done({ from: 'slow' }), 250);",
    )
    .unwrap();
    std::fs::write(res_dir.join("gen2.js"), "$done({ from: 'gen2' });").unwrap();

    let cfg1 = "\
mixed-port: 0
mitm:
  enable: true
  hostname:
    - example.test
  limits:
    script-concurrency: 1
    script-memory: 16777216
    capture-bytes: 1048576
  script:
    - Slow = type=generic, script-path=slow.js
rules:
  - MATCH,DIRECT
";
    std::fs::write(home.path().join("config.yaml"), cfg1).unwrap();
    engine.setup(empty_setup()).await.unwrap();
    engine.start_listeners().await;

    // Occupy the sole QuickJS script slot with a live running script.
    let slow_run = tokio::spawn({
        let engine = engine.clone();
        async move { engine.mitm().run_script("Slow").await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(!slow_run.is_finished());

    // Real Engine::setup_as must succeed immediately while the sole slot is busy, then install
    // Gen2 automatically once the busy script finishes.
    let cfg2 = "\
mixed-port: 0
mitm:
  enable: true
  hostname:
    - example.test
  limits:
    script-concurrency: 1
    script-memory: 16777216
    capture-bytes: 1048576
  script:
    - Gen2 = type=generic, script-path=gen2.js
rules:
  - MATCH,DIRECT
";
    std::fs::write(home.path().join("config.yaml"), cfg2).unwrap();
    let started = std::time::Instant::now();
    engine
        .setup_as(Origin::Host, empty_setup())
        .await
        .expect("setup_as must commit immediately even while script pool is busy");
    assert!(started.elapsed() < Duration::from_millis(180));

    let slow_out = slow_run.await.unwrap().unwrap();
    assert_eq!(slow_out.result, r#"{"from":"slow"}"#);
    let gen2_out = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("Gen2").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("Gen2 script installed automatically after busy slot released");
    assert_eq!(gen2_out.result, r#"{"from":"gen2"}"#);

    // Interleaved old module download vs new profile commit + busy-slot module refresh:
    let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_port = srv.local_addr().unwrap().port();
    let (m1_hit_tx, m1_hit_rx) = tokio::sync::oneshot::channel::<()>();
    let (m1_release_tx, m1_release_rx) = tokio::sync::oneshot::channel::<()>();
    let m2_body = Arc::new(std::sync::Mutex::new(
        "$done({ from: 'mod-v1' });".to_string(),
    ));
    let m2_body_srv = m2_body.clone();
    let srv_task = tokio::spawn(async move {
        let mut m1_hit = Some(m1_hit_tx);
        let mut m1_rel = Some(m1_release_rx);
        loop {
            let Ok((mut sock, _)) = srv.accept().await else {
                break;
            };
            let mut buf = [0u8; 1024];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("GET /m1.js") {
                if let Some(tx) = m1_hit.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = m1_rel.take() {
                    let _ = rx.await;
                }
                "$done({ from: 'stale-m1' });".to_string()
            } else {
                concord_common::sync::lock(&m2_body_srv).clone()
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let mod_cfg1 = format!(
        "\
mixed-port: 0
mitm:
  enable: true
  limits:
    script-concurrency: 1
    script-memory: 16777216
    capture-bytes: 1048576
  modules:
    - name: m1
      text: \"[Script]\\nM1 = type=generic, script-path=http://127.0.0.1:{srv_port}/m1.js\\n\"
rules:
  - MATCH,DIRECT
"
    );
    std::fs::write(home.path().join("config.yaml"), mod_cfg1).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    timeout(PATIENCE, m1_hit_rx).await.unwrap().unwrap();

    // Commit a new profile while m1's remote download is still in flight.
    let mod_cfg2 = format!(
        "\
mixed-port: 0
mitm:
  enable: true
  limits:
    script-concurrency: 1
    script-memory: 16777216
    capture-bytes: 1048576
  script:
    - Slow = type=generic, script-path=slow.js
  modules:
    - name: m2
      text: \"[Script]\\nM2 = type=generic, script-path=http://127.0.0.1:{srv_port}/m2.js\\n\"
rules:
  - MATCH,DIRECT
"
    );
    std::fs::write(home.path().join("config.yaml"), mod_cfg2).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();

    // Release stale m1 download: it must NOT overwrite gen m2.
    let _ = m1_release_tx.send(());
    let m2_v1 = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("M2").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("M2 installed from current generation");
    assert_eq!(m2_v1.result, r#"{"from":"mod-v1"}"#);
    assert!(
        engine.mitm().run_script("M1").await.is_err(),
        "stale m1 download must never overwrite newer generation"
    );

    // Update remote m2.js while sole slot is busy, fetch module, release slot, and verify v2
    // installs automatically (and repeated fetch of identical content keeps v2 active).
    *concord_common::sync::lock(&m2_body) = "$done({ from: 'mod-v2' });".to_string();
    let hold_slot = tokio::spawn({
        let engine = engine.clone();
        async move { engine.mitm().run_script("Slow").await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    engine.mitm().fetch_module(Some("m2".to_string())).unwrap();
    let _ = hold_slot.await.unwrap().unwrap();
    let m2_v2 = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("M2").await
                && out.result == r#"{"from":"mod-v2"}"#
            {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("refetched module installed automatically after busy slot released");
    assert_eq!(m2_v2.result, r#"{"from":"mod-v2"}"#);

    engine.mitm().fetch_module(Some("m2".to_string())).unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(
        engine.mitm().run_script("M2").await.unwrap().result,
        r#"{"from":"mod-v2"}"#
    );

    srv_task.abort();
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

struct RecordEvents(std::sync::Mutex<Vec<(String, concord_common::ResourcePhase)>>);

impl concord_common::EventSink for RecordEvents {
    fn enabled(&self) -> bool {
        true
    }
    fn publish(&self, event: concord_common::CoreEvent) {
        if let concord_common::CoreEvent::Resource(update) = event
            && update.kind == concord_common::ResourceKind::MitmModule
        {
            concord_common::sync::lock(&self.0).push((update.name.to_string(), update.phase));
        }
    }
}

#[cfg(feature = "script")]
#[tokio::test]
async fn superseded_module_download_cancels_cleanly_and_leaves_no_side_effects() {
    use concord_common::ResourcePhase;

    let events = Arc::new(RecordEvents(Default::default()));
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::default()),
        sink: events.clone(),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = srv.local_addr().unwrap().port();
    let (stale_hit_tx, stale_hit_rx) = tokio::sync::oneshot::channel::<()>();
    let (stale_rel_tx, stale_rel_rx) = tokio::sync::oneshot::channel::<()>();
    let (shared_hit_tx, shared_hit_rx) = tokio::sync::oneshot::channel::<()>();
    let (shared_rel_tx, shared_rel_rx) = tokio::sync::oneshot::channel::<()>();
    let stale_hit = Arc::new(std::sync::Mutex::new(Some(stale_hit_tx)));
    let stale_rel = Arc::new(std::sync::Mutex::new(Some(stale_rel_rx)));
    let shared_hit = Arc::new(std::sync::Mutex::new(Some(shared_hit_tx)));
    let shared_rel = Arc::new(std::sync::Mutex::new(Some(shared_rel_rx)));
    let srv_task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = srv.accept().await else {
                break;
            };
            let stale_hit = stale_hit.clone();
            let stale_rel = stale_rel.clone();
            let shared_hit = shared_hit.clone();
            let shared_rel = shared_rel.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let body = if req.contains("GET /stale.js") {
                    if let Some(tx) = concord_common::sync::lock(&stale_hit).take() {
                        let _ = tx.send(());
                    }
                    let rx = concord_common::sync::lock(&stale_rel).take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    "$done({ from: 'stale' });"
                } else if req.contains("GET /shared.js") {
                    if let Some(tx) = concord_common::sync::lock(&shared_hit).take() {
                        let _ = tx.send(());
                    }
                    let rx = concord_common::sync::lock(&shared_rel).take();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    "$done({ from: 'shared-v1' });"
                } else {
                    "$done({ from: 'other' });"
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };

    // 1. Stale download of /stale.js superseded by /shared.js (gen A) must leave no file,
    //    no index entry, and no Updated/Failed event for mod-stale.
    let stale_url = format!("http://127.0.0.1:{port}/stale.js");
    let shared_url = format!("http://127.0.0.1:{port}/shared.js");
    let cfg_stale = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-stale\n      text: \"[Script]\\nStale = type=generic, script-path={stale_url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_stale).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.start_listeners().await;
    timeout(PATIENCE, stale_hit_rx).await.unwrap().unwrap();

    // 2. Gen A starts downloading /shared.js; while in flight, Gen B commits with the SAME URL.
    //    Each module refresh owns its own download: Gen A cancels cleanly and Gen B completes.
    let cfg_a = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-old\n      text: \"[Script]\\nSharedOld = type=generic, script-path={shared_url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_a).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    timeout(PATIENCE, shared_hit_rx).await.unwrap().unwrap();

    let cfg_b = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-new\n      text: \"[Script]\\nSharedNew = type=generic, script-path={shared_url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_b).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();

    let _ = stale_rel_tx.send(());
    let _ = shared_rel_tx.send(());

    let out = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("SharedNew").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("gen B must install SharedNew cleanly");
    assert_eq!(out.result, r#"{"from":"shared-v1"}"#);

    let index_path = home.path().join("mitm/module-resources.json");
    let (index_text, index_json) = timeout(PATIENCE, async {
        loop {
            if let Ok(text) = std::fs::read_to_string(&index_path)
                && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
                && json["urls"].get(&shared_url).is_some()
            {
                break (text, json);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("module-resources.json persisted");
    assert_eq!(index_json["version"], 2);
    assert!(
        index_json["urls"].get(&stale_url).is_none(),
        "stale download must never be recorded in module-resources.json: {index_text}"
    );
    let shared_file = index_json["urls"][&shared_url]["file"]
        .as_str()
        .expect("shared URL recorded in index");
    let expected_shared =
        concord_config::mitm::modules::stored_name(&shared_url, b"$done({ from: 'shared-v1' });");
    let stale_file =
        concord_config::mitm::modules::stored_name(&stale_url, b"$done({ from: 'stale' });");
    assert_eq!(shared_file, expected_shared);
    assert!(
        home.path()
            .join("mitm/resources/managed")
            .join(shared_file)
            .is_file()
    );
    assert!(
        !home
            .path()
            .join("mitm/resources/managed")
            .join(&stale_file)
            .exists(),
        "stale download must never materialize in mitm/resources/managed"
    );

    let phases_of = |name: &str| -> Vec<ResourcePhase> {
        concord_common::sync::lock(&events.0)
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, p)| p.clone())
            .collect()
    };
    assert!(
        !phases_of("mod-stale")
            .iter()
            .any(|p| matches!(p, ResourcePhase::Updated | ResourcePhase::Failed(_))),
        "stale module must not emit Updated/Failed: {:?}",
        phases_of("mod-stale")
    );
    assert!(
        !phases_of("mod-old")
            .iter()
            .any(|p| matches!(p, ResourcePhase::Updated | ResourcePhase::Failed(_))),
        "superseded module must not emit Updated/Failed: {:?}",
        phases_of("mod-old")
    );
    assert_eq!(
        phases_of("mod-new"),
        vec![ResourcePhase::Updating, ResourcePhase::Updated]
    );

    // Repeated refetch of identical content reports Unchanged and keeps SharedNew active.
    engine
        .mitm()
        .fetch_module(Some("mod-new".to_string()))
        .unwrap();
    timeout(PATIENCE, async {
        while phases_of("mod-new").len() < 4 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("identical refetch finished");
    assert_eq!(
        &phases_of("mod-new")[2..4],
        &[ResourcePhase::Updating, ResourcePhase::Unchanged]
    );
    assert_eq!(
        engine.mitm().run_script("SharedNew").await.unwrap().result,
        r#"{"from":"shared-v1"}"#
    );

    srv_task.abort();
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_old_gen_download_finishing_inside_a_setup_never_reaches_the_new_profile() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (hit_tx, hit_rx) = tokio::sync::oneshot::channel::<()>();
    let (rel_tx, rel_rx) = tokio::sync::oneshot::channel::<()>();
    let (rel_b_tx, rel_b_rx) = tokio::sync::oneshot::channel::<()>();
    let hit_tx = Arc::new(std::sync::Mutex::new(Some(hit_tx)));
    let rel_rx = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
        rel_rx, rel_b_rx,
    ])));
    let http_hits = Arc::new(AtomicUsize::new(0));
    let body_a: &[u8] = b"$done({ from: 'cross-v1' });";
    let srv_task = tokio::spawn({
        let http_hits = Arc::clone(&http_hits);
        async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let body: &[u8] = if http_hits.fetch_add(1, Ordering::SeqCst) == 0 {
                    body_a
                } else {
                    b"$done({ from: 'cross-v2' });"
                };
                let hit_tx = hit_tx.clone();
                let rel_rx = rel_rx.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let tx = concord_common::sync::lock(&hit_tx).take();
                    if let Some(tx) = tx {
                        let _ = tx.send(());
                    }
                    let rx = concord_common::sync::lock(&rel_rx).pop_front();
                    if let Some(rx) = rx {
                        let _ = rx.await;
                    }
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.write_all(body).await;
                    let _ = sock.shutdown().await;
                });
            }
        }
    });

    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    let url = format!("http://127.0.0.1:{port}/cross.js");

    // Gen A begins downloading /cross.js and pauses at our HTTP origin.
    let cfg_a = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-a\n      text: \"[Script]\\nOldScript = type=generic, script-path={url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_a).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.start_listeners().await;
    timeout(PATIENCE, hit_rx).await.unwrap().unwrap();

    // Gen B holds the gate from its prepare to its commit, while /cross.js is still absent from
    // the index; Gen A's download completes inside that section.
    let store = engine.mitm().resource_store().unwrap();
    assert_eq!(store.stored(&url), None);
    let cfg_b = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-b\n      text: \"[Script]\\nNewScript = type=generic, script-path={url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_b).unwrap();
    let home_dir = engine.home().unwrap();
    let crate::apply::Read {
        profile: profile_b, ..
    } = crate::apply::read_profile(
        &engine.shared,
        &home_dir,
        crate::apply::Source::Working,
        false,
    )
    .await
    .unwrap()
    .unwrap();
    let limits_b = concord_mitm::resolve_limits(profile_b.mitm.limits).unwrap();
    let term_b = engine.mitm().snapshot_active().unwrap();
    let trust_b = engine.mitm().current_mitm().unwrap().current_trust();
    let prep_b = engine
        .mitm()
        .prepare_apply(
            term_b,
            &profile_b.mitm,
            profile_b.modules,
            limits_b,
            trust_b,
            Default::default(),
            engine.shared.proxy_tasks.tasks(),
        )
        .await
        .unwrap();
    let gate = engine.mitm().gate();
    let held = Arc::strong_count(&gate);
    let _ = rel_tx.send(());
    // Gen A's wait holds a clone of the gate: its download is over.
    wait_for_clone(&gate, held)
        .await
        .expect("Gen A finished its download and queued on the gate");
    let post = engine.mitm().commit_apply_locked(prep_b, None);
    engine.mitm().finish_post_commit(post).await;
    // Gen B's own fetch is held at the origin, so the next holder after Gen A, which queued
    // first, is this acquisition: whatever Gen A was let do is done when it returns.
    drop(gate.lock().await);
    assert_eq!(
        store.stored(&url),
        None,
        "Gen A's download must be dropped, not published under Gen B"
    );
    let _ = rel_b_tx.send(());

    let out = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("NewScript").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("Gen B fetched /cross.js itself and installed NewScript");
    assert_eq!(
        out.result, r#"{"from":"cross-v2"}"#,
        "Gen A's download must be dropped, not published under Gen B"
    );
    assert_eq!(http_hits.load(Ordering::SeqCst), 2);
    assert!(
        engine.mitm().run_script("OldScript").await.is_err(),
        "new profile must never run old profile's module script"
    );

    let statuses = engine.mitm().module_status().unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(
        statuses[0].resources[0].state,
        crate::engine::mitm::ResourceState::Ok
    );

    srv_task.abort();
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_refresh_installs_new_content_and_refuses_content_that_does_not_compile() {
    use concord_config::mitm::modules::{MANAGED_DIR, MITM_DIR};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let body = Arc::new(std::sync::Mutex::new(b"$done({ v: 1 });".to_vec()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv_task = tokio::spawn({
        let body = body.clone();
        async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let payload = concord_common::sync::lock(&body).clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = sock.read(&mut buf).await;
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                    let _ = sock.write_all(&payload).await;
                    let _ = sock.shutdown().await;
                });
            }
        }
    });

    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    let url = format!("http://127.0.0.1:{port}/ver.js");
    let cfg = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: mod-ver\n      text: \"[Script]\\nVer = type=generic, script-path={url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), &cfg).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.start_listeners().await;

    let out1 = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("Ver").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("v1 installed");
    assert_eq!(out1.result, r#"{"v":1}"#);

    let wait_settled = |engine: Arc<Engine>| async move {
        timeout(PATIENCE, async {
            while engine.mitm().module_status().unwrap()[0]
                .resources
                .iter()
                .any(|resource| resource.state == super::mitm::ResourceState::Fetching)
            {
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("refresh settled");
    };

    // 1. A refresh installs its new content.
    *concord_common::sync::lock(&body) = b"$done({ v: 2 });".to_vec();
    engine.mitm().fetch_module(Some("mod-ver".into())).unwrap();
    wait_settled(Arc::clone(&engine)).await;
    assert_eq!(
        engine.mitm().run_script("Ver").await.unwrap().result,
        r#"{"v":2}"#
    );

    // 2. v3's index cannot be written, so memory and the index keep v2.
    let index_file = home.path().join(MITM_DIR).join("module-resources.json");
    let index_aside = block_index(&index_file);
    *concord_common::sync::lock(&body) = b"$done({ v: 3 });".to_vec();
    engine.mitm().fetch_module(Some("mod-ver".into())).unwrap();
    wait_settled(Arc::clone(&engine)).await;
    assert_eq!(
        engine.mitm().run_script("Ver").await.unwrap().result,
        r#"{"v":2}"#
    );
    unblock_index(&index_file, &index_aside);

    // 3. Content that does not compile leaves the script and the file the index names as they
    //    were, the second time too when its file is already there, and a restart runs v2 from
    //    the index on disk and removes the files it does not name.
    let managed = home.path().join(MANAGED_DIR);
    let listing = || {
        let mut names: Vec<_> = std::fs::read_dir(&managed)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let named = || {
        let index: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&index_file).unwrap()).unwrap();
        index["urls"][&url]["file"].clone()
    };
    let named_before = named();
    assert!(named_before.is_string());
    for broken in ["$done({ v: ", "const a = 1; const a = 2;"] {
        *concord_common::sync::lock(&body) = broken.into();
        for attempt in 0..2 {
            engine.mitm().fetch_module(Some("mod-ver".into())).unwrap();
            wait_settled(Arc::clone(&engine)).await;
            assert_eq!(
                engine.mitm().run_script("Ver").await.unwrap().result,
                r#"{"v":2}"#,
                "{broken} {attempt}"
            );
            assert_eq!(named(), named_before, "{broken} {attempt}");
        }
    }

    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    drop(engine);
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    let out = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("Ver").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("script installed after restart");
    assert_eq!(out.result, r#"{"v":2}"#);
    assert_eq!(named(), named_before);
    assert_eq!(listing().len(), 1);

    // 4. With MITM off a refresh leaves the file the profile runs once MITM is back on.
    std::fs::write(
        home.path().join("config.yaml"),
        cfg.replace("enable: true", "enable: false"),
    )
    .unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.mitm().fetch_module(Some("mod-ver".into())).unwrap();
    wait_settled(Arc::clone(&engine)).await;
    std::fs::write(home.path().join("config.yaml"), &cfg).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    let out = timeout(PATIENCE, async {
        loop {
            if let Ok(out) = engine.mitm().run_script("Ver").await {
                break out;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("script installed after MITM is back on");
    assert_eq!(out.result, r#"{"v":2}"#);
    srv_task.abort();
}

/// The body of a whole chunked response: a file's is sent with no stated length.
fn chunked_body(wire: &[u8]) -> Option<Vec<u8>> {
    let split = wire.windows(4).position(|w| w == b"\r\n\r\n")?;
    let mut rest = &wire[split + 4..];
    let mut body = Vec::new();
    loop {
        let line = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&rest[..line]).ok()?;
        let size = usize::from_str_radix(size, 16).ok()?;
        rest = &rest[line + 2..];
        if size == 0 {
            return (rest == b"\r\n").then_some(body);
        }
        body.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size..)?.strip_prefix(b"\r\n")?;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_large_map_local_file_stays_on_disk_while_the_old_engine_serves_across_reload() {
    use concord_common::{Address, ConnTiming, FlowMeta, InboundInfo, InboundKind, Network};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let make_flow = |src_port: u16| -> InterceptFlow {
        let meta = FlowMeta {
            dscp: 0,
            network: Network::Tcp,
            inbound: InboundInfo::new(InboundKind::Http),
            src: SocketAddr::from((Ipv4Addr::LOCALHOST, src_port)),
            dst: Address::new("example.test", 80),
        };
        InterceptFlow {
            meta,
            name: FlowName::Given("example.test".into()),
            dst_ip: None,
            port: 80,
            timing: ConnTiming::start(),
            dns_queries: Vec::new(),
        }
    };
    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };

    // 48 KiB (> LOCAL_PIECE = 32 KiB) so map-local reads from disk at answer time.
    let big_payload: Vec<u8> = (0..(48 * 1024)).map(|i| b'a' + (i % 26) as u8).collect();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv_task = tokio::spawn({
        let big_payload = big_payload.clone();
        async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    big_payload.len()
                );
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.write_all(&big_payload).await;
                let _ = sock.shutdown().await;
            }
        }
    });

    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let big_url = format!("http://127.0.0.1:{port}/big.bin");
    let cfg_with_big = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  hostname:\n    - example.test\n  modules:\n    - name: mod-big\n      text: \"[Map Local]\\n^http://example\\\\.test/big data={big_url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_with_big).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.start_listeners().await;

    let store = engine.mitm().resource_store().unwrap();
    let big_file = timeout(PATIENCE, async {
        loop {
            if let Some(file) = store.stored(&big_url) {
                break file;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("large map-local file downloaded");
    let big_disk = home.path().join("mitm/resources").join(&big_file);
    assert!(big_disk.is_file());

    // Wait until the refreshed engine has installed the map-local rule.
    timeout(PATIENCE, async {
        loop {
            let (mut c, m) = tokio::io::duplex(64 * 1024);
            let req = b"GET /big HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
            let flow = make_flow(12345);
            let offer_task = serve_mitm(&engine, flow, m, req);
            let mut wire = Vec::new();
            let _ = c.read_to_end(&mut wire).await;
            if matches!(offer_task.await.unwrap(), Offer::Taken)
                && wire.starts_with(b"HTTP/1.1 200 ")
                && chunked_body(&wire).as_ref() == Some(&big_payload)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("map-local rule active and serving 48 KiB file");

    // Start an in-flight request over a small 1 KiB duplex pipe so the old engine stays alive
    // mid-stream while we reload to a profile that removes mod-big and its index entry.
    let (mut client, mitm_side) = tokio::io::duplex(1024);
    let req = b"GET /big HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
    let flow = make_flow(12346);
    let offer_task = serve_mitm(&engine, flow, mitm_side, req);
    let mut first_chunk = vec![0u8; 256];
    timeout(PATIENCE, client.read_exact(&mut first_chunk))
        .await
        .unwrap()
        .unwrap();
    assert!(first_chunk.starts_with(b"HTTP/1.1 200 "));

    let cfg_empty =
        "mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n";
    std::fs::write(home.path().join("config.yaml"), cfg_empty).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    timeout(PATIENCE, async {
        while store.stored(&big_url).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("index evicted big_url on reload");
    assert!(
        big_disk.is_file(),
        "a large map-local file is read from disk by the engine still serving it"
    );

    // Finish draining the 48 KiB response from the old engine without 502 or truncation.
    let mut rest = Vec::new();
    timeout(PATIENCE, client.read_to_end(&mut rest))
        .await
        .unwrap()
        .unwrap();
    let mut full = first_chunk;
    full.extend_from_slice(&rest);
    assert_eq!(chunked_body(&full), Some(big_payload));
    drop(client);
    assert!(matches!(
        timeout(PATIENCE, offer_task).await.unwrap().unwrap(),
        Offer::Taken
    ));

    srv_task.abort();
    drop(store);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();

    // Reopening the home sweeps the unreferenced file.
    let engine2 = bare_engine();
    engine2
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    assert!(
        !big_disk.exists(),
        "the next open must remove the unreferenced file"
    );
    timeout(PATIENCE, engine2.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordered_events_preserves_fifo_across_mitm_callback_apply_and_select_and_drops_stale_gen() {
    use concord_common::{Change, CoreEvent, ResourceKind, ResourcePhase};

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Seen {
        Resource(String, ResourcePhase),
        State(u64, Change),
    }

    struct Sink {
        seen: std::sync::Mutex<Vec<Seen>>,
        on_first_resource: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }
    impl concord_common::EventSink for Sink {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: CoreEvent) {
            match event {
                CoreEvent::Resource(u) if u.kind == ResourceKind::MitmModule => {
                    let cb = concord_common::sync::lock(&self.on_first_resource).take();
                    concord_common::sync::lock(&self.seen)
                        .push(Seen::Resource(u.name.to_string(), u.phase));
                    if let Some(cb) = cb {
                        cb();
                    }
                }
                CoreEvent::State(s) => {
                    concord_common::sync::lock(&self.seen).push(Seen::State(s.seq, s.change));
                }
                _ => {}
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (hit_tx, hit_rx) = tokio::sync::oneshot::channel::<()>();
    let (rel_tx, rel_rx) = tokio::sync::oneshot::channel::<()>();
    let srv_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let _ = hit_tx.send(());
            let _ = rel_rx.await;
            let resp =
                b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\n$done({});";
            let _ = sock.write_all(resp).await;
        }
    });

    let sink = Arc::new(Sink {
        seen: Default::default(),
        on_first_resource: Default::default(),
    });
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::default()),
        sink: sink.clone(),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    let url = format!("http://127.0.0.1:{port}/slow.js");
    let cfg1 = format!(
        "mixed-port: 0\n\
         proxy-groups:\n  - {{name: G, type: select, proxies: [DIRECT, REJECT]}}\n\
         mitm:\n  enable: true\n  modules:\n    - name: m1\n      text: \"[Script]\\nS = type=generic, script-path={url}\\n\"\n\
         rules:\n  - MATCH,G\n"
    );
    let cfg2 = "\
mixed-port: 0
proxy-groups:
  - {name: G, type: select, proxies: [DIRECT, REJECT]}
mitm:
  enable: true
  modules: []
rules:
  - MATCH,G
";

    // Pause the EventSink callback on gen-1 Updating (test-owned barrier, no production hook),
    // advance to gen 2 via setup + select while gen-1 download is still in flight, then release:
    // FIFO order [Updating, Applied(2), Selected(3)] holds, reentrant engine calls do not deadlock,
    // and gen-1's late download never enqueues a stale terminal Updated/Failed event.
    let (cb_in_tx, cb_in_rx) = tokio::sync::oneshot::channel();
    let (cb_rel_tx, cb_rel_rx) = std::sync::mpsc::channel();
    let reentrant_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let engine_cb = engine.clone();
        let reentrant_done = reentrant_done.clone();
        *concord_common::sync::lock(&sink.on_first_resource) = Some(Box::new(move || {
            let _ = cb_in_tx.send(());
            let _ = cb_rel_rx.recv();
            engine_cb.update_system_dns("1.1.1.1".to_string());
            reentrant_done.store(true, Ordering::SeqCst);
        }));
    }

    std::fs::write(home.path().join("config.yaml"), &cfg1).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    timeout(PATIENCE, cb_in_rx).await.unwrap().unwrap();
    timeout(PATIENCE, hit_rx).await.unwrap().unwrap();

    std::fs::write(home.path().join("config.yaml"), cfg2).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    engine.select("G", "REJECT").await.unwrap();
    let _ = rel_tx.send(());
    let _ = cb_rel_tx.send(());
    timeout(PATIENCE, async {
        while !concord_common::sync::lock(&sink.seen)
            .iter()
            .any(|s| matches!(s, Seen::State(3, Change::Selected { .. })))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("OrderedEvents delivered Applied(2) and Selected(3)");
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(reentrant_done.load(Ordering::SeqCst));

    let log = concord_common::sync::lock(&sink.seen).clone();
    let idx_res = log
        .iter()
        .position(|s| matches!(s, Seen::Resource(n, ResourcePhase::Updating) if n == "m1"))
        .expect("Updating callback delivered");
    let idx_applied = log
        .iter()
        .position(|s| matches!(s, Seen::State(2, Change::Applied)))
        .expect("Applied(2) delivered");
    let idx_selected = log
        .iter()
        .position(|s| matches!(s, Seen::State(3, Change::Selected { .. })))
        .expect("Selected(3) delivered");
    assert!(
        idx_res < idx_applied && idx_applied < idx_selected,
        "exact FIFO order [resource Updating, Applied(2), Selected(3)] violated: {log:?}"
    );
    assert!(
        !log.iter().any(|s| matches!(
            s,
            Seen::Resource(n, ResourcePhase::Updated | ResourcePhase::Failed(_)) if n == "m1"
        )),
        "stale gen-1 tail resource events must not be enqueued after profile switch: {log:?}"
    );

    srv_task.abort();
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test]
async fn ordered_events_delivers_applied_then_selected_in_sequence() {
    use concord_common::{Change, CoreEvent};

    struct StateSink(std::sync::Mutex<Vec<(u64, Change)>>);
    impl concord_common::EventSink for StateSink {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: CoreEvent) {
            if let CoreEvent::State(s) = event {
                concord_common::sync::lock(&self.0).push((s.seq, s.change));
            }
        }
    }

    let sink = Arc::new(StateSink(Default::default()));
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(EngineConfig {
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::default()),
        sink: sink.clone(),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let cfg = "\
mixed-port: 0
proxy-groups:
  - {name: G, type: select, proxies: [DIRECT, REJECT]}
rules:
  - MATCH,G
";
    std::fs::write(home.path().join("config.yaml"), cfg).unwrap();
    apply(&engine).await;
    engine.select("G", "REJECT").await.unwrap();
    timeout(PATIENCE, async {
        while concord_common::sync::lock(&sink.0).len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("OrderedEvents delivered Applied then Selected");
    assert_eq!(
        *concord_common::sync::lock(&sink.0),
        vec![
            (1, Change::Applied),
            (
                2,
                Change::Selected {
                    group: "G".into(),
                    proxy: "REJECT".into(),
                }
            ),
        ]
    );
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_setup_changes_nothing_and_a_failed_download_keeps_its_source_chain() {
    use std::error::Error as _;

    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };

    // 1. Host-entry `module_status()` preserves typed ResourceError -> FetchError -> BudgetExceeded
    //    source chain across a real HTTP module download exceeding DEFAULT_RESOURCE_LIMIT.
    let limit = concord_common::budget::DEFAULT_RESOURCE_LIMIT;
    let total = limit + 1;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_port = listener.local_addr().unwrap().port();
    let srv_task = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let head =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
            if sock.write_all(head.as_bytes()).await.is_err() {
                return;
            }
            let chunk = vec![b'A'; 64 * 1024];
            let mut left = total;
            while left > 0 {
                let take = usize::try_from(left.min(chunk.len() as u64)).unwrap();
                if sock.write_all(&chunk[..take]).await.is_err() {
                    break;
                }
                left -= take as u64;
            }
        }
    });
    let store = engine.mitm().resource_store().unwrap();
    let over_url = format!("http://127.0.0.1:{srv_port}/oversized.js");
    let cfg_fail = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-fail\n      text: \"[Script]\\nF = type=generic, script-path={over_url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home.path().join("config.yaml"), cfg_fail).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    let failure = timeout(PATIENCE, async {
        loop {
            let status = engine.mitm().module_status().unwrap();
            if let Some(err) = status[0].resources[0].error.clone() {
                break err;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("host module_status reported budget-exceeded download");
    srv_task.abort();
    assert!(!failure.detail.is_empty());
    let src_res = failure
        .source()
        .expect("host FetchFailure must expose ResourceError as source");
    assert!(src_res.is::<crate::error::ResourceError>());
    let src_fetch = src_res
        .source()
        .expect("ResourceError::Fetch must expose FetchError as source");
    assert!(src_fetch.is::<concord_download::FetchError>());
    let src_budget = src_fetch
        .source()
        .expect("FetchError must preserve BudgetExceeded as source");
    let budget = src_budget
        .downcast_ref::<concord_common::budget::BudgetExceeded>()
        .expect("leaf source must downcast to concord_common::budget::BudgetExceeded");
    assert_eq!(budget.limit, limit);
    assert!(
        budget.attempted > limit,
        "unexpected attempted bytes: {budget:?}"
    );
    assert!(failure.to_string().contains("length limit exceeded"));
    let wire = serde_json::to_value(&failure).unwrap();
    assert_eq!(wire["reason"], "other");
    assert!(wire.get("source").is_none());

    // 2a. Cancel setup while it waits on the gate -> old Applied & runtime stay completely
    //     intact.
    let cfg_gate_cancel = "\
mixed-port: 0
mitm:
  enable: true
  modules: []
rules:
  - MATCH,DIRECT
";
    std::fs::write(home.path().join("config.yaml"), cfg_gate_cancel).unwrap();
    let gate = engine.mitm().gate();
    let held_gate = gate.clone().lock_owned().await;
    let held = Arc::strong_count(&gate);
    let waiting_setup = tokio::spawn({
        let e = engine.clone();
        async move { e.setup_as(Origin::Host, empty_setup()).await }
    });
    wait_for_clone(&gate, held)
        .await
        .expect("setup queued on the held gate");
    assert!(!waiting_setup.is_finished());
    waiting_setup.abort();
    let _ = waiting_setup.await;
    drop(held_gate);
    // The gate is FIFO and a setup installs before it releases it, so a setup that survived the
    // abort has committed by the time this acquisition returns.
    drop(gate.lock().await);
    assert_eq!(
        engine.mitm().module_status().unwrap()[0].name,
        "m-fail",
        "cancelling a waiting setup must preserve old Applied intact"
    );

    // 2b. A prepare_apply dropped before its commit leaves the old profile.
    std::fs::write(
        home.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-next\n      text: \"\"\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let home_dir = engine.home().unwrap();
    let crate::apply::Read { profile, .. } = crate::apply::read_profile(
        &engine.shared,
        &home_dir,
        crate::apply::Source::Working,
        false,
    )
    .await
    .unwrap()
    .unwrap();
    let limits = concord_mitm::resolve_limits(profile.mitm.limits).unwrap();
    let staged = engine
        .mitm()
        .prepare_apply(
            engine.mitm().snapshot_active().unwrap(),
            &profile.mitm,
            profile.modules,
            limits,
            engine.mitm().current_mitm().unwrap().current_trust(),
            Default::default(),
            engine.shared.proxy_tasks.tasks(),
        )
        .await
        .unwrap();
    drop(staged);
    assert_eq!(engine.mitm().module_status().unwrap()[0].name, "m-fail");
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    assert_eq!(engine.mitm().module_status().unwrap()[0].name, "m-next");

    // 4. A switch to home B waits for the gate and closes old store A.
    let other_home = tempfile::tempdir().unwrap();
    let old_store_a = engine.mitm().resource_store().unwrap();
    let held_a = gate.clone().lock_owned().await;
    let switch_engine = Arc::clone(&engine);
    let other_path = other_home.path().to_str().unwrap().to_string();
    let switch_task = tokio::spawn(async move { switch_engine.init_async(&other_path, 42).await });
    timeout(PATIENCE, async {
        while engine.state.try_lock().is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("home switch A -> B entered switch task");
    assert!(
        !switch_task.is_finished(),
        "home switch A -> B must wait for the gate's holder"
    );
    drop(held_a);
    timeout(PATIENCE, switch_task)
        .await
        .unwrap()
        .unwrap()
        .expect("switch to home B must succeed once the gate clears");
    assert!(
        old_store_a.applied().is_none(),
        "switching home A -> B must close old store A"
    );
    drop(old_store_a);
    drop(store);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

/// What a home holds after `url` was fetched; written before the home is opened.
fn seed_fetched(home: &std::path::Path, url: &str, content: &str) {
    use concord_config::mitm::modules::{MANAGED_DIR, MITM_DIR, stored_name};

    let name = stored_name(url, content.as_bytes());
    std::fs::create_dir_all(home.join(MANAGED_DIR)).unwrap();
    std::fs::write(home.join(MANAGED_DIR).join(&name), content).unwrap();
    let index = serde_json::json!({
        "version": 2,
        "urls": { url: { "file": name, "size": content.len() } }
    });
    std::fs::write(
        home.join(MITM_DIR).join("module-resources.json"),
        index.to_string(),
    )
    .unwrap();
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_cancelled_before_handover_preserves_old_services_options_and_events() {
    use concord_common::{Change, CoreEvent, EventSink};

    #[derive(Default)]
    struct AppliedCounter {
        applied: AtomicUsize,
        drained: tokio::sync::Notify,
    }

    impl AppliedCounter {
        async fn wait_fifo(&self, engine: &Engine) {
            {
                let mut seq = engine.intent.lock().await;
                let fence = Change::Selected {
                    group: String::new(),
                    proxy: String::new(),
                };
                engine.publish_change(&mut seq, Origin::Host, fence);
            }
            timeout(PATIENCE, self.drained.notified())
                .await
                .expect("ordered event queue did not deliver its fence");
        }
    }

    impl EventSink for AppliedCounter {
        fn enabled(&self) -> bool {
            true
        }

        fn publish(&self, event: CoreEvent) {
            if let CoreEvent::State(state) = event {
                match state.change {
                    Change::Applied => {
                        self.applied.fetch_add(1, Ordering::SeqCst);
                    }
                    Change::Selected { group, .. } if group.is_empty() => self.drained.notify_one(),
                    _ => {}
                }
            }
        }
    }

    let events = Arc::new(AppliedCounter::default());
    let engine = Engine::new(EngineConfig {
        platform: Arc::new(concord_platform::NativePlatform::new()),
        sink: events.clone(),
        host: crate::HostProfile::native(),
    });
    let home = tempfile::tempdir().unwrap();
    seed_fetched(home.path(), "https://old.test/old.js", "$done({ old: 1 });");
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let cfg_old = "\
mixed-port: 0
mitm:
  enable: true
  modules:
    - name: m-old
      text: \"[Script]\\nOld = type=generic, script-path=https://old.test/old.js\\n\"
rules:
  - MATCH,DIRECT
";
    let old_opts = CoreOptions {
        test_url: concord_common::TestUrl::new("http://127.0.0.1:1/old"),
        delay_test_timeout: 2000,
        skip_cert_verify: false,
        mitm_capture: true,
        mitm_trusted_ca: Some("aa:bb".to_string()),
        ..CoreOptions::default()
    };
    std::fs::write(home.path().join("config.yaml"), cfg_old).unwrap();
    engine
        .setup_as(
            Origin::Host,
            SetupRequest {
                source: crate::ProfileSource::Working,
                selected: Default::default(),
                options: old_opts.clone(),
            },
        )
        .await
        .unwrap();
    events.wait_fifo(&engine).await;
    let applied_before = events.applied.load(Ordering::SeqCst);
    assert_eq!(applied_before, 1, "initial Applied event delivered");
    let old_stop = engine
        .state
        .lock()
        .await
        .as_ref()
        .expect("old Applied active")
        .stop
        .clone();

    // Cancelling setup_as while it waits on the gate leaves old services, old options
    // (capture & trusted CA) and host events completely unchanged.
    std::fs::write(
        home.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let gate = engine.mitm().gate();
    let held_gate = gate.clone().lock_owned().await;
    let held = Arc::strong_count(&gate);
    let cancel_opts = CoreOptions {
        test_url: concord_common::TestUrl::new("http://127.0.0.1:1/cancelled"),
        delay_test_timeout: 4000,
        skip_cert_verify: true,
        mitm_capture: false,
        mitm_trusted_ca: Some("ee:ff".to_string()),
        ..CoreOptions::default()
    };
    let waiting = tokio::spawn({
        let e = Arc::clone(&engine);
        async move {
            e.setup_as(
                Origin::Host,
                SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: Default::default(),
                    options: cancel_opts,
                },
            )
            .await
        }
    });
    wait_for_clone(&gate, held)
        .await
        .expect("setup queued on the gate");
    assert!(
        !waiting.is_finished(),
        "setup must wait on the gate before handover"
    );
    waiting.abort();
    assert!(waiting.await.unwrap_err().is_cancelled());
    drop(held_gate);
    drop(gate.lock().await);
    events.wait_fifo(&engine).await;
    assert!(!old_stop.is_cancelled());
    assert_eq!(engine.mitm().module_status().unwrap()[0].name, "m-old");
    assert_eq!(
        engine.mitm().run_script("Old").await.unwrap().result,
        r#"{"old":1}"#
    );
    assert!(
        engine.mitm().capture_option(),
        "cancelled setup waiting on gate must not mutate mitm_capture"
    );
    assert_eq!(
        engine.mitm().trusted_ca_option().as_deref(),
        Some("aa:bb"),
        "cancelled setup waiting on gate must not mutate mitm_trusted_ca"
    );
    assert_eq!(
        engine.shared.options.current.load().test_url.as_deref(),
        Some("http://127.0.0.1:1/old")
    );
    assert_eq!(events.applied.load(Ordering::SeqCst), applied_before);

    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_switch_waits_for_the_gate_closes_a_before_b_and_waits_for_a_setup_in_flight() {
    use concord_config::mitm::modules::{MANAGED_DIR, stored_name};

    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };

    // Part A: Download on home A paused at the HTTP origin -> switch A -> B closes A first ->
    // releasing A's HTTP response must neither write A's index nor remove from its managed/.
    let engine = bare_engine();
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    engine
        .init_async(home_a.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let store_a = engine.mitm().resource_store().unwrap();

    let canary_name = stored_name("https://canary.test/unreferenced.js", b"canary");
    let canary_path = home_a.path().join(MANAGED_DIR).join(&canary_name);
    std::fs::create_dir_all(home_a.path().join(MANAGED_DIR)).unwrap();
    std::fs::write(&canary_path, b"canary").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port_a = listener.local_addr().unwrap().port();
    let (dl_in_tx, dl_in_rx) = tokio::sync::oneshot::channel::<()>();
    let (dl_rel_tx, dl_rel_rx) = tokio::sync::oneshot::channel::<()>();
    let srv_a = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        assert!(
            sock.read(&mut buf).await.unwrap() > 0,
            "expected the A request"
        );
        dl_in_tx.send(()).unwrap();
        dl_rel_rx.await.unwrap();
        let body = "$done({ from: 'a' });";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        sock.write_all(response.as_bytes()).await
    });
    let url_a = format!("http://127.0.0.1:{port_a}/a.js");
    let cfg_a = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-a\n      text: \"[Script]\\nA = type=generic, script-path={url_a}\\n\"\nrules:\n  - MATCH,DIRECT\n"
    );
    std::fs::write(home_a.path().join("config.yaml"), cfg_a).unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    timeout(PATIENCE, dl_in_rx).await.unwrap().unwrap();

    let index_a_before = std::fs::read(home_a.path().join("mitm/module-resources.json")).ok();
    engine
        .init_async(home_b.path().to_str().unwrap(), 1)
        .await
        .expect("switch A -> B must succeed");
    assert!(store_a.applied().is_none(), "store A must be closed");
    assert_eq!(engine.home().unwrap().root(), home_b.path());

    dl_rel_tx.send(()).unwrap();
    match timeout(PATIENCE, srv_a)
        .await
        .expect("A's HTTP server did not finish")
        .expect("A's HTTP server panicked")
    {
        Ok(()) => {}
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
            ) => {}
        Err(err) => panic!("A's late response failed unexpectedly: {err}"),
    }

    // Part B: While the gate is held, switch B -> C waits without publishing C; releasing it
    // closes B and publishes C.
    let home_c = tempfile::tempdir().unwrap();
    let gate = engine.mitm().gate();
    let held_b = gate.clone().lock_owned().await;
    let held = Arc::strong_count(&gate);
    let switch_bc = tokio::spawn({
        let e = Arc::clone(&engine);
        let p = home_c.path().to_str().unwrap().to_string();
        async move { e.init_async(&p, 2).await }
    });
    wait_for_clone(&gate, held)
        .await
        .expect("home switch B -> C queued on the gate");
    assert!(
        !switch_bc.is_finished(),
        "home switch B -> C must wait on the gate before closing B and publishing C"
    );
    assert_eq!(
        engine.home().unwrap().root(),
        home_b.path(),
        "home C must not be published while the gate is held"
    );
    drop(held_b);
    timeout(PATIENCE, switch_bc)
        .await
        .unwrap()
        .unwrap()
        .expect("switch B -> C must succeed once the gate clears");
    assert_eq!(engine.home().unwrap().root(), home_c.path());
    // Part C: a setup on home C holds the config guard, so a switch C -> D waits for
    //         it: a sync init refuses at once, an async one commits C's setup first.
    let home_d = tempfile::tempdir().unwrap();
    let store_c = engine.mitm().resource_store().unwrap();
    let (prep_in_tx, prep_in_rx) = tokio::sync::oneshot::channel();
    let (prep_rel_tx, prep_rel_rx) = tokio::sync::oneshot::channel();
    *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
        Some((prep_in_tx, prep_rel_rx));
    std::fs::write(
        home_c.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let stale_setup = tokio::spawn({
        let e = Arc::clone(&engine);
        async move { e.setup_as(Origin::Host, empty_setup()).await }
    });
    timeout(PATIENCE, prep_in_rx).await.unwrap().unwrap();
    assert!(Arc::ptr_eq(
        &store_c,
        &engine.mitm().resource_store().unwrap()
    ));
    let switch_cd = super::commit_tests::init_behind_commit(&engine, home_d.path(), 3).await;
    let _ = prep_rel_tx.send(());
    timeout(PATIENCE, stale_setup)
        .await
        .unwrap()
        .unwrap()
        .expect("the setup that held the config commits on C before the switch");
    timeout(PATIENCE, switch_cd)
        .await
        .unwrap()
        .unwrap()
        .expect("switch C -> D after the commit");
    assert!(store_c.applied().is_none());
    assert_eq!(engine.home().unwrap().root(), home_d.path());
    drop(store_c);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    // The refresh and its blocking publication work are tracked by the engine.
    assert!(
        engine.tasks.is_empty(),
        "shutdown must finish A's tracked download"
    );
    assert_eq!(
        store_a.stored(&url_a),
        None,
        "closed store A must not publish late download"
    );
    assert_eq!(
        std::fs::read(home_a.path().join("mitm/module-resources.json")).ok(),
        index_a_before,
        "closed store A must not write index after home switch"
    );
    assert!(
        canary_path.is_file(),
        "closed store A must not remove from managed/ after home switch"
    );
}

#[test]
fn init_async_home_switch_waits_for_the_config_without_blocking_single_worker() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();

    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    let path_a = home_a.path().to_str().unwrap().to_string();
    let path_b = home_b.path().to_str().unwrap().to_string();
    let root_b = home_b.path().to_path_buf();

    let (done_tx, done_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    rt.spawn(async move {
        let engine = bare_engine();
        engine.init_async(&path_a, 0).await.unwrap();
        std::fs::write(
            std::path::Path::new(&path_a).join("config.yaml"),
            "mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n",
        )
        .unwrap();
        let store_a = engine.mitm().resource_store().unwrap();
        let (in_tx, in_rx) = tokio::sync::oneshot::channel();
        let (rel_tx, rel_rx) = tokio::sync::oneshot::channel();
        *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
            Some((in_tx, rel_rx));

        let setup_task = tokio::spawn({
            let e = Arc::clone(&engine);
            async move {
                e.setup_as(
                    Origin::Host,
                    SetupRequest {
                        source: crate::ProfileSource::Working,
                        selected: Default::default(),
                        options: CoreOptions::default(),
                    },
                )
                .await
            }
        });
        in_rx.await.unwrap();

        let switch =
            super::commit_tests::init_behind_commit(&engine, std::path::Path::new(&path_b), 1)
                .await;
        // Proves the sole Tokio worker is NOT blocked while init_async queues for the config guard.
        let worker_alive = tokio::spawn(async { true }).await.unwrap_or(false);
        let still_waiting = !switch.is_finished();
        let _ = rel_tx.send(());
        let switch_res = switch.await.map_err(|e| e.to_string());
        let setup_res = setup_task.await.map_err(|e| e.to_string());
        let outcome = match (switch_res, setup_res) {
            (Ok(Ok(())), Ok(Ok(()))) if worker_alive && still_waiting => {
                if store_a.applied().is_some() {
                    Err("store A must be closed after init_async switch".to_string())
                } else if engine.home().unwrap().root() != root_b {
                    Err("engine home must be home B after init_async switch".to_string())
                } else {
                    Ok(())
                }
            }
            (switch_res, setup_res) => Err(format!(
                "worker_alive={worker_alive}, still_waiting={still_waiting}, switch={switch_res:?}, setup={setup_res:?}"
            )),
        };
        drop(store_a);
        engine.shutdown().await;
        let _ = done_tx.send(outcome);
    });

    match done_rx.recv_timeout(PATIENCE) {
        Ok(Ok(())) => rt.shutdown_timeout(PATIENCE),
        Ok(Err(msg)) => {
            rt.shutdown_background();
            panic!("init_async single-worker test failed: {msg}");
        }
        Err(_) => {
            rt.shutdown_background();
            panic!("init_async deadlocked single-worker Tokio runtime while waiting on the gate");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn init_async_dropped_while_closing_the_old_store_still_completes_the_switch() {
    async fn serve_dynamic(
        body: Arc<std::sync::Mutex<Vec<u8>>>,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let payload = concord_common::sync::lock(&body).clone();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(&payload).await;
            }
        });
        (port, task)
    }

    let empty_setup = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    let wait_open = |engine: &Arc<Engine>| {
        let engine = Arc::clone(engine);
        async move {
            timeout(PATIENCE, async {
                while engine.state.try_lock().is_err() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("independent init switch task must finish and free the config")
        }
    };

    let engine = bare_engine();
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();

    // 1. Make home A Active with a fetched module, then drop init_async while switch task waits
    //    on the gate -> independent switch owner finishes closing A and publishing B.
    engine
        .init_async(home_a.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let body_a = Arc::new(std::sync::Mutex::new(b"$done({ from: 'a-v1' });".to_vec()));
    let (port_a, srv_a) = serve_dynamic(Arc::clone(&body_a)).await;
    let url_a = format!("http://127.0.0.1:{port_a}/a.js");
    std::fs::write(
        home_a.path().join("config.yaml"),
        format!(
            "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-a\n      text: \"[Script]\\nA = type=generic, script-path={url_a}\\n\"\nrules:\n  - MATCH,DIRECT\n"
        ),
    )
    .unwrap();
    engine.setup_as(Origin::Host, empty_setup()).await.unwrap();
    let store_a = engine.mitm().resource_store().unwrap();
    timeout(PATIENCE, async {
        while store_a.stored(&url_a).is_none() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("home A initial module fetch succeeded");
    let gate = engine.mitm().gate();
    let held_a = gate.clone().lock_owned().await;

    let holders = Arc::strong_count(&gate);
    let init_ab = tokio::spawn({
        let e = Arc::clone(&engine);
        let p = home_b.path().to_str().unwrap().to_string();
        async move { e.init_async(&p, 1).await }
    });
    wait_for_clone(&gate, holders)
        .await
        .expect("the init did not queue to close home A");
    init_ab.abort();
    let _ = init_ab.await;
    drop(held_a);

    wait_open(&engine).await;
    assert!(store_a.applied().is_none(), "store A must be closed");
    assert_eq!(
        engine.home().unwrap().root(),
        home_b.path(),
        "dropping init_async while waiting on the gate must still complete B publish"
    );
    assert_eq!(engine.sdk_version(), 1);
    srv_a.abort();
    drop(store_a);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_switch_waits_for_a_setup_that_read_the_old_home() {
    let events = Arc::new(RecordEvents(Default::default()));
    let engine = Engine::new(EngineConfig {
        host: crate::HostProfile::native(),
        platform: Arc::new(concord_platform::NativePlatform::default()),
        sink: events.clone(),
    });
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    engine
        .init_async(home_a.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    std::fs::write(
        home_a.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-from-a\n      text: \"[Script]\\nOnlyA = type=generic, script-path=https://only-a.test/a.js\\n\"\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();

    let (read_in_tx, read_in_rx) = tokio::sync::oneshot::channel();
    let (read_rel_tx, read_rel_rx) = tokio::sync::oneshot::channel();
    *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
        Some((read_in_tx, read_rel_rx));

    let setup_task = tokio::spawn({
        let e = Arc::clone(&engine);
        async move {
            e.setup_as(
                Origin::Host,
                SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: Default::default(),
                    options: CoreOptions::default(),
                },
            )
            .await
        }
    });
    timeout(PATIENCE, read_in_rx).await.unwrap().unwrap();

    // A switch to B asked for after setup_as read home A's config waits for that setup.
    let switch = super::commit_tests::init_behind_commit(&engine, home_b.path(), 1).await;
    assert_eq!(engine.home().unwrap().root(), home_a.path());
    let _ = read_rel_tx.send(());
    timeout(PATIENCE, setup_task)
        .await
        .unwrap()
        .unwrap()
        .expect("the setup that read home A commits on home A");
    timeout(PATIENCE, switch)
        .await
        .unwrap()
        .unwrap()
        .expect("switch A -> B after the setup");
    // Only a profile in force fetches its modules' missing files, and the setup starts that
    // before it lets the switch in; the modules read once it returns may already be home B's.
    super::commit_tests::until(
        "home A's setup must have committed its module before the switch",
        || {
            concord_common::sync::lock(&events.0)
                .iter()
                .any(|(name, _)| name == "m-from-a")
        },
    )
    .await;
    assert!(
        engine.mitm().module_status().unwrap().is_empty(),
        "home B must not inherit modules from home A's setup"
    );
    let index_b = std::fs::read_to_string(home_b.path().join("mitm/module-resources.json"))
        .unwrap_or_default();
    assert!(
        !index_b.contains("only-a.test"),
        "home B's resource index must not name home A's resources: {index_b}"
    );
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    // After shutdown clears the active MITM term, snapshot_active must fail with closed (never
    // return None and skip MITM installation).
    let snap_err = engine
        .mitm()
        .snapshot_active()
        .err()
        .expect("snapshot_active after shutdown must return Err(closed), never skip");
    assert!(
        snap_err.to_string().contains("closed"),
        "expected closed error from snapshot_active after shutdown, got: {snap_err}"
    );
    assert!(
        engine.home().is_none(),
        "home must be cleared with active term on shutdown"
    );
    let public_setup_err = engine
        .setup_as(
            Origin::Host,
            SetupRequest {
                source: crate::ProfileSource::Working,
                selected: Default::default(),
                options: CoreOptions::default(),
            },
        )
        .await
        .expect_err("public setup_as after shutdown must return Err");
    assert!(
        public_setup_err.to_string().contains(NOT_INITIALIZED),
        "expected not initialized error from public setup_as after shutdown, got: {public_setup_err}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_switch_waits_for_a_setup_that_has_read_its_profile() {
    let engine = bare_engine();
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    engine
        .init_async(home_a.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let store_a = engine.mitm().resource_store().unwrap();

    std::fs::write(
        home_a.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m-race\n      text: \"\"\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();

    let (collect_in_tx, collect_in_rx) = tokio::sync::oneshot::channel();
    let (collect_rel_tx, collect_rel_rx) = tokio::sync::oneshot::channel();
    *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
        Some((collect_in_tx, collect_rel_rx));

    let setup_task = tokio::spawn({
        let e = Arc::clone(&engine);
        async move {
            e.setup_as(
                Origin::Host,
                SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: Default::default(),
                    options: CoreOptions::default(),
                },
            )
            .await
        }
    });
    timeout(PATIENCE, collect_in_rx).await.unwrap().unwrap();

    // A switch to B asked for after setup read config and captured home A's ActiveTerm, while
    // holding the config guard, waits for the setup: it commits on home A, then A closes.
    let switch = super::commit_tests::init_behind_commit(&engine, home_b.path(), 1).await;
    assert!(
        Arc::ptr_eq(&store_a, &engine.mitm().resource_store().unwrap()),
        "store A must stay open until the setup commits"
    );

    let _ = collect_rel_tx.send(());
    timeout(PATIENCE, setup_task)
        .await
        .unwrap()
        .unwrap()
        .expect("the setup commits on home A");
    timeout(PATIENCE, switch)
        .await
        .unwrap()
        .unwrap()
        .expect("switch A -> B after the setup");
    assert!(store_a.applied().is_none(), "store A must be closed");

    assert!(
        engine.mitm().module_status().unwrap().is_empty(),
        "home B must remain untouched"
    );
    drop(store_a);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_tunnel_assoc_handle_without_close_tears_down_session_and_counters() {
    use concord_common::{
        Address, FlowHandler, InboundInfo, InboundKind, UdpFlow, UdpPayload, UdpReply,
    };
    use tokio::sync::Notify;

    struct EchoReply {
        got: Notify,
    }

    impl UdpReply for EchoReply {
        fn poll_write_back(
            &self,
            _cx: &mut std::task::Context<'_>,
            _payload: &[u8],
            _from: &Address,
        ) -> std::task::Poll<std::io::Result<()>> {
            self.got.notify_waiters();
            std::task::Poll::Ready(Ok(()))
        }
    }

    let echo = concord_test_support::udp_echo().await;
    let (engine, _port, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let assoc = engine
        .shared
        .tunnel
        .open_udp_assoc()
        .expect("Tunnel must provide UdpAssoc handle");
    let reply_impl = Arc::new(EchoReply { got: Notify::new() });
    let reply: Arc<dyn UdpReply> = reply_impl.clone();
    let got = reply_impl.got.notified();
    tokio::pin!(got);

    let inbound = InboundInfo::new(InboundKind::Socks5);
    assoc.handle(
        UdpFlow {
            inbound: &inbound,
            src: SocketAddr::from(([127, 0, 0, 1], 45001)),
            conn: 7001,
            dst: Address::Socket(echo),
            dscp: 0,
        },
        UdpPayload::Borrowed(b"drop-handle-ping"),
        &reply,
    );
    timeout(PATIENCE, got)
        .await
        .expect("direct UDP echo via TunnelAssocHandle timed out");
    assert_eq!(
        engine
            .connections()
            .into_iter()
            .filter(|c| c.meta.network == concord_common::Network::Udp)
            .count(),
        1
    );

    // Drop the external handle directly WITHOUT calling `assoc.close()`.
    drop(assoc);

    let torn_down = timeout(Duration::from_secs(2), async {
        loop {
            let active = engine
                .connections()
                .into_iter()
                .filter(|c| c.meta.network == concord_common::Network::Udp)
                .count();
            if active == 0 {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(
        torn_down.is_ok(),
        "dropping TunnelAssocHandle without close() must immediately tear down its UDP session"
    );
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_hands_the_hosts_trust_to_the_section_it_publishes() {
    use concord_common::intercept::InterceptFlow;
    use concord_common::{Address, ConnTiming, FlowMeta, InboundInfo, InboundKind, Network};

    let engine = bare_engine();
    let home = tempfile::tempdir().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let current = engine.mitm().current_mitm().unwrap();
    let pin = current.generate_certificate().unwrap().fingerprint;
    let cfg = format!(
        "mixed-port: 0\nmitm:\n  enable: true\n  hostname: [example.test]\n  ca-fingerprint: \"{pin}\"\nrules:\n  - MATCH,DIRECT\n"
    );
    let write = |cfg: &str| std::fs::write(home.path().join("config.yaml"), cfg).unwrap();
    let flow = InterceptFlow {
        meta: FlowMeta {
            network: Network::Udp,
            inbound: InboundInfo::new(InboundKind::Http),
            src: "127.0.0.1:40000".parse().unwrap(),
            dst: Address::new("example.test", 443),
            dscp: 0,
        },
        name: FlowName::Given("example.test".into()),
        dst_ip: None,
        port: 443,
        timing: ConnTiming::default(),
        dns_queries: Vec::new(),
    };

    // QUIC is dropped only for a host whose TLS would be decrypted.
    // The second text splits a character at a byte offset of two, in either place a pin is read.
    let odd = "a\u{4e2d}\u{6587}b";
    let cases = [
        (pin.as_str(), pin.as_str(), true),
        (pin.as_str(), "11:22:33:44", false),
        (pin.as_str(), odd, false),
        (odd, pin.as_str(), false),
        (pin.as_str(), pin.as_str(), true),
    ];
    for (in_config, trusted, decrypts) in cases {
        write(&cfg.replace(&pin, in_config));
        engine
            .setup_as(
                Origin::Host,
                SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: Default::default(),
                    options: CoreOptions {
                        mitm_trusted_ca: Some(trusted.to_string()),
                        ..CoreOptions::default()
                    },
                },
            )
            .await
            .unwrap();
        let interceptor = engine.mitm().interceptor().expect("MITM interceptor");
        assert_eq!(
            interceptor.drop_quic(&flow),
            decrypts,
            "{in_config} {trusted}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn home_switch_reads_capture_and_trusted_ca_after_the_setup_in_flight() {
    let engine = bare_engine();
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    engine
        .init_async(home_a.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let cfg = "mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n";
    std::fs::write(home_a.path().join("config.yaml"), cfg).unwrap();
    engine
        .setup_as(
            Origin::Host,
            SetupRequest {
                source: crate::ProfileSource::Working,
                selected: Default::default(),
                options: CoreOptions {
                    mitm_capture: true,
                    mitm_trusted_ca: Some("AA:BB:CC:DD".to_string()),
                    ..CoreOptions::default()
                },
            },
        )
        .await
        .unwrap();
    assert!(engine.mitm().capture_option());
    assert!(engine.mitm().current_mitm().unwrap().capture_enabled());
    // A setup_as on home A that turns capture OFF and updates trusted_ca pauses holding the
    // config guard; init_async(home_b) queues behind it; once the setup is released, B MUST read
    // the updated settings at publish time (never stale values).
    let store_a = engine.mitm().resource_store().unwrap();
    let (in_tx, in_rx) = tokio::sync::oneshot::channel();
    let (rel_tx, rel_rx) = tokio::sync::oneshot::channel();
    *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
        Some((in_tx, rel_rx));

    let setup_task = tokio::spawn({
        let e = Arc::clone(&engine);
        async move {
            e.setup_as(
                Origin::Host,
                SetupRequest {
                    source: crate::ProfileSource::Working,
                    selected: Default::default(),
                    options: CoreOptions {
                        mitm_capture: false,
                        mitm_trusted_ca: Some("11:22:33:44".to_string()),
                        ..CoreOptions::default()
                    },
                },
            )
            .await
        }
    });
    timeout(PATIENCE, in_rx).await.unwrap().unwrap();

    let switch_task = super::commit_tests::init_behind_commit(&engine, home_b.path(), 1).await;
    let _ = rel_tx.send(());

    timeout(PATIENCE, setup_task)
        .await
        .unwrap()
        .unwrap()
        .expect("setup_as updating capture/trusted_ca succeeded");
    timeout(PATIENCE, switch_task)
        .await
        .unwrap()
        .unwrap()
        .expect("init_async to home B succeeded");

    assert!(
        !engine.mitm().capture_option(),
        "service capture option must reflect setup_as turning capture off"
    );
    let mitm_b = engine.mitm().current_mitm().unwrap();
    assert!(
        !mitm_b.capture_enabled(),
        "published home B Mitm must inherit capture=false from the publish boundary"
    );
    assert_eq!(
        mitm_b.trusted_ca_fingerprint().as_deref(),
        Some("11:22:33:44"),
        "published home B Mitm must inherit updated trusted_ca from the publish boundary"
    );
    assert!(
        !mitm_b.is_running(),
        "published home B Mitm must reflect running=false"
    );
    drop(store_a);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_init_naming_the_home_through_a_link_keeps_its_store_and_files() {
    use concord_config::mitm::modules::{MANAGED_DIR, stored_name};

    let engine = bare_engine();
    let home = tempfile::tempdir().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let store = engine.mitm().resource_store().unwrap();
    // As a refresh leaves a file it has put in place and not yet named in the index.
    std::fs::create_dir_all(home.path().join(MANAGED_DIR)).unwrap();
    let name = stored_name("https://canary.test/unnamed.js", b"canary");
    let unnamed = home.path().join(MANAGED_DIR).join(name);
    std::fs::write(&unnamed, b"canary").unwrap();
    let holder = tempfile::tempdir().unwrap();
    let link = holder.path().join("home");
    std::os::unix::fs::symlink(home.path(), &link).unwrap();

    engine.init_async(link.to_str().unwrap(), 0).await.unwrap();

    assert!(
        Arc::ptr_eq(&store, &engine.mitm().resource_store().unwrap()),
        "a second store opened on the same directory"
    );
    assert!(unnamed.is_file(), "the file was swept");
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_path_reinit_rejects_mismatched_access_backend_and_reuses_single_home() {
    use std::os::unix::fs::MetadataExt;

    let engine = bare_engine();
    let dir = tempfile::tempdir().unwrap();
    let meta = std::fs::metadata(dir.path()).unwrap();
    let (uid, gid) = (meta.uid(), meta.gid());

    // 1. Plain init followed by Unix-owner init on the same path must fail and preserve Plain.
    engine
        .init_with_home(concord_platform::HomeDir::new(dir.path()), 10)
        .await
        .unwrap();
    let plain_home = engine.home().unwrap();
    let err = engine
        .init_with_home(
            concord_platform::HomeDir::with_owner(dir.path(), uid, gid),
            11,
        )
        .await
        .expect_err("same-path re-init with different access backend must fail");
    assert!(
        err.to_string().contains("access policy"),
        "expected access policy mismatch error, got: {err}"
    );
    assert!(
        Arc::ptr_eq(&plain_home, &engine.home().unwrap()),
        "rejected re-init must keep original HomeDir"
    );
    assert_eq!(engine.sdk_version(), 10);

    // 2. Same-path re-init with matching Plain backend succeeds and returns the exact single Arc.
    engine
        .init_with_home(concord_platform::HomeDir::new(dir.path()), 12)
        .await
        .unwrap();
    assert!(
        Arc::ptr_eq(&plain_home, &engine.home().unwrap()),
        "matching same-path re-init must reuse the single existing HomeDir Arc"
    );
    assert_eq!(engine.sdk_version(), 12);

    // 3. Reverse direction after shutdown: Unix-owner init rejects Plain re-init, accepts Unix-owner.
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    engine
        .init_with_home(
            concord_platform::HomeDir::with_owner(dir.path(), uid, gid),
            20,
        )
        .await
        .unwrap();
    let unix_home = engine.home().unwrap();
    let err2 = engine
        .init_with_home(concord_platform::HomeDir::new(dir.path()), 21)
        .await
        .expect_err("same-path Plain re-init over Unix-owner home must fail");
    assert!(
        err2.to_string().contains("access policy"),
        "expected access policy mismatch error, got: {err2}"
    );
    assert!(Arc::ptr_eq(&unix_home, &engine.home().unwrap()));
    assert_eq!(engine.sdk_version(), 20);

    engine
        .init_with_home(
            concord_platform::HomeDir::with_owner(dir.path(), uid, gid),
            22,
        )
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&unix_home, &engine.home().unwrap()));
    assert_eq!(engine.sdk_version(), 22);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_that_cannot_be_saved_leaves_the_module_index_alone() {
    let home = tempfile::tempdir().unwrap();
    let url = "https://stored.test/a.js";
    seed_fetched(home.path(), url, "$done({});");
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        format!(
            "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: m\n      text: \"[Script]\\nA = type=generic, script-path={url}\\n\"\nrules:\n  - MATCH,DIRECT\n"
        ),
    )
    .unwrap();
    engine.setup(super::tests::setup_request()).await.unwrap();
    let index = home.path().join("mitm/module-resources.json");
    let before = std::fs::read_to_string(&index).unwrap();
    assert!(before.contains(url), "{before}");

    std::fs::remove_file(home.path().join("accepted.json")).unwrap();
    std::fs::create_dir(home.path().join("accepted.json")).unwrap();
    let refused = engine
        .setup(SetupRequest {
            source: crate::ProfileSource::Text(
                b"mixed-port: 0\nmitm:\n  enable: true\n  modules: []\nrules:\n  - MATCH,DIRECT\n"
                    .to_vec(),
            ),
            ..super::tests::setup_request()
        })
        .await;
    assert!(
        refused.is_err(),
        "what the profile was accepted as cannot be saved"
    );
    assert_eq!(
        std::fs::read_to_string(&index).unwrap(),
        before,
        "the index dropped a module the saved profile still lists"
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_overlapping_setups_the_one_admitted_later_stays() {
    let home = tempfile::tempdir().unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let text = |module: &str| {
        format!(
            "mixed-port: 0\nmitm:\n  enable: true\n  modules:\n    - name: {module}\n      text: \"\"\nrules:\n  - MATCH,DIRECT\n"
        )
        .into_bytes()
    };
    let setup = |module: &str| {
        let engine = Arc::clone(&engine);
        let source = crate::ProfileSource::Text(text(module));
        tokio::spawn(async move {
            engine
                .setup(SetupRequest {
                    source,
                    ..super::tests::setup_request()
                })
                .await
        })
    };

    let (read_tx, read_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
    *concord_common::sync::lock(&engine.pause_after_setup_read_before_prepare) =
        Some((read_tx, resume_rx));
    let first = setup("m-first");
    timeout(PATIENCE, read_rx).await.unwrap().unwrap();
    assert!(
        engine.state.try_lock().is_err(),
        "a setup let go of the config before committing"
    );
    let holders = Arc::strong_count(&engine.state);
    let second = setup("m-second");
    wait_for_clone(&engine.state, holders)
        .await
        .expect("the second setup did not queue for the config");
    resume_tx.send(()).unwrap();
    for setup in [first, second] {
        timeout(PATIENCE, setup).await.unwrap().unwrap().unwrap();
    }

    assert!(super::commit_tests::saved_with(&engine, "name: m-second"));
    assert_eq!(engine.mitm().module_status().unwrap()[0].name, "m-second");
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_local_map_file_applied_again_is_answered_from_the_last_apply() {
    use concord_common::{Address, ConnTiming, FlowMeta, InboundInfo, InboundKind, Network};

    let flow = || InterceptFlow {
        meta: FlowMeta {
            dscp: 0,
            network: Network::Tcp,
            inbound: InboundInfo::new(InboundKind::Http),
            src: SocketAddr::from((Ipv4Addr::LOCALHOST, 12345)),
            dst: Address::new("example.test", 80),
        },
        name: FlowName::Given("example.test".into()),
        dst_ip: None,
        port: 80,
        timing: ConnTiming::start(),
        dns_queries: Vec::new(),
    };
    let home = tempfile::tempdir().unwrap();
    let resources = home
        .path()
        .join(concord_config::mitm::modules::RESOURCES_DIR);
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        "mixed-port: 0\nmitm:\n  enable: true\n  hostname:\n    - example.test\n  map-local:\n    - '^http://example\\.test/big data=big.bin'\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    let engine = bare_engine();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    let request = || SetupRequest {
        source: crate::ProfileSource::Working,
        selected: Default::default(),
        options: CoreOptions::default(),
    };
    for (applied, fill) in b"ab".iter().copied().enumerate() {
        // Larger than a piece held in memory, so it is answered from the saved body's range.
        let payload = vec![fill; 48 * 1024];
        std::fs::write(resources.join("big.bin"), &payload).unwrap();
        engine.setup_as(Origin::Host, request()).await.unwrap();
        if applied == 0 {
            engine.start_listeners().await;
        }
        let mut wire = Vec::new();
        let answered = timeout(PATIENCE, async {
            loop {
                let (mut client, side) = tokio::io::duplex(64 * 1024);
                let req = b"GET /big HTTP/1.1\r\nHost: example.test\r\nConnection: close\r\n\r\n";
                let offer = serve_mitm(&engine, flow(), side, req);
                wire.clear();
                let read = timeout(Duration::from_secs(1), client.read_to_end(&mut wire)).await;
                offer.abort();
                if read.is_ok() && chunked_body(&wire).as_ref() == Some(&payload) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await;
        let head = String::from_utf8_lossy(&wire[..wire.len().min(200)]).into_owned();
        let present = resources.join("big.bin").is_file();
        let warnings: Vec<String> = engine.warnings().iter().map(|w| format!("{w:?}")).collect();
        let status = format!("{:?}", engine.mitm().module_status());
        assert!(
            answered.is_ok(),
            "apply {applied} answered {head:?}: {present} {warnings:?} {status}"
        );
    }
    engine.shutdown().await;
}
