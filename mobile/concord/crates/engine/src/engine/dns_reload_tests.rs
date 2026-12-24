//! A config that takes over while the core's DNS listener is answering a question. The
//! question is answered by the config it arrived under: that config's resolver, and for an
//! upstream reached through an outbound or by the rules, that config's nodes, rules and mode.

use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

use arc_swap::ArcSwap;
use concord_common::Tasks;
use concord_tunnel::Runtime;
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use concord_common::sync::lock;
use concord_common::{CoreEvent, EventSink};
use concord_platform::NativePlatform;
use concord_test_support::port_to_bind_later;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::Semaphore;

use super::mesh_tests::{closing, held_nameserver, nameserver, until};
use super::tests::{running, running_as, setup_request};
use super::*;

/// A DNS server over TCP for which every name has the address `10.0.0.<last>`.
async fn tcp_nameserver(last: u8) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut len = [0u8; 2];
                while stream.read_exact(&mut len).await.is_ok() {
                    let mut query = vec![0u8; usize::from(u16::from_be_bytes(len))];
                    if stream.read_exact(&mut query).await.is_err() {
                        return;
                    }
                    let end = 12 + query[12..].iter().position(|byte| *byte == 0).unwrap() + 5;
                    let mut answer = query[..end].to_vec();
                    answer[2..4].copy_from_slice(&[0x81, 0x80]);
                    answer[6..12].copy_from_slice(&[0, 1, 0, 0, 0, 0]);
                    answer.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                    answer.extend_from_slice(&[10, 0, 0, last]);
                    let framed = [&(answer.len() as u16).to_be_bytes()[..], &answer].concat();
                    if stream.write_all(&framed).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

fn question(name: &str) -> Vec<u8> {
    let mut question = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        question.push(label.len() as u8);
        question.extend_from_slice(label.as_bytes());
    }
    question.extend_from_slice(&[0, 0, 1, 0, 1]);
    question
}

/// The address a DNS answer gives, when it is one answer without an error.
fn address(answer: &[u8]) -> Option<[u8; 4]> {
    let answered = answer.get(3)? & 0x0f == 0 && answer.get(6..8)? == [0, 1];
    answered.then(|| answer[answer.len() - 4..].try_into().unwrap())
}

/// A question on its way to the core's DNS listener.
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn asking(listen: u16, name: &str) -> UdpSocket {
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let to = (Ipv4Addr::LOCALHOST, listen);
    client.send_to(&question(name), to).await.unwrap();
    client
}

async fn answered(client: &UdpSocket) -> Option<[u8; 4]> {
    let mut answer = [0u8; 512];
    let patience = Duration::from_secs(5);
    let len = tokio::time::timeout(patience, client.recv(&mut answer)).await;
    address(&answer[..len.ok()?.ok()?])
}

/// The address a question to the core's DNS listener is answered with.
async fn ask(listen: u16, name: &str) -> Option<[u8; 4]> {
    answered(&asking(listen, name).await).await
}

struct Halfway {
    chains: Mutex<Vec<String>>,
}

impl EventSink for Halfway {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::Request(record) = event {
            lock(&self.chains).push(record.chains.join(" "));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_question_that_arrives_while_a_config_takes_over_is_answered_by_one_config() {
    let plain = nameserver().await;
    let (before, after) = (tcp_nameserver(1).await, tcp_nameserver(2).await);
    let listen = port_to_bind_later();
    let config = |mode: &str, upstream: u16, way: &str, rule: &str| {
        format!(
            "mode: {mode}\n\
             dns:\n  enable: true\n  listen: 127.0.0.1:{listen}\n  respect-rules: true\n  \
             proxy-server-nameserver: ['127.0.0.1:{plain}']\n  \
             nameserver: ['tcp://127.0.0.1:{upstream}']\n\
             proxies:\n  - {{name: {way}, type: direct}}\n\
             rules:\n  - MATCH,{rule}\n"
        )
    };
    let sink = Arc::new(Halfway {
        chains: Mutex::default(),
    });
    let engine = Engine::new(EngineConfig {
        sink: sink.clone(),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let old = config("rule", before, "old-way", "old-way");
    let (engine, mixed, home) = running_as(engine, &old).await;
    let mode = |mode: &str| -> UpdateRequest {
        GeneralPatch {
            mode: concord_common::TunnelMode::parse(mode),
            ..GeneralPatch::default()
        }
        .into()
    };
    engine.update(mode("direct")).await.unwrap();
    assert_eq!(ask(listen, "changed.example").await, Some([10, 0, 0, 1]));
    assert_eq!(*lock(&sink.chains), ["DIRECT"], "a mode changed in place");
    engine.update(mode("rule")).await.unwrap();

    let new = config("direct", after, "new-way", "REJECT");
    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {mixed}\n{new}"),
    )
    .unwrap();
    let old_runtime = engine.runtime().unwrap();
    // The apply installs its runtime and then waits here, before it moves the DNS server.
    let held = engine.dns_server.lock().await;
    let taking_over = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    super::commit_tests::until("the second config's runtime is not in force", || {
        !Arc::ptr_eq(&engine.runtime().unwrap(), &old_runtime)
    })
    .await;

    assert_eq!(ask(listen, "halfway.example").await, Some([10, 0, 0, 1]));
    assert_eq!(*lock(&sink.chains), ["DIRECT", "old-way"]);

    drop(held);
    taking_over.await.unwrap().unwrap();
    assert_eq!(ask(listen, "after.example").await, Some([10, 0, 0, 2]));
    assert_eq!(*lock(&sink.chains), ["DIRECT", "old-way", "DIRECT"]);
    engine.shutdown().await;
}

/// The upstream here is asked from the device's own socket, so nothing but the question
/// itself has a use for the runtime of the config it arrived under.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_keeps_the_config_it_arrived_under_until_it_is_answered() {
    let open = Arc::new(Semaphore::new(0));
    let (upstream, asked) = held_nameserver(open.clone()).await;
    let listen = port_to_bind_later();
    let config = format!(
        "dns: {{enable: true, listen: '127.0.0.1:{listen}', nameserver: ['127.0.0.1:{upstream}']}}\n\
         rules:\n  - MATCH,DIRECT\n"
    );
    let (engine, mixed, home) =
        running(&format!("hosts: {{peer.test: 192.0.2.1}}\n{config}")).await;
    let arrived_under = Arc::downgrade(&engine.runtime().unwrap());
    let env = engine.runtime().unwrap().outbounds.env();
    let session = env.session_resolver().clone();

    let answer = tokio::spawn(async move { ask(listen, "waiting.example").await });
    until("the upstream is asked", || asked.load(Ordering::SeqCst) > 0).await;
    let next =
        format!("mixed-port: {mixed}\nmode: direct\nhosts: {{peer.test: 192.0.2.2}}\n{config}");
    std::fs::write(home.path().join("config.yaml"), next).unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(arrived_under.upgrade().is_some());
    for (resolver, last) in [(&env.resolver, 1), (&session, 2)] {
        let found = resolver
            .lookup(
                "peer.test",
                concord_common::IpVersion::Ipv4,
                concord_common::Initiator::Proxy,
            )
            .await
            .unwrap();
        assert_eq!(found.v4, [std::net::IpAddr::from([192, 0, 2, last])]);
    }

    open.add_permits(Semaphore::MAX_PERMITS / 2);
    assert_eq!(answer.await.unwrap(), Some([127, 0, 0, 1]));
    until("the question lets go of its config", || {
        arrived_under.upgrade().is_none()
    })
    .await;
    engine.shutdown().await;
}

/// A question to the core's DNS listener whose upstream is reached by the rules, and whose
/// upstream's own name is still being looked up when another config takes over.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn a_question_that_waits_across_a_new_config_is_routed_by_the_one_it_began_under() {
    let open = Arc::new(Semaphore::new(0));
    let (bootstrap, asked) = held_nameserver(open.clone()).await;
    let (upstream, direct) = closing().await;
    let (before, to_before) = closing().await;
    let (after, to_after) = closing().await;
    let listen = port_to_bind_later();
    let config = |mode: &str, hop: u16| {
        format!(
            "mode: {mode}\n\
             dns:\n  enable: true\n  listen: 127.0.0.1:{listen}\n  respect-rules: true\n  \
             default-nameserver: ['127.0.0.1:{bootstrap}']\n  \
             proxy-server-nameserver: ['127.0.0.1:{bootstrap}']\n  \
             nameserver: ['tcp://upstream.example:{upstream}']\n\
             proxies:\n  - {{name: hop, type: socks5, server: 127.0.0.1, port: {hop}}}\n\
             rules:\n  - MATCH,hop\n"
        )
    };
    let (engine, mixed, home) = running(&config("rule", before)).await;
    let began_under = Arc::downgrade(&engine.runtime().unwrap());

    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut question = vec![0, 7, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    question.extend_from_slice(b"\x05asked\x07example\x00\x00\x01\x00\x01");
    client
        .send_to(&question, (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    until("the upstream's name is asked for", || {
        asked.load(Ordering::SeqCst) > 0
    })
    .await;

    let next = format!("mixed-port: {mixed}\n{}", config("direct", after));
    std::fs::write(home.path().join("config.yaml"), next).unwrap();
    engine.setup(setup_request()).await.unwrap();
    assert!(
        began_under.upgrade().is_some(),
        "the question keeps what it is routed with"
    );
    open.add_permits(Semaphore::MAX_PERMITS / 2);

    until("the upstream is dialed", || {
        to_before.load(Ordering::SeqCst) > 0
    })
    .await;
    until("the question lets go of what it was routed with", || {
        began_under.upgrade().is_none()
    })
    .await;
    let reached = (
        to_after.load(Ordering::SeqCst),
        direct.load(Ordering::SeqCst),
    );
    assert_eq!(reached, (0, 0), "the node and the mode of the config after");
    engine.shutdown().await;
}

/// Two configs, the second in force and the first replaced, each with its own upstream and
/// its own way there: the first's rule sends the upstream through `old-way`, the second's
/// mode dials it direct.
struct Generations {
    engine: Arc<Engine>,
    _home: tempfile::TempDir,
    sink: Arc<Halfway>,
    old: Arc<Runtime>,
    new: Arc<Runtime>,
}

async fn generations() -> Generations {
    let plain = nameserver().await;
    let (before, after) = (tcp_nameserver(1).await, tcp_nameserver(2).await);
    let config = |mode: &str, upstream: u16, way: &str, rule: &str| {
        format!(
            "mode: {mode}\n\
             dns:\n  enable: true\n  respect-rules: true\n  \
             proxy-server-nameserver: ['127.0.0.1:{plain}']\n  \
             nameserver: ['tcp://127.0.0.1:{upstream}']\n\
             proxies:\n  - {{name: {way}, type: direct}}\n\
             rules:\n  - MATCH,{rule}\n"
        )
    };
    let sink = Arc::new(Halfway {
        chains: Mutex::default(),
    });
    let engine = Engine::new(EngineConfig {
        sink: sink.clone(),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let old = config("rule", before, "old-way", "old-way");
    let (engine, mixed, home) = running_as(engine, &old).await;
    let old = engine.runtime().unwrap();
    let new = config("direct", after, "new-way", "REJECT");
    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {mixed}\n{new}"),
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    let new = engine.runtime().unwrap();
    Generations {
        engine,
        _home: home,
        sink,
        old,
        new,
    }
}

fn one_worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

/// Keeps the one worker of a runtime busy, so that nothing spawned there runs, until the
/// sender it returns is sent to or dropped.
fn stop_worker(of: &Handle) -> mpsc::Sender<()> {
    let (stopped, entered) = mpsc::channel();
    let (go_on, wait) = mpsc::channel::<()>();
    of.spawn(async move {
        stopped.send(()).unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(10));
    });
    entered.recv_timeout(Duration::from_secs(10)).unwrap();
    go_on
}

/// The listener takes a datagram in and leaves the answering to a task. Here the tasks run
/// on a runtime whose worker is stopped: the question is taken in under the first config and
/// its task first runs after the listener has been given the second.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(clippy::disallowed_methods, reason = "the listener's own socket")]
async fn a_datagram_taken_in_before_a_new_config_is_answered_by_the_config_before() {
    let Generations {
        engine,
        _home,
        sink,
        old,
        new,
    } = generations().await;
    let config = Arc::new(ArcSwap::new(old));
    let answering = one_worker();
    let queued = TaskTracker::new();
    let tasks = Tasks::new(
        queued.clone(),
        CancellationToken::new(),
        answering.handle().clone(),
    );
    let socket = Arc::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap());
    let listen = socket.local_addr().unwrap().port();
    let serving = tokio::spawn(crate::dns_server::serve_udp(socket, config.clone(), tasks));

    let go_on = stop_worker(answering.handle());
    let client = asking(listen, "taken-in.example").await;
    until("the question waits for a worker", || queued.len() == 1).await;
    config.store(new);
    go_on.send(()).unwrap();

    assert_eq!(answered(&client).await, Some([10, 0, 0, 1]));
    assert_eq!(*lock(&sink.chains), ["old-way"]);
    assert_eq!(ask(listen, "next.example").await, Some([10, 0, 0, 2]));
    assert_eq!(*lock(&sink.chains), ["old-way", "DIRECT"]);
    serving.abort();
    answering.shutdown_background();
    engine.shutdown().await;
}

async fn send_frame(stream: &mut TcpStream, name: &str) {
    let query = question(name);
    let framed = [&(query.len() as u16).to_be_bytes()[..], &query].concat();
    stream.write_all(&framed).await.unwrap();
}

async fn read_frame(stream: &mut TcpStream) -> Option<[u8; 4]> {
    let mut len = [0u8; 2];
    stream.read_exact(&mut len).await.ok()?;
    let mut answer = vec![0u8; usize::from(u16::from_be_bytes(len))];
    stream.read_exact(&mut answer).await.ok()?;
    address(&answer)
}

/// A question that came in over TCP and is not in the cache leaves the asking to a task of
/// the resolver. Here the core's one worker is stopped, so that task waits, before it has
/// dialed anything, while the listener is given the second config. The listener and the
/// client run on a runtime of their own.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn a_question_over_tcp_taken_in_before_a_new_config_is_answered_by_the_config_before() {
    let Generations {
        engine,
        _home,
        sink,
        old,
        new,
    } = generations().await;
    let replaced = Arc::downgrade(&old);
    let config = Arc::new(ArcSwap::new(old));
    let outside = one_worker();
    let listener = outside.spawn(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)));
    let listener = listener.await.unwrap().unwrap();
    let listen = listener.local_addr().unwrap();
    let serving = outside.spawn({
        let config = config.clone();
        async move {
            let (stream, _) = listener.accept().await.unwrap();
            let _ = crate::dns_server::serve_stream(stream, &config).await;
        }
    });
    let connecting = outside.spawn(TcpStream::connect(listen));
    let mut client = connecting.await.unwrap().unwrap();

    let core = Handle::current();
    let go_on = stop_worker(&core);
    let waiting = core.metrics().num_alive_tasks();
    let asked = outside.spawn(async move {
        send_frame(&mut client, "taken-in.example").await;
        client
    });
    let mut client = asked.await.unwrap();
    let patience = std::time::Instant::now() + Duration::from_secs(10);
    while core.metrics().num_alive_tasks() == waiting {
        assert!(
            std::time::Instant::now() < patience,
            "the question was not left to a task"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    config.store(new);
    go_on.send(()).unwrap();

    let read = outside.spawn(async move { (read_frame(&mut client).await, client) });
    let (answer, mut client) = read.await.unwrap();
    assert_eq!(answer, Some([10, 0, 0, 1]));
    assert_eq!(*lock(&sink.chains), ["old-way"]);
    until(
        "the config before is let go of on an idle connection",
        || replaced.upgrade().is_none(),
    )
    .await;

    let next = outside.spawn(async move {
        send_frame(&mut client, "next.example").await;
        read_frame(&mut client).await
    });
    assert_eq!(next.await.unwrap(), Some([10, 0, 0, 2]));
    assert_eq!(*lock(&sink.chains), ["old-way", "DIRECT"]);
    serving.abort();
    outside.shutdown_background();
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dns_outbound_stream_follows_reload_and_releases_its_resolver() {
    let config = |last| {
        format!(
            "hosts:\n  answer.test: 192.0.2.{last}\n\
         dns: {{enable: true, enhanced-mode: redir-host, nameserver: ['127.0.0.1:1']}}\n\
         proxies:\n  - {{name: dns-out, type: dns}}\n\
         rules:\n  - MATCH,dns-out\n"
        )
    };
    let (engine, mixed, home) = running(&config(1)).await;
    let old = engine.runtime().unwrap();
    let resolver = Arc::downgrade(&old.dns);
    let env = old.outbounds.env();
    let (mut client, _) = super::tests::socks(mixed, 1, ([192, 0, 2, 1], 53).into()).await;
    send_frame(&mut client, "answer.test").await;
    assert_eq!(read_frame(&mut client).await, Some([192, 0, 2, 1]));

    std::fs::write(
        home.path().join("config.yaml"),
        format!("mixed-port: {mixed}\n{}", config(2)),
    )
    .unwrap();
    engine.setup(setup_request()).await.unwrap();
    send_frame(&mut client, "answer.test").await;
    assert_eq!(read_frame(&mut client).await, Some([192, 0, 2, 2]));
    drop(old);
    until("the open DNS stream releases its old resolver", || {
        resolver.upgrade().is_none()
    })
    .await;
    drop((client, env));
    engine.shutdown().await;
}
