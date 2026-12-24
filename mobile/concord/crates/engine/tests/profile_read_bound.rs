//! A profile file is read no further than the parser could take it. The files are sparse: a
//! regular file past the limit is refused by its length, before anything is read.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use concord_common::{CoreEvent, EventSink};
use concord_engine::{CallerScope, Engine, EngineConfig, ProfileSource, SetupRequest};
use concord_platform::NativePlatform;

const REFUSED: &str = "length limit exceeded (limit 4294967298 bytes)";

struct NoEvents;

impl EventSink for NoEvents {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _event: CoreEvent) {}
}

fn oversized(path: &Path) -> PathBuf {
    let file = std::fs::File::create(path).unwrap();
    // One past the largest document the parser takes and its byte order mark.
    file.set_len(u64::from(u32::MAX) + 4).unwrap();
    path.to_path_buf()
}

async fn engine(home: &Path) -> Arc<Engine> {
    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine.init_async(home.to_str().unwrap(), 0).await.unwrap();
    engine
}

async fn setup_error(engine: &Arc<Engine>, source: ProfileSource) -> String {
    let request = SetupRequest {
        source,
        selected: Default::default(),
        options: Default::default(),
    };
    engine.setup(request).await.unwrap_err().to_string()
}

#[tokio::test]
async fn the_working_profile() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    oversized(&home.path().join("config.yaml"));
    let err = setup_error(&engine, ProfileSource::Working).await;
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn the_working_profile_a_core_starts_from() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    oversized(&home.path().join("config.yaml"));
    let err = setup_error(&engine, ProfileSource::Started).await;
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn a_profile_a_host_applies_whole() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    let path = oversized(&home.path().join("whole.yaml"));
    let source = ProfileSource::Whole {
        path: path.to_str().unwrap().to_string(),
    };
    let err = setup_error(&engine, source).await;
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn a_profile_a_reload_names() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    let path = oversized(&home.path().join("named.yaml"));
    let read = engine
        .read_profile_file(path.to_str().unwrap().to_string())
        .await;
    let err = read.err().unwrap().to_string();
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn the_file_a_core_was_started_with() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    let path = oversized(&home.path().join("started.yaml"));
    let file = Some((CallerScope::Standalone, path));
    engine.set_started_from(concord_engine::StartedFrom {
        file,
        compose: None,
    });
    let err = setup_error(&engine, ProfileSource::Started).await;
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn the_profile_a_node_definition_is_read_from() {
    let home = tempfile::tempdir().unwrap();
    let engine = engine(home.path()).await;
    // Only a core that owns its profile reads one from `config.yaml`.
    engine.set_profile_controller(true);
    oversized(&home.path().join("config.yaml"));
    let read = engine.proxy_definition("node".to_string()).await;
    let err = read.unwrap_err().to_string();
    assert!(err.contains(REFUSED), "{err}");
    engine.shutdown().await;
}

#[tokio::test]
async fn a_profile_that_is_validated() {
    let dir = tempfile::tempdir().unwrap();
    let path = oversized(&dir.path().join("checked.yaml"));
    let path = path.to_str().unwrap().to_string();
    let issue =
        concord_engine::ops::validate_config(CallerScope::Standalone, path, Default::default())
            .await
            .unwrap()
            .unwrap();
    assert!(issue.contains(REFUSED), "{issue}");
}

#[tokio::test]
#[ignore = "holds a subscription of over 4 GiB in memory"]
async fn a_subscription_is_not_held_to_the_profile_limit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("subscription.txt");
    std::fs::write(&path, "trojan://secret@example.com:443#a\n").unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(u64::from(u32::MAX) + 4).unwrap();
    let path = path.to_str().unwrap().to_string();
    let proxies = concord_engine::ops::convert_proxies(CallerScope::Standalone, path)
        .await
        .unwrap();
    assert_eq!(proxies.len(), 1);
}
