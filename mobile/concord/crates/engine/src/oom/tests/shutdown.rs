use super::*;

#[tokio::test]
async fn engine_drop_with_active_watchdog_clears_published_pressure() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    fx.setup_yaml(
        "mixed-port: 0\n",
        CoreOptions {
            memory_limit: Some(1),
            memory_report_only: Some(true),
            ..Default::default()
        },
    )
    .await;
    fx.engine.start_listeners().await;
    wait_for_pressure(MemoryPressure::Critical).await;
    let engine = Arc::downgrade(&fx.engine);
    let arbiter = Arc::downgrade(&fx.engine.pressure);
    drop(fx);
    assert!(engine.upgrade().is_none());
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::None
    );
    // The sampler holds the arbiter until its stop has it return.
    tokio::time::timeout(PATIENCE, async {
        while arbiter.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the dropped engine's watchdog kept its arbiter");
}

#[tokio::test]
async fn a_host_signal_is_refused_from_the_moment_a_shutdown_claims_the_lifetime() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let held = fx.engine.lock_state_for_test().await;
    let mut shutdown = Box::pin(fx.engine.shutdown());
    assert!(poll_once(&mut shutdown).await.is_pending());

    fx.engine.set_pressure(2);
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::None
    );
    assert_eq!(fx.engine.mitm().pressure(), 0);

    drop(held);
    tokio::time::timeout(PATIENCE, shutdown).await.unwrap();
    fx.engine.set_pressure(2);
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::None
    );
}

#[tokio::test]
async fn a_shutdown_that_joined_a_teardown_leaves_the_next_lifetimes_pressure() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let held = fx.engine.lock_state_for_test().await;
    let mut first = Box::pin(fx.engine.shutdown());
    assert!(poll_once(&mut first).await.is_pending());
    let mut joined = Box::pin(fx.engine.shutdown());
    assert!(poll_once(&mut joined).await.is_pending());

    drop(held);
    tokio::time::timeout(PATIENCE, first).await.unwrap();
    fx.engine
        .init_async(fx.dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    fx.engine.set_pressure(3);
    tokio::time::timeout(PATIENCE, joined).await.unwrap();
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::Critical
    );
    assert_eq!(fx.engine.mitm().pressure(), 3);
    fx.engine.shutdown().await;
}

#[tokio::test]
async fn concurrent_init_and_shutdown_serialize_and_allow_reinitializing() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let home = tempfile::tempdir().unwrap();
    let held_config = fx.engine.lock_state_for_test().await;
    let mut init = Box::pin(fx.engine.init_async(home.path().to_str().unwrap(), 51));
    assert!(poll_once(&mut init).await.is_pending());
    let mut shutdown = Box::pin(fx.engine.shutdown());
    assert!(poll_once(&mut shutdown).await.is_pending());
    assert!(fx.engine.life_ticket().is_err());
    drop(held_config);

    let (result, ()) = tokio::time::timeout(PATIENCE, async { tokio::join!(init, shutdown) })
        .await
        .unwrap();
    result.unwrap();
    assert!(fx.engine.home().is_none());
    assert!(fx.engine.life_ticket().is_err());

    fx.engine
        .init_async(fx.dir.path().to_str().unwrap(), 0)
        .await
        .unwrap();
    fx.engine.set_pressure(2);
    let held_tun = fx.engine.lock_tun_for_test().await;
    let mut shutdown = Box::pin(fx.engine.shutdown());
    assert!(poll_once(&mut shutdown).await.is_pending());

    let mut init = Box::pin(fx.engine.init_async(home.path().to_str().unwrap(), 52));
    assert!(poll_once(&mut init).await.is_pending());
    assert_eq!(fx.engine.sdk_version(), 0);
    assert!(fx.engine.life_ticket().is_err());

    drop(held_tun);
    let (result, ()) = tokio::time::timeout(PATIENCE, async { tokio::join!(init, shutdown) })
        .await
        .unwrap();
    result.unwrap();
    assert_eq!(fx.engine.home().unwrap().root(), home.path());
    assert_eq!(fx.engine.sdk_version(), 52);
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::None
    );
    let ((), ()) = tokio::time::timeout(PATIENCE, async {
        tokio::join!(fx.engine.shutdown(), fx.engine.shutdown())
    })
    .await
    .unwrap();
    assert!(fx.engine.life_ticket().is_err());
}
