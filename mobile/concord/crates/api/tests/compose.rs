use std::sync::Arc;

use concord_api::{Control, ControlOptions, ControlService, EventBus, Origin, Reload};
use concord_engine::{Engine, EngineConfig, HostProfile};
use concord_platform::NativePlatform;
use concord_proto::types::*;
use concord_proto::{ApiError, ErrorData};
use serde_json::{Value, json};

const SOURCE: &str = "mode: direct\nlog-level: warning\n\
                      proxies:\n  - {name: a, type: ss, server: 127.0.0.1, port: 1, cipher: none, password: p}\n\
                      proxy-groups:\n  - {name: Proxy, type: select, proxies: [a]}\n\
                      listeners: [{name: in, type: mixed, port: 0}]\n\
                      rules: ['MATCH,Proxy']\n";

struct Rig {
    control: Arc<Control>,
    _dir: Arc<tempfile::TempDir>,
    home: std::path::PathBuf,
}

impl Rig {
    async fn new() -> Rig {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        std::fs::write(dir.path().join("source.yaml"), SOURCE).unwrap();
        Rig::on(dir).await
    }

    async fn on(dir: Arc<tempfile::TempDir>) -> Rig {
        let home = dir.path().to_path_buf();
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
        Rig {
            control,
            _dir: dir,
            home,
        }
    }

    /// The core a host starts again on the same home, replaying what the last apply saved.
    async fn restarted(self) -> Rig {
        self.control.shutdown().await;
        let rig = Rig::on(self._dir).await;
        let source = ApplySource::Replay(ReplaySource::default());
        rig.control
            .config_apply(ConfigApplyParams { source })
            .await
            .unwrap();
        rig
    }

    fn path(&self, name: &str) -> String {
        self.home.join(name).to_str().unwrap().to_string()
    }

    async fn apply_with(
        &self,
        compose: Value,
        setup: ApplySetup,
    ) -> Result<ConfigApplyResult, ApiError> {
        let source = ApplySource::Compose { compose, setup };
        self.control
            .config_apply(ConfigApplyParams { source })
            .await
    }

    async fn apply(&self, compose: Value) -> Result<ConfigApplyResult, ApiError> {
        self.apply_with(compose, ApplySetup::default()).await
    }

    async fn whole(&self, name: &str) -> Result<ConfigApplyResult, ApiError> {
        let source = ApplySource::Whole {
            path: self.path(name),
            setup: ApplySetup::default(),
        };
        self.control
            .config_apply(ConfigApplyParams { source })
            .await
    }

    async fn compose(&self, compose: Value) -> Result<ConfigApplyResult, ApiError> {
        self.control
            .config_compose(ConfigComposeParams {
                compose,
                setup: ApplySetup::default(),
            })
            .await
    }

    async fn general(&self) -> GeneralState {
        self.control.config_general(Empty {}).await.unwrap()
    }

    async fn mode(&self) -> TunnelMode {
        self.general().await.mode
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn no_recipe(error: &ApiError) -> bool {
    error.data
        == ErrorData::Conflict {
            state: Some("no_recipe".into()),
        }
}

fn rejected(error: &ApiError) -> (Option<&str>, Option<&str>, Option<bool>) {
    let ErrorData::Rejected {
        issues,
        fell_back,
        reason,
    } = &error.data
    else {
        panic!("{error:?}");
    };
    let path = issues.first().and_then(|issue| issue.path.as_deref());
    (reason.as_deref(), path, *fell_back)
}

#[tokio::test]
async fn a_recipe_in_force_outlasts_a_restart_until_a_profile_replaces_it() {
    let rig = Rig::new().await;
    let (own, host) = (free_port(), free_port());
    std::fs::write(
        rig.home.join("source.yaml"),
        format!("{SOURCE}mixed-port: {own}\n"),
    )
    .unwrap();
    let recipe = json!({
        "source": {"path": "source.yaml", "inbounds": false},
        "patch": [
            {"op": "replace", "path": "/mode", "value": "global"},
            {"op": "replace", "path": "/socks-port", "value": host},
            {"op": "prepend", "path": "/rules", "value": [
                {"rule": "DOMAIN,a.example", "outbound": ["Gone"]},
            ]},
        ],
    });
    let applied = rig.apply(recipe).await.unwrap();
    let report = applied.compose.unwrap();
    assert_eq!(report.inbounds, 1);
    assert_eq!(report.unresolved, ["/rules/0"]);
    assert_eq!(applied.digest.as_ref().map(String::len), Some(64));
    let general = rig.general().await;
    assert_eq!(
        (general.mode, general.mixed_port, general.socks_port),
        (TunnelMode::Global, own, host)
    );

    let changed = json!({"patch": [{"op": "replace", "path": "/mode", "value": "rule"}]});
    let report = rig.compose(changed).await.unwrap().compose.unwrap();
    assert_eq!((report.inbounds, rig.mode().await), (1, TunnelMode::Rule));

    let rig = rig.restarted().await;
    assert_eq!(rig.mode().await, TunnelMode::Rule);
    let report = rig.compose(json!({})).await.unwrap().compose.unwrap();
    assert_eq!((report.inbounds, rig.mode().await), (1, TunnelMode::Rule));

    rig.whole("source.yaml").await.unwrap();
    assert!(no_recipe(&rig.compose(json!({})).await.unwrap_err()));
    let rig = rig.restarted().await;
    assert!(no_recipe(&rig.compose(json!({})).await.unwrap_err()));
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_recipe_that_makes_nothing_leaves_the_default_and_stays_the_one_to_change() {
    let rig = Rig::new().await;
    let missing = json!({"source": {"path": "none.yaml"}});
    let error = rig.apply(missing).await.unwrap_err();
    assert_eq!(
        rejected(&error),
        (Some("compose_source"), Some("/source/path"), Some(true))
    );
    std::fs::write(rig.home.join("none.yaml"), SOURCE).unwrap();
    rig.compose(json!({})).await.unwrap();
    assert_eq!(rig.mode().await, TunnelMode::Direct);

    let wrong = json!({
        "source": {"path": "source.yaml"},
        "patch": [{"op": "append", "path": "/proxy-groups/0", "value": [1]}],
    });
    let error = rig.apply(wrong).await.unwrap_err();
    assert_eq!(
        rejected(&error),
        (Some("compose_patch"), Some("/proxy-groups/0"), Some(true))
    );
    let unloadable = json!({
        "source": {"path": "source.yaml"},
        "patch": [{"op": "replace", "path": "/dns", "value": false}],
    });
    let error = rig.apply(unloadable).await.unwrap_err();
    let (reason, _, fell_back) = rejected(&error);
    assert_eq!((reason, fell_back), (Some("compose_load"), Some(true)));
    assert!(error.message.contains("dns"), "{error:?}");
    let unrouted = json!({
        "source": {"path": "source.yaml"},
        "patch": [{"op": "prepend", "path": "/rules", "value": ["DOMAIN,a.example,Nowhere"]}],
    });
    let error = rig.apply(unrouted).await.unwrap_err();
    let (reason, _, fell_back) = rejected(&error);
    assert_eq!((reason, fell_back), (Some("compose_load"), Some(true)));
    assert!(error.message.contains("Nowhere"), "{error:?}");

    let invalid = rig
        .apply(json!({"source": {"path": "a"}, "unknown": 1}))
        .await
        .unwrap_err();
    assert!(
        matches!(invalid.data, ErrorData::InvalidParams { .. }),
        "{invalid:?}"
    );
    rig.control.shutdown().await;
}

#[tokio::test]
async fn an_empty_profile_is_refused_however_it_comes() {
    let rig = Rig::new().await;
    std::fs::write(rig.home.join("empty.yaml"), "").unwrap();
    let error = rig
        .apply(json!({"source": {"path": "empty.yaml"}}))
        .await
        .unwrap_err();
    assert_eq!(
        rejected(&error),
        (Some("compose_source"), Some("/source/path"), Some(true))
    );
    let error = rig.whole("empty.yaml").await.unwrap_err();
    assert!(error.message.contains("empty"), "{error:?}");
    assert!(
        matches!(
            error.data,
            ErrorData::Rejected {
                fell_back: Some(true),
                ..
            }
        ),
        "{error:?}"
    );
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_patch_of_a_profile_key_goes_over_the_whole_recipe_and_outlasts_a_restart() {
    let rig = Rig::new().await;
    let recipe = json!({
        "source": {"path": "source.yaml"},
        "patch": [
            {"op": "replace", "path": "/mode", "value": "rule"},
            {"if": {"path": "/mode", "is": "rule"}, "op": "replace", "path": "/log-level", "value": "error"},
        ],
    });
    rig.apply(recipe.clone()).await.unwrap();
    rig.control
        .config_patch(ConfigPatchParams {
            mode: Some(TunnelMode::Global),
            ..ConfigPatchParams::default()
        })
        .await
        .unwrap();
    rig.compose(json!({})).await.unwrap();
    let general = rig.general().await;
    assert_eq!(
        (general.mode, general.log_level),
        (TunnelMode::Global, LogLevel::Error)
    );
    let rig = rig.restarted().await;
    rig.compose(json!({})).await.unwrap();
    assert_eq!(rig.mode().await, TunnelMode::Global);

    rig.apply(recipe).await.unwrap();
    assert_eq!(rig.mode().await, TunnelMode::Rule);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn with_host_effects_off_nothing_opens_on_the_device() {
    let rig = Rig::new().await;
    let address = format!("127.0.0.1:{}", free_port());
    let setup = ApplySetup {
        host: Some(HostSettings {
            external_controller: Some(address.clone()),
            ..HostSettings::default()
        }),
        ..ApplySetup::default()
    };
    let trusted = json!({"source": {"path": "source.yaml"}});
    rig.apply_with(trusted, setup).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, address);

    let recipe = json!({
        "source": {"path": "source.yaml"},
        "patch": [{"op": "replace", "path": "/tun/enable", "value": true}],
        "host-effects": false,
    });
    let report = rig.apply(recipe).await.unwrap().compose.unwrap();
    assert!(
        report.host_effects.contains(&"/tun/enable".to_string()),
        "{report:?}"
    );
    assert!(
        report.host_effects.contains(&"/listeners".to_string()),
        "{report:?}"
    );
    assert_eq!(rig.control.external_controller().borrow().address, "");
    let host_effects = ErrorData::Conflict {
        state: Some("host_effects".into()),
    };
    let tun = ConfigPatchParams {
        tun: Some(TunPatch {
            enable: true,
            device: None,
            auto_route: None,
        }),
        ..ConfigPatchParams::default()
    };
    let opened = rig.control.config_patch(tun.clone()).await.unwrap_err();
    assert_eq!(opened.data, host_effects);
    let state = rig.control.engine_state(EngineStateParams::default()).await;
    assert_ne!(state.unwrap().snapshot.unwrap().state, EngineState::Failed);
    let controller = ConfigPatchParams {
        external_controller: Some(address.clone()),
        secret: Some("s".into()),
        ..ConfigPatchParams::default()
    };
    let opened = rig.control.config_patch(controller).await.unwrap_err();
    assert_eq!(opened.data, host_effects);

    let rig = rig.restarted().await;
    let opened = rig.control.config_patch(tun).await.unwrap_err();
    assert_eq!(opened.data, host_effects);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_preview_reads_what_a_recipe_makes_section_by_section() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("broken.yaml"),
        format!("{SOURCE}dns: false\n"),
    )
    .unwrap();
    let preview = |document| {
        rig.control.profile_preview(ProfilePreviewParams {
            compose: json!({
                "source": {"path": "broken.yaml"},
                "patch": [{"op": "replace", "path": "/sniffer", "value": {"enable": true}}],
            }),
            sections: vec!["dns".into(), "sniffer".into(), "general".into()],
            document,
        })
    };
    let previewed = preview(false).await.unwrap();
    assert_eq!(previewed.proxies.len(), 1);
    assert_eq!(previewed.proxy_groups[0].name, "Proxy");
    assert_eq!(previewed.match_rules, ["MATCH,Proxy"]);
    assert_eq!((previewed.document, previewed.digest), (None, None));
    let refused = preview(true).await.unwrap_err();
    assert_eq!(rejected(&refused).0, Some("compose_load"), "{refused:?}");
    let dns = &previewed.sections["dns"];
    assert_eq!(dns.error.as_ref().unwrap().path.as_deref(), Some("/dns"));
    assert_eq!(
        previewed.sections["sniffer"].value.as_ref().unwrap()["enable"],
        json!(true)
    );
    assert_eq!(
        previewed.sections["general"].value.as_ref().unwrap()["mode"],
        json!("direct")
    );
    std::fs::write(rig.home.join("broken.yaml"), SOURCE).unwrap();
    let previewed = preview(true).await.unwrap();
    let document = previewed.document.unwrap();
    assert!(document.contains("sniffer"), "{document}");
    assert!(document.contains("MATCH,Proxy"), "{document}");
    let applied = rig
        .apply(json!({
            "source": {"path": "broken.yaml"},
            "patch": [{"op": "replace", "path": "/sniffer", "value": {"enable": true}}],
        }))
        .await
        .unwrap();
    assert_eq!(previewed.digest, applied.digest);
    assert!(applied.digest.is_some());
    std::fs::write(
        rig.home.join("broken.yaml"),
        SOURCE.replace("port: 1,", "port: 2,"),
    )
    .unwrap();
    assert_ne!(preview(false).await.unwrap().digest, applied.digest);
    rig.control.shutdown().await;
}

fn open_at(address: &str) -> ApplySetup {
    ApplySetup {
        host: Some(HostSettings {
            external_controller: Some(address.to_string()),
            secret: Some("s".into()),
            ..HostSettings::default()
        }),
        ..ApplySetup::default()
    }
}

#[tokio::test]
async fn a_recipe_with_host_effects_off_closes_the_controller_even_when_it_makes_nothing() {
    let rig = Rig::new().await;
    let address = format!("127.0.0.1:{}", free_port());
    let source = json!({"source": {"path": "source.yaml"}});
    rig.apply_with(source, open_at(&address)).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, address);
    let missing = json!({"source": {"path": "missing.yaml"}, "host-effects": false});
    let error = rig.apply(missing).await.unwrap_err();
    assert_eq!(rejected(&error).2, Some(true));
    assert_eq!(rig.control.external_controller().borrow().address, "");
    rig.control.shutdown().await;
}

async fn on_its_own(home: &std::path::Path) -> Arc<Control> {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let options = ControlOptions {
        profile_controller: true,
        ..ControlOptions::default()
    };
    let control = Control::new(engine, bus, options);
    control
        .core_init(CoreInitParams {
            home: home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    control
}

#[tokio::test]
async fn a_core_on_its_own_listens_where_the_config_in_force_says() {
    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    let listening = |port: u16| format!("{SOURCE}external-controller: 127.0.0.1:{port}\n");
    let address = |control: &Control| control.external_controller().borrow().address.clone();
    let port = free_port();
    std::fs::write(rig.home.join("config.yaml"), listening(port)).unwrap();
    control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{port}"));
    std::fs::write(rig.home.join("config.yaml"), listening(free_port())).unwrap();
    control
        .reload_profile_as(Origin::Controller, Reload::Started)
        .await
        .unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{port}"));
    let moved = free_port();
    std::fs::write(rig.home.join("config.yaml"), listening(moved)).unwrap();
    control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{moved}"));
    let elsewhere = rig.home.join("elsewhere.yaml");
    std::fs::write(&elsewhere, listening(free_port())).unwrap();
    let source = ApplySource::Whole {
        path: elsewhere.to_str().unwrap().to_string(),
        setup: ApplySetup::default(),
    };
    control
        .config_apply(ConfigApplyParams { source })
        .await
        .unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{moved}"));
    let texted = free_port();
    let text = Reload::Text(listening(texted));
    control.reload_profile_as(Origin::Host, text).await.unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{texted}"));
    let pathed = free_port();
    std::fs::write(&elsewhere, listening(pathed)).unwrap();
    let path = Reload::Path(elsewhere.to_str().unwrap().to_string());
    control.reload_profile_as(Origin::Host, path).await.unwrap();
    assert_eq!(address(&control), format!("127.0.0.1:{pathed}"));
    std::fs::write(rig.home.join("listening.yaml"), listening(free_port())).unwrap();
    let withheld = "compose: {source: {path: listening.yaml}, host-effects: false}\n";
    std::fs::write(rig.home.join("config.yaml"), withheld).unwrap();
    control
        .reload_profile_as(Origin::Controller, Reload::Started)
        .await
        .unwrap();
    assert_eq!(address(&control), "");
    let compose = json!({"source": {"path": "listening.yaml"}, "host-effects": false});
    let setup = ApplySetup::default();
    let source = ApplySource::Compose { compose, setup };
    control
        .config_apply(ConfigApplyParams { source })
        .await
        .unwrap();
    assert_eq!(address(&control), "");
    control.shutdown().await;
    rig.control.shutdown().await;
}

#[tokio::test]
async fn updates_at_once_each_set_over_what_the_one_before_made() {
    let rig = Rig::new().await;
    rig.apply(json!({"source": {"path": "source.yaml"}}))
        .await
        .unwrap();
    let (mode, effects) = tokio::join!(
        rig.compose(json!({"patch": [{"op": "replace", "path": "/mode", "value": "global"}]})),
        rig.compose(json!({"host-effects": false})),
    );
    mode.unwrap();
    effects.unwrap();
    let report = rig.compose(json!({})).await.unwrap().compose.unwrap();
    assert!(
        report.host_effects.contains(&"/listeners".to_string()),
        "{report:?}"
    );
    assert_eq!(rig.mode().await, TunnelMode::Global);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn on_its_own_an_update_keeps_what_patches_set() {
    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    std::fs::write(
        rig.home.join("config.yaml"),
        "compose: {source: {path: source.yaml}}\n",
    )
    .unwrap();
    control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap();
    let request = concord_engine::GeneralPatch {
        mode: Some(concord_common::TunnelMode::Global),
        ..Default::default()
    }
    .into();
    control
        .config_update_as(Origin::Controller, request)
        .await
        .unwrap();
    let compose = json!({"patch": [{"op": "replace", "path": "/log-level", "value": "debug"}]});
    control
        .config_compose(ConfigComposeParams {
            compose,
            setup: ApplySetup::default(),
        })
        .await
        .unwrap();
    let general = control.config_general(Empty {}).await.unwrap();
    assert_eq!(
        (general.mode, general.log_level),
        (TunnelMode::Global, LogLevel::Debug)
    );
    control.shutdown().await;
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_condition_on_the_document_and_a_reference_in_its_rules_read_it_as_written() {
    let rig = Rig::new().await;
    std::fs::write(rig.home.join("rules.yaml"), "rules:\n  - MATCH,DIRECT\n").unwrap();
    rig.apply(json!({
        "source": {"path": "rules.yaml"},
        "patch": [
            {"op": "replace", "path": "/mode", "value": "global",
                "if": {"path": "", "is": {"rules": ["MATCH,DIRECT"]}}},
            {"op": "merge", "path": "", "value": {"rules": [
                {"rule": "DOMAIN,a.com", "outbound": ["Gone", "REJECT"]},
                "MATCH,DIRECT",
            ]}},
        ],
    }))
    .await
    .unwrap();
    assert_eq!(rig.mode().await, TunnelMode::Global);
    let rules = rig.control.rule_list(Empty {}).await.unwrap().rules;
    let first = rules.first().unwrap();
    assert_eq!(
        (first.payload.as_str(), first.target.as_str()),
        ("a.com", "REJECT")
    );
    rig.control.shutdown().await;
}

#[tokio::test]
async fn limits_the_core_cannot_run_reject_what_a_recipe_made() {
    let rig = Rig::new().await;
    let limits = json!({"op": "replace", "path": "/mitm",
        "value": {"limits": {"script-concurrency": 8, "script-memory": 4}}});
    let error = rig
        .apply(json!({"source": {"path": "source.yaml"}, "patch": [limits]}))
        .await
        .unwrap_err();
    assert_eq!(rejected(&error).0, Some("compose_load"));
    assert_eq!(rejected(&error).2, Some(true));
    assert_eq!(rig.mode().await, TunnelMode::Rule);
    rig.control.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_elevated_host_checks_a_recipe_where_it_reads_it() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let meta = std::fs::metadata(dir.path()).unwrap();
    let home = concord_platform::HomeDir::with_owner(dir.path(), meta.uid(), meta.gid());
    engine.init_with_home(home, 0).await.unwrap();
    let control = Control::new(engine.clone(), bus, ControlOptions::default());
    for sub in ["recipes", "sources"] {
        std::fs::create_dir_all(dir.path().join(sub)).unwrap();
    }
    std::fs::write(dir.path().join("sources/s.yaml"), SOURCE).unwrap();
    let far = outside.path().join("s.yaml");
    std::fs::write(&far, SOURCE).unwrap();
    let recipe = |source: &str| format!("compose: {{source: {{path: '{source}'}}}}\n");
    let recipes = dir.path().join("recipes");
    std::fs::write(recipes.join("near.yaml"), recipe("../sources/s.yaml")).unwrap();
    std::fs::write(recipes.join("far.yaml"), recipe(far.to_str().unwrap())).unwrap();
    for (name, reads) in [("near", true), ("far", false)] {
        let path = recipes
            .join(format!("{name}.yaml"))
            .to_str()
            .unwrap()
            .to_string();
        let profile = ProfileRef { path: path.clone() };
        let checked = control
            .config_validate(ConfigValidateParams { profile })
            .await;
        assert_eq!(checked.unwrap().issues.is_empty(), reads, "{name}");
        let scope = concord_platform::CallerScope::embedded(engine.home(), false);
        let check = concord_engine::ops::check_config(scope, path.clone(), Default::default());
        assert_eq!(check.await.is_ok(), reads, "{name}");
        let source = ApplySource::Whole {
            path,
            setup: ApplySetup::default(),
        };
        let applied = control.config_apply(ConfigApplyParams { source }).await;
        assert_eq!(applied.is_ok(), reads, "{name}");
    }
    control.shutdown().await;
}

#[tokio::test]
async fn a_controller_host_effects_closed_opens_again_only_with_a_new_secret() {
    let rig = Rig::new().await;
    let (first, next) = (
        format!("127.0.0.1:{}", free_port()),
        format!("127.0.0.1:{}", free_port()),
    );
    let source = json!({"source": {"path": "source.yaml"}});
    rig.apply_with(source.clone(), open_at(&first))
        .await
        .unwrap();
    assert_eq!(rig.control.external_controller().borrow().secret, "s");
    rig.compose(json!({"host-effects": false})).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, "");
    let address_only = |address: &str| ApplySetup {
        host: Some(HostSettings {
            external_controller: Some(address.to_string()),
            ..HostSettings::default()
        }),
        ..ApplySetup::default()
    };
    rig.apply_with(source.clone(), address_only(&next))
        .await
        .unwrap();
    assert_eq!(
        rig.control.external_controller().borrow().address,
        "",
        "a controller host effects closed opened with no secret"
    );
    let patch = ConfigPatchParams {
        external_controller: Some(next.clone()),
        ..ConfigPatchParams::default()
    };
    rig.control.config_patch(patch).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, "");
    let mut secret = open_at(&next);
    secret.host.as_mut().unwrap().secret = Some("t".into());
    rig.apply_with(source, secret).await.unwrap();
    let published = rig.control.external_controller().borrow().clone();
    assert_eq!((published.address, published.secret), (next, "t".into()));
    let close = ConfigPatchParams {
        external_controller: Some(String::new()),
        ..ConfigPatchParams::default()
    };
    rig.control.config_patch(close).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, "");
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_controller_closed_by_a_fallback_or_a_replay_needs_a_new_secret() {
    let rig = Rig::new().await;
    let address = format!("127.0.0.1:{}", free_port());
    let source = json!({"source": {"path": "source.yaml"}});
    rig.apply_with(source.clone(), open_at(&address))
        .await
        .unwrap();
    let missing = json!({"source": {"path": "missing.yaml"}, "host-effects": false});
    let error = rig.apply(missing).await.unwrap_err();
    assert_eq!(rejected(&error).2, Some(true));
    assert_eq!(rig.control.external_controller().borrow().address, "");
    let patch = ConfigPatchParams {
        external_controller: Some(address.clone()),
        ..ConfigPatchParams::default()
    };
    rig.control.config_patch(patch.clone()).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, "");

    let withheld = json!({"source": {"path": "source.yaml"}, "host-effects": false});
    rig.apply(withheld).await.unwrap();
    let rig = rig.restarted().await;
    rig.compose(json!({"host-effects": true})).await.unwrap();
    rig.control.config_patch(patch).await.unwrap();
    assert_eq!(rig.control.external_controller().borrow().address, "");
    rig.control.shutdown().await;
}

#[tokio::test]
async fn an_edit_inside_a_reference_that_leaves_it_unclear_fails_at_that_entry() {
    let rig = Rig::new().await;
    let recipe = json!({
        "source": {"path": "source.yaml"},
        "patch": [
            {"op": "prepend", "path": "/rules", "value": [
                {"rule": "DOMAIN,a.example", "outbound": ["Proxy"]},
            ]},
            {"op": "replace", "path": "/rules/0/param", "value": "no-resolve"},
        ],
    });
    let error = rig.apply(recipe).await.unwrap_err();
    assert_eq!(
        (rejected(&error).0, rejected(&error).1),
        (Some("compose_patch"), Some("/rules/0/param")),
    );
    assert!(error.message.contains("not param"), "{error:?}");
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_whole_profile_on_its_own_is_kept_as_it_was_written() {
    let dir = tempfile::tempdir().unwrap();
    let control = on_its_own(dir.path()).await;
    let text = format!(
        "# kept as written\n{}",
        SOURCE.replace("  - {name: a", "  - &a {name: a")
    );
    let whole = |path: &std::path::Path| ConfigApplyParams {
        source: ApplySource::Whole {
            path: path.to_str().unwrap().to_string(),
            setup: ApplySetup::default(),
        },
    };
    let elsewhere = dir.path().join("written.yaml");
    std::fs::write(&elsewhere, &text).unwrap();
    control.config_apply(whole(&elsewhere)).await.unwrap();
    let working = dir.path().join("config.yaml");
    assert_eq!(std::fs::read_to_string(&working).unwrap(), text);
    control.config_apply(whole(&working)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&working).unwrap(), text);
    control.shutdown().await;
}

#[tokio::test]
async fn a_recipe_applied_whole_from_a_relative_path_reads_its_files_from_there() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("recipe.yaml"),
        "compose: {source: {path: source.yaml}}\n",
    )
    .unwrap();
    let here = std::env::current_dir().unwrap();
    let up = "../".repeat(here.components().count() - 1);
    let recipe = rig.home.join("recipe.yaml");
    let relative = format!("{up}{}", recipe.strip_prefix("/").unwrap().display());
    let source = ApplySource::Whole {
        path: relative,
        setup: ApplySetup::default(),
    };
    rig.control
        .config_apply(ConfigApplyParams { source })
        .await
        .unwrap();
    rig.compose(json!({"patch": [{"op": "replace", "path": "/mode", "value": "global"}]}))
        .await
        .unwrap();
    assert_eq!(rig.mode().await, TunnelMode::Global);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_recipe_made_from_the_working_profile_leaves_it_as_it_was() {
    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    let working = rig.home.join("config.yaml");
    std::fs::write(&working, SOURCE).unwrap();
    let patched =
        |mode: &str| format!("  patch:\n    - {{op: replace, path: /mode, value: {mode}}}\n");
    let tweaks = rig.home.join("tweaks.yaml");
    let started = rig.home.join("recipe.yaml");
    let mode = |control: &Arc<Control>| {
        let control = Arc::clone(control);
        async move { control.config_general(Empty {}).await.unwrap().mode }
    };
    let reload = |control: &Arc<Control>, origin, reload| {
        let control = Arc::clone(control);
        async move { control.reload_profile_as(origin, reload).await.unwrap() }
    };
    let entries = [
        (Some(working.clone()), Some(tweaks.clone())),
        (None, Some(tweaks.clone())),
        (Some(started.clone()), None),
    ];
    for (file, compose) in entries {
        control.set_started_from(file, compose);
        for (origin, mode_name, wanted) in [
            (Origin::Host, "global", TunnelMode::Global),
            (Origin::Controller, "rule", TunnelMode::Rule),
        ] {
            std::fs::write(&tweaks, format!("compose:\n{}", patched(mode_name))).unwrap();
            let recipe = format!(
                "compose:\n  source: {{path: config.yaml}}\n{}",
                patched(mode_name)
            );
            std::fs::write(&started, recipe).unwrap();
            reload(&control, origin, Reload::Started).await;
            assert_eq!(std::fs::read_to_string(&working).unwrap(), SOURCE);
            assert_eq!(mode(&control).await, wanted);
        }
    }
    let recipe = json!({"compose": {"source": {"path": "config.yaml"}}}).to_string();
    let sent = rig.home.join("sent.yaml");
    std::fs::write(&sent, &recipe).unwrap();
    let requests = [
        Reload::Text(recipe.clone()),
        Reload::Path(sent.to_str().unwrap().to_string()),
    ];
    for request in requests {
        reload(&control, Origin::Host, request).await;
        assert_eq!(std::fs::read_to_string(&working).unwrap(), SOURCE);
        assert_eq!(mode(&control).await, TunnelMode::Direct);
        reload(&control, Origin::Controller, Reload::Started).await;
        assert_eq!(std::fs::read_to_string(&working).unwrap(), SOURCE);
        assert_eq!(mode(&control).await, TunnelMode::Direct);
    }
    control.shutdown().await;

    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    let working = rig.home.join("config.yaml");
    std::fs::write(
        rig.home.join("tweaks.yaml"),
        format!("compose:\n{}", patched("global")),
    )
    .unwrap();
    control.set_started_from(
        Some(rig.home.join("source.yaml")),
        Some(rig.home.join("tweaks.yaml")),
    );
    control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(rig.home.join("source.yaml")).unwrap(),
        SOURCE
    );
    let saved = std::fs::read_to_string(&working).unwrap();
    assert!(
        saved.contains("compose") && saved.contains("source.yaml"),
        "{saved}"
    );
    control.shutdown().await;
}

#[tokio::test]
async fn a_working_profile_that_is_a_recipe_is_kept_as_it_was_written() {
    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    let working = rig.home.join("config.yaml");
    let patched =
        |mode: &str| format!("  patch:\n    - {{op: replace, path: /mode, value: {mode}}}\n");
    let shell = format!(
        "compose:\n  source: {{path: source.yaml}}\n{}",
        patched("global")
    );
    std::fs::write(&working, &shell).unwrap();
    let tweaks = rig.home.join("tweaks.yaml");
    std::fs::write(&tweaks, format!("compose:\n{}", patched("rule"))).unwrap();
    let mode = |control: &Arc<Control>| {
        let control = Arc::clone(control);
        async move { control.config_general(Empty {}).await.unwrap().mode }
    };
    for (compose, wanted) in [
        (Some(tweaks.clone()), TunnelMode::Rule),
        (None, TunnelMode::Global),
    ] {
        control.set_started_from(Some(working.clone()), compose);
        control
            .reload_profile_as(Origin::Host, Reload::Started)
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&working).unwrap(), shell);
        assert_eq!(mode(&control).await, wanted);
    }
    let spelled = rig.home.join("missing/../config.yaml");
    for named in [&working, &spelled] {
        let path = Reload::Path(named.to_str().unwrap().to_string());
        control.reload_profile_as(Origin::Host, path).await.unwrap();
        assert_eq!(std::fs::read_to_string(&working).unwrap(), shell);
        assert_eq!(mode(&control).await, TunnelMode::Global);
    }
    control.shutdown().await;

    let rig = Rig::new().await;
    let control = on_its_own(&rig.home).await;
    let working = rig.home.join("config.yaml");
    let update = format!("compose:\n{}", patched("rule"));
    std::fs::write(&working, &update).unwrap();
    control.set_started_from(Some(rig.home.join("source.yaml")), Some(working.clone()));
    control
        .reload_profile_as(Origin::Host, Reload::Started)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&working).unwrap(), update);
    assert_eq!(mode(&control).await, TunnelMode::Rule);
    control.shutdown().await;
}

#[tokio::test]
async fn preview_keeps_script_order_with_rules_last() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("order.js"),
        r#"function main() {
            return {mode: "rule", rules: ["MATCH,DIRECT"], proxies: [], dns: {enable: false}};
        }"#,
    )
    .unwrap();
    let preview = rig
        .control
        .profile_preview(ProfilePreviewParams {
            compose: json!({"source": {"path": "source.yaml"}, "script": "order.js"}),
            sections: vec![],
            document: true,
        })
        .await
        .unwrap();
    let document = preview.document.unwrap();
    let keys: Vec<_> = document
        .lines()
        .filter(|line| !line.starts_with(' '))
        .filter_map(|line| line.split_once(':').map(|(key, _)| key))
        .collect();
    assert_eq!(keys, ["mode", "proxies", "dns", "rules"], "{document}");
    assert!(document.contains("MATCH,DIRECT"));
    rig.control.shutdown().await;
}

#[tokio::test]
async fn preview_keeps_an_empty_mapping() {
    let rig = Rig::new().await;
    std::fs::write(rig.home.join("empty.yaml"), "{}").unwrap();
    let preview = rig
        .control
        .profile_preview(ProfilePreviewParams {
            compose: json!({"source": {"path": "empty.yaml"}}),
            sections: vec![],
            document: true,
        })
        .await
        .unwrap();
    assert_eq!(preview.document.unwrap().trim(), "{}");
    rig.control.shutdown().await;
}
