use std::sync::Arc;

use concord_api::{Control, ControlOptions, ControlService, EventBus};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::types::*;

/// What a host asks before it imports a file: whether the profile it holds reads.
fn preview(profile: &ProfileRef) -> ProfilePreviewParams {
    ProfilePreviewParams {
        compose: serde_json::json!({"source": {"path": profile.path}}),
        sections: Vec::new(),
        document: true,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elevated_uninit_embedded_control_fails_closed_while_standalone_reads_outside() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n";
    let file = dir.path().join("ok.yaml");
    std::fs::write(&file, yaml).unwrap();
    let pref = ProfileRef {
        path: file.to_string_lossy().into_owned(),
    };

    // Embedded host-owned Control before core.init fails closed when elevated.
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let embedded = Control::new(
        engine,
        bus,
        ControlOptions {
            privileged: true,
            ..ControlOptions::default()
        },
    );
    assert!(
        !embedded
            .config_validate(ConfigValidateParams {
                profile: pref.clone()
            })
            .await
            .unwrap()
            .issues
            .is_empty(),
        "uninitialized elevated embedded Control must reject config.validate"
    );
    assert!(
        embedded
            .config_decrypt(ConfigDecryptParams {
                profile: pref.clone(),
                key: String::new(),
                output: Output::Inline { inline: true },
            })
            .await
            .is_err(),
        "uninitialized elevated embedded Control must reject config.decrypt"
    );
    assert!(
        embedded.profile_preview(preview(&pref)).await.is_err(),
        "uninitialized elevated embedded Control must reject profile.preview"
    );
    embedded.shutdown().await;

    // On Windows SYSTEM/Admin (where process_is_elevated() is true even with default options),
    // default embedded Control also fails closed before core.init.
    #[cfg(windows)]
    if concord_platform::HomeDir::process_is_elevated() {
        let bus = EventBus::new();
        let engine = Engine::new(EngineConfig {
            sink: bus.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let win_embedded = Control::new(engine, bus, ControlOptions::default());
        assert!(
            win_embedded
                .config_decrypt(ConfigDecryptParams {
                    profile: pref.clone(),
                    key: String::new(),
                    output: Output::Inline { inline: true },
                })
                .await
                .is_err(),
            "elevated Windows process must fail closed before core.init even with default options"
        );
        win_embedded.shutdown().await;
    }

    // Standalone Control (concord run: profile_controller = true) keeps ordinary reads even when
    // elevated/privileged, so `concord run -c <outside> -d <home>` works in Admin terminals.
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let standalone = Control::new(
        engine,
        bus,
        ControlOptions {
            privileged: true,
            profile_controller: true,
            ..ControlOptions::default()
        },
    );
    assert!(
        standalone
            .config_validate(ConfigValidateParams { profile: pref })
            .await
            .unwrap()
            .issues
            .is_empty(),
        "standalone Control must allow external -c files even when elevated"
    );
    standalone.shutdown().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elevated_windows_standalone_init_uses_unprivileged_home_while_embedded_guards() {
    if !concord_platform::HomeDir::process_is_elevated() {
        eprintln!(
            "skipping elevated_windows_standalone_init_uses_unprivileged_home_while_embedded_guards: process is not elevated"
        );
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let yaml = "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n";
    let orig_yaml = dir.path().join("orig.yaml");
    let hard_yaml = dir.path().join("hard.yaml");
    std::fs::write(&orig_yaml, yaml).unwrap();
    std::fs::hard_link(&orig_yaml, &hard_yaml).unwrap();
    let home_dir = dir.path().to_string_lossy().into_owned();
    let hard_ref = ProfileRef {
        path: hard_yaml.to_string_lossy().into_owned(),
    };

    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let standalone = Control::new(
        engine.clone(),
        bus,
        ControlOptions {
            profile_controller: true,
            ..ControlOptions::default()
        },
    );
    standalone
        .core_init(CoreInitParams {
            home: home_dir.clone(),
            sdk_int: None,
        })
        .await
        .unwrap();
    let standalone_home = engine.home().expect("standalone home initialized");
    assert!(
        !standalone_home.is_elevated(),
        "standalone Windows concord run must initialize an unprivileged HomeDir"
    );
    assert!(
        standalone_home.read("hard.yaml").is_ok(),
        "standalone HomeDir must preserve ordinary reads inside home"
    );
    assert!(
        standalone
            .config_validate(ConfigValidateParams {
                profile: hard_ref.clone(),
            })
            .await
            .unwrap()
            .issues
            .is_empty()
    );
    standalone.shutdown().await;

    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let embedded = Control::new(engine.clone(), bus, ControlOptions::default());
    embedded
        .core_init(CoreInitParams {
            home: home_dir,
            sdk_int: None,
        })
        .await
        .unwrap();
    let embedded_home = engine.home().expect("embedded home initialized");
    assert!(
        embedded_home.is_elevated(),
        "embedded Windows Control must keep the elevated HomeDir guard"
    );
    assert!(
        embedded_home.read("hard.yaml").is_err(),
        "embedded elevated HomeDir must reject hard-linked files"
    );
    assert!(
        !embedded
            .config_validate(ConfigValidateParams { profile: hard_ref })
            .await
            .unwrap()
            .issues
            .is_empty()
    );
    embedded.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn elevated_control_rpcs_reject_outside_home_hard_links_and_symlink_parents() {
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::Path;

    use concord_api::Reload;
    use concord_common::Origin;
    use concord_platform::HomeDir;
    use concord_proto::ErrorData;

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let meta = std::fs::metadata(dir.path()).unwrap();
    engine
        .init_with_home(HomeDir::with_owner(dir.path(), meta.uid(), meta.gid()), 0)
        .await
        .unwrap();
    let control = Control::new(engine.clone(), bus, ControlOptions::default());

    let yaml = "mixed-port: 0\nrules:\n  - MATCH,DIRECT\n";
    let ok_yaml = dir.path().join("ok.yaml");
    let orig_yaml = dir.path().join("orig.yaml");
    let hard_yaml = dir.path().join("hard.yaml");
    let ext_yaml = outside.path().join("ext.yaml");
    std::fs::write(&ok_yaml, yaml).unwrap();
    std::fs::write(&orig_yaml, yaml).unwrap();
    std::fs::hard_link(&orig_yaml, &hard_yaml).unwrap();
    std::fs::write(&ext_yaml, yaml).unwrap();
    symlink(outside.path(), dir.path().join("linkdir")).unwrap();
    let link_yaml = dir.path().join("linkdir/ext.yaml");

    // Valid subscription files (.sub) for convert_subscription positive + 3 negative controls.
    let sub_text = "socks5://1.2.3.4:1080#s1\n";
    let ok_sub = dir.path().join("ok.sub");
    let orig_sub = dir.path().join("orig.sub");
    let hard_sub = dir.path().join("hard.sub");
    let ext_sub = outside.path().join("ext.sub");
    std::fs::write(&ok_sub, sub_text).unwrap();
    std::fs::write(&orig_sub, sub_text).unwrap();
    std::fs::hard_link(&orig_sub, &hard_sub).unwrap();
    std::fs::write(&ext_sub, sub_text).unwrap();
    let link_sub = dir.path().join("linkdir/ext.sub");

    // Valid compiled .mrs file for rule_set_dump positive + 3 negative controls.
    let rules_dir = dir.path().join("providers/rules");
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(rules_dir.join("ok.yaml"), "payload:\n  - example.com\n").unwrap();
    control
        .rule_set_compile(RuleSetCompileParams {
            name: "ok.yaml".into(),
            url: None,
        })
        .await
        .unwrap();
    let mrs_bytes = std::fs::read(rules_dir.join("ok.yaml.mrs")).unwrap();
    let ok_mrs = dir.path().join("ok.mrs");
    let orig_mrs = dir.path().join("orig.mrs");
    let hard_mrs = dir.path().join("hard.mrs");
    let ext_mrs = outside.path().join("ext.mrs");
    std::fs::write(&ok_mrs, &mrs_bytes).unwrap();
    std::fs::write(&orig_mrs, &mrs_bytes).unwrap();
    std::fs::hard_link(&orig_mrs, &hard_mrs).unwrap();
    std::fs::write(&ext_mrs, &mrs_bytes).unwrap();
    let link_mrs = dir.path().join("linkdir/ext.mrs");

    let s = |p: &Path| p.to_string_lossy().into_owned();
    let pref = |p: &Path| ProfileRef { path: s(p) };

    // Single-link valid files inside home succeed across every read RPC.
    assert!(
        control
            .config_validate(ConfigValidateParams {
                profile: pref(&ok_yaml)
            })
            .await
            .unwrap()
            .issues
            .is_empty()
    );
    assert!(
        control
            .config_decrypt(ConfigDecryptParams {
                profile: pref(&ok_yaml),
                key: String::new(),
                output: Output::Inline { inline: true },
            })
            .await
            .is_ok()
    );
    assert!(
        control
            .profile_preview(preview(&pref(&ok_yaml)))
            .await
            .is_ok()
    );
    assert!(
        control
            .profile_inspect(ProfileParams {
                profile: pref(&ok_yaml)
            })
            .await
            .is_ok()
    );
    assert_eq!(
        control
            .convert_subscription(ConvertSubscriptionParams {
                profile: pref(&ok_sub)
            })
            .await
            .unwrap()
            .proxies
            .len(),
        1
    );
    assert!(
        control
            .rule_set_dump(RuleSetDumpParams {
                profile: pref(&ok_mrs),
                output: Output::Inline { inline: true },
            })
            .await
            .unwrap()
            .text
            .unwrap()
            .contains("example.com")
    );

    // External path, hard link, and symlink parent are rejected across all read RPCs.
    for bad in [&ext_yaml, &hard_yaml, &link_yaml] {
        let issues = control
            .config_validate(ConfigValidateParams { profile: pref(bad) })
            .await
            .unwrap()
            .issues;
        assert!(
            !issues.is_empty(),
            "config.validate must reject {}",
            bad.display()
        );
        assert!(
            control
                .config_decrypt(ConfigDecryptParams {
                    profile: pref(bad),
                    key: String::new(),
                    output: Output::Inline { inline: true },
                })
                .await
                .is_err(),
            "config.decrypt must reject {}",
            bad.display()
        );
        assert!(control.profile_preview(preview(&pref(bad))).await.is_err());
        assert!(
            control
                .profile_inspect(ProfileParams { profile: pref(bad) })
                .await
                .is_err()
        );
    }
    for bad_sub in [&ext_sub, &hard_sub, &link_sub] {
        assert!(
            control
                .convert_subscription(ConvertSubscriptionParams {
                    profile: pref(bad_sub)
                })
                .await
                .is_err(),
            "convert.subscription must reject {}",
            bad_sub.display()
        );
    }
    for bad_mrs in [&ext_mrs, &hard_mrs, &link_mrs] {
        assert!(
            control
                .rule_set_dump(RuleSetDumpParams {
                    profile: pref(bad_mrs),
                    output: Output::Inline { inline: true },
                })
                .await
                .is_err(),
            "ruleSet.dump must reject {}",
            bad_mrs.display()
        );
    }

    // config.reload runs only when the core owns its profile (`profile_controller: true`).
    // Verify Reload::Path rejects hard links, Reload::Text validates in memory without touching
    // a staged `config.reload.yaml` path (returns InvalidParams for `profile`, never Internal),
    // and Reload::Started rejects a hard-linked working `config.yaml`.
    let reload_bus = EventBus::new();
    let reload_control = Control::new(
        engine.clone(),
        reload_bus,
        ControlOptions {
            profile_controller: true,
            ..ControlOptions::default()
        },
    );
    let path_err = reload_control
        .reload_profile_as(Origin::Host, Reload::Path(s(&hard_yaml)))
        .await
        .unwrap_err();
    assert_eq!(
        path_err.data,
        ErrorData::InvalidParams {
            path: Some("path".into())
        },
        "Reload::Path must reject hard link when elevated: {path_err:?}"
    );
    std::fs::create_dir(dir.path().join("config.reload.yaml")).unwrap();
    let reload_err = reload_control
        .reload_profile_as(Origin::Host, Reload::Text("mode: sideways\n".into()))
        .await
        .unwrap_err();
    assert_eq!(
        reload_err.data,
        ErrorData::InvalidParams {
            path: Some("profile".into())
        },
        "config.reload must validate in memory without writing config.reload.yaml: {reload_err:?}"
    );
    std::fs::hard_link(&orig_yaml, dir.path().join("config.yaml")).unwrap();
    let started_err = reload_control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap_err();
    assert_eq!(
        started_err.data,
        ErrorData::Internal,
        "Reload::Started must reject hard-linked config.yaml when elevated: {started_err:?}"
    );

    reload_control.shutdown().await;
    control.shutdown().await;
}
