use super::*;

#[test]
fn default_config_is_disabled_and_policy_selection_matches_upstream() {
    let yaml = concord_config::general::General::default();
    let cfg = WatchdogConfig::from_sources(&CoreOptions::default(), &CoreOptions::default(), &yaml);
    assert!(!cfg.enabled);
    let mut probed = false;
    assert_eq!(
        ActivePolicy::select(cfg, || {
            probed = true;
            true
        }),
        PolicyResolution::Disable
    );
    assert!(!probed, "disabled config must not probe available memory");

    let yaml_set = concord_config::general::General {
        memory_limit: 512 * MIB,
        memory_safety_margin: 8 * MIB,
        memory_report_only: true,
        ..Default::default()
    };
    let cli = CoreOptions {
        memory_limit: Some(256 * MIB),
        memory_safety_margin: Some(16 * MIB),
        ..Default::default()
    };
    let host = CoreOptions {
        memory_limit: Some(128 * MIB),
        memory_watchdog: Some(false),
        ..Default::default()
    };
    let resolved = WatchdogConfig::from_sources(&host, &cli, &yaml_set);
    assert!(resolved.enabled);
    assert_eq!(resolved.memory_limit, 128 * MIB);
    assert_eq!(resolved.safety_margin, 16 * MIB);
    assert!(resolved.report_only);
    let cleared = WatchdogConfig::from_sources(
        &CoreOptions {
            memory_limit: Some(0),
            ..Default::default()
        },
        &cli,
        &yaml_set,
    );
    assert_eq!(cleared.memory_limit, 256 * MIB);

    let enabled_no_limit = WatchdogConfig {
        enabled: true,
        ..Default::default()
    };
    assert_eq!(
        ActivePolicy::select(enabled_no_limit, || true),
        PolicyResolution::Run(ActivePolicy::Available)
    );
    assert_eq!(
        ActivePolicy::select(enabled_no_limit, || false),
        PolicyResolution::Unavailable
    );

    let with_limit = WatchdogConfig {
        enabled: true,
        memory_limit: 200 * MIB,
        ..Default::default()
    };
    let mut probed_limit = false;
    assert_eq!(
        ActivePolicy::select(with_limit, || {
            probed_limit = true;
            false
        }),
        PolicyResolution::Run(ActivePolicy::MemoryLimit(200 * MIB))
    );
    assert!(
        !probed_limit,
        "positive memory_limit must not probe available memory"
    );
}

#[test]
fn continuous_above_trigger_fires_only_on_edge_and_holds_critical() {
    let cfg = WatchdogConfig {
        enabled: true,
        memory_limit: 100 * MIB,
        ..Default::default()
    };
    let mut core = WatchdogCore::new(cfg, false);
    let t0 = Instant::now();

    let armed = core.tick(t0, sample(90 * MIB, None), 10);
    assert_eq!(armed.pressure, MemoryPressure::Warning);
    assert_eq!(armed.trigger, None);
    assert_eq!(armed.next_interval, MIN_INTERVAL);

    let edge = core.tick(t0 + Duration::from_millis(100), sample(95 * MIB, None), 10);
    assert_eq!(
        edge.trigger,
        Some(TriggerAction::Enforce(TriggerReason::Threshold))
    );
    assert_eq!(edge.pressure, MemoryPressure::Critical);
    assert_eq!(core.state(), WatchdogState::Triggered);

    for step in 2..=5 {
        let sustained = core.tick(
            t0 + Duration::from_millis(100 * step),
            sample(98 * MIB, None),
            10,
        );
        assert_eq!(sustained.trigger, None);
        assert_eq!(sustained.pressure, MemoryPressure::Critical);
        assert_eq!(sustained.next_interval, MIN_INTERVAL);
    }

    let eased = core.tick(t0 + Duration::from_millis(600), sample(85 * MIB, None), 10);
    assert_eq!(eased.pressure, MemoryPressure::None);
    assert_eq!(eased.trigger, None);
    assert_eq!(core.state(), WatchdogState::Normal);
}

#[test]
fn external_baseline_survives_in_normal_expires_after_max_interval_and_triggers_rate() {
    let cfg = WatchdogConfig {
        enabled: true,
        memory_limit: 100 * MIB,
        ..Default::default()
    };
    let mut core = WatchdogCore::new(cfg, false);
    let t0 = Instant::now();

    core.tick(t0, sample(90 * MIB, None), 5);
    let no_ext = core.tick(t0 + Duration::from_millis(100), sample(94 * MIB, None), 5);
    assert_eq!(no_ext.trigger, None);

    core.tick(t0 + Duration::from_millis(200), sample(60 * MIB, None), 5);
    core.notify_external_pressure();
    let base_tick = core.tick(t0 + Duration::from_millis(300), sample(60 * MIB, None), 5);
    assert_eq!(base_tick.pressure, MemoryPressure::None);
    assert_eq!(base_tick.next_interval, MIN_INTERVAL);

    let spike = core.tick(t0 + Duration::from_millis(400), sample(92 * MIB, None), 5);
    assert_eq!(
        spike.trigger,
        Some(TriggerAction::Enforce(TriggerReason::Rate))
    );
    assert_eq!(spike.pressure, MemoryPressure::Critical);

    let cool = core.tick(t0 + Duration::from_secs(12), sample(50 * MIB, None), 5);
    assert_eq!(cool.pressure, MemoryPressure::None);
    assert_eq!(cool.next_interval, Duration::from_millis(200));
    let backoff = core.tick(t0 + Duration::from_secs(13), sample(50 * MIB, None), 5);
    assert_eq!(backoff.next_interval, Duration::from_millis(400));
}

#[test]
fn interval_switches_match_upstream_backoff() {
    let cfg = WatchdogConfig {
        enabled: true,
        memory_limit: 100 * MIB,
        ..Default::default()
    };
    let mut core = WatchdogCore::new(cfg, false);
    let t0 = Instant::now();

    assert_eq!(
        core.tick(t0, sample(50 * MIB, None), 0).next_interval,
        MAX_INTERVAL
    );
    assert_eq!(
        core.tick(t0 + Duration::from_secs(10), sample(91 * MIB, None), 0)
            .next_interval,
        MIN_INTERVAL
    );
    assert_eq!(
        core.tick(t0 + Duration::from_secs(11), sample(50 * MIB, None), 0)
            .next_interval,
        Duration::from_millis(200)
    );
    assert_eq!(
        core.tick(t0 + Duration::from_secs(12), sample(50 * MIB, None), 0)
            .next_interval,
        Duration::from_millis(400)
    );
}

#[test]
fn idle_release_runs_on_non_triggered_transitions_and_trigger_skips_accounting() {
    let cfg = WatchdogConfig {
        enabled: true,
        memory_limit: 100 * MIB,
        ..Default::default()
    };
    let mut core = WatchdogCore::new(cfg, false);
    let t0 = Instant::now();

    assert!(!core.tick(t0, sample(82 * MIB, None), 200).idle_release);
    let trig = core.tick(t0 + Duration::from_millis(100), sample(96 * MIB, None), 50);
    assert!(trig.trigger.is_some());
    assert!(!trig.idle_release);

    let back = core.tick(t0 + Duration::from_millis(200), sample(82 * MIB, None), 50);
    assert_eq!(back.pressure, MemoryPressure::None);
    assert!(back.idle_release);

    let throttled = core.tick(t0 + Duration::from_millis(500), sample(82 * MIB, None), 10);
    assert!(!throttled.idle_release);

    core.tick(t0 + Duration::from_millis(900), sample(82 * MIB, None), 200);
    let again = core.tick(
        t0 + Duration::from_millis(1300),
        sample(82 * MIB, None),
        100,
    );
    assert!(again.idle_release);
}

#[test]
fn available_mode_hysteresis_zero_and_transient_read_failure() {
    let cfg = WatchdogConfig {
        enabled: true,
        ..Default::default()
    };
    let mut core = WatchdogCore::new(cfg, true);
    assert_eq!(core.policy(), ActivePolicy::Available);
    let t0 = Instant::now();

    let miss = core.tick(t0, sample(100 * MIB, None), 0);
    assert_eq!(miss.pressure, MemoryPressure::None);
    assert_eq!(core.policy(), ActivePolicy::Available);

    let armed = core.tick(
        t0 + Duration::from_millis(100),
        sample(100 * MIB, Some(50 * MIB)),
        0,
    );
    assert_eq!(armed.pressure, MemoryPressure::Warning);
    assert_eq!(armed.trigger, None);

    let armed_miss = core.tick(t0 + Duration::from_millis(200), sample(100 * MIB, None), 0);
    assert_eq!(armed_miss.pressure, MemoryPressure::Warning);
    assert_eq!(armed_miss.next_interval, MIN_INTERVAL);

    let trig = core.tick(
        t0 + Duration::from_millis(300),
        sample(100 * MIB, Some(20 * MIB)),
        0,
    );
    assert_eq!(
        trig.trigger,
        Some(TriggerAction::Enforce(TriggerReason::Threshold))
    );
    assert_eq!(trig.pressure, MemoryPressure::Critical);

    let crit_miss = core.tick(t0 + Duration::from_millis(400), sample(100 * MIB, None), 0);
    assert_eq!(crit_miss.pressure, MemoryPressure::Critical);
    assert_eq!(crit_miss.trigger, None);
    assert_eq!(crit_miss.next_interval, MIN_INTERVAL);

    let still_low = core.tick(
        t0 + Duration::from_millis(500),
        sample(100 * MIB, Some(20 * MIB)),
        0,
    );
    assert_eq!(still_low.pressure, MemoryPressure::Critical);
    assert_eq!(still_low.trigger, None);

    let mid = core.tick(
        t0 + Duration::from_millis(600),
        sample(100 * MIB, Some(50 * MIB)),
        0,
    );
    assert_eq!(mid.pressure, MemoryPressure::Critical);
    assert_eq!(mid.trigger, None);

    let ok = core.tick(
        t0 + Duration::from_millis(700),
        sample(100 * MIB, Some(70 * MIB)),
        0,
    );
    assert_eq!(ok.pressure, MemoryPressure::None);
    assert_eq!(ok.trigger, None);

    let zero = core.tick(t0 + Duration::from_secs(2), sample(100 * MIB, Some(0)), 0);
    assert_eq!(
        zero.trigger,
        Some(TriggerAction::Enforce(TriggerReason::Threshold))
    );
    assert_eq!(zero.pressure, MemoryPressure::Critical);
}

#[tokio::test]
async fn default_off_and_explicit_config_follows_start_stop_and_update() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    fx.setup_yaml("mixed-port: 0\n", CoreOptions::default())
        .await;
    fx.engine.start_listeners().await;
    assert_eq!(fx.engine.watchdog_config(), None);

    fx.engine
        .update(UpdateRequest {
            options: Some(CoreOptions {
                memory_limit: Some(1024 * MIB),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(fx.engine.watchdog_config(), Some(limit(1024 * MIB)));
    fx.engine.stop_listeners().await;
    assert_eq!(fx.engine.watchdog_config(), None);
    fx.engine.start_listeners().await;
    assert_eq!(fx.engine.watchdog_config(), Some(limit(1024 * MIB)));
    fx.engine.shutdown().await;
    assert_eq!(fx.engine.watchdog_config(), None);
}

#[tokio::test]
async fn report_only_keeps_live_connection_and_active_mode_closes_it() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let source = ControllableSource::new(false, sample(96 * MIB, None));
    let (watchdog, tracker) = fx.watchdog(source);
    let config = limit(100 * MIB);
    let (record, _registration) = fx.register_conn();
    let closing = fx.engine.table.closing();

    watchdog.apply(Some(WatchdogConfig {
        report_only: true,
        ..config
    }));
    wait_for_pressure(MemoryPressure::Critical).await;
    assert!(!closing.is_cancelled());
    assert!(!record.is_closed());

    watchdog.apply(Some(config));
    tokio::time::timeout(PATIENCE, closing.cancelled())
        .await
        .unwrap();
    assert!(record.is_closed());
    watchdog.stop();
    finish_tasks(tracker).await;
    fx.engine.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn concurrent_engine_without_watchdog_shutdown_does_not_clear_other_engine_pressure() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let active = EngineFixture::new_async().await;
    let idle = EngineFixture::new_async().await;
    active
        .setup_yaml(
            "mixed-port: 0\n",
            CoreOptions {
                memory_limit: Some(1),
                memory_report_only: Some(true),
                ..Default::default()
            },
        )
        .await;
    active.engine.start_listeners().await;
    wait_for_pressure(MemoryPressure::Critical).await;

    idle.engine.shutdown().await;
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::Critical
    );

    active.engine.shutdown().await;
    assert_eq!(active.engine.task_count(), 0);
    assert_eq!(active.engine.watchdog_config(), None);
    assert_eq!(
        concord_common::pressure::memory_pressure(),
        MemoryPressure::None
    );
}

#[tokio::test(start_paused = true)]
async fn repeating_live_config_does_not_rearm_an_already_triggered_watchdog() {
    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let source = ControllableSource::new(false, sample(96 * MIB, None));
    let (watchdog, tracker) = fx.watchdog(source.clone());
    let cfg = limit(100 * MIB);
    let (old, _old_registration) = fx.register_conn();
    watchdog.apply(Some(cfg));
    wait_for_pressure(MemoryPressure::Critical).await;
    assert!(old.is_closed());

    let (new, _new_registration) = fx.register_conn();
    let samples = source.samples.load(Ordering::SeqCst);
    watchdog.apply(Some(cfg));
    assert_eq!(watchdog.active_config(), Some(cfg));
    watchdog.notify_external_pressure();
    source.wait_for_next_sample(samples).await;
    assert!(!new.is_closed());

    watchdog.stop();
    finish_tasks(tracker).await;
    fx.engine.shutdown().await;
}

#[tokio::test]
async fn an_unreadable_probe_stops_the_watchdog_and_warns_once_each_time_one_would_start() {
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Logged {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let _guard = PROCESS_PRESSURE_LOCK.lock().await;
    let fx = EngineFixture::new_async().await;
    let source = ControllableSource::new(false, sample(10 * MIB, None));
    let (watchdog, tracker) = fx.watchdog(source.clone());
    let config = WatchdogConfig {
        enabled: true,
        ..Default::default()
    };
    let logged = Logged::default();
    let writer = logged.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .finish();
    // With one subscriber alive, a callsite another thread reaches first is cached as unwanted.
    let _other = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let _logging = tracing::subscriber::set_default(subscriber);
    let warnings = || {
        String::from_utf8_lossy(&lock(&logged.0))
            .matches("available memory is unreadable")
            .count()
    };

    watchdog.apply(Some(config));
    assert_eq!(watchdog.active_config(), None);
    assert_eq!(warnings(), 1);

    *lock(&source.supported) = true;
    watchdog.apply(Some(config));
    assert_eq!(watchdog.active_config(), Some(config));

    *lock(&source.supported) = false;
    watchdog.apply(Some(config));
    assert_eq!(
        watchdog.active_config(),
        Some(config),
        "a running one was probed again"
    );
    assert_eq!(warnings(), 1);

    watchdog.apply(Some(WatchdogConfig {
        safety_margin: MIB,
        ..config
    }));
    assert_eq!(watchdog.active_config(), None);
    assert_eq!(warnings(), 2);

    finish_tasks(tracker).await;
    fx.engine.shutdown().await;
}
