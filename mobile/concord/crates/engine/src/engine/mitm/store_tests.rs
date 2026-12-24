use std::collections::BTreeMap;
use std::error::Error as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::{CoreEvent, EventSink, ResourceKind, ResourcePhase, Tasks};
use concord_config::MitmDef;
use concord_config::mitm::module::{InlineFile, ResourceDef, ResourceKind as ModResourceKind};
use concord_config::mitm::modules::{
    AppliedModule, MANAGED_DIR, ModuleProblem, RESOURCES_DIR, stored_name,
};
use concord_download::{FetchError, FetchErrorKind, FetchHead, FetchRequest, Fetcher};
use concord_mitm::{Mitm, MitmEnv};
use concord_net::LoopbackGuard;
use concord_tls::TrustStore;
use concord_tunnel::{ConnTable, Tunnel};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::super::index::{index_path, managed_path, managed_rel, staging_dir};
use super::*;
use crate::engine::events::OrderedEvents;
use crate::engine::mitm::DeviceClock;
use crate::engine::tests::{block_index, unblock_index};
use crate::error::ResourceError;

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<CoreEvent>>,
}

impl RecordingSink {
    fn module_phases(&self, module: &str) -> Vec<ResourcePhase> {
        lock(&self.events)
            .iter()
            .filter_map(|ev| match ev {
                CoreEvent::Resource(u)
                    if u.kind == ResourceKind::MitmModule && &*u.name == module =>
                {
                    Some(u.phase.clone())
                }
                _ => None,
            })
            .collect()
    }
}

impl EventSink for RecordingSink {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        lock(&self.events).push(event);
    }
}

const URL: &str = "https://cdn.test/s.js";
const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Answers {
    entries: Mutex<BTreeMap<String, (u16, Vec<u8>)>>,
    hang: AtomicBool,
    calls: AtomicUsize,
    gate: Mutex<
        std::collections::VecDeque<(
            tokio::sync::oneshot::Sender<()>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    >,
}

impl Answers {
    fn set(&self, url: &str, status: u16, body: &[u8]) {
        lock(&self.entries).insert(url.to_string(), (status, body.to_vec()));
    }
}

#[async_trait]
impl Fetcher for Answers {
    async fn get_into(
        &self,
        request: FetchRequest,
        sink: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
    ) -> Result<FetchHead, FetchError> {
        use tokio::io::AsyncWriteExt as _;

        self.calls.fetch_add(1, Ordering::SeqCst);
        let gate = lock(&self.gate).pop_front();
        if let Some((entered, release)) = gate {
            let _ = entered.send(());
            let _ = release.await;
        }
        if self.hang.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let (status, body) = lock(&self.entries)
            .get(&request.url)
            .cloned()
            .ok_or_else(|| FetchError::new(FetchErrorKind::Connection, "refused"))?;
        sink.write_all(&body)
            .await
            .map_err(|err| FetchError::new(FetchErrorKind::Other, err.to_string()))?;
        Ok(FetchHead {
            status,
            headers: Vec::new(),
        })
    }
}

struct Rig {
    dir: tempfile::TempDir,
    answers: Arc<Answers>,
    sink: Arc<RecordingSink>,
    store: Arc<ResourceStore>,
    mitm: Arc<Mitm>,
    tracker: TaskTracker,
    tasks: Tasks,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self::at(dir)
    }

    fn at(dir: tempfile::TempDir) -> Self {
        let answers = Arc::new(Answers::default());
        let home = Arc::new(HomeDir::new(dir.path()));
        let tracker = TaskTracker::new();
        let tasks = Tasks::current(tracker.clone(), CancellationToken::new());
        let sink = Arc::new(RecordingSink::default());
        let events_sink: Arc<dyn EventSink> = sink.clone();
        let ordered = OrderedEvents::new(events_sink.clone(), tasks.clone());
        let table = ConnTable::new(events_sink.clone(), tasks.clone());
        let tunnel = Tunnel::with_udp_flows(
            table.clone(),
            LoopbackGuard::new(false),
            tasks.clone(),
            None,
        );
        let handles = StoreHandles {
            home: home.clone(),
            fetcher: answers.clone(),
            events: ordered,
            table,
            io_tasks: tasks.clone(),
            gate: Arc::default(),
        };
        let store = ResourceStore::open(handles);
        let env = MitmEnv {
            home,
            trust: TrustStore::from_parts(Vec::new(), &[], Vec::new()),
            dialer: tunnel.upstream_dialer(),
            clock: Arc::new(DeviceClock),
            runtime: None,
            events: events_sink,
            tasks: tasks.clone(),
        };
        let mitm = Arc::new(Mitm::new(env));
        Self {
            dir,
            answers,
            sink,
            store,
            mitm,
            tracker,
            tasks,
        }
    }

    async fn prepare(
        &self,
        section: MitmDef,
        modules: Vec<AppliedModule>,
    ) -> Result<PreparedApply, Failure> {
        let applied = Arc::new(Applied {
            section,
            modules,
            limits: concord_mitm::Limits::defaults(),
            trust: TrustStore::from_parts(Vec::new(), &[], Vec::new()),
            pins: Default::default(),
            tasks: self.tasks.clone(),
        });
        self.store.prepare_apply(self.mitm.clone(), applied).await
    }

    async fn try_apply(
        &self,
        section: MitmDef,
        modules: Vec<AppliedModule>,
    ) -> Result<(), Failure> {
        let prepared = self.prepare(section, modules).await?;
        prepared.commit(None).finish().await;
        Ok(())
    }

    async fn apply_modules(&self, modules: Vec<AppliedModule>) {
        self.try_apply(listing_modules(), modules).await.unwrap();
    }

    async fn wait_idle(&self) {
        self.tracker.close();
        tokio::time::timeout(TIMEOUT, self.tracker.wait())
            .await
            .expect("background store tasks settled");
        self.tracker.reopen();
    }

    async fn shutdown_into_dir(self) -> tempfile::TempDir {
        self.store.close_async(&self.mitm).await;
        self.wait_idle().await;
        let Self {
            dir,
            store,
            mitm,
            tracker,
            tasks,
            ..
        } = self;
        drop(mitm);
        drop(store);
        drop(tasks);
        drop(tracker);
        dir
    }

    fn read_resource(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.dir.path().join(RESOURCES_DIR).join(rel)).unwrap()
    }

    async fn fetched(&self, url: &str, body: &[u8]) -> String {
        self.answers.set(url, 200, body);
        self.apply_modules(vec![reading(&[url], &[])]).await;
        self.wait_idle().await;
        let rel = managed_rel(&stored_name(url, body));
        assert_eq!(self.store.stored(url).as_deref(), Some(rel.as_str()));
        rel
    }

    #[cfg(feature = "script")]
    async fn run(&self, script: &str) -> String {
        self.mitm.run_script(script).await.unwrap().result
    }

    fn resource_exists(&self, rel: &str) -> bool {
        self.dir.path().join(RESOURCES_DIR).join(rel).is_file()
    }
}

fn listing_modules() -> MitmDef {
    MitmDef {
        enable: true,
        modules_listed: true,
        ..Default::default()
    }
}

fn reading_named(name: &str, urls: &[&str], scripts: &[&str]) -> AppliedModule {
    let mut module = AppliedModule::default();
    module.spec.name = name.into();
    module.spec.enabled = true;
    module.def.resources = urls
        .iter()
        .map(|url| ResourceDef {
            url: url.to_string(),
            kind: ModResourceKind::Script,
            lines: vec![1],
        })
        .collect();
    module.def.inline_files = scripts
        .iter()
        .map(|content| InlineFile {
            file: stored_name("inline.js", content.as_bytes()),
            content: content.to_string(),
        })
        .collect();
    module
}

fn reading(urls: &[&str], scripts: &[&str]) -> AppliedModule {
    reading_named("m", urls, scripts)
}

#[cfg(feature = "script")]
/// A module whose text runs one script from each URL.
fn scripting(urls: &[&str]) -> AppliedModule {
    let mut text = "[Script]\n".to_string();
    for (i, url) in urls.iter().enumerate() {
        text += &format!("S{i} = type=generic, script-path={url}\n");
    }
    module_of(text)
}

#[cfg(feature = "script")]
fn module_of(text: String) -> AppliedModule {
    let mut module = AppliedModule::default();
    module.spec.name = "m".into();
    module.spec.enabled = true;
    module.text = text;
    let empty = BTreeMap::new();
    let env = concord_config::mitm::module::Environment::current("en".into());
    module.def = concord_config::mitm::module::read_module(
        &module.text,
        &concord_config::mitm::module::ModuleInput {
            arguments: &empty,
            attachments: &empty,
            environment: &env,
        },
    );
    module
}

#[tokio::test]
async fn an_index_that_cannot_be_read_starts_empty_and_the_files_are_fetched_again() {
    let keep = stored_name("https://keep.test/a.js", b"keep");
    for broken in ["{not valid json", "a directory"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(MANAGED_DIR)).unwrap();
        std::fs::write(dir.path().join(managed_path(&keep)), b"keep").unwrap();
        let index = dir.path().join(index_path());
        if broken == "a directory" {
            std::fs::create_dir(&index).unwrap();
        } else {
            std::fs::write(&index, broken).unwrap();
        }
        let rig = Rig::at(dir);
        assert!(lock(&rig.store.state).index.urls.is_empty(), "{broken}");
        assert!(!rig.resource_exists(&managed_rel(&keep)), "{broken}");
        if broken == "a directory" {
            std::fs::remove_dir(rig.dir.path().join(index_path())).unwrap();
        }
        rig.fetched(URL, b"again").await;
        drop(rig.shutdown_into_dir().await);
    }
}

#[tokio::test]
async fn a_file_missing_or_of_another_length_is_fetched_again_and_a_damaged_one_rewritten() {
    let rig = Rig::new();
    let rel = rig.fetched(URL, b"content").await;
    let mut dir = rig.shutdown_into_dir().await;

    for damaged in [None, Some(&b"short"[..])] {
        let file = dir.path().join(RESOURCES_DIR).join(&rel);
        match damaged {
            Some(bytes) => std::fs::write(&file, bytes).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        let rig = Rig::at(dir);
        assert_eq!(rig.store.stored(URL), None, "{damaged:?}");
        assert!(!rig.resource_exists(&rel), "{damaged:?}");
        rig.fetched(URL, b"content").await;
        assert_eq!(rig.read_resource(&rel), b"content");
        dir = rig.shutdown_into_dir().await;
    }

    // The same length passes the open; the next refresh puts the content back.
    std::fs::write(dir.path().join(RESOURCES_DIR).join(&rel), b"CONTENT").unwrap();
    let rig = Rig::at(dir);
    assert_eq!(rig.store.stored(URL), Some(rel.clone()));
    rig.answers.set(URL, 200, b"content");
    rig.apply_modules(vec![reading(&[URL], &[])]).await;
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    assert_eq!(rig.read_resource(&rel), b"content");
    assert_eq!(
        rig.sink.module_phases("m").last(),
        Some(&ResourcePhase::Updated)
    );

    // An entry naming anything but a file of `managed/` is not taken.
    let dir = rig.shutdown_into_dir().await;
    let index = dir.path().join(index_path());
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    json["urls"]["https://invalid.test/bad.js"] = serde_json::json!({ "file": "../bad.js" });
    std::fs::write(&index, serde_json::to_vec(&json).unwrap()).unwrap();
    std::fs::write(dir.path().join(MANAGED_DIR).join("../bad.js"), b"bad").unwrap();
    let rig = Rig::at(dir);
    assert_eq!(rig.store.stored("https://invalid.test/bad.js"), None);
    assert_eq!(rig.store.stored(URL), Some(rel));
    assert!(rig.resource_exists("bad.js"));
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn an_index_of_an_older_format_starts_empty_and_inline_stays_in_memory() {
    const OLD: &str = "https://old.test/a.js";
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(RESOURCES_DIR)).unwrap();
    std::fs::write(
        dir.path().join(index_path()),
        serde_json::json!({ "urls": { OLD: { "file": "a.js" } }, "inline": [] }).to_string(),
    )
    .unwrap();
    let rig = Rig::at(dir);
    assert_eq!(rig.store.stored(OLD), None);
    rig.fetched(OLD, b"fetched").await;

    let module = reading(&[], &["$done({ inline: true });"]);
    let inline_name = module.def.inline_files[0].file.clone();
    rig.apply_modules(vec![module]).await;
    rig.wait_idle().await;
    assert!(!rig.resource_exists(&inline_name));
    assert!(!rig.resource_exists(&managed_rel(&inline_name)));
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test(flavor = "current_thread")]
async fn a_replaced_file_stays_until_the_next_open_and_an_unwritten_index_installs_nothing() {
    let rig = Rig::new();
    assert_eq!(
        rig.store.state_of_for_module("m", URL),
        (None, ResourceState::Missing, None)
    );
    let first = rig.fetched(URL, b"one").await;
    assert_eq!(
        rig.store.state_of_for_module("m", URL),
        (Some(first.clone()), ResourceState::Ok, None)
    );
    let second = rig.fetched(URL, b"one").await;
    assert_eq!(second, first);

    rig.answers.set(URL, 200, b"two");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    let second = managed_rel(&stored_name(URL, b"two"));
    assert_eq!(rig.store.stored(URL).as_deref(), Some(second.as_str()));
    assert!(rig.resource_exists(&first), "nothing is removed while open");

    let index_file = rig.dir.path().join(index_path());
    let index_aside = block_index(&index_file);
    rig.answers.set(URL, 200, b"three");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    assert_eq!(rig.store.stored(URL).as_deref(), Some(second.as_str()));
    assert!(
        matches!(
            rig.sink.module_phases("m").last(),
            Some(ResourcePhase::Failed(_))
        ),
        "{:?}",
        rig.sink.module_phases("m")
    );
    unblock_index(&index_file, &index_aside);

    let dir = rig.shutdown_into_dir().await;
    let reopened = Rig::at(dir);
    assert!(!reopened.resource_exists(&first));
    assert!(!reopened.resource_exists(&managed_rel(&stored_name(URL, b"three"))));
    assert_eq!(reopened.store.stored(URL).as_deref(), Some(second.as_str()));
    drop(reopened.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_close_ends_the_refreshes_and_waits_for_the_apply_in_flight() {
    // A fetch still with the fetcher publishes nothing.
    {
        let rig = Rig::new();
        rig.answers.set(URL, 200, b"before-close");
        let (dl_in, dl_in_rx) = tokio::sync::oneshot::channel();
        let (dl_rel, dl_rel_rx) = tokio::sync::oneshot::channel();
        lock(&rig.answers.gate).push_back((dl_in, dl_rel_rx));

        rig.apply_modules(vec![reading(&[URL], &[])]).await;
        tokio::time::timeout(TIMEOUT, dl_in_rx)
            .await
            .unwrap()
            .unwrap();

        rig.store.close_async(&rig.mitm).await;
        let _ = dl_rel.send(());
        rig.wait_idle().await;

        let target_rel = managed_rel(&stored_name(URL, b"before-close"));
        assert!(!rig.resource_exists(&target_rel));
        assert_eq!(rig.store.stored(URL), None);
        drop(rig.shutdown_into_dir().await);
    }

    // An apply holds the gate until it commits or is dropped.
    {
        let rig = Rig::new();
        rig.fetched(URL, b"v1").await;
        // Lists no module, so committing it would prune the entry from the index.
        let candidate = rig.prepare(listing_modules(), vec![]).await.unwrap();
        let index_before = std::fs::read(rig.dir.path().join(index_path())).unwrap();
        {
            let close = rig.store.close_async(&rig.mitm);
            tokio::pin!(close);
            tokio::select! {
                biased;
                () = &mut close => panic!("a close must wait for the apply"),
                () = tokio::task::yield_now() => {}
            }
            drop(candidate);
            tokio::time::timeout(TIMEOUT, close).await.unwrap();
        }
        assert!(rig.store.applied().is_none());
        assert_eq!(
            std::fs::read(rig.dir.path().join(index_path())).unwrap(),
            index_before
        );
        drop(rig.shutdown_into_dir().await);
    }

    // A refresh that has its downloads and waits for the gate publishes nothing.
    {
        let rig = Rig::new();
        rig.answers.set(URL, 200, b"queued");
        let (dl_in, dl_in_rx) = tokio::sync::oneshot::channel();
        let (dl_rel, dl_rel_rx) = tokio::sync::oneshot::channel();
        lock(&rig.answers.gate).push_back((dl_in, dl_rel_rx));

        rig.apply_modules(vec![reading(&[URL], &[])]).await;
        tokio::time::timeout(TIMEOUT, dl_in_rx)
            .await
            .unwrap()
            .unwrap();
        let held = rig.store.gate.clone().lock_owned().await;
        let _ = dl_rel.send(());
        wait_queued_on_gate(&rig).await;
        {
            let close = rig.store.close_async(&rig.mitm);
            tokio::pin!(close);
            tokio::select! {
                biased;
                () = &mut close => panic!("a close must wait for the gate"),
                () = tokio::task::yield_now() => {}
            }
            drop(held);
            tokio::time::timeout(TIMEOUT, close).await.unwrap();
        }
        rig.wait_idle().await;

        let target_rel = managed_rel(&stored_name(URL, b"queued"));
        assert!(!rig.resource_exists(&target_rel));
        assert_eq!(rig.store.stored(URL), None);
        drop(rig.shutdown_into_dir().await);
    }
}

/// Returns once a refresh waits on the gate, which the caller holds: its wait holds a clone.
async fn wait_queued_on_gate(rig: &Rig) {
    let held = Arc::strong_count(&rig.store.gate);
    tokio::time::timeout(TIMEOUT, async {
        while Arc::strong_count(&rig.store.gate) == held {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the refresh queued on the gate");
}

#[tokio::test]
async fn a_refresh_that_a_newer_profile_replaced_never_publishes() {
    let rig = Rig::new();
    let v1 = rig.fetched(URL, b"v1").await;
    let newer = rig
        .prepare(listing_modules(), vec![reading(&[URL], &[])])
        .await
        .unwrap();
    rig.answers.set(URL, 200, b"v2");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    wait_queued_on_gate(&rig).await;
    newer.commit(None).finish().await;
    rig.wait_idle().await;

    assert_eq!(rig.store.stored(URL), Some(v1));
    assert!(!rig.resource_exists(&managed_rel(&stored_name(URL, b"v2"))));
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn module_refreshes_download_at_most_download_concurrency_at_once() {
    let rig = Rig::new();
    let modules = DOWNLOAD_CONCURRENCY + 2;
    let mut entered = Vec::new();
    let mut releases = Vec::new();
    for _ in 0..modules {
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        lock(&rig.answers.gate).push_back((entered_tx, release_rx));
        entered.push(entered_rx);
        releases.push(release_tx);
    }
    let urls: Vec<String> = (0..modules)
        .map(|i| format!("https://cap.test/{i}.js"))
        .collect();
    for url in &urls {
        rig.answers.set(url, 200, url.as_bytes());
    }
    rig.apply_modules(
        urls.iter()
            .enumerate()
            .map(|(i, url)| reading_named(&format!("m{i}"), &[url.as_str()], &[]))
            .collect(),
    )
    .await;

    let mut entered = entered.into_iter();
    let mut releases = releases.into_iter();
    for rx in entered.by_ref().take(DOWNLOAD_CONCURRENCY) {
        tokio::time::timeout(TIMEOUT, rx).await.unwrap().unwrap();
    }
    // The four in the fetcher hold every permit, so the others wait on the semaphore.
    assert_eq!(rig.store.downloads.available_permits(), 0);
    assert_eq!(
        rig.answers.calls.load(Ordering::SeqCst),
        DOWNLOAD_CONCURRENCY
    );

    let _ = releases.next().unwrap().send(());
    tokio::time::timeout(TIMEOUT, entered.next().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rig.answers.calls.load(Ordering::SeqCst),
        DOWNLOAD_CONCURRENCY + 1
    );
    for release in releases {
        let _ = release.send(());
    }
    rig.wait_idle().await;
    for url in &urls {
        assert!(rig.store.stored(url).is_some(), "{url} fetched");
    }
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_newer_refresh_ends_the_one_waiting_for_the_gate() {
    let rig = Rig::new();
    rig.fetched(URL, b"initial").await;
    let held = rig.store.gate.clone().lock_owned().await;
    for round in 1..=4usize {
        rig.answers
            .set(URL, 200, format!("round-body-{round}").as_bytes());
        rig.store.fill(Arc::clone(&rig.mitm), Refetch::All).unwrap();
        tokio::time::timeout(TIMEOUT, async {
            while rig.answers.calls.load(Ordering::SeqCst) < 1 + round || rig.tracker.len() != 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a superseded refresh ends while the gate is held");
    }
    drop(held);
    rig.wait_idle().await;
    assert_eq!(
        rig.store.stored(URL),
        Some(managed_rel(&stored_name(URL, b"round-body-4")))
    );
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn per_module_single_refresh_isolates_fetching_view_and_supersedes_old_refresh() {
    let rig = Rig::new();
    rig.answers.set(URL, 200, b"v1");
    let m = reading_named("M", &[URL], &[]);
    let n = reading_named("N", &[URL], &[]);
    rig.apply_modules(vec![m, n]).await;
    rig.wait_idle().await;

    // Gate 1 for first refresh of M, Gate 2 for second refresh of M.
    let (g1_in, g1_in_rx) = tokio::sync::oneshot::channel();
    let (_g1_rel, g1_rel_rx) = tokio::sync::oneshot::channel();
    let (g2_in, g2_in_rx) = tokio::sync::oneshot::channel();
    let (g2_rel, g2_rel_rx) = tokio::sync::oneshot::channel();
    lock(&rig.answers.gate).push_back((g1_in, g1_rel_rx));
    lock(&rig.answers.gate).push_back((g2_in, g2_rel_rx));

    rig.answers.set(URL, 200, b"v2");
    rig.store
        .fill(rig.mitm.clone(), Refetch::Module("M".into()))
        .unwrap();
    tokio::time::timeout(TIMEOUT, g1_in_rx)
        .await
        .unwrap()
        .unwrap();

    // Only M reports Fetching; N sharing the same URL must NOT report Fetching.
    assert_eq!(
        rig.store.state_of_for_module("M", URL).1,
        ResourceState::Fetching
    );
    assert_eq!(rig.store.state_of_for_module("N", URL).1, ResourceState::Ok);

    // Start a second refresh on M: cancels the first and keeps M in Fetching without old refresh
    // wiping the new refresh's view.
    rig.store
        .fill(rig.mitm.clone(), Refetch::Module("M".into()))
        .unwrap();
    tokio::time::timeout(TIMEOUT, g2_in_rx)
        .await
        .unwrap()
        .unwrap();
    tokio::task::yield_now().await;
    assert_eq!(
        rig.store.state_of_for_module("M", URL).1,
        ResourceState::Fetching,
        "cancelled first refresh must not wipe second refresh's Fetching view"
    );
    assert_eq!(rig.store.state_of_for_module("N", URL).1, ResourceState::Ok);

    let _ = g2_rel.send(());
    rig.wait_idle().await;
    assert_eq!(rig.store.state_of_for_module("M", URL).1, ResourceState::Ok);
    assert_eq!(
        rig.store.stored(URL).as_deref(),
        Some(managed_rel(&stored_name(URL, b"v2")).as_str())
    );
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn failed_fetch_preserves_source_chain_and_keeps_existing_file_in_force() {
    let rig = Rig::new();
    rig.apply_modules(vec![reading(&[URL], &[])]).await;
    rig.wait_idle().await;
    let (stored, state, err) = rig.store.state_of_for_module("m", URL);
    assert_eq!(stored, None);
    assert_eq!(state, ResourceState::Failed);
    let failure = err.unwrap();
    assert_eq!(failure.reason, FailureReason::Connection);
    let src_res = failure
        .source()
        .expect("FetchFailure must preserve ResourceError as source");
    assert!(
        src_res.is::<ResourceError>(),
        "source must be ResourceError"
    );
    let src_fetch = src_res
        .source()
        .expect("ResourceError::Fetch must preserve FetchError as source");
    assert!(
        src_fetch.is::<FetchError>(),
        "inner source must be FetchError"
    );

    rig.answers.set(URL, 200, b"one");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    let kept = managed_rel(&stored_name(URL, b"one"));
    assert_eq!(rig.store.stored(URL), Some(kept.clone()));

    rig.answers.set(URL, 404, b"");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    let (stored, state, err) = rig.store.state_of_for_module("m", URL);
    assert_eq!(stored, Some(kept));
    assert_eq!(state, ResourceState::Failed);
    let failure = err.unwrap();
    assert_eq!(
        (failure.reason, failure.status),
        (FailureReason::Http, Some(404))
    );
    assert!(
        failure
            .source()
            .is_some_and(|src| src.is::<ResourceError>())
    );
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_broken_module_keeps_the_index_and_an_unwritten_index_only_warns() {
    let rig = Rig::new();
    let rel = rig.fetched(URL, b"v1").await;
    let broken = AppliedModule {
        problem: Some(ModuleProblem::Duplicate),
        ..AppliedModule::default()
    };
    rig.apply_modules(vec![broken]).await;
    rig.wait_idle().await;
    assert_eq!(rig.store.stored(URL), Some(rel));

    let index_file = rig.dir.path().join(index_path());
    let index_aside = block_index(&index_file);
    rig.apply_modules(Vec::new()).await;
    rig.wait_idle().await;
    assert_eq!(rig.store.stored(URL), None);
    unblock_index(&index_file, &index_aside);
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn an_open_keeps_a_file_the_index_names_in_another_case() {
    let rig = Rig::new();
    let rel = rig.fetched(URL, b"content").await;
    let dir = rig.shutdown_into_dir().await;
    let file = dir.path().join(RESOURCES_DIR).join(&rel);
    std::fs::rename(&file, file.with_extension("JS")).unwrap();
    let volume_ignores_case = file.exists();
    let rig = Rig::at(dir);
    if volume_ignores_case {
        assert_eq!(rig.store.stored(URL), Some(rel.clone()));
        assert_eq!(rig.read_resource(&rel), b"content");
    } else {
        assert_eq!(rig.store.stored(URL), None);
    }
    drop(rig.shutdown_into_dir().await);
}

#[cfg(unix)]
#[tokio::test]
async fn the_index_is_its_owners_alone_when_created_and_when_replaced() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new();
    let index = rig.dir.path().join(index_path());
    let mode = || std::fs::metadata(&index).unwrap().permissions().mode() & 0o777;
    rig.fetched(URL, b"v1").await;
    assert_eq!(mode(), 0o600);
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o644)).unwrap();
    rig.answers.set(URL, 200, b"v2");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    assert_eq!(
        rig.store.stored(URL),
        Some(managed_rel(&stored_name(URL, b"v2")))
    );
    assert_eq!(mode(), 0o600);
    drop(rig.shutdown_into_dir().await);
}

#[cfg(unix)]
#[tokio::test]
async fn an_open_removes_only_its_own_leftovers_and_follows_no_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use concord_config::mitm::modules::MITM_DIR;

    let rig = Rig::new();
    let kept = rig.fetched(URL, b"kept").await;
    let mode = std::fs::metadata(rig.dir.path().join(RESOURCES_DIR).join(&kept))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let dir = rig.shutdown_into_dir().await;
    let root = dir.path().to_path_buf();
    let managed = root.join(MANAGED_DIR);
    let write = |path: std::path::PathBuf| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"x").unwrap();
        path
    };
    let unreferenced = stored_name("https://unreferenced.test/a.js", b"x");
    let outside = write(root.join("outside.js"));
    let link = managed.join(stored_name("https://unreferenced.test/link.js", b"link"));
    symlink(&outside, &link).unwrap();
    let subdir = managed.join(stored_name("https://unreferenced.test/dir.js", b"dir"));
    let fifo = managed.join(stored_name("https://unreferenced.test/fifo.js", b"fifo"));
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success());
    let removed = [
        write(managed.join(&unreferenced)),
        write(managed.join(format!(".{unreferenced}.12.1f0.tmp"))),
        write(
            root.join(MITM_DIR)
                .join(".module-resources.json.12.1f0.tmp"),
        ),
        write(root.join(staging_dir()).join("1-2-3")),
    ];
    let left = [
        write(managed.join("notes.txt")),
        write(managed.join(".notes.txt.12.1f0.tmp")),
        write(managed.join(format!(".{unreferenced}.12.nothex.tmp"))),
        write(subdir.join(&unreferenced)),
        write(root.join(MITM_DIR).join(".ca.pem.12.1f0.tmp")),
        outside,
    ];

    let rig = Rig::at(dir);
    for path in &removed {
        assert!(!path.exists(), "{}", path.display());
    }
    for path in &left {
        assert!(path.is_file(), "{}", path.display());
    }
    assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
    assert!(std::fs::symlink_metadata(&fifo).is_ok());
    assert!(!root.join(staging_dir()).exists());
    assert!(rig.resource_exists(&kept));

    // Nothing is removed through a `managed/` that is a link.
    let dir = rig.shutdown_into_dir().await;
    let moved = dir.path().join("moved");
    std::fs::rename(&managed, &moved).unwrap();
    symlink(&moved, &managed).unwrap();
    let stray = write(moved.join(&unreferenced));
    let rig = Rig::at(dir);
    assert!(stray.is_file());
    drop(rig.shutdown_into_dir().await);
}

#[cfg(unix)]
#[tokio::test]
async fn a_refresh_does_not_wait_on_a_fifo_at_a_stored_name() {
    let rig = Rig::new();
    let rel = rig.fetched(URL, b"content").await;
    let file = rig.dir.path().join(RESOURCES_DIR).join(&rel);
    std::fs::remove_file(&file).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&file).status();
    assert!(made.unwrap().success());

    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.tracker.close();
    if tokio::time::timeout(TIMEOUT, rig.tracker.wait())
        .await
        .is_err()
    {
        // Dropping the runtime would wait for ever for a thread still opening the FIFO.
        let both_ends = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&file);
        drop(both_ends);
        panic!("the refresh waits on the FIFO");
    }
    rig.tracker.reopen();
    assert!(matches!(
        rig.sink.module_phases("m").last(),
        Some(ResourcePhase::Failed(_))
    ));
    rig.apply_modules(vec![reading(&[URL], &[])]).await;
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_refresh_by_name_fails_for_an_unknown_name_and_skips_a_module_not_in_force() {
    let rig = Rig::new();
    rig.answers.set(URL, 200, b"v1");
    let mut off = reading_named("off", &[URL], &[]);
    off.spec.enabled = false;
    rig.apply_modules(vec![off]).await;
    rig.wait_idle().await;
    let calls = rig.answers.calls.load(Ordering::SeqCst);
    let phases = rig.sink.module_phases("off").len();

    let unknown = rig
        .store
        .fill(rig.mitm.clone(), Refetch::Module("nope".into()));
    assert!(matches!(
        unknown,
        Err(crate::error::Failure::InvalidArguments(_))
    ));
    rig.store
        .fill(rig.mitm.clone(), Refetch::Module("off".into()))
        .unwrap();
    rig.wait_idle().await;
    assert_eq!(rig.answers.calls.load(Ordering::SeqCst), calls);
    assert_eq!(rig.sink.module_phases("off").len(), phases);
    drop(rig.shutdown_into_dir().await);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_refresh_installs_what_it_fetched_beside_a_failed_url_and_an_error_already_in_force() {
    const KEPT: &str = "https://cdn.test/kept.js";
    const NEVER: &str = "https://cdn.test/never.js";
    let rig = Rig::new();
    rig.answers.set(URL, 200, b"$done({ v: 1 });");
    rig.answers.set(KEPT, 200, b"$done({});");
    rig.apply_modules(vec![scripting(&[URL, KEPT, NEVER])])
        .await;
    rig.wait_idle().await;
    let kept = rig.store.stored(KEPT);
    assert!(kept.is_some());

    rig.answers.set(URL, 200, b"$done({ v: 2 });");
    rig.answers.set(KEPT, 404, b"");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;

    assert_eq!(
        rig.run("S0").await,
        r#"{"v":2}"#,
        "the engine in force reads v2"
    );
    assert_eq!(rig.store.stored(KEPT), kept);
    assert!(matches!(
        rig.sink.module_phases("m").last(),
        Some(ResourcePhase::Failed(_))
    ));
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_download_that_cannot_be_spilled_is_recorded_on_its_url() {
    let rig = Rig::new();
    std::fs::create_dir_all(rig.dir.path().join(RESOURCES_DIR)).unwrap();
    std::fs::write(rig.dir.path().join(staging_dir()), b"not a directory").unwrap();
    rig.answers.set(URL, 200, b"v1");
    rig.apply_modules(vec![reading(&[URL], &[])]).await;
    rig.wait_idle().await;

    let (stored, state, error) = rig.store.state_of_for_module("m", URL);
    assert_eq!((stored, state), (None, ResourceState::Failed));
    assert_eq!(error.unwrap().reason, FailureReason::Other);
    assert!(matches!(
        rig.sink.module_phases("m").last(),
        Some(ResourcePhase::Failed(_))
    ));
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn a_profile_with_mitm_off_or_listing_no_modules_keeps_the_index() {
    let rig = Rig::new();
    rig.answers.set(URL, 200, b"v1");
    rig.apply_modules(vec![reading(&[URL], &[])]).await;
    rig.wait_idle().await;
    let stored = rig.store.stored(URL);
    assert!(stored.is_some());

    let off = MitmDef {
        enable: false,
        ..listing_modules()
    };
    let unlisted = MitmDef {
        modules_listed: false,
        ..listing_modules()
    };
    for section in [off, unlisted] {
        rig.try_apply(section, vec![]).await.unwrap();
        assert_eq!(rig.store.stored(URL), stored);
    }
    drop(rig.shutdown_into_dir().await);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_file_that_does_not_compile_leaves_the_others_of_its_module_installed() {
    const GOOD: &str = "https://cdn.test/good.js";
    const BAD: &str = "https://cdn.test/bad.js";
    const LAST: &str = "https://cdn.test/last.js";
    let rig = Rig::new();
    rig.answers.set(GOOD, 200, b"$done({ v: 1 });");
    rig.answers.set(BAD, 200, b"function (");
    rig.answers.set(LAST, 200, b"$done({ v: 3 });");
    rig.apply_modules(vec![scripting(&[GOOD, BAD, LAST])]).await;
    rig.wait_idle().await;

    assert!(rig.store.stored(GOOD).is_some());
    assert!(rig.store.stored(LAST).is_some());
    assert_eq!(rig.store.stored(BAD), None);
    let (file, state, failure) = rig.store.state_of_for_module("m", BAD);
    assert_eq!((file, state), (None, ResourceState::Failed));
    assert!(failure.unwrap().detail.contains("SyntaxError"));
    assert_eq!(rig.run("S0").await, r#"{"v":1}"#);
    assert_eq!(rig.run("S2").await, r#"{"v":3}"#);
    assert!(matches!(
        rig.sink.module_phases("m").last(),
        Some(ResourcePhase::Failed(_))
    ));
    drop(rig.shutdown_into_dir().await);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn an_update_that_does_not_compile_keeps_that_file_and_installs_the_others() {
    const BAD: &str = "https://cdn.test/bad.js";
    const OTHER: &str = "https://cdn.test/other.js";
    let rig = Rig::new();
    rig.answers.set(BAD, 200, b"$done({ v: 1 });");
    rig.answers.set(OTHER, 200, b"$done({ v: 1 });");
    rig.apply_modules(vec![scripting(&[BAD, OTHER])]).await;
    rig.wait_idle().await;
    let kept = rig.store.stored(BAD);
    assert!(kept.is_some());

    rig.answers.set(BAD, 200, b"function (");
    rig.answers.set(OTHER, 200, b"$done({ v: 2 });");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;

    assert_eq!(rig.store.stored(BAD), kept);
    let (_, state, failure) = rig.store.state_of_for_module("m", BAD);
    assert_eq!(state, ResourceState::Failed);
    assert!(failure.unwrap().detail.contains("SyntaxError"));
    assert_eq!(rig.run("S0").await, r#"{"v":1}"#, "the file in force stays");
    assert_eq!(rig.run("S1").await, r#"{"v":2}"#, "the other one updates");
    drop(rig.shutdown_into_dir().await);
}

#[cfg(feature = "script")]
#[tokio::test]
async fn a_loon_module_runs_the_scripts_it_fetched_one_of_which_returns_from_its_top_level() {
    const PLAIN: &str = "https://cdn.test/plain.js";
    const EARLY: &str = "https://cdn.test/early.js";
    let rig = Rig::new();
    rig.answers.set(PLAIN, 200, b"$done({ v: 1 });");
    rig.answers.set(
        EARLY,
        200,
        b"if (true) { $done({ v: 2 }); return; } $done({ v: 9 });",
    );
    let module = module_of(format!(
        "#!name=Loon\n[Script]\n\
         generic then script(\"{PLAIN}\") with tag=\"plain\"\n\
         generic then script(\"{EARLY}\") with tag=\"early\"\n\
         generic then script(\"{EARLY}\") with tag=\"again\"\n"
    ));
    assert_eq!(module.def.resources.len(), 2, "{:?}", module.def.resources);
    rig.apply_modules(vec![module]).await;
    rig.wait_idle().await;

    assert!(rig.store.stored(PLAIN).is_some());
    assert!(rig.store.stored(EARLY).is_some());
    assert_eq!(rig.run("plain").await, r#"{"v":1}"#);
    assert_eq!(rig.run("early").await, r#"{"v":2}"#);
    assert_eq!(rig.run("again").await, r#"{"v":2}"#);
    assert!(matches!(
        rig.sink.module_phases("m").last(),
        Some(ResourcePhase::Updated)
    ));
    drop(rig.shutdown_into_dir().await);
}

/// Module `a` asks for the URL first and is answered with `older` only after module `b`, which
/// asked later, has published `newer`. Returns the rig once both refreshes have ended.
async fn answered_out_of_order(newer: &[u8], older: (u16, &[u8])) -> Rig {
    let rig = Rig::new();
    rig.answers.set(URL, 200, b"v0");
    rig.apply_modules(vec![
        reading_named("a", &[URL], &[]),
        reading_named("b", &[URL], &[]),
    ])
    .await;
    rig.wait_idle().await;

    let (entered_tx, entered) = tokio::sync::oneshot::channel();
    let (release, release_rx) = tokio::sync::oneshot::channel();
    lock(&rig.answers.gate).push_back((entered_tx, release_rx));
    let fill = |name: &str| {
        let which = Refetch::Module(name.into());
        rig.store.fill(rig.mitm.clone(), which).unwrap();
    };
    fill("a");
    tokio::time::timeout(TIMEOUT, entered)
        .await
        .unwrap()
        .unwrap();

    let ended = rig.sink.module_phases("b").len() + 2;
    rig.answers.set(URL, 200, newer);
    fill("b");
    tokio::time::timeout(TIMEOUT, async {
        while rig.sink.module_phases("b").len() < ended {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the later request publishes while the earlier one waits");

    rig.answers.set(URL, older.0, older.1);
    release.send(()).unwrap();
    rig.wait_idle().await;
    rig
}

#[tokio::test]
async fn an_older_response_does_not_replace_what_a_later_request_published() {
    let rig = answered_out_of_order(b"v2", (200, b"v1")).await;
    let newest = Some(managed_rel(&stored_name(URL, b"v2")));
    assert_eq!(rig.store.stored(URL), newest);
    let reopened = Rig::at(rig.shutdown_into_dir().await);
    assert_eq!(reopened.store.stored(URL), newest);
    drop(reopened.shutdown_into_dir().await);
}

#[tokio::test]
async fn an_older_response_does_not_replace_content_a_later_request_confirmed() {
    let rig = answered_out_of_order(b"v0", (200, b"v1")).await;
    assert_eq!(
        rig.store.stored(URL),
        Some(managed_rel(&stored_name(URL, b"v0")))
    );
    drop(rig.shutdown_into_dir().await);
}

#[tokio::test]
async fn an_older_failure_is_not_recorded_over_what_a_later_request_published() {
    let rig = answered_out_of_order(b"v2", (404, b"")).await;
    let (stored, state, error) = rig.store.state_of_for_module("b", URL);
    assert_eq!(stored, Some(managed_rel(&stored_name(URL, b"v2"))));
    assert_eq!((state, error), (ResourceState::Ok, None));
    drop(rig.shutdown_into_dir().await);
}

#[cfg(unix)]
#[tokio::test]
async fn a_download_that_cannot_be_written_into_place_fails_the_refresh_and_keeps_the_index() {
    use std::os::unix::fs::PermissionsExt;

    let rig = Rig::new();
    let kept = rig.fetched(URL, b"v1").await;
    let index = std::fs::read(rig.dir.path().join(index_path())).unwrap();
    let managed = rig.dir.path().join(MANAGED_DIR);
    let writable = std::fs::metadata(&managed).unwrap().permissions();
    std::fs::set_permissions(&managed, std::fs::Permissions::from_mode(0o500)).unwrap();

    rig.answers.set(URL, 200, b"v2");
    rig.store.fill(rig.mitm.clone(), Refetch::All).unwrap();
    rig.wait_idle().await;
    std::fs::set_permissions(&managed, writable).unwrap();

    let phases = rig.sink.module_phases("m");
    assert!(
        matches!(phases.last(), Some(ResourcePhase::Failed(detail)) if detail.contains("denied")),
        "{phases:?}"
    );
    assert_eq!(rig.store.stored(URL), Some(kept));
    assert_eq!(rig.store.state_of_for_module("m", URL).1, ResourceState::Ok);
    assert_eq!(
        std::fs::read(rig.dir.path().join(index_path())).unwrap(),
        index
    );
    drop(rig.shutdown_into_dir().await);
}
