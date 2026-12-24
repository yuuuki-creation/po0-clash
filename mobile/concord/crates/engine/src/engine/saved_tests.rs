//! A host's saved apply against what is in force, when a replay overlaps a pick, a patch or a
//! change of login.

use std::collections::BTreeMap;
use std::time::Duration;

use concord_common::{CoreEvent, CoreOptions, Origin};
use concord_platform::NativePlatform;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::tests::{running_as, setup_request};
use super::*;

const GROUPS: &str =
    "proxy-groups:\n  - {name: G, type: select, proxies: [DIRECT, REJECT]}\nrules:\n  - MATCH,G\n";

const PATIENCE: Duration = Duration::from_secs(20);

/// Counts the applies announced.
struct Announced(tokio::sync::watch::Sender<usize>);

impl concord_common::EventSink for Announced {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::State(state) = event
            && matches!(state.change, concord_common::Change::Applied)
        {
            self.0.send_modify(|count| *count += 1);
        }
    }
}

fn replay_request() -> SetupRequest {
    SetupRequest {
        source: ProfileSource::Replay { legacy: None },
        selected: BTreeMap::new(),
        options: CoreOptions::default(),
    }
}

/// The pick of `G` in force, in the target the engine holds, and in the header on disk.
async fn picks(engine: &Engine, home: &std::path::Path) -> [Option<String>; 3] {
    let live = engine.selections().get("G").cloned();
    let held = engine.accepted.lock().await;
    let target = held
        .as_ref()
        .and_then(|target| target.header.selection.get("G").cloned());
    let header: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("accepted.json")).unwrap()).unwrap();
    let saved = header["selection"]["G"].as_str().map(str::to_owned);
    [live, target, saved]
}

/// Polls `request` once, far enough to hand its work over, and drops it as a caller that goes.
async fn begun_and_dropped(request: impl std::future::Future) {
    let mut request = std::pin::pin!(request);
    std::future::poll_fn(|cx| {
        let _ = request.as_mut().poll(cx);
        std::task::Poll::Ready(())
    })
    .await;
}

/// A replay of `home`'s saved apply, stopped once it has read what it installs.
async fn paused_replay(
    engine: &Arc<Engine>,
) -> (
    tokio::task::JoinHandle<Result<(), Failure>>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (reached, resume) = engine.pause_next_setup();
    let replaying = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(replay_request()).await }
    });
    tokio::time::timeout(PATIENCE, reached)
        .await
        .expect("the replay never stopped")
        .unwrap();
    (replaying, resume)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pick_made_while_a_replay_reads_lands_after_it() {
    let (engine, _, home) = running_as(super::tests::bare_engine(), GROUPS).await;
    let (replaying, resume) = paused_replay(&engine).await;
    let picking = tokio::spawn({
        let engine = engine.clone();
        async move { engine.select("G", "REJECT").await.map(drop) }
    });

    resume.send(()).unwrap();
    replaying.await.unwrap().unwrap();
    picking.await.unwrap().unwrap();
    let reject = Some("REJECT".to_string());
    assert_eq!(
        picks(&engine, home.path()).await,
        [reject.clone(), reject.clone(), reject]
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pick_whose_caller_goes_once_it_is_handed_over_is_still_made_whole() {
    let (engine, _, home) = running_as(super::tests::bare_engine(), GROUPS).await;
    let (replaying, resume) = paused_replay(&engine).await;
    begun_and_dropped(engine.select("G", "REJECT")).await;

    resume.send(()).unwrap();
    replaying.await.unwrap().unwrap();
    let reject = Some("REJECT".to_string());
    tokio::time::timeout(PATIENCE, async {
        while engine.selections().get("G") != reject.as_ref() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the pick was dropped with its caller");
    assert_eq!(
        picks(&engine, home.path()).await,
        [reject.clone(), reject.clone(), reject]
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pick_made_before_a_replay_is_what_it_installs() {
    let (engine, _, home) = running_as(super::tests::bare_engine(), GROUPS).await;
    engine.select("G", "REJECT").await.unwrap();
    engine.setup(replay_request()).await.unwrap();
    let reject = Some("REJECT".to_string());
    assert_eq!(
        picks(&engine, home.path()).await,
        [reject.clone(), reject.clone(), reject]
    );
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_patch_behind_a_replay_is_saved_over_what_the_replay_installs() {
    let (engine, _, home) = running_as(super::tests::bare_engine(), GROUPS).await;
    engine.select("G", "REJECT").await.unwrap();
    let (replaying, resume) = paused_replay(&engine).await;
    let patching = tokio::spawn({
        let engine = engine.clone();
        async move {
            let request = GeneralPatch {
                mode: Some(concord_common::TunnelMode::Global),
                ..GeneralPatch::default()
            }
            .into();
            engine.update(request).await
        }
    });

    resume.send(()).unwrap();
    replaying.await.unwrap().unwrap();
    patching.await.unwrap().unwrap();
    let header = std::fs::read_to_string(home.path().join("accepted.json")).unwrap();
    assert!(header.contains("global"), "{header}");
    let reject = Some("REJECT".to_string());
    assert_eq!(
        picks(&engine, home.path()).await,
        [reject.clone(), reject.clone(), reject]
    );
    engine.shutdown().await;
}

/// A connection to the SOCKS listener at `port` that has offered to log in, and been asked to.
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn greeted(port: u16) -> Option<TcpStream> {
    let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.write_all(&[5, 1, 2]).await.unwrap();
    let mut chosen = [0u8; 2];
    let asked = client.read_exact(&mut chosen).await.is_ok() && chosen == [5, 2];
    asked.then_some(client)
}

/// Whether `client`, once greeted, is let in as `user` with `pass`.
async fn logs_in(mut client: TcpStream, user: &str, pass: &str) -> bool {
    let mut login = vec![1, user.len() as u8];
    login.extend_from_slice(user.as_bytes());
    login.push(pass.len() as u8);
    login.extend_from_slice(pass.as_bytes());
    client.write_all(&login).await.unwrap();
    let mut answer = [0u8; 2];
    client.read_exact(&mut answer).await.is_ok() && answer == [1, 0]
}

/// Whether the SOCKS listener at `port` lets `user` in with `pass`.
async fn admits(port: u16, user: &str, pass: &str) -> bool {
    match greeted(port).await {
        Some(client) => logs_in(client, user, pass).await,
        None => false,
    }
}

/// Replays with `new` as the host's login, empty as a replay without one passes it, a login
/// begun before the replay finishing after it is announced, and asks who gets in then.
async fn after_a_replay_that_gives(new: &str) {
    let (announced, mut applied) = tokio::sync::watch::channel(0);
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Announced(announced)),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let profile = "authentication: [\"user:pass\"]\nrules:\n  - MATCH,DIRECT\n";
    let (engine, port, _home) = running_as(engine, profile).await;
    let ticket = engine.life_ticket().unwrap();
    let old = Some("host:old".to_string());
    engine
        .setup_with(ticket, Origin::Host, setup_request(), old, None)
        .await
        .unwrap();
    assert!(admits(port, "host", "old").await);
    assert!(!admits(port, "host", "guess").await);
    let begun = greeted(port).await.expect("the listener asks for a login");

    let seen = *applied.borrow_and_update();
    // The commit waits here once it is announced, before its listeners are moved.
    let held = engine.dns_server.lock().await;
    let replaying = tokio::spawn({
        let engine = engine.clone();
        let new = Some(new.to_string());
        async move {
            let ticket = engine.life_ticket().unwrap();
            let request = replay_request();
            engine
                .setup_with(ticket, Origin::Host, request, new, None)
                .await
        }
    });
    tokio::time::timeout(PATIENCE, applied.wait_for(|count| *count > seen))
        .await
        .expect("the replay was never announced")
        .unwrap();
    assert!(
        !logs_in(begun, "host", "old").await,
        "a login begun before the replay finished with what it dropped"
    );
    assert!(
        !admits(port, "host", "old").await,
        "the login the replay dropped was let in after it was announced"
    );
    assert!(admits(port, "user", "pass").await);
    if let Some((user, pass)) = new.split_once(':') {
        assert!(admits(port, user, pass).await);
    }
    drop(held);
    replaying.await.unwrap().unwrap();
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_a_replay_replaces_admits_no_one_once_the_replay_is_announced() {
    after_a_replay_that_gives("host:new").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_login_a_replay_leaves_out_admits_no_one_once_the_replay_is_announced() {
    after_a_replay_that_gives("").await;
}

/// An engine running `old`, with the applies it announces counted.
async fn counted(
    old: &str,
) -> (
    Arc<Engine>,
    u16,
    tempfile::TempDir,
    tokio::sync::watch::Receiver<usize>,
) {
    let (announced, applied) = tokio::sync::watch::channel(0);
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(Announced(announced)),
        host: crate::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let (engine, port, home) = running_as(engine, old).await;
    (engine, port, home, applied)
}

/// Applies `new` on `port` and returns once it is announced, its commit held there until the
/// guard goes, before the DNS and what follows are moved.
async fn announced<'a>(
    engine: &'a Arc<Engine>,
    (home, port): (&std::path::Path, u16),
    applied: &mut tokio::sync::watch::Receiver<usize>,
    new: &str,
) -> (
    tokio::task::JoinHandle<Result<(), Failure>>,
    tokio::sync::MutexGuard<'a, Option<crate::dns_server::DnsServer>>,
) {
    let config = format!("mixed-port: {port}\n{new}");
    std::fs::write(home.join("config.yaml"), config).unwrap();
    let seen = *applied.borrow_and_update();
    let held = engine.dns_server.lock().await;
    let applying = tokio::spawn({
        let engine = engine.clone();
        async move { engine.setup(setup_request()).await }
    });
    tokio::time::timeout(PATIENCE, applied.wait_for(|count| *count > seen))
        .await
        .expect("the apply was never announced")
        .unwrap();
    (applying, held)
}

/// Whether the SOCKS listener at `port` lets a client in that offers no login.
#[expect(clippy::disallowed_methods, reason = "a client outside the core")]
async fn lets_in_anonymously(port: u16) -> bool {
    let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    let mut chosen = [0u8; 2];
    client.read_exact(&mut chosen).await.is_ok() && chosen == [5, 0]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_a_config_drops_lets_no_one_in_once_it_is_announced() {
    let old = "allow-lan: true\nbind-address: '*'\nauthentication: [\"user:pass\"]\n";
    let (engine, port, home, mut applied) = counted(old).await;
    let bound = engine.listeners.bound().await;
    assert!(bound.iter().any(|bound| bound.addr.ip().is_unspecified()));
    let begun = greeted(port).await.expect("the listener asks for a login");
    let guessing = greeted(port).await.expect("the listener asks for a login");

    let new = "allow-lan: false\n";
    let (applying, held) = announced(&engine, (home.path(), port), &mut applied, new).await;
    let bound = engine.listeners.bound().await;
    assert!(
        bound.iter().all(|bound| bound.addr.ip().is_loopback()),
        "a port the config dropped still listened once it was announced: {bound:?}"
    );
    assert!(
        !logs_in(begun, "user", "pass").await,
        "a login begun on a dropped port finished once the config was announced"
    );
    assert!(
        !logs_in(guessing, "user", "guess").await,
        "a wrong password begun on a dropped port passed once the config asked for none"
    );
    assert!(lets_in_anonymously(port).await);
    drop(held);
    applying.await.unwrap().unwrap();
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_port_that_comes_to_ask_for_a_login_asks_once_it_is_announced() {
    let (engine, port, home, mut applied) = counted("").await;
    assert!(lets_in_anonymously(port).await);

    let new = "authentication: [\"user:pass\"]\n";
    let (applying, held) = announced(&engine, (home.path(), port), &mut applied, new).await;
    assert!(!lets_in_anonymously(port).await);
    assert!(admits(port, "user", "pass").await);
    drop(held);
    applying.await.unwrap().unwrap();
    engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_named_listener_checks_the_users_it_has_once_they_are_announced() {
    let named = concord_test_support::port_to_bind_later();
    let listener = |user: &str| {
        format!(
            "listeners:\n  - {{name: own, type: socks, listen: 127.0.0.1, port: {named}, \
             users: [{{username: {user}, password: pass}}]}}\n"
        )
    };
    let (engine, port, home, mut applied) = counted(&listener("old")).await;
    assert!(admits(named, "old", "pass").await);
    let begun = greeted(named).await.expect("the listener asks for a login");

    let new = listener("new");
    let (applying, held) = announced(&engine, (home.path(), port), &mut applied, &new).await;
    assert!(
        !logs_in(begun, "old", "pass").await,
        "a login begun before the apply finished with the users it dropped"
    );
    assert!(!admits(named, "old", "pass").await);
    assert!(admits(named, "new", "pass").await);
    drop(held);
    applying.await.unwrap().unwrap();
    engine.shutdown().await;
}

/// Serves `body` to every request on a loopback port, counting the requests.
async fn serving(body: Vec<u8>) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut conn, _)) = listener.accept().await {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let body = body.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0; 512];
                while !head.windows(4).any(|end| end == b"\r\n\r\n") {
                    match conn.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = conn.write_all(head.as_bytes()).await;
                let _ = conn.write_all(&body).await;
                let _ = conn.shutdown().await;
            });
        }
    });
    (port, hits)
}

/// A core on `home`, as the next process starts on it.
async fn core_on(home: &std::path::Path) -> Arc<Engine> {
    let engine = super::tests::bare_engine();
    engine.init_async(home.to_str().unwrap(), 0).await.unwrap();
    engine
}

/// Patches the country database's URL to `served` under three spellings of its key, the last
/// left empty.
async fn patch_mmdb(engine: &Arc<Engine>, served: &str) {
    for (kind, link) in [
        ("mmdb", "http://127.0.0.1:1/old.mmdb"),
        ("MMDB", served),
        ("Mmdb", ""),
    ] {
        let request = GeneralPatch {
            geox_url: BTreeMap::from([(kind.to_owned(), link.to_owned())]),
            ..GeneralPatch::default()
        }
        .into();
        engine.update(request).await.unwrap();
    }
}

fn saved_geox(home: &std::path::Path) -> serde_json::Value {
    let header: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("accepted.json")).unwrap()).unwrap();
    header["settings"]["general"]["geoxUrl"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_next_core_builds_with_the_geo_urls_the_patches_left_in_force() {
    let mmdb = super::tests::minimal_mmdb_bytes();
    let (port, hits) = serving(mmdb.clone()).await;
    let served = format!("http://127.0.0.1:{port}/Country.mmdb");
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        "mixed-port: 0\ngeox-url:\n  mmdb: http://127.0.0.1:1/profile.mmdb\n\
         rules:\n  - GEOIP,CN,DIRECT\n  - MATCH,DIRECT\n",
    )
    .unwrap();
    std::fs::write(home.path().join("Country.mmdb"), &mmdb).unwrap();
    let engine = core_on(home.path()).await;
    engine.setup(super::tests::setup_request()).await.unwrap();
    patch_mmdb(&engine, &served).await;
    assert_eq!(engine.shared.geo.urls.load().mmdb, served);
    engine.shutdown().await;
    assert_eq!(saved_geox(home.path()), serde_json::json!({"mmdb": served}));

    std::fs::remove_file(home.path().join("Country.mmdb")).unwrap();
    let next = core_on(home.path()).await;
    next.setup(replay_request()).await.unwrap();
    assert!(!next.general().await.unwrap().fell_back);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(next.shared.geo.urls.load().mmdb, served);
    next.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_built_in_default_is_replayed_with_the_geo_urls_the_patches_left_in_force() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("config.yaml"), "rules:\n  - NOT-A-RULE\n").unwrap();
    let engine = core_on(home.path()).await;
    let rejected = engine.setup(super::tests::setup_request()).await;
    assert!(matches!(
        rejected,
        Err(Failure::ConfigRejected {
            fell_back: true,
            ..
        })
    ));
    let served = "http://a.test/Country.mmdb";
    patch_mmdb(&engine, served).await;
    engine.shutdown().await;

    let next = core_on(home.path()).await;
    next.setup(replay_request()).await.unwrap();
    assert!(next.general().await.unwrap().fell_back);
    assert_eq!(next.shared.geo.urls.load().mmdb, served);
    next.shutdown().await;
}
