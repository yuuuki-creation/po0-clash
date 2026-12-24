//! What a host's `config.apply` leaves for the next core on the same home to replay.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use concord_api::{Control, ControlOptions, ControlService, EventBus};
use concord_engine::{Engine, EngineConfig, HostProfile};
use concord_platform::NativePlatform;
use concord_proto::types::*;
use concord_proto::{ApiError, ErrorData};
use serde_json::{Value, json};

const PROFILE: &str = "\
proxy-groups:
  - name: G
    type: select
    proxies: [DIRECT, REJECT]
rules:
  - MATCH,G
";

const BROKEN: &str = "rules:\n  - NOT-A-RULE\n";

const HEADER: &str = "accepted.json";

/// One core on a home; a second core on the same home stands for the next process.
async fn core(home: &Path) -> Arc<Control> {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine, bus, ControlOptions::default());
    control
        .core_init(CoreInitParams {
            home: home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    control
}

fn params(value: Value) -> ConfigApplyParams {
    serde_json::from_value(value).unwrap()
}

/// A profile file the host owns, outside anything the core reads on its own.
fn host_file(home: &Path, text: &str) -> String {
    let path = home.join("pending.yaml");
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

async fn apply_whole(control: &Control, home: &Path, text: &str) -> Result<(), ApiError> {
    let path = host_file(home, text);
    let applied = control
        .config_apply(params(json!({"source": {"whole": {"path": path}}})))
        .await;
    std::fs::remove_file(home.join("pending.yaml")).unwrap();
    applied.map(drop)
}

async fn replay(control: &Control) -> Result<ConfigApplyResult, ApiError> {
    replay_with(control, json!({})).await
}

/// A replay with `replay` as what the platform knows now and the old contract's setup.
async fn replay_with(control: &Control, replay: Value) -> Result<ConfigApplyResult, ApiError> {
    control
        .config_apply(params(json!({"source": {"replay": replay}})))
        .await
}

async fn now(control: &Control, group: &str) -> Option<String> {
    let groups = control.proxy_groups(Empty {}).await.unwrap();
    groups
        .groups
        .into_iter()
        .find(|info| info.name == group)
        .and_then(|info| info.now)
}

async fn general(control: &Control) -> Value {
    serde_json::to_value(control.config_general(Empty {}).await.unwrap()).unwrap()
}

fn conflict_state(err: &ApiError) -> Option<&str> {
    match &err.data {
        ErrorData::Conflict { state } => state.as_deref(),
        _ => None,
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            out.push(path);
        }
    }
    out
}

#[tokio::test]
async fn a_whole_profile_is_what_the_next_core_replays() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("DIRECT"));
    next.shutdown().await;
}

#[tokio::test]
async fn a_host_apply_writes_no_config_yaml_and_leaves_the_old_one() {
    let dir = tempfile::tempdir().unwrap();
    let control = core(dir.path()).await;
    apply_whole(&control, dir.path(), PROFILE).await.unwrap();
    assert!(dir.path().join(HEADER).is_file());
    assert!(!dir.path().join("config.yaml").exists());
    std::fs::write(dir.path().join("config.yaml"), BROKEN).unwrap();
    apply_whole(&control, dir.path(), PROFILE).await.unwrap();
    let old = std::fs::read_to_string(dir.path().join("config.yaml")).unwrap();
    assert_eq!(
        old, BROKEN,
        "the old contract's profile stays until it retires"
    );
    control.shutdown().await;
}

#[tokio::test]
async fn a_rejected_profile_falls_back_and_its_replay_runs_the_fallback_without_failing() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    let refused = apply_whole(&first, dir.path(), BROKEN).await.unwrap_err();
    assert!(
        matches!(
            refused.data,
            ErrorData::Rejected {
                fell_back: Some(true),
                ..
            }
        ),
        "{refused:?}"
    );
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(general(&next).await["fellBack"], true);
    next.shutdown().await;
}

#[tokio::test]
async fn an_asked_for_fallback_succeeds_and_is_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first
        .config_apply(params(
            json!({"source": {"fallback": {"reason": "the script failed"}}}),
        ))
        .await
        .unwrap();
    assert_eq!(general(&first).await["fellBack"], true);
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(general(&next).await["fellBack"], true);
    assert_eq!(now(&next, "G").await, None);
    next.shutdown().await;
}

#[tokio::test]
async fn without_a_saved_state_a_replay_is_absent_and_never_reads_config_yaml() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();
    let control = core(dir.path()).await;
    let refused = replay(&control).await.unwrap_err();
    assert_eq!(
        conflict_state(&refused),
        Some("accepted_absent"),
        "{refused:?}"
    );
    assert!(control.config_general(Empty {}).await.is_err());
    control.shutdown().await;
}

#[tokio::test]
async fn a_damaged_saved_state_is_reported_unless_the_old_contract_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first.shutdown().await;
    std::fs::write(dir.path().join(HEADER), b"{ not json").unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();

    let next = core(dir.path()).await;
    let refused = replay(&next).await.unwrap_err();
    assert_eq!(
        conflict_state(&refused),
        Some("accepted_damaged"),
        "{refused:?}"
    );
    replay_with(&next, json!({"legacy": {"selection": {"G": "REJECT"}}}))
        .await
        .unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("REJECT"));
    assert_eq!(
        std::fs::read(dir.path().join(HEADER)).unwrap(),
        b"{ not json",
        "the old contract saves nothing"
    );
    next.shutdown().await;
}

#[tokio::test]
async fn a_body_that_does_not_match_its_header_is_damaged() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first.shutdown().await;
    let bodies: Vec<PathBuf> = files_under(&dir.path().join("accepted"));
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    let mut bytes = std::fs::read(&bodies[0]).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&bodies[0], bytes).unwrap();

    let next = core(dir.path()).await;
    let refused = replay(&next).await.unwrap_err();
    assert_eq!(
        conflict_state(&refused),
        Some("accepted_damaged"),
        "{refused:?}"
    );
    next.shutdown().await;
}

#[tokio::test]
async fn before_any_saved_state_the_old_contract_runs_without_saving() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();
    for _ in 0..2 {
        let control = core(dir.path()).await;
        replay_with(&control, json!({"legacy": {"selection": {"G": "REJECT"}}}))
            .await
            .unwrap();
        assert_eq!(now(&control, "G").await.as_deref(), Some("REJECT"));
        control.shutdown().await;
        assert!(!dir.path().join(HEADER).exists());
        assert!(dir.path().join("config.yaml").is_file());
    }
}

#[tokio::test]
async fn the_first_saved_state_ends_the_old_contract() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE.replace('G', "H").as_str())
        .await
        .unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay_with(&next, json!({"legacy": {"selection": {"G": "REJECT"}}}))
        .await
        .unwrap();
    assert_eq!(now(&next, "H").await.as_deref(), Some("DIRECT"));
    assert_eq!(now(&next, "G").await, None, "the old contract ran");
    next.shutdown().await;
}

#[tokio::test]
async fn a_fallback_is_a_saved_state_too_and_ends_the_old_contract() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();
    let first = core(dir.path()).await;
    assert!(apply_whole(&first, dir.path(), BROKEN).await.is_err());
    assert!(dir.path().join(HEADER).is_file());
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay_with(&next, json!({"legacy": {}})).await.unwrap();
    assert_eq!(general(&next).await["fellBack"], true);
    assert_eq!(now(&next, "G").await, None, "the old contract ran");
    next.shutdown().await;
}

#[tokio::test]
async fn a_pick_made_after_the_apply_is_replayed_and_a_new_apply_starts_from_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first
        .proxy_select(ProxySelectParams {
            group: "G".into(),
            proxy: "REJECT".into(),
        })
        .await
        .unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("REJECT"));
    let path = host_file(dir.path(), PROFILE);
    next.config_apply(params(json!({
        "source": {"whole": {"path": path, "selection": {"G": "DIRECT"}}},
    })))
    .await
    .unwrap();
    next.shutdown().await;

    let last = core(dir.path()).await;
    replay(&last).await.unwrap();
    assert_eq!(now(&last, "G").await.as_deref(), Some("DIRECT"));
    last.shutdown().await;
}

#[tokio::test]
async fn a_patch_is_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    let patch: ConfigPatchParams = serde_json::from_value(json!({"mode": "global"})).unwrap();
    first.config_patch(patch).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(general(&next).await["mode"], "global");
    next.shutdown().await;
}

#[tokio::test]
async fn platform_trust_and_secrets_never_reach_the_disk() {
    const CA: &str = "c0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ffeec0ff";
    let dir = tempfile::tempdir().unwrap();
    let control = core(dir.path()).await;
    let path = host_file(dir.path(), PROFILE);
    control
        .config_apply(params(json!({
            "source": {"whole": {
                "path": path,
                "options": {"mitmTrustedCa": CA},
                "host": {"secret": "s3cret-value", "hostCredential": "user:pa55-value"},
            }},
        })))
        .await
        .unwrap();
    std::fs::remove_file(dir.path().join("pending.yaml")).unwrap();
    let patch: ConfigPatchParams = serde_json::from_value(json!({
        "options": {"mitmTrustedCa": CA},
        "secret": "s3cret-value",
        "hostCredential": "user:pa55-value",
    }))
    .unwrap();
    control.config_patch(patch).await.unwrap();
    replay_with(
        &control,
        json!({"platform": {
            "mitmTrustedCa": CA,
            "secret": "s3cret-value",
            "hostCredential": "user:pa55-value",
        }}),
    )
    .await
    .unwrap();
    assert!(dir.path().join(HEADER).is_file());
    for file in files_under(dir.path()) {
        let text = String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned();
        for secret in [CA, "s3cret-value", "pa55-value"] {
            assert!(!text.contains(secret), "{} holds {secret}", file.display());
        }
    }
    control.shutdown().await;
}

#[tokio::test]
async fn a_replay_takes_only_what_the_platform_knows_now() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    for extra in [
        json!({"selection": {}}),
        json!({"selection": {"G": "REJECT"}}),
        json!({"options": {}}),
        json!({"options": {"mitmTrustedCa": ""}}),
        json!({"host": {"secret": "s"}}),
        json!({"tailscaleInbound": {"tcp": [22]}}),
    ] {
        let mut replay = json!({});
        replay
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let sent = json!({"source": {"replay": replay}});
        let refused = serde_json::from_value::<ConfigApplyParams>(sent);
        assert!(refused.is_err(), "a replay takes no {extra}");
    }
    replay_with(&next, json!({"platform": {"mitmTrustedCa": ""}}))
        .await
        .unwrap();
    next.shutdown().await;
}

#[tokio::test]
async fn a_replay_opens_the_saved_controller_only_with_a_secret_the_platform_gives() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    let path = host_file(dir.path(), PROFILE);
    first
        .config_apply(params(json!({
            "source": {"whole": {
                "path": path,
                "host": {"externalController": "127.0.0.1:0", "secret": "first"},
            }},
        })))
        .await
        .unwrap();
    let patch: ConfigPatchParams = serde_json::from_value(
        json!({"externalControllerCors": {"allowOrigins": ["http://board"]}}),
    )
    .unwrap();
    first.config_patch(patch).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(next.external_controller().borrow().address, "");
    replay_with(&next, json!({"platform": {"secret": "now"}}))
        .await
        .unwrap();
    let settings = next.external_controller().borrow().clone();
    assert_eq!(
        (settings.address.as_str(), settings.secret.as_str()),
        ("127.0.0.1:0", "now")
    );
    assert_eq!(settings.cors.allow_origins, ["http://board"]);
    next.shutdown().await;
}

#[tokio::test]
async fn a_node_definition_comes_from_what_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), BROKEN).unwrap();
    let control = core(dir.path()).await;
    let profile = format!(
        "proxies:\n  - {{name: a, type: socks5, server: 127.0.0.1, port: 1, password: kept}}\n{PROFILE}"
    );
    apply_whole(&control, dir.path(), &profile).await.unwrap();
    let found = control
        .proxy_definition(ProxyDefinitionParams { name: "a".into() })
        .await
        .unwrap();
    assert_eq!(found.proxy["password"], "kept", "{:?}", found.proxy);
    control.shutdown().await;
}

#[tokio::test]
async fn a_patch_over_a_fallback_is_replayed_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    first
        .config_apply(params(
            json!({"source": {"fallback": {"reason": "the script failed"}}}),
        ))
        .await
        .unwrap();
    let patch: ConfigPatchParams = serde_json::from_value(json!({"mode": "global"})).unwrap();
    first.config_patch(patch).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    let general = general(&next).await;
    assert_eq!(
        (&general["fellBack"], &general["mode"]),
        (&json!(true), &json!("global"))
    );
    next.shutdown().await;
}

#[tokio::test]
async fn what_a_core_runs_is_what_the_next_one_replays() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    for patch in [
        json!({"mode": "global"}),
        json!({"options": {"testUrl": "http://127.0.0.1:1/a"}}),
        json!({"options": {"delayTestTimeout": 1500}}),
    ] {
        let patch: ConfigPatchParams = serde_json::from_value(patch).unwrap();
        first.config_patch(patch).await.unwrap();
    }
    first
        .proxy_select(ProxySelectParams {
            group: "G".into(),
            proxy: "REJECT".into(),
        })
        .await
        .unwrap();
    // `seq` counts the changes each core has made, which a replay makes no more of.
    let settings = |mut general: Value| {
        general.as_object_mut().unwrap().remove("seq");
        general
    };
    let ran = (settings(general(&first).await), now(&first, "G").await);
    let header = std::fs::read_to_string(dir.path().join(HEADER)).unwrap();
    first.shutdown().await;

    assert!(
        header.contains("http://127.0.0.1:1/a") && header.contains("1500"),
        "{header}"
    );
    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!((settings(general(&next).await), now(&next, "G").await), ran);
    next.shutdown().await;
}

#[tokio::test]
async fn the_lan_limits_and_bind_address_a_patch_sets_are_replayed() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    let patch = json!({
        "bindAddress": "127.0.0.1",
        "lanAllowedIps": ["192.168.0.0/16"],
        "lanDisallowedIps": ["192.168.1.0/24"],
    });
    first
        .config_patch(serde_json::from_value(patch).unwrap())
        .await
        .unwrap();
    let limits = |general: Value| {
        let keys = ["bindAddress", "lanAllowedIps", "lanDisallowedIps"];
        keys.map(|key| general[key].clone())
    };
    let ran = limits(general(&first).await);
    first.shutdown().await;

    assert_eq!(ran[0], "127.0.0.1");
    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(limits(general(&next).await), ran);
    next.shutdown().await;
}

#[tokio::test]
async fn a_cleared_pick_is_replayed_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    for proxy in ["REJECT", ""] {
        let pick = ProxySelectParams {
            group: "G".into(),
            proxy: proxy.into(),
        };
        first.proxy_select(pick).await.unwrap();
    }
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("DIRECT"));
    next.shutdown().await;
}

#[tokio::test]
async fn a_patch_or_pick_that_cannot_be_saved_is_not_in_force() {
    let dir = tempfile::tempdir().unwrap();
    let control = core(dir.path()).await;
    apply_whole(&control, dir.path(), PROFILE).await.unwrap();
    std::fs::remove_file(dir.path().join(HEADER)).unwrap();
    std::fs::create_dir(dir.path().join(HEADER)).unwrap();

    let patch: ConfigPatchParams = serde_json::from_value(json!({"mode": "global"})).unwrap();
    assert!(control.config_patch(patch).await.is_err());
    assert_eq!(general(&control).await["mode"], "rule");
    let pick = ProxySelectParams {
        group: "G".into(),
        proxy: "REJECT".into(),
    };
    assert!(control.proxy_select(pick).await.is_err());
    assert_eq!(now(&control, "G").await.as_deref(), Some("DIRECT"));
    control.shutdown().await;
}

#[tokio::test]
async fn after_the_home_changes_a_patch_or_pick_is_saved_with_the_config_in_force() {
    let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let other = core(new.path()).await;
    apply_whole(&other, new.path(), PROFILE).await.unwrap();
    other.shutdown().await;
    let saved = std::fs::read(new.path().join(HEADER)).unwrap();

    let control = core(old.path()).await;
    apply_whole(&control, old.path(), PROFILE).await.unwrap();
    control
        .core_init(CoreInitParams {
            home: new.path().to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    let patch: ConfigPatchParams = serde_json::from_value(json!({"mode": "global"})).unwrap();
    control.config_patch(patch).await.unwrap();
    let pick = ProxySelectParams {
        group: "G".into(),
        proxy: "REJECT".into(),
    };
    control.proxy_select(pick).await.unwrap();
    control.shutdown().await;

    assert_eq!(std::fs::read(new.path().join(HEADER)).unwrap(), saved);
    for (home, mode, pick) in [(&old, "global", "REJECT"), (&new, "rule", "DIRECT")] {
        let next = core(home.path()).await;
        replay(&next).await.unwrap();
        let replayed = (general(&next).await["mode"].clone(), now(&next, "G").await);
        assert_eq!(replayed, (json!(mode), Some(pick.to_string())));
        next.shutdown().await;
    }
}

#[tokio::test]
async fn a_saved_state_that_reads_is_replayed_whatever_the_old_contract_holds() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    first.shutdown().await;

    let next = core(dir.path()).await;
    let legacy = json!({"legacy": {"tailscaleInbound": {"tcp": [70000]}}});
    replay_with(&next, legacy).await.unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("DIRECT"));
    next.shutdown().await;
}

#[tokio::test]
async fn without_config_yaml_the_old_contract_cannot_stand_in() {
    let dir = tempfile::tempdir().unwrap();
    let control = core(dir.path()).await;
    let refused = replay_with(&control, json!({"legacy": {}}))
        .await
        .unwrap_err();
    assert_eq!(
        conflict_state(&refused),
        Some("accepted_absent"),
        "{refused:?}"
    );
    std::fs::write(dir.path().join(HEADER), b"{ not json").unwrap();
    let refused = replay_with(&control, json!({"legacy": {}}))
        .await
        .unwrap_err();
    assert_eq!(
        conflict_state(&refused),
        Some("accepted_damaged"),
        "{refused:?}"
    );
    control.shutdown().await;
}

#[tokio::test]
async fn the_old_contract_takes_the_controller_the_platform_gives() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), PROFILE).unwrap();
    let control = core(dir.path()).await;
    replay_with(
        &control,
        json!({
            "platform": {
                "secret": "s",
                "externalController": "127.0.0.1:0",
                "externalControllerCors": {"allowOrigins": ["http://board"]},
            },
            "legacy": {},
        }),
    )
    .await
    .unwrap();
    let settings = control.external_controller().borrow().clone();
    assert_eq!(
        (settings.address.as_str(), settings.secret.as_str()),
        ("127.0.0.1:0", "s")
    );
    assert_eq!(settings.cors.allow_origins, ["http://board"]);
    control.shutdown().await;
}

/// What a test does to the saved header, as JSON, and to the body file.
type Damage = fn(&mut Value, &Path);

/// Damages the saved state under `home` with `damage`, given the header as JSON and the body.
fn damaged(home: &Path, damage: Damage) {
    let mut header: Value =
        serde_json::from_slice(&std::fs::read(home.join(HEADER)).unwrap()).unwrap();
    let bodies = files_under(&home.join("accepted"));
    assert_eq!(bodies.len(), 1, "{bodies:?}");
    damage(&mut header, &bodies[0]);
    std::fs::write(home.join(HEADER), serde_json::to_vec(&header).unwrap()).unwrap();
}

#[tokio::test]
async fn each_kind_of_damage_is_reported_as_damage() {
    let cases: [(&str, Damage); 5] = [
        ("a version this core does not read", |header, _| {
            header["version"] = json!(2)
        }),
        ("a missing body", |_, body| {
            std::fs::remove_file(body).unwrap()
        }),
        ("a truncated body", |_, body| {
            let bytes = std::fs::read(body).unwrap();
            std::fs::write(body, &bytes[..bytes.len() - 1]).unwrap();
        }),
        ("a section past its body", |header, _| {
            header["body"]["sections"][0]["offset"] = json!(u32::MAX)
        }),
        ("a body name that leaves the directory", |header, _| {
            header["body"]["generation"] = json!("../../config")
        }),
    ];
    for (what, damage) in cases {
        let dir = tempfile::tempdir().unwrap();
        let first = core(dir.path()).await;
        apply_whole(&first, dir.path(), PROFILE).await.unwrap();
        first.shutdown().await;
        damaged(dir.path(), damage);

        let next = core(dir.path()).await;
        let refused = replay(&next).await.unwrap_err();
        assert_eq!(
            conflict_state(&refused),
            Some("accepted_damaged"),
            "{what}: {refused:?}"
        );
        next.shutdown().await;
    }
}

#[tokio::test]
async fn a_header_that_could_not_replace_the_old_leaves_it_and_its_orphan_goes_later() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    let saved = std::fs::read(dir.path().join(HEADER)).unwrap();
    std::fs::remove_file(dir.path().join(HEADER)).unwrap();
    std::fs::create_dir(dir.path().join(HEADER)).unwrap();
    let other = PROFILE.replace('G', "H");
    assert!(apply_whole(&first, dir.path(), &other).await.is_err());
    assert_eq!(files_under(&dir.path().join("accepted")).len(), 2);
    first.shutdown().await;
    std::fs::remove_dir(dir.path().join(HEADER)).unwrap();
    std::fs::write(dir.path().join(HEADER), saved).unwrap();

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(now(&next, "G").await.as_deref(), Some("DIRECT"));
    apply_whole(&next, dir.path(), &other).await.unwrap();
    assert_eq!(files_under(&dir.path().join("accepted")).len(), 1);
    next.shutdown().await;
}

#[tokio::test]
async fn the_body_keeps_the_profile_s_logins_but_no_key_the_host_owns() {
    let dir = tempfile::tempdir().unwrap();
    let control = core(dir.path()).await;
    let profile = format!(
        "authentication: [\"kept-user:kept-pass\"]\nexternal-controller: 127.0.0.1:9\nsecret: profile-secret\n{PROFILE}"
    );
    apply_whole(&control, dir.path(), &profile).await.unwrap();
    control.shutdown().await;
    let bodies = files_under(&dir.path().join("accepted"));
    let body = String::from_utf8_lossy(&std::fs::read(&bodies[0]).unwrap()).into_owned();
    assert!(body.contains("kept-user:kept-pass"), "{body}");
    assert!(
        !body.contains("profile-secret") && !body.contains("127.0.0.1:9"),
        "{body}"
    );
}

#[tokio::test]
async fn the_geo_urls_the_host_and_the_controller_patch_are_replayed_as_they_were_in_force() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    let patch: ConfigPatchParams =
        serde_json::from_value(json!({"geoxUrl": {"mmdb": "http://a.test/old.mmdb"}})).unwrap();
    first.config_patch(patch).await.unwrap();
    let request = concord_engine::GeneralPatch {
        geox_url: [("MMDB", "http://a.test/new.mmdb"), ("Mmdb", "")]
            .into_iter()
            .map(|(kind, link)| (kind.to_owned(), link.to_owned()))
            .collect(),
        ..Default::default()
    }
    .into();
    first
        .config_update_as(concord_api::Origin::Controller, request)
        .await
        .unwrap();
    let in_force = general(&first).await["geoxUrl"].clone();
    assert_eq!(in_force["mmdb"], "http://a.test/new.mmdb");
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_eq!(general(&next).await["geoxUrl"], in_force);
    next.shutdown().await;
}

fn with_node(password: &str) -> String {
    format!(
        "proxies:\n  - {{name: a, type: socks5, server: 127.0.0.1, port: 1, password: {password}}}\n{PROFILE}"
    )
}

async fn node_password(control: &Control) -> Value {
    let found = control
        .proxy_definition(ProxyDefinitionParams { name: "a".into() })
        .await
        .unwrap();
    found.proxy["password"].clone()
}

async fn switch_home(control: &Control, home: &Path) {
    control
        .core_init(CoreInitParams {
            home: home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn under_the_old_contract_a_node_definition_comes_from_the_home_it_was_installed_from() {
    let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(old.path().join("config.yaml"), with_node("installed")).unwrap();
    std::fs::write(new.path().join("config.yaml"), with_node("elsewhere")).unwrap();
    let control = core(old.path()).await;
    replay_with(&control, json!({"legacy": {}})).await.unwrap();
    assert_eq!(node_password(&control).await, "installed");
    switch_home(&control, new.path()).await;
    assert_eq!(node_password(&control).await, "installed");
    control.shutdown().await;
}

#[tokio::test]
async fn after_the_home_changes_a_node_definition_comes_from_what_the_config_in_force_saved() {
    let (old, new) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let other = core(new.path()).await;
    apply_whole(&other, new.path(), &with_node("elsewhere"))
        .await
        .unwrap();
    other.shutdown().await;
    let control = core(old.path()).await;
    apply_whole(&control, old.path(), &with_node("installed"))
        .await
        .unwrap();
    switch_home(&control, new.path()).await;
    assert_eq!(node_password(&control).await, "installed");
    control.shutdown().await;
}

/// A home whose saved apply is the built-in default, accepted after a controller listened.
async fn a_fallback_after_a_controller(home: &Path) {
    let first = core(home).await;
    let path = host_file(home, PROFILE);
    first
        .config_apply(params(json!({
            "source": {"whole": {
                "path": path,
                "host": {"externalController": "127.0.0.1:0", "secret": "first"},
            }},
        })))
        .await
        .unwrap();
    first
        .config_apply(params(
            json!({"source": {"fallback": {"reason": "the script failed"}}}),
        ))
        .await
        .unwrap();
    first.shutdown().await;
    let header: Value = serde_json::from_slice(&std::fs::read(home.join(HEADER)).unwrap()).unwrap();
    assert_eq!(header["settings"]["controller"]["address"], "127.0.0.1:0");
}

#[tokio::test]
async fn a_patch_that_leaves_the_controller_alone_keeps_a_replayed_fallback_s_closed() {
    for by_host in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        a_fallback_after_a_controller(dir.path()).await;
        let next = core(dir.path()).await;
        replay_with(&next, json!({"platform": {"secret": "now"}}))
            .await
            .unwrap();
        assert_eq!(next.external_controller().borrow().address, "");

        if by_host {
            let patch: ConfigPatchParams =
                serde_json::from_value(json!({"mode": "global"})).unwrap();
            next.config_patch(patch).await.unwrap();
        } else {
            let request = concord_engine::GeneralPatch {
                mode: Some(concord_common::TunnelMode::Global),
                ..Default::default()
            }
            .into();
            next.config_update_as(concord_api::Origin::Controller, request)
                .await
                .unwrap();
        }
        assert_eq!(general(&next).await["mode"], "global");
        let address = next.external_controller().borrow().address.clone();
        assert_eq!(address, "", "patched by the host: {by_host}");
        next.shutdown().await;
    }
}

const UNRUNNABLE: &str = "mitm:\n  limits: {script-concurrency: 8, script-memory: 4}\n";

fn invalid(error: &ApiError) -> bool {
    matches!(error.data, ErrorData::InvalidParams { .. })
}

#[tokio::test]
async fn limits_the_core_cannot_run_are_refused_and_leave_the_accepted_profile() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path()).await;
    apply_whole(&first, dir.path(), PROFILE).await.unwrap();
    let header = std::fs::read(dir.path().join(HEADER)).unwrap();
    let unrunnable = format!("{PROFILE}{UNRUNNABLE}");

    let refused = apply_whole(&first, dir.path(), &unrunnable)
        .await
        .unwrap_err();
    assert!(invalid(&refused), "{refused:?}");
    assert_ne!(general(&first).await["fellBack"], true);
    assert_eq!(now(&first, "G").await.as_deref(), Some("DIRECT"));
    assert_eq!(std::fs::read(dir.path().join(HEADER)).unwrap(), header);
    first.shutdown().await;

    let next = core(dir.path()).await;
    replay(&next).await.unwrap();
    assert_ne!(general(&next).await["fellBack"], true);
    assert_eq!(now(&next, "G").await.as_deref(), Some("DIRECT"));
    next.shutdown().await;
}

#[tokio::test]
async fn the_old_contract_refuses_limits_the_core_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    let unrunnable = format!("{PROFILE}{UNRUNNABLE}");
    std::fs::write(dir.path().join("config.yaml"), unrunnable).unwrap();
    let control = core(dir.path()).await;
    let refused = replay_with(&control, json!({"legacy": {}}))
        .await
        .unwrap_err();
    assert!(invalid(&refused), "{refused:?}");
    assert!(!dir.path().join(HEADER).exists());
    control.shutdown().await;
}

#[tokio::test]
async fn a_replay_that_falls_back_opens_no_controller() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.yaml"), "rules: not a list\n").unwrap();
    let control = core(dir.path()).await;
    let platform = json!({"secret": "now", "externalController": "127.0.0.1:0"});
    let fell_back = replay_with(&control, json!({"platform": platform, "legacy": {}})).await;
    assert!(fell_back.is_err(), "{fell_back:?}");
    assert_eq!(general(&control).await["fellBack"], true);
    assert_eq!(control.external_controller().borrow().address, "");
    control.shutdown().await;
}

/// A core whose replay fell back with the platform's secret `now`: one of a saved fallback, or
/// of the old contract over a working profile that does not load.
async fn fallen_back(home: &Path, saved: bool) -> Arc<Control> {
    let replay = if saved {
        a_fallback_after_a_controller(home).await;
        json!({"platform": {"secret": "now"}})
    } else {
        std::fs::write(home.join("config.yaml"), "rules: not a list\n").unwrap();
        let platform = json!({"secret": "now", "externalController": "127.0.0.1:0"});
        json!({"platform": platform, "legacy": {}})
    };
    let control = core(home).await;
    let _ = replay_with(&control, replay).await;
    assert_eq!(general(&control).await["fellBack"], true);
    assert_eq!(control.external_controller().borrow().address, "");
    control
}

#[tokio::test]
async fn a_replay_that_falls_back_keeps_what_brings_its_controller_back() {
    let listens = |control: &Control| {
        let settings = control.external_controller().borrow().clone();
        (settings.address, settings.secret)
    };
    for saved in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let control = fallen_back(dir.path(), saved).await;
        let mode: ConfigPatchParams = serde_json::from_value(json!({"mode": "global"})).unwrap();
        control.config_patch(mode).await.unwrap();
        assert_eq!(control.external_controller().borrow().address, "");
        let address = "127.0.0.1:1".to_string();
        let moved: ConfigPatchParams =
            serde_json::from_value(json!({"externalController": address})).unwrap();
        control.config_patch(moved).await.unwrap();
        assert_eq!(listens(&control), (address, "now".into()), "saved: {saved}");
        control.shutdown().await;

        let dir = tempfile::tempdir().unwrap();
        let control = fallen_back(dir.path(), saved).await;
        let path = host_file(dir.path(), PROFILE);
        let fixed = json!({"source": {"whole": {"path": path}}});
        control.config_apply(params(fixed)).await.unwrap();
        let expected = ("127.0.0.1:0".to_string(), "now".to_string());
        assert_eq!(listens(&control), expected, "saved: {saved}");
        control.shutdown().await;
    }
}

#[tokio::test]
async fn a_fresh_fallback_after_a_replay_that_fell_back_keeps_the_controller_closed() {
    for saved in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let control = fallen_back(dir.path(), saved).await;
        let fallback = json!({"source": {"fallback": {"reason": "the script failed"}}});
        control.config_apply(params(fallback)).await.unwrap();
        assert_eq!(
            control.external_controller().borrow().address,
            "",
            "saved: {saved}"
        );
        let broken = host_file(dir.path(), "rules: not a list\n");
        let refused = json!({"source": {"whole": {"path": broken}}});
        assert!(control.config_apply(params(refused)).await.is_err());
        assert_eq!(
            control.external_controller().borrow().address,
            "",
            "saved: {saved}"
        );
        let path = host_file(dir.path(), PROFILE);
        let fixed = json!({"source": {"whole": {"path": path}}});
        control.config_apply(params(fixed)).await.unwrap();
        let settings = control.external_controller().borrow().clone();
        let listens = (settings.address.as_str(), settings.secret.as_str());
        assert_eq!(listens, ("127.0.0.1:0", "now"), "saved: {saved}");
        control.shutdown().await;
    }
}
