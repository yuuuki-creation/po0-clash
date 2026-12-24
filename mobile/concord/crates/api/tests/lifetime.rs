#![cfg(unix)]

//! A request belongs to the lifetime of the engine it began in: a shutdown and an init that
//! come between its first step and its commit leave the next lifetime alone.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use concord_api::{Control, ControlOptions, ControlService, EventBus, Origin, Reload};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::ErrorData;
use concord_proto::types::*;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(20);

fn standalone() -> (Arc<Control>, Arc<Engine>) {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine.set_profile_controller(true);
    let control = Control::new(
        engine.clone(),
        bus,
        ControlOptions {
            profile_controller: true,
            ..ControlOptions::default()
        },
    );
    (control, engine)
}

async fn init(control: &Control, home: &Path) {
    control
        .core_init(CoreInitParams {
            home: home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_that_read_its_profile_before_a_restart_is_refused_in_the_next_home() {
    let (a, b, outside) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (control, engine) = standalone();
    init(&control, a.path()).await;
    let fifo = outside.path().join("profile.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    control.set_started_from(Some(fifo.clone()), None);

    let reload = tokio::spawn({
        let control = control.clone();
        async move {
            control
                .reload_profile_as(Origin::Controller, Reload::Started)
                .await
        }
    });
    // Opening the write end returns once the reload has opened the read end, so the reload
    // has its ticket and is inside the read of its profile.
    let mut writer = tokio::task::spawn_blocking({
        let fifo = fifo.clone();
        move || std::fs::OpenOptions::new().write(true).open(fifo).unwrap()
    })
    .await
    .unwrap();

    control.shutdown().await;
    init(&control, b.path()).await;
    writer.write_all(b"rules:\n  - MATCH,DIRECT\n").unwrap();
    drop(writer);

    let error = timeout(PATIENCE, reload)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&error.data, ErrorData::Conflict { state: Some(state) } if state == "shutting_down"),
        "{error:?}"
    );
    assert!(
        !b.path().join("config.yaml").exists(),
        "the profile read in the last lifetime was written into the next home"
    );
    assert!(
        !a.path().join("config.yaml").exists(),
        "the profile read in the last lifetime was written before its lifetime was checked"
    );
    assert!(
        engine.general().await.is_none(),
        "the profile read in the last lifetime was applied in the next"
    );
    control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_started_profile_read_before_the_home_switched_is_refused() {
    let (a, b, outside) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (control, _engine) = standalone();
    init(&control, a.path()).await;
    let fifo = outside.path().join("profile.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    control.set_started_from(Some(fifo.clone()), None);
    let reload = tokio::spawn({
        let control = control.clone();
        async move {
            control
                .reload_profile_as(Origin::Controller, Reload::Started)
                .await
        }
    });
    let mut writer = tokio::task::spawn_blocking({
        let fifo = fifo.clone();
        move || std::fs::OpenOptions::new().write(true).open(fifo).unwrap()
    })
    .await
    .unwrap();

    init(&control, b.path()).await;
    writer.write_all(b"rules:\n  - MATCH,DIRECT\n").unwrap();
    drop(writer);

    let error = timeout(PATIENCE, reload)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.message.contains("the home changed"), "{error:?}");
    assert!(!b.path().join("config.yaml").exists());
    control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_reload_from_the_last_lifetime_leaves_the_next_one_as_it_is() {
    let (a, b, outside) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let (control, _engine) = standalone();
    init(&control, a.path()).await;
    let fifo = outside.path().join("profile.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    control.set_started_from(Some(fifo.clone()), None);
    let reload = tokio::spawn({
        let control = control.clone();
        async move {
            control
                .reload_profile_as(Origin::Controller, Reload::Started)
                .await
        }
    });
    let mut writer = tokio::task::spawn_blocking({
        let fifo = fifo.clone();
        move || std::fs::OpenOptions::new().write(true).open(fifo).unwrap()
    })
    .await
    .unwrap();

    control.shutdown().await;
    init(&control, b.path()).await;
    let profile = b.path().join("profile.yaml");
    std::fs::write(&profile, "rules:\n  - MATCH,DIRECT\n").unwrap();
    let whole = ConfigApplyParams {
        source: ApplySource::Whole {
            path: profile.to_str().unwrap().to_string(),
            setup: ApplySetup::default(),
        },
    };
    control.config_apply(whole.clone()).await.unwrap();
    std::fs::remove_file(b.path().join("config.yaml")).unwrap();
    std::fs::create_dir(b.path().join("config.yaml")).unwrap();
    control
        .config_apply(whole)
        .await
        .expect_err("the profile cannot be saved over a directory");
    let failed = control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(failed.state, EngineState::Failed, "{failed:?}");
    let controller = control.external_controller().borrow().clone();
    writer.write_all(b"rules:\n  - MATCH,DIRECT\n").unwrap();
    drop(writer);

    let error = timeout(PATIENCE, reload)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(&error.data, ErrorData::Conflict { .. }),
        "{error:?}"
    );
    let status = control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(
        (status.state, status.kind),
        (EngineState::Failed, failed.kind),
        "the refusal of the last lifetime's reload replaced the next one's failure"
    );
    assert_eq!(*control.external_controller().borrow(), controller);
    control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_goes_ahead_of_a_reload_still_waiting_for_its_profile() {
    let (home, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (control, _engine) = standalone();
    init(&control, home.path()).await;
    let fifo = outside.path().join("profile.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    control.set_started_from(Some(fifo.clone()), None);
    let reload = tokio::spawn({
        let control = control.clone();
        async move {
            control
                .reload_profile_as(Origin::Controller, Reload::Started)
                .await
        }
    });
    let mut writer = tokio::task::spawn_blocking({
        let fifo = fifo.clone();
        move || std::fs::OpenOptions::new().write(true).open(fifo).unwrap()
    })
    .await
    .unwrap();

    let profile = home.path().join("profile.yaml");
    std::fs::write(&profile, "rules:\n  - MATCH,DIRECT\n").unwrap();
    let whole = ConfigApplyParams {
        source: ApplySource::Whole {
            path: profile.to_str().unwrap().to_string(),
            setup: ApplySetup::default(),
        },
    };
    timeout(PATIENCE, control.config_apply(whole))
        .await
        .expect("the apply waited for the reload's profile")
        .unwrap();
    writer.write_all(b"rules:\n  - MATCH,REJECT\n").unwrap();
    drop(writer);
    timeout(PATIENCE, reload).await.unwrap().unwrap().unwrap();
    control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_refuses_a_pipe_and_takes_a_file_larger_than_a_message() {
    let home = tempfile::tempdir().unwrap();
    let (control, _) = standalone();
    init(&control, home.path()).await;
    let fifo = home.path().join("pipe.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let huge = home.path().join("huge.yaml");
    let mut text = vec![b'#'; usize::try_from(concord_proto::MAX_MESSAGE).unwrap()];
    text.extend_from_slice(b"\nrules:\n  - MATCH,DIRECT\n");
    std::fs::write(&huge, text).unwrap();
    let reload = |path: &Path| {
        control.reload_profile_as(
            Origin::Controller,
            Reload::Path(path.to_str().unwrap().to_string()),
        )
    };

    let refused = timeout(PATIENCE, reload(&fifo)).await;
    // Lets a read that is still waiting on the pipe end, so a failure does not hang.
    let _writer = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&fifo);
    let error = refused
        .expect("the reload waited for a writer")
        .unwrap_err();
    assert_eq!(
        error.data,
        ErrorData::InvalidParams {
            path: Some("path".into())
        },
        "{error:?}"
    );
    assert!(error.message.contains("open "), "{error:?}");
    timeout(PATIENCE, reload(&huge)).await.unwrap().unwrap();
    control.set_started_from(Some(huge.clone()), None);
    let started = control.reload_profile_as(Origin::Controller, Reload::Started);
    timeout(PATIENCE, started).await.unwrap().unwrap();
    control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_fed_once_is_read_once_however_its_recipe_spells_it() {
    let home = tempfile::tempdir().unwrap();
    let (control, _engine) = standalone();
    init(&control, home.path()).await;
    let fifo = home.path().join("feed.yaml");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::create_dir(home.path().join("x")).unwrap();
    let tweaks = home.path().join("tweaks.yaml");
    let update = "compose:\n  source: {path: x/../feed.yaml}\n  patch:\n    - {op: replace, path: /mode, value: global}\n";
    std::fs::write(&tweaks, update).unwrap();
    control.set_started_from(Some(fifo.clone()), Some(tweaks));
    let feeder = std::thread::spawn(move || {
        std::fs::write(&fifo, "mode: direct\nrules: ['MATCH,DIRECT']\n").unwrap();
    });
    let reload = control.reload_profile_as(Origin::Controller, Reload::Started);
    let reloaded = timeout(PATIENCE, reload).await;
    reloaded
        .expect("the profile fed once was opened again")
        .unwrap();
    feeder.join().unwrap();
    let general = control.config_general(Empty {}).await.unwrap();
    assert_eq!(general.mode, TunnelMode::Global);
    control.shutdown().await;
}
