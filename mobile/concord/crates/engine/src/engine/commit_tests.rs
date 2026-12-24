//! The commit a config change makes: which lifetime of the engine admits it, and what still
//! happens once the caller has gone.

use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use concord_test_support::port_to_bind_later;
use futures_util::FutureExt;
use tokio::sync::oneshot;
use tokio::time::timeout;

use super::commit::{Claim, Stage};
use super::lifecycle_tests::wait_for_clone;
use super::tests::{STORED_FAKE_IP, running, setup_request};
use super::*;

const PATIENCE: Duration = Duration::from_secs(10);

/// Returns once `done` holds.
pub(crate) async fn until(what: &str, mut done: impl FnMut() -> bool) {
    timeout(PATIENCE, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// Whether the profile a host's apply saved under `engine`'s home holds `text`.
pub(crate) fn saved_with(engine: &Engine, text: &str) -> bool {
    engine
        .home()
        .and_then(|home| {
            let body = crate::accepted::read_header(&home).ok()?.body?;
            crate::accepted::read_profile_section(&home, &body).ok()
        })
        .is_some_and(|profile| String::from_utf8_lossy(&profile).contains(text))
}

/// Starts an init to `home` while a commit holds the config guard, and returns once the init
/// is queued for it. An init that switches home without waiting fails the test here.
pub(crate) async fn init_behind_commit(
    engine: &Arc<Engine>,
    home: &std::path::Path,
    sdk: i32,
) -> tokio::task::JoinHandle<Result<(), Failure>> {
    let holders = Arc::strong_count(&engine.state);
    let init = tokio::spawn({
        let engine = engine.clone();
        let home = home.to_str().unwrap().to_string();
        async move { engine.init_async(&home, sdk).await }
    });
    wait_for_clone(&engine.state, holders)
        .await
        .expect("the init did not queue for the config");
    assert!(
        !init.is_finished(),
        "the init switched home while a commit held the config"
    );
    init
}

/// Returns once a teardown has begun; the caller holds the TUN slot, so it goes no further.
async fn tearing_down(engine: &Arc<Engine>) {
    until("the teardown did not begin", || {
        engine.lifetime.stage() == Stage::Ending && engine.state.try_lock().is_err()
    })
    .await;
}

fn lifecycle_count(engine: &Arc<Engine>) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    engine.observe_lifecycle(move || {
        seen.fetch_add(1, Ordering::SeqCst);
    });
    count
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_asked_for_while_shutdown_tears_down_is_refused_at_once_and_after_reinit() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    engine.stop_listeners().await;
    let held = engine.tun.lock().await;
    let shutdown = tokio::spawn({
        let engine = engine.clone();
        async move { engine.shutdown().await }
    });
    tearing_down(&engine).await;

    let start = tokio::spawn({
        let engine = engine.clone();
        async move {
            let ticket = engine.life_ticket()?;
            engine.start_listeners_with(ticket).await
        }
    });
    let started = timeout(PATIENCE, start)
        .await
        .expect("a start during teardown waited for the teardown")
        .unwrap();
    assert!(
        matches!(started, Err(Failure::EngineBusy("shutting_down"))),
        "{started:?}"
    );

    drop(held);
    shutdown.await.unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    assert!(!engine.is_running());
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_setup_ticketed_before_a_restart_is_refused_after_it() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    engine.stop_listeners().await;
    let ticket = engine.life_ticket().unwrap();

    engine.shutdown().await;
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let applied = engine
        .setup_with(ticket, Origin::Host, setup_request(), None, None)
        .await;
    assert!(
        matches!(applied, Err(Failure::EngineBusy("shutting_down"))),
        "{applied:?}"
    );
    assert!(
        engine.general().await.is_none(),
        "the old setup applied in the next lifetime"
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn a_ticket_from_another_engine_at_the_same_epoch_is_refused() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let (other, _, _other_home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let foreign = other.life_ticket().unwrap();
    assert_eq!(foreign, other.life_ticket().unwrap());

    let applied = engine
        .setup_with(foreign, Origin::Host, setup_request(), None, None)
        .await;
    assert!(
        format!("{applied:?}").contains("another engine"),
        "{applied:?}"
    );
    engine.shutdown().await;
    other.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_dropped_while_an_init_waits_still_ends_that_lifetime() {
    let (engine, port, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let held = engine.intent.lock().await;
    let setup = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    until("the setup did not take the config", || {
        engine.state.try_lock().is_err()
    })
    .await;
    // Polled here, not spawned: a pending first poll that has cloned the config has queued for it,
    // ahead of the teardown the shutdown below queues.
    let holders = Arc::strong_count(&engine.state);
    let mut init = Box::pin({
        let engine = engine.clone();
        let home = home.path().to_str().unwrap().to_string();
        async move { engine.init_async(&home, 0).await }
    });
    let first_init_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(init.as_mut(), cx))
    })
    .await;
    assert!(
        first_init_poll.is_pending() && Arc::strong_count(&engine.state) > holders,
        "the init did not queue for the config the setup holds"
    );

    let mut shutdown = Box::pin(engine.shutdown());
    let first_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(shutdown.as_mut(), cx))
    })
    .await;
    assert!(first_poll.is_pending(), "the shutdown waits for the init");
    drop(shutdown);

    drop(held);
    timeout(PATIENCE, setup).await.unwrap().unwrap().unwrap();
    timeout(PATIENCE, init).await.unwrap().unwrap();
    until(
        "the dropped shutdown did not end the lifetime once the init settled",
        || engine.lifetime.stage() == Stage::Closed,
    )
    .await;
    drop(std::net::TcpListener::bind(("127.0.0.1", port)).expect("the listener was closed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_whose_caller_goes_away_still_tears_down() {
    let (engine, port, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let teardowns = lifecycle_count(&engine);
    let held = engine.tun.lock().await;
    let caller = tokio::spawn({
        let engine = engine.clone();
        async move { engine.shutdown().await }
    });
    tearing_down(&engine).await;
    caller.abort();
    let _ = caller.await;
    assert_eq!(
        engine.lifetime.stage(),
        Stage::Ending,
        "the teardown went with its caller"
    );

    drop(held);
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    assert_eq!(engine.lifetime.stage(), Stage::Closed);
    assert_eq!(teardowns.load(Ordering::SeqCst), 1);
    assert!(!engine.is_initialized());
    drop(std::net::TcpListener::bind(("127.0.0.1", port)).expect("the listener was closed"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_setup_whose_caller_goes_away_still_hands_its_callback_the_installed_level() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let text = b"mixed-port: 0\nlog-level: debug\nrules:\n  - MATCH,DIRECT\n";
    let held = engine.intent.lock().await;
    let (level_tx, level_rx) = oneshot::channel();
    let caller = tokio::spawn({
        let engine = engine.clone();
        async move {
            let on_committed: OnCommitted = Box::new(move |outcome| {
                if let Outcome::Installed { general, .. } = outcome {
                    let _ = level_tx.send(general.log_level);
                }
            });
            let ticket = engine.life_ticket()?;
            engine
                .setup_with(
                    ticket,
                    Origin::Host,
                    SetupRequest {
                        source: ProfileSource::Text(text.to_vec()),
                        ..setup_request()
                    },
                    None,
                    Some(on_committed),
                )
                .await
        }
    });
    until("the commit did not save the profile", || {
        saved_with(&engine, "log-level: debug")
    })
    .await;
    caller.abort();
    let _ = caller.await;

    drop(held);
    let level = timeout(PATIENCE, level_rx)
        .await
        .unwrap()
        .expect("the callback went with its caller");
    assert_eq!(level, concord_common::LogLevel::Debug);
    engine.shutdown().await;
}

#[tokio::test]
async fn a_second_init_waits_for_the_switch_the_first_has_begun() {
    let engine = super::tests::bare_engine();
    let homes = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let [initial, first_home, second_home] = homes.each_ref().map(|home| home.path());
    engine
        .init_async(initial.to_str().unwrap(), 0)
        .await
        .unwrap();
    // A switch closes the old home's MITM behind this gate.
    let gate = engine.mitm().gate();
    let held = gate.clone().lock_owned().await;
    let holders = Arc::strong_count(&gate);
    let mut first = Box::pin(engine.init_async(first_home.to_str().unwrap(), 61));
    until("the first init did not reach the gate", || {
        assert!((&mut first).now_or_never().is_none());
        Arc::strong_count(&gate) > holders
    })
    .await;
    assert!(
        engine.state.try_lock().is_err(),
        "the switch under way let the config go"
    );
    let mut second = Box::pin(engine.init_async(second_home.to_str().unwrap(), 62));
    assert!((&mut second).now_or_never().is_none());
    assert_eq!(engine.home().unwrap().root(), initial);

    drop(held);
    let (first, second) = timeout(PATIENCE, async { tokio::join!(first, second) })
        .await
        .unwrap();
    first.unwrap();
    second.unwrap();
    assert_eq!(engine.home().unwrap().root(), second_home);
    assert_eq!(engine.sdk_version(), 62);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_settles_before_the_old_saver_has_written() {
    let (engine, _, _home) = running(STORED_FAKE_IP).await;
    let held = engine.shared.fake_ip_store.held.lock().await;
    let (settled_tx, settled_rx) = oneshot::channel();
    let mut setup = tokio::spawn({
        let engine = engine.clone();
        async move {
            let on_committed: OnCommitted = Box::new(move |outcome| {
                let _ = settled_tx.send(matches!(outcome, Outcome::Installed { .. }));
            });
            let ticket = engine.life_ticket()?;
            engine
                .setup_with(
                    ticket,
                    Origin::Host,
                    setup_request(),
                    None,
                    Some(on_committed),
                )
                .await
        }
    });
    let settled = timeout(PATIENCE, settled_rx)
        .await
        .expect("the commit waited for the old saver's last write")
        .unwrap();
    assert!(settled, "the commit did not install");
    assert!(
        timeout(Duration::from_millis(200), &mut setup)
            .await
            .is_err(),
        "the old saver was not held"
    );

    drop(held);
    timeout(PATIENCE, setup).await.unwrap().unwrap().unwrap();
    engine.shutdown().await;
}

/// On one thread nothing the update hands over runs before the test yields.
#[tokio::test]
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn an_update_whose_caller_goes_away_still_moves_the_listener() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let port = port_to_bind_later();
    let (level_tx, level_rx) = oneshot::channel();
    let on_committed: OnCommitted = Box::new(move |outcome| {
        if let Outcome::Installed { general, .. } = outcome {
            let _ = level_tx.send(general.log_level);
        }
    });
    let request = GeneralPatch {
        mixed_port: Some(port),
        ..GeneralPatch::default()
    }
    .into();
    let ticket = engine.life_ticket().unwrap();
    // One poll takes the free config guard and hands the commit over; dropping the future
    // then is the caller going away.
    let caller = engine.update_with(ticket, Origin::Host, request, Some(on_committed));
    assert!(caller.now_or_never().is_none());
    assert!(engine.state.try_lock().is_err(), "nothing took the config");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "the listener moved before the caller went away"
    );

    timeout(PATIENCE, level_rx)
        .await
        .unwrap()
        .expect("the callback went with its caller");
    tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("the update went with its caller before the listener moved");
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_init_waits_for_the_commit_holding_the_config_and_then_switches_home() {
    let (engine, _, home_a) = running("rules:\n  - MATCH,DIRECT\n").await;
    let home_b = tempfile::tempdir().unwrap();
    let old_runtime = engine.runtime().unwrap();
    // Held after the install, where nothing but the config guard stands in an init's way.
    let held = engine.tun.lock().await;
    let setup = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    until("the setup did not install its runtime", || {
        !Arc::ptr_eq(&engine.runtime().unwrap(), &old_runtime)
    })
    .await;

    let init = init_behind_commit(&engine, home_b.path(), 1).await;
    assert_eq!(engine.home().unwrap().root(), home_a.path());

    drop(held);
    timeout(PATIENCE, setup).await.unwrap().unwrap().unwrap();
    timeout(PATIENCE, init).await.unwrap().unwrap().unwrap();
    assert_eq!(engine.home().unwrap().root(), home_b.path());
    assert_eq!(engine.sdk_version(), 1);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_that_joined_a_teardown_leaves_the_lifetime_after_it_open() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let held = engine.tun.lock().await;
    let first = tokio::spawn({
        let engine = engine.clone();
        async move { engine.shutdown().await }
    });
    tearing_down(&engine).await;

    let mut joined = Box::pin(engine.shutdown());
    assert!(joined.as_mut().now_or_never().is_none());
    drop(held);
    timeout(PATIENCE, first).await.unwrap().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    timeout(PATIENCE, joined).await.unwrap();
    assert!(
        engine.is_initialized() && engine.life_ticket().is_ok(),
        "the joined shutdown ended the next lifetime"
    );
    engine.shutdown().await;
}

/// Records the stage at the instant the config lock wakes its next holder.
struct StageAtWake {
    lifetime: Arc<Lifetime>,
    seen: std::sync::Mutex<Option<Stage>>,
}

impl std::task::Wake for StageAtWake {
    fn wake(self: Arc<Self>) {
        *lock(&self.seen) = Some(self.lifetime.stage());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_teardown_is_owed_before_the_config_is_free_and_can_be_run_again() {
    let (engine, _, home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let held = engine.tun.lock().await;
    let Some(Claim::Ours(teardown)) = engine.lifetime.claim() else {
        panic!("nothing else is ending this engine");
    };
    let mut run = Box::pin(engine.teardown(teardown));
    assert!(timeout(Duration::from_millis(200), &mut run).await.is_err());

    let woken = Arc::new(StageAtWake {
        lifetime: engine.lifetime.clone(),
        seen: Default::default(),
    });
    let waker = std::task::Waker::from(woken.clone());
    let mut next = Box::pin(engine.state.clone().lock_owned());
    let polled =
        std::future::Future::poll(next.as_mut(), &mut std::task::Context::from_waker(&waker));
    assert!(polled.is_pending());
    drop(run);
    assert_eq!(*lock(&woken.seen), Some(Stage::Owed));
    drop(next);
    drop(held);

    let path = home.path().to_str().unwrap();
    assert!(matches!(
        engine.life_ticket(),
        Err(Failure::EngineBusy("teardown_owed"))
    ));
    assert!(matches!(
        engine.init_async(path, 0).await,
        Err(Failure::TeardownOwed)
    ));
    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    assert_eq!(engine.lifetime.stage(), Stage::Closed);
    assert!(!engine.is_initialized());
}

#[tokio::test]
async fn a_shutdown_that_joined_an_owed_teardown_leaves_it_to_the_next() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let Some(Claim::Ours(first)) = engine.lifetime.claim() else {
        panic!("nothing else is ending this engine");
    };
    let mut joined = Box::pin(engine.shutdown());
    assert!(joined.as_mut().now_or_never().is_none());
    drop(first);
    timeout(PATIENCE, joined).await.unwrap();
    assert_eq!(engine.lifetime.stage(), Stage::Owed);
    assert!(engine.is_initialized());

    timeout(PATIENCE, engine.shutdown()).await.unwrap();
    assert_eq!(engine.lifetime.stage(), Stage::Closed);
    assert!(!engine.is_initialized());
}

/// No platform opens a device with a `/` in its name.
const NO_DEVICE: &str = "concord/none";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_tun_that_does_not_come_up_is_turned_off_after_its_caller_goes_away() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let held = engine.tun.lock().await;
    let caller = tokio::spawn({
        let engine = engine.clone();
        async move { engine.start_named_tun(Some(NO_DEVICE.into())).await }
    });
    until("the update did not take the config", || {
        engine.state.try_lock().is_err()
    })
    .await;
    caller.abort();
    let _ = caller.await;

    drop(held);
    let state = timeout(PATIENCE, engine.state.lock()).await.unwrap();
    assert!(
        !state.as_ref().unwrap().tun.enable,
        "TUN stayed on after the caller of its failed start went away"
    );
    drop(state);
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_tun_that_does_not_come_up_answers_why_and_stays_off() {
    let (engine, _, _home) = running("rules:\n  - MATCH,DIRECT\n").await;
    let started = engine.start_named_tun(Some(NO_DEVICE.into())).await;
    assert!(
        matches!(started, Err(crate::tun::TunStartError::Unavailable(_))),
        "{started:?}"
    );
    assert!(!engine.state.lock().await.as_ref().unwrap().tun.enable);
    engine.shutdown().await;
}

/// On one thread the update, which never waits, runs to its end at the test's first yield.
#[tokio::test]
async fn a_system_dns_update_during_an_install_reaches_the_runtime_it_installs() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    let (stub, asked, server) =
        super::mesh_tests::udp_dns_stub(std::net::Ipv4Addr::new(192, 0, 2, 53)).await;
    let (engine, _, _home) =
        running("dns:\n  enable: true\n  nameserver:\n    - system\nrules:\n  - MATCH,DIRECT\n")
            .await;
    let text = b"log-level: debug\ndns:\n  enable: true\n  nameserver:\n    - system\nrules:\n  - MATCH,DIRECT\n";
    let held = engine.intent.lock().await;
    let setup = tokio::spawn({
        let engine = engine.clone();
        let request = SetupRequest {
            source: ProfileSource::Text(text.to_vec()),
            ..setup_request()
        };
        async move { engine.setup(request).await }
    });
    // Saved once the runtime is built, with the install still to come.
    until("the commit did not save the profile", || {
        saved_with(&engine, "log-level: debug")
    })
    .await;
    let fresh: std::net::SocketAddr = format!("127.0.0.1:{stub}").parse().unwrap();
    engine.update_system_dns(fresh.to_string());
    tokio::task::yield_now().await;
    assert_eq!(lock(&engine.runtime_settings).system_dns, Some(vec![fresh]));

    drop(held);
    setup.await.unwrap().unwrap();
    let runtime = engine.runtime().unwrap();
    let _ = timeout(
        PATIENCE,
        runtime
            .dns
            .lookup("example.test", IpVersion::Ipv4, Initiator::Direct),
    )
    .await;
    assert!(
        asked.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "the installed runtime asked the servers the update replaced"
    );
    engine.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn a_system_dns_update_before_the_bootstrap_reaches_the_runtime_it_installs() {
    use concord_common::{HostResolver, Initiator, IpVersion};
    let (stub, asked, server) =
        super::mesh_tests::udp_dns_stub(std::net::Ipv4Addr::new(192, 0, 2, 54)).await;
    let engine = super::tests::bare_engine();
    let home = tempfile::tempdir().unwrap();
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    engine.update_system_dns(format!("127.0.0.1:{stub}"));
    until("the update did not land", || {
        lock(&engine.runtime_settings).system_dns.is_some()
    })
    .await;
    assert!(engine.runtime().is_none());

    engine
        .ensure_bootstrap(&engine.home().unwrap())
        .await
        .unwrap();
    let runtime = engine.runtime().unwrap();
    let _ = timeout(
        PATIENCE,
        runtime
            .dns
            .lookup("example.test", IpVersion::Ipv4, Initiator::Direct),
    )
    .await;
    assert!(
        asked.load(std::sync::atomic::Ordering::SeqCst) > 0,
        "the bootstrap runtime did not ask the servers the host had handed over"
    );
    engine.shutdown().await;
    server.abort();
}
