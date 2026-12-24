use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use concord_common::budget::{BudgetExceeded, DEFAULT_RESOURCE_LIMIT};
use concord_common::sync::lock;
use concord_common::{CoreEvent, EventSink, ResourceKind, ResourcePhase};
use concord_config::mitm::module::{ResourceDef, ResourceKind as ModResKind};
use concord_config::mitm::modules::{AppliedModule, ModuleSpec};
use concord_download::{FetchError, FetchHead, FetchRequest};
use concord_net::LoopbackGuard;
use tokio::io::AsyncWriteExt as _;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::*;

#[tokio::test]
async fn aggregated_module_fetch_over_64_mib_emits_failed_keeps_old_file_and_cleans_temps() {
    const URL: &str = "https://example.test/mod.js";

    struct OversizedAfterFirst(AtomicBool);

    #[async_trait]
    impl Fetcher for OversizedAfterFirst {
        async fn get_into(
            &self,
            _request: FetchRequest,
            sink: &mut (dyn tokio::io::AsyncWrite + Send + Unpin),
        ) -> Result<FetchHead, FetchError> {
            if !self.0.load(Ordering::SeqCst) {
                sink.write_all(b"kept-module-script")
                    .await
                    .map_err(FetchError::from_io)?;
            } else {
                let chunk = vec![b'm'; 64 * 1024];
                let mut left = DEFAULT_RESOURCE_LIMIT + 1;
                while left > 0 {
                    let take = usize::try_from(left.min(chunk.len() as u64)).unwrap();
                    sink.write_all(&chunk[..take])
                        .await
                        .map_err(FetchError::from_io)?;
                    left -= take as u64;
                }
            }
            Ok(FetchHead {
                status: 200,
                headers: Vec::new(),
            })
        }
    }

    struct RecordingEvents(Mutex<Vec<(ResourceKind, String, ResourcePhase)>>);
    impl EventSink for RecordingEvents {
        fn enabled(&self) -> bool {
            true
        }
        fn publish(&self, event: CoreEvent) {
            if let CoreEvent::Resource(update) = event {
                lock(&self.0).push((update.kind, update.name.to_string(), update.phase));
            }
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    let fetcher = Arc::new(OversizedAfterFirst(AtomicBool::new(false)));
    let events = Arc::new(RecordingEvents(Mutex::new(Vec::new())));
    let tracker = TaskTracker::new();
    let tasks = Tasks::current(tracker.clone(), CancellationToken::new());
    let ordered = OrderedEvents::new(events.clone(), tasks.clone());
    let table = ConnTable::new(events.clone(), tasks.clone());
    let tunnel = Tunnel::with_udp_flows(
        table.clone(),
        LoopbackGuard::new(false),
        tasks.clone(),
        None,
    );
    let service = Arc::new(MitmService::new(table, fetcher.clone(), ordered));
    let pressure =
        crate::oom::PressureArbiter::new(service.clone(), tasks.clone(), Default::default());
    service.set_running(true);
    service
        .start(&home, &tunnel, tasks.clone(), &pressure)
        .await
        .unwrap();

    let mut module = AppliedModule {
        spec: ModuleSpec {
            name: "m1".to_string(),
            path: Some("m1.sgmodule".to_string()),
            enabled: true,
            ..ModuleSpec::default()
        },
        ..AppliedModule::default()
    };
    module.def.resources = vec![ResourceDef {
        url: URL.to_string(),
        kind: ModResKind::Script,
        lines: vec![1],
    }];
    let section = MitmDef {
        enable: true,
        modules_listed: true,
        ..MitmDef::default()
    };
    let trust = TrustStore::from_parts(Vec::new(), &[], Vec::new());
    let term = service.snapshot_active().unwrap();
    let prepared = service
        .prepare_apply(
            term,
            &section,
            vec![module],
            Limits::defaults(),
            trust,
            Default::default(),
            tasks.clone(),
        )
        .await
        .unwrap();
    let post = service.commit_apply_locked(prepared, None);
    service.finish_post_commit(post).await;

    let wait_idle = || async {
        tracker.close();
        tokio::time::timeout(Duration::from_secs(10), tracker.wait())
            .await
            .expect("module fetch settled");
        tracker.reopen();
    };
    wait_idle().await;
    let store = service.resource_store().unwrap();
    let stored_name = store.stored(URL).expect("stored after first");
    let stored_path = dir.path().join("mitm/resources").join(&stored_name);
    assert_eq!(std::fs::read(&stored_path).unwrap(), b"kept-module-script");

    fetcher.0.store(true, Ordering::SeqCst);
    service.fetch_module(None).unwrap();
    wait_idle().await;
    assert_eq!(store.stored(URL).as_deref(), Some(stored_name.as_str()));
    assert_eq!(std::fs::read(&stored_path).unwrap(), b"kept-module-script");
    let seen = lock(&events.0).clone();
    assert!(
        seen.iter().any(|(kind, name, phase)| {
            *kind == ResourceKind::MitmModule
                && name == "m1"
                && matches!(phase, ResourcePhase::Failed(msg) if msg.contains(&DEFAULT_RESOURCE_LIMIT.to_string()))
        }),
        "expected MitmModule Failed event with 64 MiB limit, got {seen:?}"
    );
    let failure = service.module_status().unwrap()[0].resources[0]
        .error
        .clone()
        .expect("budget error preserved in module_status");
    let exceeded = std::error::Error::source(&failure)
        .and_then(|e| e.source())
        .and_then(|e| e.source())
        .and_then(|e| e.downcast_ref::<BudgetExceeded>())
        .expect("downcast to concord_common::budget::BudgetExceeded");
    assert_eq!(exceeded.limit, DEFAULT_RESOURCE_LIMIT);
    let staging = dir.path().join("mitm/resources/.staging");
    let temps: Vec<_> = std::fs::read_dir(&staging)
        .map(|it| it.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(temps.is_empty(), "leftover staging temps: {temps:?}");
    drop(store);
    service.shutdown().await;
}
