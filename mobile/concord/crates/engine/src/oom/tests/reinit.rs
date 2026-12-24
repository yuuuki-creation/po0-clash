use super::*;
use crate::engine::commit_tests::until;

#[tokio::test]
async fn bare_reinit_keeps_running_watchdog_config_and_allows_clean_stop() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    fx.setup_yaml(
        "mixed-port: 0\n",
        CoreOptions {
            memory_limit: Some(1024 * MIB),
            ..Default::default()
        },
    )
    .await;
    fx.engine.start_listeners().await;
    let cfg = fx.engine.watchdog_config();
    assert_eq!(cfg, Some(limit(1024 * MIB)));

    let new_home = tempfile::tempdir().unwrap();
    fx.engine
        .init_async(new_home.path().to_str().unwrap(), 17)
        .await
        .unwrap();
    assert_eq!(fx.engine.watchdog_config(), cfg);
    assert_eq!(fx.engine.home().unwrap().root(), new_home.path());
    assert_eq!(fx.engine.sdk_version(), 17);
    fx.engine.stop_listeners().await;
    assert_eq!(fx.engine.watchdog_config(), None);
    fx.engine.shutdown().await;
}

#[tokio::test]
async fn a_commit_starts_its_watchdog_only_once_it_installs() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    fx.setup_yaml("mixed-port: 0\n", CoreOptions::default())
        .await;
    fx.engine.start_listeners().await;

    // The commit plans its watchdog step, saves the profile and then waits here to install.
    let held = fx.engine.intent.lock().await;
    let text = b"mixed-port: 0\nmemory-limit: 1073741824\n";
    let setup = tokio::spawn({
        let engine = fx.engine.clone();
        async move {
            let request = SetupRequest {
                source: crate::ProfileSource::Text(text.to_vec()),
                ..empty_setup()
            };
            engine.setup(request).await
        }
    });
    until("the commit did not save the profile", || {
        crate::engine::commit_tests::saved_with(&fx.engine, "memory-limit: 1073741824")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(fx.engine.watchdog_config(), None);

    drop(held);
    tokio::time::timeout(PATIENCE, setup)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(fx.engine.watchdog_config(), Some(limit(1024 * MIB)));
    fx.engine.shutdown().await;
}

#[tokio::test]
async fn setup_after_a_home_switch_installs_the_new_watchdog_config() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    fx.setup_yaml("mixed-port: 0\n", CoreOptions::default())
        .await;
    fx.engine.start_listeners().await;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.yaml"),
        "mixed-port: 0\nmemory-limit: 1073741824\n",
    )
    .unwrap();
    fx.engine
        .init_async(home.path().to_str().unwrap(), 71)
        .await
        .unwrap();
    fx.engine.setup(empty_setup()).await.unwrap();
    assert_eq!(fx.engine.watchdog_config(), Some(limit(1024 * MIB)));
    fx.engine.shutdown().await;
}
