#![allow(
    clippy::disallowed_methods,
    reason = "the peers here stand for the outside world, not the core's own sockets"
)]

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use concord_api::{
    Control, ControlOptions, ControlService, Delivery, EventBus, EventStream, LogBridge,
};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::types::*;
use concord_proto::{ApiError, ErrorData};
use concord_test_support::{free_port, port_to_bind_later};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::time::timeout;
use tracing_subscriber::layer::SubscriberExt;

const PATIENCE: Duration = Duration::from_secs(20);

struct Rig {
    control: Arc<Control>,
    engine: Arc<Engine>,
    bus: Arc<EventBus>,
    home: PathBuf,
    _dir: tempfile::TempDir,
}

/// The home's `config.yaml`, applied whole.
fn whole(home: &std::path::Path) -> ConfigApplyParams {
    ConfigApplyParams {
        source: ApplySource::Whole {
            path: home.join("config.yaml").to_str().unwrap().into(),
            setup: Default::default(),
        },
    }
}

fn parts() -> (Arc<Control>, Arc<Engine>, Arc<EventBus>) {
    let bus = EventBus::new();
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    let control = Control::new(engine.clone(), bus.clone(), ControlOptions::default());
    (control, engine, bus)
}

impl Rig {
    async fn new() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let (control, engine, bus) = parts();
        control
            .core_init(CoreInitParams {
                home: home.to_str().unwrap().to_string(),
                sdk_int: None,
            })
            .await
            .unwrap();
        Rig {
            control,
            engine,
            bus,
            home,
            _dir: dir,
        }
    }

    fn write_config(&self, text: &str) {
        std::fs::write(self.home.join("config.yaml"), text).unwrap();
    }

    async fn apply(&self) -> Result<ConfigApplyResult, ApiError> {
        self.control.config_apply(whole(&self.home)).await
    }

    /// `config.yaml` applied whole with `setup`.
    async fn apply_with(&self, setup: ApplySetup) -> Result<ConfigApplyResult, ApiError> {
        let path = self.home.join("config.yaml").to_str().unwrap().to_string();
        let source = ApplySource::Whole { path, setup };
        self.control
            .config_apply(ConfigApplyParams { source })
            .await
    }

    async fn groups(&self) -> ProxyGroups {
        self.control.proxy_groups(Empty {}).await.unwrap()
    }

    fn profile(&self, name: &str) -> ProfileRef {
        ProfileRef {
            path: self.home.join(name).to_str().unwrap().to_string(),
        }
    }

    async fn finish(self) {
        self.control.shutdown().await;
    }
}

async fn next<E: Send + 'static>(events: &mut EventStream<E>) -> E {
    match timeout(PATIENCE, events.next()).await {
        Ok(Some(Delivery::Event { data, .. })) => data,
        other => panic!("no event arrived: {:?}", other.map(|item| item.is_some())),
    }
}

/// A query's id is taken just before it is published, so two queries that finish together can
/// reach `dns.watch` out of id order.
async fn see_queries(events: &mut EventStream<DnsEntry>, seen: &mut Vec<DnsEntry>, ids: &[u64]) {
    while !ids
        .iter()
        .all(|id| seen.iter().any(|entry| entry.id == *id))
    {
        seen.push(next(events).await);
    }
}

async fn eventually<E: Send + 'static>(
    events: &mut EventStream<E>,
    mut found: impl FnMut(&E) -> bool,
) -> E {
    for _ in 0..200 {
        let event = next(events).await;
        if found(&event) {
            return event;
        }
    }
    panic!("the event never came");
}

async fn hanging_server() -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    port
}

fn rejected(error: &ApiError) -> bool {
    matches!(error.data, ErrorData::Rejected { .. })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_profile_is_rejected_with_a_fallback_and_the_core_keeps_running() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - NOT-A-RULE,x,DIRECT\n");
    rig.control.engine_start(Empty::default()).await.unwrap();

    let error = rig.apply().await.unwrap_err();

    assert!(rejected(&error), "{error:?}");
    let ErrorData::Rejected {
        issues, fell_back, ..
    } = &error.data
    else {
        unreachable!()
    };
    assert_eq!(*fell_back, Some(true));
    assert!(issues[0].message.contains("NOT-A-RULE"));
    assert!(rig.engine.is_running(), "a rejected apply stopped the core");
    let groups = rig.groups().await;
    assert!(
        groups
            .nodes
            .iter()
            .any(|node| node.name == "DIRECT" && node.kind == "Direct")
    );
    let status = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    assert_eq!(status.snapshot.unwrap().state, EngineState::Running);
    let general = rig.control.config_general(Empty::default()).await.unwrap();
    assert!(general.fell_back);
    assert_eq!(
        serde_json::to_value(&general).unwrap()["fellBack"],
        serde_json::json!(true)
    );

    rig.write_config("mixed-port: 7890\nrules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let recovered = rig.control.config_general(Empty::default()).await.unwrap();
    assert!(!recovered.fell_back);
    assert_eq!(recovered.mixed_port, 7890);
    assert!(
        serde_json::to_value(&recovered)
            .unwrap()
            .get("fellBack")
            .is_none()
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn config_general_is_not_fell_back_before_first_apply_or_after_valid_apply() {
    let rig = Rig::new().await;
    rig.control.engine_start(Empty::default()).await.unwrap();

    let before = rig
        .control
        .config_general(Empty::default())
        .await
        .unwrap_err();
    assert_eq!(
        before.data,
        ErrorData::Conflict {
            state: Some("initialized".into())
        }
    );
    assert!(rig.engine.general().await.is_none());

    rig.write_config("mixed-port: 7890\nrules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let general = rig.control.config_general(Empty::default()).await.unwrap();
    assert!(!general.fell_back);
    assert_eq!(general.mixed_port, 7890);
    assert!(
        serde_json::to_value(&general)
            .unwrap()
            .get("fellBack")
            .is_none()
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_that_need_an_earlier_step_answer_conflict_with_the_state_they_need() {
    let (control, engine, _bus) = parts();

    let apply = control
        .config_apply(whole(std::path::Path::new("/nowhere")))
        .await;
    let error = apply.unwrap_err();
    assert_eq!(
        error.data,
        ErrorData::Conflict {
            state: Some("created".into())
        }
    );

    let dir = tempfile::tempdir().unwrap();
    control
        .core_init(CoreInitParams {
            home: dir.path().to_str().unwrap().into(),
            sdk_int: None,
        })
        .await
        .unwrap();
    let patch = control.config_patch(ConfigPatchParams::default()).await;
    assert_eq!(
        patch.unwrap_err().data,
        ErrorData::Conflict {
            state: Some("initialized".into())
        }
    );
    control.shutdown().await;
    drop(engine);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn options_take_effect_before_the_profile_is_read() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - NOT-A-RULE,x,DIRECT\n");

    let error = rig
        .apply_with(ApplySetup {
            options: Options {
                test_url: "http://127.0.0.1:1/probe".into(),
                delay_test_timeout: 1500,
                ..Options::default()
            },
            ..ApplySetup::default()
        })
        .await
        .unwrap_err();
    assert!(rejected(&error));

    let delay = rig
        .control
        .delay_test(DelayTestParams {
            proxy: "DIRECT".into(),
            url: None,
            timeout: None,
            expected: None,
        })
        .await
        .unwrap();
    assert_eq!(delay.url, "http://127.0.0.1:1/probe");
    rig.finish().await;
}

#[tokio::test]
async fn padded_host_defaults_share_one_history_and_live_updates_wait_for_apply_to_rebind_groups() {
    let rig = Rig::new().await;
    let first = "http://127.0.0.1:1/first";
    let second = "http://127.0.0.1:1/second";
    rig.write_config("proxies: [{name: n, type: direct}]\nproxy-groups: [{name: G, type: url-test, proxies: [n]}]\n");
    rig.apply_with(ApplySetup {
        options: Options {
            test_url: format!("  {first}\t"),
            ..Options::default()
        },
        ..ApplySetup::default()
    })
    .await
    .unwrap();

    let delay = |url: Option<&str>| {
        rig.control.delay_test(DelayTestParams {
            proxy: "DIRECT".into(),
            url: url.map(str::to_string),
            timeout: Some(1000),
            expected: None,
        })
    };
    let patch = |test_url: String| {
        rig.control.config_patch(ConfigPatchParams {
            options: Some(Options {
                test_url,
                ..Options::default()
            }),
            ..ConfigPatchParams::default()
        })
    };
    let group_url = || async {
        rig.groups()
            .await
            .groups
            .into_iter()
            .find(|group| group.name == "G")
            .unwrap()
            .test_url
    };
    assert_eq!(group_url().await, first);
    assert_eq!(delay(None).await.unwrap().url, first);
    for blank in ["", " \t"] {
        patch(blank.into()).await.unwrap();
        for url in [None, Some(blank)] {
            assert_eq!(delay(url).await.unwrap().url, first);
        }
    }
    let states = rig
        .control
        .proxy_states(ProxyStatesParams {
            names: Some(vec!["DIRECT".into()]),
        })
        .await
        .unwrap();
    let history = &states.proxies[0].extra;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].url, first);
    assert_eq!(history[0].history.len(), 5);

    patch(format!(" {second} ")).await.unwrap();
    assert_eq!(delay(None).await.unwrap().url, second);
    assert_eq!(group_url().await, first);
    rig.apply().await.unwrap();
    assert_eq!(group_url().await, second);
    rig.finish().await;
}

#[tokio::test]
async fn a_new_apply_cancels_the_old_check_and_starts_the_new_plan() {
    let rig = Rig::new().await;
    let old = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let new = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let profile = |address| {
        format!(
            "proxies: [{{name: n, type: direct}}]\nproxy-groups: [{{name: G, type: url-test, proxies: [n], url: 'http://{address}/', timeout: 60000}}]\n"
        )
    };
    rig.write_config(&profile(old.local_addr().unwrap()));
    rig.apply().await.unwrap();
    let (mut stale, _) = timeout(PATIENCE, old.accept()).await.unwrap().unwrap();

    rig.write_config(&profile(new.local_addr().unwrap()));
    rig.apply().await.unwrap();
    let (current, _) = timeout(PATIENCE, new.accept()).await.unwrap().unwrap();
    let mut request = Vec::new();
    timeout(PATIENCE, stale.read_to_end(&mut request))
        .await
        .expect("the previous apply's check is still running")
        .unwrap();
    drop(current);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_of_a_recipe_leaves_a_config_that_loads_alone() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("profile.yaml"),
        "&base proxies:\n  - {name: a, type: socks5, server: 127.0.0.1, port: 1}\nrules:\n  - MATCH,DIRECT\n",
    )
    .unwrap();

    rig.control
        .config_apply(ConfigApplyParams {
            source: ApplySource::Compose {
                compose: json!({
                    "source": {"path": rig.profile("profile.yaml").path},
                    "patch": [
                        {"op": "replace", "path": "/mode", "value": "global"},
                        {"op": "prepend", "path": "/rules", "value": ["DOMAIN,first.test,DIRECT"]},
                    ],
                }),
                setup: ApplySetup::default(),
            },
        })
        .await
        .unwrap();

    assert!(
        !rig.home.join("config.yaml").exists(),
        "a host's apply is saved, not written as the working profile"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&rig.home)
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.contains("tmp") || name.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // What was saved loads alone: a core started on the home runs it with nothing else.
    let (control, _engine, _bus) = parts();
    control
        .core_init(CoreInitParams {
            home: rig.home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    let replay = ConfigApplyParams {
        source: ApplySource::Replay(ReplaySource::default()),
    };
    control.config_apply(replay).await.unwrap();
    let general = control.config_general(Empty {}).await.unwrap();
    assert_eq!(general.mode, TunnelMode::Global);
    let rules = control.rule_list(Empty {}).await.unwrap().rules;
    let kinds: Vec<_> = rules
        .iter()
        .map(|rule| (rule.kind.as_str(), rule.payload.as_str()))
        .collect();
    assert_eq!(
        kinds[..2],
        [("Domain", "first.test"), ("Match", "")],
        "{kinds:?}"
    );
    let groups = control.proxy_groups(Empty {}).await.unwrap();
    assert!(groups.nodes.iter().any(|node| node.name == "a"));
    control.shutdown().await;

    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_with_a_wrongly_typed_key_is_rejected_when_it_is_read() {
    let rig = Rig::new().await;
    let read = |switch: &str| {
        std::fs::write(
            rig.home.join("update.yaml"),
            format!(
                "dns:\n  enable: true\n  nameserver: [1.1.1.1]\n  prefer-h3: {switch}\nrules: ['MATCH,DIRECT']\n"
            ),
        )
        .unwrap();
        rig.control.profile_preview(ProfilePreviewParams {
            compose: json!({"source": {"path": rig.profile("update.yaml").path}}),
            sections: Vec::new(),
            document: true,
        })
    };

    read("true").await.unwrap();
    let error = read("[]").await.unwrap_err();
    assert!(
        matches!(error.data, ErrorData::Rejected { .. }),
        "{error:?}"
    );
    assert!(error.message.contains("dns.prefer-h3"), "{error:?}");
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_large_result_goes_to_the_file_the_caller_names_and_only_inside_the_home() {
    let rig = Rig::new().await;
    let mut text = String::from("mode: rule\nrules:\n");
    for index in 0..40_000 {
        text.push_str(&format!(
            "  - DOMAIN-SUFFIX,host-{index}.example.com,DIRECT\n"
        ));
    }
    text.push_str("  - MATCH,DIRECT\n");
    std::fs::write(rig.home.join("big.yaml"), &text).unwrap();
    let read = |output| ConfigDecryptParams {
        profile: rig.profile("big.yaml"),
        key: String::new(),
        output,
    };

    let inline = rig
        .control
        .config_decrypt(read(Output::default()))
        .await
        .unwrap();
    assert_eq!(inline.text.as_deref(), Some(text.as_str()));
    assert!(inline.file.is_none() && inline.size.is_none());

    let target = rig.home.join("out").join("big.yaml");
    let written = rig
        .control
        .config_decrypt(read(Output::File {
            file: target.to_str().unwrap().into(),
        }))
        .await
        .unwrap();
    assert!(written.text.is_none());
    assert_eq!(written.file.as_deref(), target.to_str());
    let bytes = std::fs::read(&target).unwrap();
    assert_eq!(written.size, Some(bytes.len() as u64));
    assert_eq!(bytes, text.as_bytes());

    let outside = rig
        .control
        .config_decrypt(read(Output::File {
            file: std::env::temp_dir()
                .join("concord-outside.yaml")
                .to_str()
                .unwrap()
                .into(),
        }))
        .await
        .unwrap_err();
    assert_eq!(
        outside.data,
        ErrorData::InvalidParams {
            path: Some("output.file".into())
        },
        "{outside:?}"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_set_that_does_not_compile_names_its_reason() {
    let rig = Rig::new().await;
    let rules = rig.home.join("providers").join("rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("broken.mrs"), [0x28, 0xb5, 0x2f, 0xfd, 0, 0]).unwrap();
    let error = rig
        .control
        .rule_set_compile(RuleSetCompileParams {
            name: "broken.mrs".to_string(),
            url: None,
        })
        .await
        .unwrap_err();
    let ErrorData::Rejected { reason, .. } = error.data else {
        panic!("{error:?}");
    };
    assert_eq!(reason.as_deref(), Some("rule_set_invalid"));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_file_is_not_found_and_not_a_bare_message() {
    let rig = Rig::new().await;
    let error = rig
        .control
        .profile_inspect(ProfileParams {
            profile: rig.profile("absent.yaml"),
        })
        .await
        .unwrap_err();
    assert!(matches!(error.data, ErrorData::NotFound { ref entity, .. } if entity == "file"));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selection_is_answered_while_an_apply_is_still_applying() {
    let rig = Rig::new().await;
    rig.write_config(
        "proxies:\n  - {name: a, type: socks5, server: 127.0.0.1, port: 1}\n\
         proxy-groups:\n  - {name: G, type: select, proxies: [DIRECT, a]}\n\
         rules:\n  - MATCH,G\n",
    );
    rig.apply().await.unwrap();

    let stuck = hanging_server().await;
    rig.write_config(&format!(
        "geox-url:\n  mmdb: http://127.0.0.1:{stuck}/Country.mmdb\n\
         proxies:\n  - {{name: a, type: socks5, server: 127.0.0.1, port: 1}}\n\
         proxy-groups:\n  - {{name: G, type: select, proxies: [DIRECT, a]}}\n\
         rules:\n  - GEOIP,CN,DIRECT\n  - MATCH,G\n"
    ));
    let control = rig.control.clone();
    let params = whole(&rig.home);
    let applying = tokio::spawn(async move { control.config_apply(params).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!applying.is_finished(), "the apply answered early");

    let select = rig
        .control
        .proxy_select(ProxySelectParams {
            group: "G".into(),
            proxy: "a".into(),
        })
        .await
        .unwrap();

    assert!(select.changed);
    assert!(
        !applying.is_finished(),
        "the selection waited for the apply"
    );
    applying.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_selection_for_a_gone_member_is_kept_in_the_map_and_refused_as_a_pick() {
    let rig = Rig::new().await;
    rig.write_config(
        "proxy-groups:\n  - {name: G, type: select, proxies: [DIRECT, REJECT]}\n\
         rules:\n  - MATCH,G\n",
    );

    rig.apply_with(ApplySetup {
        selection: [("G", "gone"), ("Ghost", "DIRECT")]
            .into_iter()
            .map(|(group, proxy)| (group.to_string(), proxy.to_string()))
            .collect(),
        ..ApplySetup::default()
    })
    .await
    .unwrap();

    let groups = rig.groups().await;
    let group = groups
        .groups
        .iter()
        .find(|group| group.name == "G")
        .unwrap();
    assert_eq!(group.now.as_deref(), Some("DIRECT"));
    assert!(groups.groups.iter().all(|group| group.name != "Ghost"));
    let refused = rig
        .control
        .proxy_select(ProxySelectParams {
            group: "G".into(),
            proxy: "gone".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(
        refused.data,
        ErrorData::NotFound {
            entity: "proxy".into(),
            name: "gone".into()
        }
    );
    let stranger = rig
        .control
        .proxy_select(ProxySelectParams {
            group: "Nope".into(),
            proxy: "DIRECT".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(stranger.data, ErrorData::NotFound { ref entity, .. } if entity == "group"));
    rig.finish().await;
}

fn loaded(event: &CoreEvent, wanted: &str) -> bool {
    matches!(
        event,
        CoreEvent::ResourceUpdate { name, phase: ResourcePhase::Updated, .. } if name == wanted
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_provider_reports_loaded_after_the_apply_has_answered() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("p.yaml"),
        "proxies:\n  - {name: pn, type: socks5, server: 127.0.0.1, port: 1}\n",
    )
    .unwrap();
    rig.write_config(
        "proxy-providers:\n  one:\n    type: file\n    path: p.yaml\n\
         proxy-groups:\n  - {name: G, type: select, use: [one]}\n\
         rules:\n  - MATCH,G\n",
    );
    let mut events = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;

    rig.apply().await.unwrap();

    let started = eventually(
        &mut events,
        |event| matches!(event, CoreEvent::ResourceUpdate { name, .. } if name == "one"),
    )
    .await;
    assert!(matches!(
        started,
        CoreEvent::ResourceUpdate {
            kind: ResourceKind::ProxyProvider,
            phase: ResourcePhase::Updating,
            ..
        }
    ));
    eventually(&mut events, |event| loaded(event, "one")).await;
    let providers = rig.control.provider_list(Empty {}).await.unwrap().providers;
    assert!(
        providers
            .iter()
            .any(|provider| provider.name == "one" && provider.count == 1),
        "a host that reads on the event finds the provider in"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn engine_start_opens_the_port_and_an_apply_alone_does_not() {
    let rig = Rig::new().await;
    let port = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {port}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
    );

    rig.control.engine_start(Empty::default()).await.unwrap();
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_ok()
    );

    rig.control.engine_stop(Empty::default()).await.unwrap();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_port_that_cannot_be_bound_is_a_fault_in_the_engine_state_until_it_binds() {
    let rig = Rig::new().await;
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    rig.write_config(&format!(
        "mixed-port: {port}\nbind-address: 127.0.0.1\nrules:\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    let mut watch = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    assert!(watch.snapshot.unwrap().faults.is_empty());

    rig.control.engine_start(Empty::default()).await.unwrap();
    let status = next(&mut watch.events).await;
    assert_eq!(status.state, EngineState::Running);
    let [fault] = status.faults.as_slice() else {
        panic!("{:?}", status.faults);
    };
    assert_eq!(fault.service, FaultService::Mixed);
    assert_eq!(fault.reason, FaultReason::AddressInUse);
    assert_eq!(fault.address, format!("127.0.0.1:{port}"));

    drop(taken);
    rig.control
        .config_patch(ConfigPatchParams {
            mixed_port: Some(port_to_bind_later()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(next(&mut watch.events).await.faults.is_empty());
    rig.control.engine_stop(Empty::default()).await.unwrap();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_state_names_the_profile_listener_that_cannot_be_bound() {
    let rig = Rig::new().await;
    let taken = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    rig.write_config(&format!(
        "listeners:\n  - {{name: busy, type: socks, listen: 127.0.0.1, port: {port}}}\nrules:\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let watch = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    let status = watch.snapshot.unwrap();
    assert_eq!(status.state, EngineState::Running);
    let [fault] = status.faults.as_slice() else {
        panic!("{:?}", status.faults);
    };
    let wire = serde_json::to_value(fault).unwrap();
    assert_eq!(wire["service"], "listener");
    assert_eq!(wire["name"], "busy");
    assert_eq!(wire["address"], format!("127.0.0.1:{port}"));
    assert_eq!(wire["reason"], "address_in_use");
    rig.control.engine_stop(Empty::default()).await.unwrap();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_state_stream_reports_each_step_the_core_takes() {
    let (control, _engine, _bus) = parts();
    let dir = tempfile::tempdir().unwrap();
    let mut watch = control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    assert_eq!(watch.snapshot.unwrap().state, EngineState::Created);

    control
        .core_init(CoreInitParams {
            home: dir.path().to_str().unwrap().into(),
            sdk_int: None,
        })
        .await
        .unwrap();
    assert_eq!(
        next(&mut watch.events).await.state,
        EngineState::Initialized
    );
    std::fs::write(dir.path().join("config.yaml"), "rules:\n  - MATCH,DIRECT\n").unwrap();
    control.config_apply(whole(dir.path())).await.unwrap();
    assert_eq!(next(&mut watch.events).await.state, EngineState::Configured);
    control.engine_start(Empty::default()).await.unwrap();
    assert_eq!(next(&mut watch.events).await.state, EngineState::Running);
    control.engine_stop(Empty::default()).await.unwrap();
    assert_eq!(next(&mut watch.events).await.state, EngineState::Configured);

    std::fs::write(
        dir.path().join("config.yaml"),
        "rules:\n  - NOPE,x,DIRECT\n",
    )
    .unwrap();
    assert!(control.config_apply(whole(dir.path())).await.is_err());
    control.shutdown().await;
    assert_eq!(next(&mut watch.events).await.state, EngineState::Created);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delay_test_names_its_url_and_a_watcher_that_asked_sees_it() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let url = "http://127.0.0.1:1/ui-key";
    let mut with_delays = rig
        .control
        .events_watch(EventsWatchParams {
            delays: true,
            ..EventsWatchParams::default()
        })
        .await
        .unwrap()
        .events;
    let mut without = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;

    let result = rig
        .control
        .delay_test(DelayTestParams {
            proxy: "DIRECT".into(),
            url: Some(url.into()),
            timeout: Some(1000),
            expected: None,
        })
        .await
        .unwrap();
    assert_eq!(result.url, url);

    eventually(&mut with_delays, |event| {
        matches!(event, CoreEvent::Delay { name, url: seen, .. } if name == "DIRECT" && seen == url)
    })
    .await;
    assert!(
        timeout(Duration::from_millis(200), without.next())
            .await
            .is_err(),
        "a watcher that did not ask for delays must not get them"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_does_not_wait_for_a_provider_download() {
    let rig = Rig::new().await;
    let stuck = hanging_server().await;
    rig.write_config(&format!(
        "proxy-providers:\n  slow:\n    type: http\n    url: http://127.0.0.1:{stuck}/sub\n    path: providers/slow.yaml\n\
         proxy-groups:\n  - {{name: G, type: select, use: [slow], proxies: [DIRECT]}}\n\
         rules:\n  - MATCH,G\n"
    ));
    let mut events = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;

    timeout(Duration::from_secs(5), rig.apply())
        .await
        .expect("the apply waited for the provider")
        .unwrap();

    assert!(matches!(
        next(&mut events).await,
        CoreEvent::ResourceUpdate { ref name, phase: ResourcePhase::Updating, .. } if name == "slow"
    ));
    assert!(
        timeout(Duration::from_millis(200), events.next())
            .await
            .is_err(),
        "the download has no outcome yet"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxy_groups_have_the_order_the_shape_and_the_literal_names_dart_reads() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("p.yaml"),
        "proxies:\n  - {name: from-provider, type: socks5, server: 192.0.2.30, port: 1080}\n",
    )
    .unwrap();
    rig.write_config(
        "proxies:\n\
         \x20 - {name: ss, type: ss, server: 192.0.2.1, port: 1, cipher: aes-128-gcm, password: p}\n\
         \x20 - {name: vm, type: vmess, server: 192.0.2.2, port: 1, uuid: 6a4f3bc1-2c44-4a43-a5a3-3f1a2b0e6a11, alterId: 0, cipher: auto}\n\
         \x20 - {name: so, type: socks5, server: 192.0.2.8, port: 1}\n\
         proxy-providers:\n  prov:\n    type: file\n    path: p.yaml\n\
         proxy-groups:\n\
         \x20 - {name: S, type: select, proxies: [ss, DIRECT]}\n\
         \x20 - {name: U, type: url-test, proxies: [ss, vm]}\n\
         \x20 - {name: F, type: fallback, proxies: [ss, vm]}\n\
         \x20 - {name: L, type: load-balance, proxies: [ss, vm]}\n\
         \x20 - {name: P, type: select, use: [prov]}\n\
         rules:\n  - MATCH,S\n",
    );
    let mut events = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;
    rig.apply().await.unwrap();
    eventually(&mut events, |event| loaded(event, "prov")).await;

    let groups = rig.groups().await;

    assert_eq!(groups.order, ["GLOBAL", "S", "U", "F", "L", "P"]);
    let kind_of = |name: &str| {
        groups
            .groups
            .iter()
            .map(|group| (&group.name, &group.kind))
            .chain(groups.nodes.iter().map(|node| (&node.name, &node.kind)))
            .find(|(candidate, _)| candidate.as_str() == name)
            .map(|(_, kind)| kind.as_str().to_string())
    };
    for (name, kind) in [
        ("DIRECT", "Direct"),
        ("REJECT", "Reject"),
        ("COMPATIBLE", "Compatible"),
        ("PASS", "Pass"),
        ("ss", "Shadowsocks"),
        ("vm", "Vmess"),
        ("so", "Socks5"),
        ("S", "Selector"),
        ("U", "URLTest"),
        ("F", "Fallback"),
        ("L", "LoadBalance"),
    ] {
        assert_eq!(kind_of(name).as_deref(), Some(kind), "{name}");
    }
    let provided = groups
        .nodes
        .iter()
        .find(|node| node.name == "from-provider")
        .unwrap();
    assert_eq!(provided.provider.as_deref(), Some("prov"));
    let find = |name: &str| {
        groups
            .groups
            .iter()
            .find(|group| group.name == name)
            .unwrap()
    };
    assert!(find("GLOBAL").hidden);
    assert!(!find("S").hidden);
    assert!(find("L").now.is_none());
    assert!(find("S").now.is_some());
    rig.finish().await;
}

async fn subscription_server(body: &'static str) -> u16 {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nSubscription-Userinfo: upload=1; download=2; total=3; expire=4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_has_the_subscription_numbers_and_an_update_time_in_milliseconds() {
    let port = subscription_server(
        "proxies:\n  - {name: one, type: socks5, server: 192.0.2.1, port: 1}\n",
    )
    .await;
    let rig = Rig::new().await;
    rig.write_config(&format!(
        "proxy-providers:\n  sub:\n    type: http\n    url: http://127.0.0.1:{port}/s\n    path: providers/sub.yaml\n\
         proxy-groups:\n  - {{name: G, type: select, use: [sub]}}\nrules:\n  - MATCH,G\n"
    ));
    let mut events = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;
    rig.apply().await.unwrap();
    eventually(&mut events, |event| loaded(event, "sub")).await;

    let list = rig.control.provider_list(Empty {}).await.unwrap();

    let provider = &list.providers[0];
    assert_eq!(provider.name, "sub");
    assert_eq!(provider.kind, ProviderKind::Proxy);
    let info = provider.subscription_info.as_ref().unwrap();
    assert_eq!(
        (info.upload, info.download, info.total, info.expire),
        (1, 2, 3, 4)
    );
    let updated = provider
        .updated_at
        .expect("a loaded provider has an update time");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    assert!((now - updated).abs() < 60_000, "{updated} vs {now}");
    let one = rig
        .control
        .provider_get(ProviderNameParams { name: "sub".into() })
        .await
        .unwrap();
    assert_eq!(one.count, 1);
    let missing = rig
        .control
        .provider_get(ProviderNameParams {
            name: "nope".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(missing.data, ErrorData::NotFound { .. }));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pick_moves_the_route_and_the_watchers_hear_about_it_only_while_they_watch() {
    let rig = Rig::new().await;
    rig.write_config(
        "proxies:\n  - {name: a, type: socks5, server: 127.0.0.1, port: 1}\n\
         proxy-groups:\n  - {name: G, type: select, proxies: [DIRECT, a]}\n\
         rules:\n  - MATCH,G\n",
    );
    rig.apply().await.unwrap();
    let mut route = rig
        .control
        .route_watch(RouteWatchParams::default())
        .await
        .unwrap();
    let before = route.snapshot.clone().unwrap();
    let mut proxies = rig
        .control
        .proxy_watch(ProxyWatchParams::default())
        .await
        .unwrap();
    assert_eq!(
        rig.bus.topic_counts()[2],
        2,
        "two subscribers on the route topic"
    );

    rig.control
        .proxy_select(ProxySelectParams {
            group: "G".into(),
            proxy: "a".into(),
        })
        .await
        .unwrap();

    let moved = next(&mut route.events).await;
    assert_eq!(moved.epoch, before.epoch);
    assert!(moved.version > before.version);
    let delta = next(&mut proxies.events).await;
    assert_eq!(delta.groups.len(), 1, "only the group that changed is sent");
    assert_eq!(delta.groups[0].name, "G");
    assert_eq!(delta.groups[0].now.as_deref(), Some("a"));
    assert!(delta.nodes.is_empty() && delta.removed.is_empty() && delta.order.is_none());

    drop(route);
    drop(proxies);
    assert_eq!(rig.bus.topic_counts()[2], 0);
    assert_eq!(rig.bus.subscribers(), 0);
    rig.finish().await;
}

async fn group_names_a_new_watch_lists(rig: &Rig) -> Vec<String> {
    let watch = rig
        .control
        .proxy_watch(ProxyWatchParams::default())
        .await
        .unwrap();
    let listing = watch.snapshot.as_ref().unwrap();
    listing
        .groups
        .iter()
        .map(|group| group.name.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_proxy_watch_opened_once_an_apply_answers_lists_what_the_apply_left_running() {
    let rig = Rig::new().await;
    for name in ["first", "second"] {
        rig.write_config(&format!(
            "proxy-groups:\n  - {{name: {name}, type: select, proxies: [DIRECT]}}\n\
             rules:\n  - MATCH,{name}\n"
        ));
        rig.apply().await.unwrap();

        let listed = group_names_a_new_watch_lists(&rig).await;
        assert!(listed.iter().any(|group| group == name), "{listed:?}");
    }

    rig.write_config("rules:\n  - NOT-A-RULE,x,DIRECT\n");
    let error = rig.apply().await.unwrap_err();

    assert!(rejected(&error), "{error:?}");
    assert_eq!(group_names_a_new_watch_lists(&rig).await, ["GLOBAL"]);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_apply_hands_the_host_settings_to_a_core_nobody_patched() {
    let rig = Rig::new().await;
    let mixed = port_to_bind_later();
    let target = hanging_server().await;
    rig.write_config(&format!(
        "mixed-port: {mixed}\nauthentication:\n  - user:pass\nrules:\n  - MATCH,DIRECT\n"
    ));
    let controller = format!("127.0.0.1:{}", port_to_bind_later());
    rig.apply_with(ApplySetup {
        host: Some(HostSettings {
            external_controller: Some(controller.clone()),
            secret: Some("s3cret".into()),
            host_credential: Some("host:key".into()),
            ..HostSettings::default()
        }),
        ..ApplySetup::default()
    })
    .await
    .unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();

    let settings = rig.control.external_controller().borrow().clone();
    assert_eq!(
        (settings.address.as_str(), settings.secret.as_str()),
        (controller.as_str(), "s3cret")
    );
    let (own, guess) = ("Basic aG9zdDprZXk=", "Basic aG9zdDpndWVzcw==");
    assert!(
        connect_as(mixed, target, own)
            .await
            .starts_with("HTTP/1.1 200")
    );

    let profile = rig.home.join("profile.yaml");
    std::fs::write(
        &profile,
        format!("mixed-port: {mixed}\nrules: not a list\n"),
    )
    .unwrap();
    let setup = ApplySetup {
        host: Some(HostSettings {
            external_controller: Some(format!("127.0.0.1:{}", port_to_bind_later())),
            secret: Some("guessed".into()),
            host_credential: Some("host:guess".into()),
            ..HostSettings::default()
        }),
        ..ApplySetup::default()
    };
    let fell_back = rig
        .control
        .config_apply(ConfigApplyParams {
            source: ApplySource::Whole {
                path: profile.to_str().unwrap().to_string(),
                setup,
            },
        })
        .await;
    assert!(fell_back.is_err(), "the profile does not load");

    rig.apply().await.unwrap();
    assert_eq!(
        rig.control.external_controller().borrow().address,
        controller,
        "an apply without host settings keeps them"
    );
    assert_eq!(rig.control.external_controller().borrow().secret, "s3cret");
    assert!(
        connect_as(mixed, target, own)
            .await
            .starts_with("HTTP/1.1 200")
    );
    assert!(
        !connect_as(mixed, target, guess)
            .await
            .starts_with("HTTP/1.1 200")
    );
    rig.finish().await;
}

async fn connect_as(proxy: u16, target: u16, authorization: &str) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    stream
        .write_all(
            format!(
                "CONNECT 127.0.0.1:{target} HTTP/1.1\r\nHost: 127.0.0.1:{target}\r\n\
                 Proxy-Authorization: {authorization}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).await.is_ok() {
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_patch_that_moves_the_mode_moves_the_route_stamp() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let mut route = rig
        .control
        .route_watch(RouteWatchParams::default())
        .await
        .unwrap();
    let before = route.snapshot.clone().unwrap();

    rig.control
        .config_patch(ConfigPatchParams {
            mode: Some(TunnelMode::Global),
            ..ConfigPatchParams::default()
        })
        .await
        .unwrap();

    let moved = next(&mut route.events).await;
    assert!(moved.version > before.version);
    rig.finish().await;
}

#[tokio::test]
async fn a_patch_whose_request_goes_away_still_takes_its_controller_settings() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let before = rig.control.config_general(Empty::default()).await.unwrap();
    let mut settings = rig.control.external_controller();
    settings.borrow_and_update();

    let address = format!("127.0.0.1:{}", port_to_bind_later());
    let mut request = Box::pin(rig.control.config_patch(ConfigPatchParams {
        mode: Some(TunnelMode::Global),
        external_controller: Some(address.clone()),
        secret: Some("s3cret".into()),
        external_controller_cors: Some(ControllerCorsPatch {
            allow_origins: Some(vec!["https://a.test".into()]),
            allow_private_network: Some(false),
        }),
        ..ConfigPatchParams::default()
    }));
    // On one thread the commit this poll hands over has not run when the request goes away.
    let first_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(request.as_mut(), cx))
    })
    .await;
    assert!(first_poll.is_pending());
    drop(request);
    assert!(!settings.has_changed().unwrap());

    timeout(PATIENCE, settings.changed())
        .await
        .expect("the settings went with the request")
        .unwrap();
    let taken = settings.borrow().clone();
    assert_eq!(taken.address, address);
    assert_eq!(taken.secret, "s3cret");
    assert_eq!(taken.cors.allow_origins, ["https://a.test"]);
    assert!(!taken.cors.allow_private_network);
    let after = rig.control.config_general(Empty::default()).await.unwrap();
    assert_eq!(after.mode, TunnelMode::Global);
    assert_eq!(after.seq, before.seq + 1);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_log_gate_follows_the_log_subscriptions() {
    let rig = Rig::new().await;
    let subscriber = tracing_subscriber::registry().with(LogBridge::new(
        rig.bus.gate().clone(),
        rig.bus.clone(),
        false,
    ));
    let _guard = tracing::subscriber::set_default(subscriber);

    tracing::info!("nobody listens");
    let mut first = rig
        .control
        .log_watch(LogWatchParams::default())
        .await
        .unwrap()
        .events;
    let mut loud = rig
        .control
        .log_watch(LogWatchParams {
            level: Some(LogLevel::Error),
            ..LogWatchParams::default()
        })
        .await
        .unwrap()
        .events;
    tracing::info!("heard");
    tracing::error!("heard loudly");

    let entry = next(&mut first).await;
    assert_eq!(
        (entry.level, entry.text.as_str()),
        (LogLevel::Info, "heard")
    );
    assert_eq!(next(&mut first).await.text, "heard loudly");
    assert_eq!(next(&mut loud).await.text, "heard loudly");

    drop(first);
    tracing::error!("one is left");
    assert_eq!(next(&mut loud).await.text, "one is left");
    drop(loud);
    assert_eq!(rig.bus.subscribers(), 0);
    tracing::error!("none is left");
    let mut late = rig
        .control
        .log_watch(LogWatchParams::default())
        .await
        .unwrap()
        .events;
    assert!(
        timeout(Duration::from_millis(100), late.next())
            .await
            .is_err(),
        "an entry written while nobody watched must not turn up later"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_watch_stops_at_the_profiles_level_unless_it_ignores_it() {
    let rig = Rig::new().await;
    rig.write_config("log-level: warning\n");
    rig.apply().await.unwrap();
    let subscriber = tracing_subscriber::registry().with(LogBridge::new(
        rig.bus.gate().clone(),
        rig.bus.clone(),
        false,
    ));
    let _guard = tracing::subscriber::set_default(subscriber);
    let watch = |level, ignore_log_level| {
        rig.control.log_watch(LogWatchParams {
            level: Some(level),
            ignore_log_level,
            ..LogWatchParams::default()
        })
    };
    let mut capped = watch(LogLevel::Debug, false).await.unwrap().events;
    let mut ignoring = watch(LogLevel::Info, true).await.unwrap().events;

    tracing::debug!("below both");
    tracing::info!("below the profile");
    tracing::warn!("at the profile");
    assert_eq!(next(&mut ignoring).await.text, "below the profile");
    assert_eq!(next(&mut ignoring).await.text, "at the profile");
    assert_eq!(next(&mut capped).await.text, "at the profile");

    drop(ignoring);
    tracing::info!("below the profile again");
    tracing::error!("above the profile");
    assert_eq!(next(&mut capped).await.text, "above the profile");
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_traffic_stream_ticks_on_its_interval_and_totals_start_at_the_snapshot() {
    let rig = Rig::new().await;
    let mut traffic = rig
        .control
        .traffic_watch(TrafficWatchParams {
            interval_ms: Some(100),
            ..TrafficWatchParams::default()
        })
        .await
        .unwrap();
    assert_eq!(traffic.snapshot.unwrap().total_up, 0);

    let started = std::time::Instant::now();
    next(&mut traffic.events).await;
    next(&mut traffic.events).await;
    let elapsed = started.elapsed();

    assert!(elapsed >= Duration::from_millis(180), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changes_only_traffic_stream_is_quiet_when_idle_and_sends_the_return_to_zero() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;
    let mut stream = through_the_proxy(proxy, target_port).await;
    let quiet = Duration::from_millis(450);

    let mut traffic = rig
        .control
        .traffic_watch(TrafficWatchParams {
            interval_ms: Some(100),
            changes_only: true,
            ..TrafficWatchParams::default()
        })
        .await
        .unwrap();
    let snapshot = traffic.snapshot.take().unwrap();
    assert!(
        timeout(quiet, traffic.events.next()).await.is_err(),
        "nothing moved, so nothing is sent"
    );

    stream.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    stream.read_exact(&mut echoed).await.unwrap();
    let moving = eventually(&mut traffic.events, |sample| sample.up > 0).await;
    assert!(moving.total_up > snapshot.total_up, "{moving:?}");
    let stopped = eventually(&mut traffic.events, |sample| {
        sample.up == 0 && sample.down == 0
    })
    .await;
    assert!(stopped.total_up >= moving.total_up, "{stopped:?}");
    assert!(
        timeout(quiet, traffic.events.next()).await.is_err(),
        "a rate of zero is sent once"
    );
    rig.finish().await;
}

async fn echo_target() -> u16 {
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = target.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = target.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 256];
                while let Ok(count) = stream.read(&mut buffer).await {
                    if count == 0 || stream.write_all(&buffer[..count]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

async fn through_the_proxy(proxy: u16, target: u16) -> TcpStream {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    stream
        .write_all(
            format!("CONNECT 127.0.0.1:{target} HTTP/1.1\r\nHost: 127.0.0.1:{target}\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).await.unwrap();
        head.push(byte[0]);
    }
    assert!(
        head.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    stream
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_arrive_as_a_snapshot_then_opens_counters_and_closes() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;

    let mut first = through_the_proxy(proxy, target_port).await;
    for _ in 0..100 {
        if rig.engine.connection_count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();
    let snapshot = watch.snapshot.take().unwrap();
    assert_eq!(snapshot.connections.len(), 1, "{snapshot:?}");
    let known = &snapshot.connections[0];
    assert_eq!(known.destination_port, target_port);
    assert_eq!(known.network, Network::Tcp);
    assert_eq!(known.chains.first().map(String::as_str), Some("DIRECT"));

    let mut second = through_the_proxy(proxy, target_port).await;
    let opened = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    assert_eq!(opened.opened.len(), 1);
    assert_ne!(
        opened.opened[0].id, known.id,
        "the snapshot's connection is not repeated"
    );
    assert!(opened.opened[0].id > known.id, "ids count up");

    second.write_all(b"ping").await.unwrap();
    let mut echoed = [0u8; 4];
    second.read_exact(&mut echoed).await.unwrap();
    let counted = eventually(&mut watch.events, |delta| {
        delta
            .counters
            .iter()
            .any(|counter| counter.id == opened.opened[0].id && counter.upload >= 4)
    })
    .await;
    assert!(
        counted
            .counters
            .iter()
            .all(|counter| counter.upload > 0 || counter.download > 0)
    );

    first.shutdown().await.unwrap();
    drop(first);
    let closed = eventually(&mut watch.events, |delta| delta.closed.contains(&known.id)).await;
    assert!(!closed.closed.contains(&opened.opened[0].id));

    rig.control
        .connection_close(ConnectionCloseParams {
            ids: Some(vec![opened.opened[0].id]),
            all: false,
        })
        .await
        .unwrap();
    eventually(&mut watch.events, |delta| {
        delta.closed.contains(&opened.opened[0].id)
    })
    .await;
    let err = rig
        .control
        .connection_close(ConnectionCloseParams {
            ids: None,
            all: false,
        })
        .await
        .unwrap_err();
    assert_eq!(err.message, "name ids or set all");
    drop(watch);
    assert_eq!(rig.bus.subscribers(), 0);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_interface_update_closes_even_flows_reopened_after_the_previous_reset() {
    async fn echo(streams: &mut [TcpStream]) {
        for stream in streams {
            stream.write_all(b"ok").await.unwrap();
            let mut reply = [0; 2];
            stream.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"ok");
        }
    }

    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target = echo_target().await;
    let update = |params| {
        rig.control
            .network_update(serde_json::from_value(params).unwrap())
    };

    timeout(PATIENCE, async {
        for dns in ["192.0.2.54:53", "192.0.2.53:53"] {
            let mut streams = [
                through_the_proxy(proxy, target).await,
                through_the_proxy(proxy, target).await,
            ];
            echo(&mut streams).await;
            let live = rig.engine.connections();
            assert_eq!(live.len(), 2);
            update(json!({ "dnsServers": [dns] })).await.unwrap();
            echo(&mut streams).await;
            assert!(live.iter().all(|record| !record.is_closed()));

            update(json!({ "interfaceChanged": true })).await.unwrap();
            assert!(live.iter().all(|record| record.is_closed()));
            for stream in &mut streams {
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
            }
            assert!(rig.engine.is_running());
        }
    })
    .await
    .unwrap();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_close_preserves_empty_unknown_duplicate_and_all_precedence() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let s1 = through_the_proxy(proxy, target_port).await;
    let id1 = eventually(&mut watch.events, |delta| !delta.opened.is_empty())
        .await
        .opened[0]
        .id;
    let s2 = through_the_proxy(proxy, target_port).await;
    let id2 = eventually(&mut watch.events, |delta| !delta.opened.is_empty())
        .await
        .opened[0]
        .id;
    let s3 = through_the_proxy(proxy, target_port).await;
    let id3 = eventually(&mut watch.events, |delta| !delta.opened.is_empty())
        .await
        .opened[0]
        .id;

    rig.control
        .connection_close(ConnectionCloseParams {
            ids: Some(Vec::new()),
            all: false,
        })
        .await
        .unwrap();
    rig.control
        .connection_close(ConnectionCloseParams {
            ids: Some(vec![u64::MAX]),
            all: false,
        })
        .await
        .unwrap();
    assert_eq!(rig.engine.connection_count(), 3);

    rig.control
        .connection_close(ConnectionCloseParams {
            ids: Some(vec![id1, id1, u64::MAX]),
            all: false,
        })
        .await
        .unwrap();
    let closed1 = eventually(&mut watch.events, |delta| delta.closed.contains(&id1)).await;
    assert_eq!(
        closed1
            .ended
            .iter()
            .find(|end| end.id == id1)
            .map(|end| end.reason),
        Some(ConnectionEndReason::Core)
    );
    assert_eq!(rig.engine.connection_count(), 2);

    rig.control
        .connection_close(ConnectionCloseParams {
            ids: Some(vec![u64::MAX]),
            all: true,
        })
        .await
        .unwrap();
    let mut remaining = std::collections::HashSet::from([id2, id3]);
    while !remaining.is_empty() {
        let delta = eventually(&mut watch.events, |delta| !delta.closed.is_empty()).await;
        for id in delta.closed {
            remaining.remove(&id);
        }
    }
    assert_eq!(rig.engine.connection_count(), 0);

    drop((s1, s2, s3, watch));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_connection_brings_its_final_totals_to_a_watch_without_counters() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams {
            counters: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut stream = through_the_proxy(proxy, target_port).await;
    let opened = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    let id = opened.opened[0].id;
    stream.write_all(b"ping-pong").await.unwrap();
    let mut echoed = [0u8; 9];
    stream.read_exact(&mut echoed).await.unwrap();
    stream.shutdown().await.unwrap();
    drop(stream);

    let closed = eventually(&mut watch.events, |delta| delta.closed.contains(&id)).await;
    let totals = closed
        .counters
        .iter()
        .find(|counter| counter.id == id)
        .expect("a close comes with its totals");
    assert_eq!(
        (totals.upload, totals.download),
        (9, 9),
        "the tunnelled bytes, the CONNECT exchange left out"
    );
    assert!(
        closed
            .counters
            .iter()
            .all(|counter| closed.closed.contains(&counter.id)),
        "without counters only closes carry totals: {closed:?}"
    );
    drop(watch);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mixed_counter_and_non_counter_watchers_preserve_periodic_and_final_totals() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;

    let mut plain = rig
        .control
        .connection_watch(ConnectionWatchParams {
            counters: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    let _log = rig
        .control
        .log_watch(LogWatchParams::default())
        .await
        .unwrap();
    assert!(!concord_common::EventSink::wants_connection_counters(
        rig.bus.as_ref()
    ));

    let mut stream = through_the_proxy(proxy, target_port).await;
    let opened = eventually(&mut plain.events, |delta| !delta.opened.is_empty()).await;
    let id = opened.opened[0].id;
    let mut echoed = [0u8; 4];
    stream.write_all(b"ping").await.unwrap();
    stream.read_exact(&mut echoed).await.unwrap();
    timeout(PATIENCE, async {
        loop {
            let ready = rig
                .control
                .connection_records()
                .iter()
                .map(|record| concord_api::connection_info(record))
                .any(|conn| conn.id == id && (conn.upload, conn.download) == (4, 4));
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("connection did not record initial traffic");

    let mut counted = rig
        .control
        .connection_watch(ConnectionWatchParams {
            counters: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(concord_common::EventSink::wants_connection_counters(
        rig.bus.as_ref()
    ));
    let snapshot = counted.snapshot.take().unwrap();
    let seen = snapshot
        .connections
        .iter()
        .find(|conn| conn.id == id)
        .expect("late counter watcher sees initial totals in snapshot");
    assert_eq!((seen.upload, seen.download), (4, 4));

    stream.write_all(b"pong").await.unwrap();
    stream.read_exact(&mut echoed).await.unwrap();
    eventually(&mut counted.events, |delta| {
        delta
            .counters
            .iter()
            .any(|counter| counter.id == id && (counter.upload, counter.download) == (8, 8))
    })
    .await;

    drop(counted);
    assert!(!concord_common::EventSink::wants_connection_counters(
        rig.bus.as_ref()
    ));
    stream.write_all(b"last").await.unwrap();
    stream.read_exact(&mut echoed).await.unwrap();
    stream.shutdown().await.unwrap();
    drop(stream);

    let closed = eventually(&mut plain.events, |delta| delta.closed.contains(&id)).await;
    let totals = closed
        .counters
        .iter()
        .find(|counter| counter.id == id)
        .expect("non-counter watcher still receives final totals on close");
    assert_eq!((totals.upload, totals.download), (12, 12));
    assert!(closed.ended.iter().any(|end| end.id == id));

    drop((plain, _log));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watch_with_counters_hears_none_for_a_connection_after_its_close() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let target_port = echo_target().await;
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let mut stream = through_the_proxy(proxy, target_port).await;
    let opened = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    let id = opened.opened[0].id;
    let mut echoed = [0u8; 9];
    stream.write_all(b"ping-pong").await.unwrap();
    stream.read_exact(&mut echoed).await.unwrap();
    let counted = |delta: &ConnectionDelta, totals: (u64, u64)| {
        delta
            .counters
            .iter()
            .any(|counter| counter.id == id && (counter.upload, counter.download) == totals)
    };
    eventually(&mut watch.events, |delta| counted(delta, (9, 9))).await;
    stream.write_all(b"more").await.unwrap();
    stream.read_exact(&mut echoed[..4]).await.unwrap();
    stream.shutdown().await.unwrap();
    drop(stream);

    let closed = eventually(&mut watch.events, |delta| delta.closed.contains(&id)).await;
    assert!(counted(&closed, (13, 13)), "{closed:?}");
    let after = timeout(Duration::from_millis(2500), async {
        loop {
            let delta = next(&mut watch.events).await;
            if delta.counters.iter().any(|counter| counter.id == id) {
                return delta;
            }
        }
    })
    .await;
    assert!(after.is_err(), "counters after the close: {after:?}");
    drop(watch);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_dial_is_watched_as_a_connection_that_opens_and_closes_with_why() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let nobody = free_port();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    stream
        .write_all(format!("CONNECT 127.0.0.1:{nobody} HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    let failed = &delta.opened[0];
    assert_eq!(failed.destination_port, nobody);
    assert_eq!(failed.chains, ["DIRECT"]);
    let failure = failed.failure.as_ref().expect("a failed dial says why");
    assert_eq!(failure.kind, ConnectionFailureKind::Refused, "{failure:?}");
    assert!(!failure.message.is_empty());
    assert_eq!(
        delta.closed,
        [failed.id],
        "it closes in the delta it opens in"
    );
    let totals = delta
        .counters
        .iter()
        .find(|counter| counter.id == failed.id);
    assert_eq!(
        totals.map(|counter| (counter.upload, counter.download)),
        Some((0, 0))
    );

    let later = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();
    assert!(
        later.snapshot.as_ref().unwrap().connections.is_empty(),
        "a failed dial is never listed as open"
    );
    drop((watch, later, stream));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closed_connection_says_which_side_ended_it_or_that_the_core_did() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = server.local_addr().unwrap().port();

    for expected in [
        ConnectionEndReason::Local,
        ConnectionEndReason::Remote,
        ConnectionEndReason::Core,
    ] {
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        client
            .write_all(format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = [0u8; 39];
        client.read_exact(&mut answer).await.unwrap();
        let (mut far, _) = server.accept().await.unwrap();
        let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
        let id = delta.opened[0].id;
        match expected {
            ConnectionEndReason::Local => {
                client.shutdown().await.unwrap();
                let mut rest = Vec::new();
                far.read_to_end(&mut rest).await.unwrap();
                drop(far);
            }
            ConnectionEndReason::Remote => {
                far.shutdown().await.unwrap();
                let mut rest = Vec::new();
                client.read_to_end(&mut rest).await.unwrap();
                client.shutdown().await.unwrap();
            }
            _ => {
                rig.control
                    .connection_close(ConnectionCloseParams {
                        ids: Some(vec![id]),
                        all: false,
                    })
                    .await
                    .unwrap();
            }
        }
        let closed = eventually(&mut watch.events, |delta| delta.closed.contains(&id)).await;
        let end = closed.ended.iter().find(|end| end.id == id).unwrap();
        assert_eq!(end.reason, expected);
        assert!(end.ended_at >= delta.opened[0].start);
        drop(client);
    }
    drop(watch);
    rig.finish().await;
}

/// `mapped.test` gets 198.51.100.7, any other A query 127.0.0.1, any other type nothing.
async fn answer_names(socket: UdpSocket) {
    let mut buf = [0u8; 512];
    while let Ok((len, from)) = socket.recv_from(&mut buf).await {
        if let Some(reply) = answer(&buf[..len]) {
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

fn answer(query: &[u8]) -> Option<Vec<u8>> {
    let len = query.len();
    let mut name = Vec::new();
    let mut end = 12;
    while end < len && query[end] != 0 {
        let label = usize::from(query[end]);
        name.push(
            String::from_utf8_lossy(&query[end + 1..(end + 1 + label).min(len)]).into_owned(),
        );
        end += 1 + label;
    }
    let question = query.get(12..end + 5)?;
    let is_a = question[question.len() - 4..question.len() - 2] == [0, 1];
    let address = if name.join(".") == "mapped.test" {
        [198, 51, 100, 7]
    } else {
        [127, 0, 0, 1]
    };
    let mut reply = query[..2].to_vec();
    reply.extend_from_slice(&[0x81, 0x80, 0, 1, 0, u8::from(is_a), 0, 0, 0, 0]);
    reply.extend_from_slice(question);
    if is_a {
        reply.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        reply.extend_from_slice(&address);
    }
    Some(reply)
}

/// A DNS-over-HTTP upstream that answers the first request on each connection and then keeps the
/// connection open without answering, as a server on a network the device has left does.
async fn doh_answering_once_per_connection() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let connections = Arc::new(AtomicUsize::new(0));
    let counter = connections.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    if stream.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head);
                let encoded = head
                    .split_whitespace()
                    .nth(1)
                    .and_then(|target| target.split("dns=").nth(1))
                    .unwrap_or_default();
                let query = URL_SAFE_NO_PAD.decode(encoded).unwrap();
                let reply = answer(&query).unwrap();
                let mut response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
                    reply.len()
                )
                .into_bytes();
                response.extend_from_slice(&reply);
                stream.write_all(&response).await.unwrap();
                let mut rest = [0u8; 512];
                while matches!(stream.read(&mut rest).await, Ok(read) if read > 0) {}
            });
        }
    });
    (port, connections)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_network_update_drops_the_dns_connections_of_the_old_network() {
    let rig = Rig::new().await;
    let (port, connections) = doh_answering_once_per_connection().await;
    rig.write_config(&format!(
        "dns:\n  enable: true\n  nameserver:\n    - http://127.0.0.1:{port}/dns-query\n"
    ));
    rig.apply().await.unwrap();
    let query = |name: &str| DnsQueryParams {
        name: name.to_string(),
        qtype: None,
    };
    rig.control.dns_query(query("before.test")).await.unwrap();
    for (round, interface_changed) in [false, true].into_iter().enumerate() {
        rig.control
            .network_update(NetworkUpdateParams {
                dns_servers: None,
                interface_changed,
            })
            .await
            .unwrap();
        let answered = rig
            .control
            .dns_query(query(&format!("after{round}.test")))
            .await;
        assert!(
            answered.is_ok(),
            "interface_changed {interface_changed}: {answered:?}"
        );
    }
    assert_eq!(connections.load(Ordering::SeqCst), 3);
    rig.finish().await;
}

fn a_query(name: &str) -> Vec<u8> {
    let mut query = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(u8::try_from(label.len()).unwrap());
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0, 0, 1, 0, 1]);
    query
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lookup {
    None,
    ByRules,
    ByDial,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_says_when_each_step_of_setting_it_up_happened() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let dns = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let dns_port = dns.local_addr().unwrap().port();
    let answering = tokio::spawn(answer_names(dns));
    rig.write_config(&format!(
        "mixed-port: {proxy}\ndns:\n  enable: true\n  enhanced-mode: redir-host\n  nameserver:\n    - 127.0.0.1:{dns_port}\nrules:\n  - DOMAIN,dial.test,DIRECT\n  - IP-CIDR,192.0.2.0/24,REJECT\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let mut held = Vec::new();
    for (target, lookup) in [
        ("127.0.0.1", Lookup::None),
        ("dial.test", Lookup::ByDial),
        ("rules.test", Lookup::ByRules),
    ] {
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        client
            .write_all(format!("CONNECT {target}:{port} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut answer = [0u8; 39];
        client.read_exact(&mut answer).await.unwrap();
        let (far, _) = server.accept().await.unwrap();
        let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
        let conn = &delta.opened[0];
        let timing = conn
            .timing
            .clone()
            .expect("a connection the core accepted is timed");
        assert!(timing.accepted <= conn.start, "{target}: {timing:?}");
        assert_eq!(
            (timing.tls, timing.target_tls, timing.decrypted),
            (None, None, None),
            "{target}: DIRECT has no TLS of its own"
        );
        let order = match lookup {
            Lookup::None => {
                assert_eq!(timing.dns_start, None, "{target}: {timing:?}");
                vec![
                    timing.routed,
                    timing.dial_start,
                    timing.connected,
                    timing.dial_end,
                ]
            }
            Lookup::ByRules => vec![
                timing.dns_start,
                timing.dns_end,
                timing.routed,
                timing.dial_start,
                timing.connected,
                timing.dial_end,
            ],
            Lookup::ByDial => vec![
                timing.routed,
                timing.dial_start,
                timing.dns_start,
                timing.dns_end,
                timing.connected,
                timing.dial_end,
            ],
        };
        assert!(order.iter().all(Option::is_some), "{target}: {timing:?}");
        assert!(order.is_sorted(), "{target}: {timing:?}");
        held.push((client, far));
    }
    drop((watch, held));
    answering.abort();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_names_the_dns_queries_that_gave_out_its_address() {
    let rig = Rig::new().await;
    let (proxy, listen) = (port_to_bind_later(), port_to_bind_later());
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = server.local_addr().unwrap().port();
    let dns = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let dns_port = dns.local_addr().unwrap().port();
    let answering = tokio::spawn(answer_names(dns));
    rig.write_config(&format!(
        "mixed-port: {proxy}\ndns:\n  enable: true\n  listen: 127.0.0.1:{listen}\n  enhanced-mode: redir-host\n  nameserver:\n    - 127.0.0.1:{dns_port}\nrules:\n  - DOMAIN,dial.test,DIRECT\n  - IP-CIDR,198.51.100.0/24,REJECT\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut queries = rig
        .control
        .dns_watch(DnsWatchParams::default())
        .await
        .unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client
        .send_to(&a_query("mapped.test"), (Ipv4Addr::LOCALHOST, listen))
        .await
        .unwrap();
    let mut reply = [0u8; 512];
    timeout(Duration::from_secs(5), client.recv_from(&mut reply))
        .await
        .unwrap()
        .unwrap();

    let mut seen: Vec<DnsEntry> = Vec::new();
    let mut held = Vec::new();
    for (target, asked) in [
        ("rules.test", "rules.test"),
        ("dial.test", "dial.test"),
        ("198.51.100.7", "mapped.test"),
        ("127.0.0.1", ""),
    ] {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        stream
            .write_all(format!("CONNECT {target}:{port} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
        while !asked.is_empty() && !seen.iter().any(|entry| entry.domain == asked) {
            seen.push(next(&mut queries.events).await);
        }
        let mut named = delta.opened[0].dns_queries.clone();
        named.sort_unstable();
        see_queries(&mut queries.events, &mut seen, &named).await;
        let mut ids: Vec<u64> = seen
            .iter()
            .filter(|entry| entry.domain == asked)
            .map(|entry| entry.id)
            .collect();
        // Concurrent queries can be published out of id order.
        ids.sort_unstable();
        assert!(ids.iter().all(|id| *id > 0), "{seen:?}");
        assert_eq!(named, ids, "{target}: {seen:?}");
        held.push(stream);
    }
    let initiators = |domain: &str| {
        seen.iter()
            .filter(|entry| entry.domain == domain)
            .map(|entry| entry.initiator.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        initiators("mapped.test"),
        ["app"],
        "a client's query to listen"
    );
    assert!(initiators("rules.test").contains(&"rule"), "{seen:?}");
    drop((watch, held));
    answering.abort();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_udp_flow_names_the_dns_queries_its_direct_dial_made() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    let target = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = target.local_addr().unwrap().port();
    let dns = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let dns_port = dns.local_addr().unwrap().port();
    let answering = tokio::spawn(answer_names(dns));
    rig.write_config(&format!(
        "mixed-port: {proxy}\ndns:\n  enable: true\n  nameserver:\n    - 127.0.0.1:{dns_port}\nrules:\n  - DOMAIN,udp.test,DIRECT\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut queries = rig
        .control
        .dns_watch(DnsWatchParams::default())
        .await
        .unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let mut control = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    control.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    control.read_exact(&mut method).await.unwrap();
    control
        .write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
    let mut reply = [0u8; 10];
    control.read_exact(&mut reply).await.unwrap();
    let relay = (
        Ipv4Addr::new(reply[4], reply[5], reply[6], reply[7]),
        u16::from_be_bytes([reply[8], reply[9]]),
    );
    let mut datagram = vec![0, 0, 0, 3, 8];
    datagram.extend_from_slice(b"udp.test");
    datagram.extend_from_slice(&port.to_be_bytes());
    datagram.extend_from_slice(b"ping");
    let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    client.send_to(&datagram, relay).await.unwrap();
    let mut got = [0u8; 16];
    timeout(Duration::from_secs(5), target.recv_from(&mut got))
        .await
        .unwrap()
        .unwrap();

    let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    let conn = &delta.opened[0];
    assert_eq!(conn.network, Network::Udp);
    let mut named = conn.dns_queries.clone();
    named.sort_unstable();
    assert!(!named.is_empty(), "the DIRECT dial looked udp.test up");
    let mut seen: Vec<DnsEntry> = Vec::new();
    see_queries(&mut queries.events, &mut seen, &named).await;
    let mut ids: Vec<u64> = seen
        .iter()
        .filter(|entry| entry.domain == "udp.test")
        .map(|entry| entry.id)
        .collect();
    ids.sort_unstable();
    assert_eq!(named, ids, "{seen:?}");
    drop((watch, control));
    answering.abort();
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_names_the_position_of_the_rule_that_decided_it() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    let (by_port, by_match) = (free_port(), free_port());
    rig.write_config(&format!(
        "mixed-port: {proxy}\nrules:\n  - DOMAIN,never.test,REJECT\n  - DST-PORT,{by_port},DIRECT\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let mut streams = Vec::new();
    for port in [by_port, by_match] {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        stream
            .write_all(format!("CONNECT 127.0.0.1:{port} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let delta = eventually(&mut watch.events, |delta| {
            delta
                .opened
                .iter()
                .any(|conn| conn.destination_port == port)
        })
        .await;
        let conn = delta
            .opened
            .iter()
            .find(|conn| conn.destination_port == port)
            .unwrap();
        let expected = if port == by_port {
            (1, "DstPort")
        } else {
            (2, "Match")
        };
        assert_eq!(
            (conn.rule_index, conn.rule.as_str()),
            (Some(expected.0), expected.1)
        );
        streams.push(stream);
    }
    let rules = rig.control.rule_list(Empty::default()).await.unwrap();
    assert_eq!(
        rules.rules[1].kind, "DstPort",
        "the index points into rule.list"
    );
    drop((watch, streams));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_smart_redial_that_fails_through_every_member_is_watched_as_one_failure() {
    let rig = Rig::new().await;
    let proxy = port_to_bind_later();
    rig.write_config(&format!(
        "mixed-port: {proxy}\nproxies:\n  - {{name: a, type: socks5, server: 127.0.0.1, port: {}}}\n  - {{name: b, type: socks5, server: 127.0.0.1, port: {}}}\nproxy-groups:\n  - {{name: s, type: smart, proxies: [a, b], url: 'http://127.0.0.1:{}/', interval: 0}}\nrules:\n  - MATCH,s\n",
        free_port(),
        free_port(),
        free_port()
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut watch = rig
        .control
        .connection_watch(ConnectionWatchParams::default())
        .await
        .unwrap();

    let nobody = free_port();
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    stream
        .write_all(format!("CONNECT 127.0.0.1:{nobody} HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let delta = eventually(&mut watch.events, |delta| !delta.opened.is_empty()).await;
    let mut failed: Vec<_> = delta.opened.clone();
    while let Ok(Some(Delivery::Event { data, .. })) =
        timeout(Duration::from_millis(1500), watch.events.next()).await
    {
        failed.extend(data.opened);
    }
    assert_eq!(
        failed.len(),
        1,
        "one failure for the flow, not one per attempt"
    );
    assert_eq!(failed[0].chains, ["b", "s"], "the last member tried");
    let failure = failed[0].failure.as_ref().expect("a failed dial says why");
    assert_eq!(failure.kind, ConnectionFailureKind::Refused, "{failure:?}");
    drop((watch, stream));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delay_run_reports_each_proxy_then_done_and_stops_when_dropped() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();

    let mut run = rig
        .control
        .delay_run(DelayRunParams {
            proxies: vec!["DIRECT".into(), "REJECT".into()],
            url: Some("http://127.0.0.1:1/x".into()),
            timeout: Some(1000),
            concurrency: Some(2),
            expected: None,
            watch: WatchOptions::default(),
        })
        .await
        .unwrap();
    assert!(run.snapshot.is_none());
    let mut seen = Vec::new();
    while let DelayRunEvent::Result { name, .. } = next(&mut run.events).await {
        seen.push(name);
    }
    seen.sort();
    assert_eq!(seen, ["DIRECT", "REJECT"]);
    assert!(run.events.next().await.is_none());

    let stuck = hanging_server().await;
    let closed = Arc::new(AtomicBool::new(false));
    let watcher = {
        let closed = closed.clone();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let closed = closed.clone();
                tokio::spawn(async move {
                    let mut buffer = [0u8; 512];
                    while let Ok(count) = stream.read(&mut buffer).await {
                        if count == 0 {
                            closed.store(true, Ordering::SeqCst);
                            return;
                        }
                    }
                    closed.store(true, Ordering::SeqCst);
                });
            }
        });
        port
    };
    let _ = stuck;
    let run = rig
        .control
        .delay_run(DelayRunParams {
            proxies: vec!["DIRECT".into()],
            url: Some(format!("http://127.0.0.1:{watcher}/slow")),
            timeout: Some(30_000),
            concurrency: None,
            expected: None,
            watch: WatchOptions::default(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!closed.load(Ordering::SeqCst));

    drop(run);

    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        closed.load(Ordering::SeqCst),
        "the test kept running after the stream was dropped"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delay_run_still_dialing_ends_its_stream_when_the_core_shuts_down() {
    let rig = Rig::new().await;
    let silent = hanging_server().await;
    rig.write_config(&format!(
        "proxies:\n  - {{name: silent, type: socks5, server: 127.0.0.1, port: {silent}}}\n\
         rules:\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    let mut run = rig
        .control
        .delay_run(DelayRunParams {
            proxies: vec!["silent".into()],
            url: Some("http://127.0.0.1:1/x".into()),
            timeout: Some(30_000),
            concurrency: None,
            expected: None,
            watch: WatchOptions::default(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;

    rig.engine.shutdown().await;
    let drained = timeout(Duration::from_secs(2), async {
        while run.events.next().await.is_some() {}
    })
    .await;
    assert!(
        drained.is_ok(),
        "the run kept its stream open past the shutdown"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn after_a_shutdown_a_started_core_serves_its_port_and_finishes_a_delay_run() {
    let rig = Rig::new().await;
    let port = port_to_bind_later();
    let echo = concord_test_support::tcp_echo().await;
    rig.write_config(&format!("mixed-port: {port}\nrules:\n  - MATCH,DIRECT\n"));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    rig.engine.shutdown().await;

    rig.control
        .core_init(CoreInitParams {
            home: rig.home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    let mut stream = through_the_proxy(port, echo.port()).await;
    stream.write_all(b"again").await.unwrap();
    let mut echoed = [0u8; 5];
    timeout(PATIENCE, stream.read_exact(&mut echoed))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&echoed, b"again");

    let mut run = rig
        .control
        .delay_run(DelayRunParams {
            proxies: vec!["DIRECT".into()],
            url: Some("http://127.0.0.1:1/x".into()),
            timeout: Some(1000),
            concurrency: None,
            expected: None,
            watch: WatchOptions::default(),
        })
        .await
        .unwrap();
    assert!(matches!(
        next(&mut run.events).await,
        DelayRunEvent::Result { .. }
    ));
    assert!(matches!(next(&mut run.events).await, DelayRunEvent::Done));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stateless_helpers_answer_with_indexed_issues_and_empty_results() {
    let rig = Rig::new().await;

    let filters = rig
        .control
        .validate_filters(ValidateFiltersParams {
            filters: vec!["ok".into(), "(".into()],
        })
        .await
        .unwrap();
    assert_eq!(filters.issues.len(), 1);
    assert_eq!(filters.issues[0].index, 1);

    let proxies = rig
        .control
        .validate_proxies(ValidateProxiesParams {
            proxies: vec![json!({"name": "x", "type": "nope"})],
        })
        .await
        .unwrap();
    assert_eq!(proxies.issues[0].index, 0);
    let not_a_mapping = rig
        .control
        .validate_proxies(ValidateProxiesParams {
            proxies: vec![json!("text")],
        })
        .await
        .unwrap_err();
    assert_eq!(
        not_a_mapping.data,
        ErrorData::InvalidParams {
            path: Some("proxies[0]".into())
        }
    );

    let links = rig
        .control
        .convert_decode_links(DecodeLinksParams {
            lines: vec!["not a link".into()],
        })
        .await
        .unwrap();
    assert_eq!(links.results, vec![Vec::<Value>::new()]);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_profile_helpers_read_without_applying() {
    let rig = Rig::new().await;
    std::fs::write(
        rig.home.join("p.yaml"),
        "proxies:\n  - {name: a, type: socks5, server: 127.0.0.1, port: 1}\n\
         proxy-groups:\n  - {name: G, type: select, proxies: [a]}\nrules:\n  - MATCH,G\n",
    )
    .unwrap();

    let inspected = rig
        .control
        .profile_inspect(ProfileParams {
            profile: rig.profile("p.yaml"),
        })
        .await
        .unwrap();
    assert_eq!(
        (inspected.proxies, inspected.proxy_groups, inspected.rules),
        (1, 1, 1)
    );
    assert_eq!(inspected.match_rules, ["MATCH,G"]);
    assert_eq!(inspected.digest.len(), 64);
    let invalid = rig
        .control
        .config_validate(ConfigValidateParams {
            profile: rig.profile("p.yaml"),
        })
        .await
        .unwrap();
    assert!(invalid.issues.is_empty());
    rig.write_config("rules: [");
    let broken = rig
        .control
        .config_validate(ConfigValidateParams {
            profile: rig.profile("config.yaml"),
        })
        .await
        .unwrap();
    assert_eq!(broken.issues.len(), 1);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_capture_query_answers_in_its_typed_shape_and_refuses_a_page_of_none() {
    let rig = Rig::new().await;
    let answer = rig
        .control
        .mitm_query(MitmQueryParams {
            facets: true,
            rate_from: Some(0),
            ..MitmQueryParams::default()
        })
        .await
        .unwrap();
    assert!(!answer.capturing);
    assert!(answer.exchanges.is_empty() && answer.next.is_none());
    assert_eq!((answer.held, answer.matched), (0, 0));
    assert_eq!(answer.facets, Some(MitmFacets::default()));
    assert_eq!(answer.rate, Some(Vec::new()));
    let refused = rig
        .control
        .mitm_query(MitmQueryParams {
            limit: Some(0),
            ..MitmQueryParams::default()
        })
        .await
        .unwrap_err();
    assert!(
        matches!(refused.data, ErrorData::InvalidParams { .. }),
        "{refused:?}"
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_with_a_capability_it_lacks_answers_unsupported() {
    let rig = Rig::new().await;
    let unknown_connection = rig
        .control
        .mitm_exchanges(MitmExchangesParams { connection: 4242 })
        .await
        .unwrap_err();
    assert!(matches!(
        unknown_connection.data,
        ErrorData::NotFound { .. }
    ));
    #[cfg(not(feature = "debug"))]
    {
        let crash = rig.control.debug_crash(Empty {}).await.unwrap_err();
        assert!(matches!(crash.data, ErrorData::Unsupported { .. }));
    }
    let device = rig
        .control
        .tun_start(TunStartParams {
            source: TunSource::Inherited { handle: 9 },
            mtu: None,
            address: vec![],
            dns: vec![],
            congestion_controller: None,
        })
        .await
        .unwrap_err();
    #[cfg(unix)]
    assert!(matches!(device.data, ErrorData::NotFound { ref entity, .. } if entity == "handle"));
    #[cfg(not(unix))]
    assert!(matches!(device.data, ErrorData::Unsupported { .. }));
    rig.finish().await;
}

// A local stream can stand in for an inherited device here. Closing its peer ends the live reader.
#[cfg(target_os = "macos")]
#[tokio::test]
async fn failed_fd_replacements_clear_the_old_tun_fault_in_events_and_new_snapshots() {
    use std::os::unix::net::UnixStream;

    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty {}).await.unwrap();
    let start = |fd, address: &str| TunStartParams {
        source: TunSource::Inherited {
            handle: rig.control.adopted_fds().adopt(fd),
        },
        mtu: None,
        address: vec![address.to_owned()],
        dns: vec![],
        congestion_controller: None,
    };
    let state = || rig.control.engine_state(EngineStateParams::default());
    for (address, reason) in [
        ("invalid", "invalid tun address"),
        ("172.19.0.1/30", "tun start failed at tun device"),
    ] {
        let (peer, device) = UnixStream::pair().unwrap();
        rig.control
            .tun_start(start(device.into(), "172.19.0.1/30"))
            .await
            .unwrap();
        let mut watch = state().await.unwrap();
        assert!(watch.snapshot.unwrap().faults.is_empty());
        drop(peer);
        let failed = next(&mut watch.events).await;
        assert_eq!(failed.faults.len(), 1);
        assert_eq!(failed.faults[0].service, FaultService::Tun);

        let fd = std::fs::File::open("/dev/null").unwrap();
        let error = rig
            .control
            .tun_start(start(fd.into(), address))
            .await
            .unwrap_err();
        assert!(error.message.contains(reason), "{error:?}");
        assert!(rig.engine.tun_fault().is_none());
        let snapshot = state().await.unwrap().snapshot.unwrap();
        assert!(
            snapshot.faults.is_empty(),
            "{address}: {:?}",
            snapshot.faults
        );
        assert_eq!(next(&mut watch.events).await, snapshot);
    }
    rig.finish().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_inherited_tun_that_cannot_start_tells_the_host_why() {
    let rig = Rig::new().await;
    let fd = std::fs::File::open("/dev/null").unwrap().into();
    let handle = rig.control.adopted_fds().adopt(fd);
    let error = rig
        .control
        .tun_start(TunStartParams {
            source: TunSource::Inherited { handle },
            mtu: None,
            address: vec!["nonsense".to_string()],
            dns: vec![],
            congestion_controller: None,
        })
        .await
        .unwrap_err();
    assert!(
        matches!(error.data, ErrorData::Unavailable { ref target } if target.as_deref() == Some("tun"))
    );
    assert!(
        error.message.contains("invalid tun address nonsense"),
        "{}",
        error.message
    );
    assert!(rig.control.adopted_fds().is_empty());
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_validate_answers_each_line_with_its_view_or_its_issue() {
    let rig = Rig::new().await;
    let resources = rig.home.join("mitm").join("resources");
    std::fs::create_dir_all(&resources).unwrap();
    std::fs::write(resources.join("a.js"), "$done({})").unwrap();
    let config = json!({
        "hostname": ["a.test, bad host", "-*.b.test:8443"],
        "client-source-address": ["10.0.0.0/8"],
        "url-rewrite": [r"^https://ad\.test _ reject", "(broken _ reject"],
        "header-rewrite": [r"^https://a\.test header-del Cookie"],
        "body-rewrite": [r"http-response-jq ^https://a\.test '.a'"],
        "map-local": [r"^https://a\.test/m data-type=text data=ok"],
        "script": ["daily = type=cron, cronexp=0 8 * * *, script-path=a.js"],
    });
    let result = rig
        .control
        .mitm_validate(MitmValidateParams { config })
        .await
        .unwrap();
    let kinds: Vec<(&str, u32, MitmIssueKind)> = result
        .issues
        .iter()
        .flat_map(|(list, issues)| {
            issues
                .iter()
                .map(move |issue| (list.as_str(), issue.index, issue.kind))
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("hostname", 0, MitmIssueKind::Invalid),
            ("url-rewrite", 1, MitmIssueKind::Pattern),
        ]
    );
    let view = |list: &str, index: u32| {
        result.views[list]
            .iter()
            .find(|entry| entry.index == index)
            .map(|entry| entry.view.clone())
    };
    assert_eq!(
        view("hostname", 0),
        Some(MitmLineView::Hosts(MitmHosts {
            entries: vec![
                MitmHostEntry {
                    host: "a.test".into(),
                    port: None,
                    exclude: false,
                    reason: None,
                },
                MitmHostEntry {
                    host: "bad host".into(),
                    port: None,
                    exclude: false,
                    reason: Some("unsupported character U+0020".into()),
                },
            ],
        }))
    );
    assert!(matches!(
        view("hostname", 1),
        Some(MitmLineView::Hosts(MitmHosts { ref entries })) if entries[0].port == Some(8443) && entries[0].exclude
    ));
    assert!(matches!(
        view("client-source-address", 0),
        Some(MitmLineView::Sources(MitmSources { ref entries })) if entries[0].network == "10.0.0.0/8"
    ));
    assert!(matches!(
        view("url-rewrite", 0),
        Some(MitmLineView::UrlRewrite(MitmUrlRewrite {
            action: MitmUrlAction::Reject,
            replacement: None,
            ..
        }))
    ));
    assert_eq!(view("url-rewrite", 1), None);
    assert!(matches!(
        view("header-rewrite", 0),
        Some(MitmLineView::HeaderRewrite(MitmHeaderRewrite { action: MitmHeaderAction::HeaderDel, ref name, .. })) if name.as_deref() == Some("Cookie")
    ));
    assert!(matches!(
        view("body-rewrite", 0),
        Some(MitmLineView::BodyRewrite(MitmBodyRewrite { phase: MitmPhase::Response, ref jq, .. })) if jq.as_deref() == Some(".a")
    ));
    assert!(matches!(
        view("map-local", 0),
        Some(MitmLineView::MapLocal(MitmMapLocal {
            data_type: MitmDataType::Text,
            status: Some(200),
            ..
        }))
    ));
    assert!(matches!(
        view("script", 0),
        Some(MitmLineView::Script(MitmScript { kind: MitmScriptKind::Cron, ref name, .. })) if name == "daily"
    ));
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_validation_serializes_partial_lines_and_effective_script_limits() {
    let rig = Rig::new().await;
    let dir = rig.home.join("mitm/resources");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.js"), "$done({})").unwrap();
    let config = json!({
        "hostname": ["# note", "", "a.test, bad host"],
        "script": [
            "a = type=http-request,pattern=^a,script-path=a.js,max-size=-1,timeout=90",
            "b = type=generic,script-path=a.js,timeout=7200",
        ],
        "limits": {"script-memory": 1, "script-concurrency": 2}
    });
    let read = rig
        .control
        .mitm_validate(MitmValidateParams { config })
        .await
        .unwrap();
    let value = json!(read);
    assert_eq!(value["issues"]["limits"][0]["index"], 0);
    assert_eq!(value["issues"]["limits"][0]["kind"], "syntax");
    assert_eq!(value["issues"]["hostname"][0]["index"], 2);
    assert_eq!(
        value["views"]["hostname"],
        json!([{"index":2, "view":{
            "type":"hosts", "entries":[{"host":"a.test","exclude":false},
                {"host":"bad host","exclude":false,"reason":"unsupported character U+0020"}]
        }}])
    );
    assert_eq!(
        value["views"]["script"],
        json!([
            {"index":0, "view":{"type":"script","name":"a","kind":"httpRequest","path":"a.js",
                "pattern":"^a","requiresBody":false,"binaryBody":false,"timeoutMs":60000}},
            {"index":1, "view":{"type":"script","name":"b","kind":"generic","path":"a.js",
                "requiresBody":false,"binaryBody":false,"timeoutMs":3600000}}
        ])
    );
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_that_started_returns_its_logs_even_on_failure() {
    let rig = Rig::new().await;
    let dir = rig.home.join("mitm/resources");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("a.js"),
        "console.log('one');console.log('two');$done({ok:true})",
    )
    .unwrap();
    std::fs::write(
        dir.join("b.js"),
        "console.log('oops');throw new Error('broken')",
    )
    .unwrap();
    rig.write_config(
        "mitm:
  enable: true
  script:
    - A = type=generic,script-path=a.js
    - B = type=generic,script-path=b.js
rules:
  - MATCH,DIRECT
",
    );
    rig.apply().await.unwrap();
    let run = |name: &str| {
        rig.control
            .mitm_run_script(MitmScriptParams { name: name.into() })
    };
    let ok = run("A").await.unwrap();
    assert_eq!(
        json!(ok),
        json!({"result":{"logs":["one","two"],"result":r#"{"ok":true}"#}})
    );
    let failed = run("B").await.unwrap();
    assert_eq!(
        json!(failed),
        json!({"result":{"logs":["oops"],"error":"Error: broken"}})
    );
    assert_eq!(run("missing").await.unwrap_err().data, ErrorData::Internal);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_read_shows_each_module_line_by_its_line() {
    let rig = Rig::new().await;
    let text = r#"#!name=Sample
#!arguments=host:a.test
[General]
force-http-engine-hosts = %APPEND% plain.test
[MITM]
hostname = %APPEND% {{{host}}}
[Rule]
AND,((URL-REGEX,"^https?://a\.test/x{1,2}"),(USER-AGENT,Foo*)),REJECT
FINAL,DIRECT
[URL Rewrite]
^https://a\.test/ad _ reject
(broken _ reject
[Script]
s = type=http-response,pattern=^https://a\.test,script-path=https://cdn.test/s.js
[Panel]
p = title=x
"#;
    let view = rig
        .control
        .mitm_read_module(MitmModuleReadParams {
            text: text.to_string(),
            arguments: BTreeMap::from([("host".to_string(), "b.test".to_string())]),
            attachments: BTreeMap::new(),
            language: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(view.format, MitmModuleFormat::Surge);
    assert_eq!(view.meta.name.as_deref(), Some("Sample"));
    assert_eq!(view.arguments[0].default, "a.test");
    assert!(matches!(
        &view.views["hostname"][0],
        MitmLineEntry { index: 6, view: MitmLineView::Hosts(MitmHosts { entries }) } if entries[0].host == "b.test"
    ));
    assert_eq!(view.views["force-http-hostname"][0].index, 4);
    assert_eq!(view.rules.len(), 1);
    assert_eq!(view.rules[0].line, 8);
    assert_eq!(
        view.rules[0].rule,
        r"AND,((URL-REGEX,^https?://a\.test/x{1,2}),(USER-AGENT,Foo*))"
    );
    assert_eq!(
        view.rules[0].policy,
        MitmModulePolicy::Builtin("REJECT".into())
    );
    assert_eq!(view.views["url-rewrite"][0].index, 11);
    assert_eq!(view.issues["url-rewrite"][0].index, 12);
    assert_eq!(view.issues["script"][0].kind, MitmIssueKind::Resource);
    assert_eq!(view.resources[0].url, "https://cdn.test/s.js");
    assert_eq!(view.resources[0].lines, [14]);
    assert_eq!(view.declared_scripts, [14]);
    let ignored: Vec<(u32, MitmIgnoreReason)> = view
        .ignored
        .iter()
        .map(|line| (line.line, line.reason))
        .collect();
    assert_eq!(
        ignored,
        [
            (9, MitmIgnoreReason::FinalRule),
            (16, MitmIgnoreReason::AppOnly)
        ]
    );
    assert_eq!(view.ignored[0].text, "FINAL,DIRECT");
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mitm_module_status_answers_each_module_and_its_files() {
    let rig = Rig::new().await;
    rig.write_config(
        r#"
mitm:
  enable: true
  module-policy: {PROXY: DIRECT}
  modules:
    - name: sample
      text: |
        [Rule]
        DOMAIN,ad.test,PROXY
        DOMAIN,b.test,Nowhere
        [Script]
        s = type=http-response,pattern=^https://a\.test,script-path=http://127.0.0.1:1/s.js
    - {name: gone, path: modules/gone.sgmodule}
rules:
  - MATCH,DIRECT
"#,
    );
    rig.apply().await.unwrap();
    let failed = |list: &MitmModuleStatusList| {
        list.modules[0].resources[0].state == MitmResourceState::Failed
    };
    let mut status = rig.control.mitm_module_status(Empty {}).await.unwrap();
    for _ in 0..100 {
        if failed(&status) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        status = rig.control.mitm_module_status(Empty {}).await.unwrap();
    }
    let [sample, gone] = &status.modules[..] else {
        panic!("{status:?}");
    };
    assert!(sample.in_force);
    assert_eq!(sample.refused_rules.len(), 1);
    assert_eq!(sample.refused_rules[0].line, 3);
    let script = &sample.resources[0];
    assert_eq!(script.url, "http://127.0.0.1:1/s.js");
    assert_eq!(script.state, MitmResourceState::Failed, "{script:?}");
    assert_eq!(
        script.error.as_ref().unwrap().reason,
        MitmFetchFailureReason::Connection
    );
    assert!(!gone.in_force);
    assert!(matches!(
        gone.problem,
        Some(MitmModuleProblem::Unreadable { .. })
    ));

    rig.control
        .mitm_fetch_module(MitmFetchModuleParams { name: None })
        .await
        .unwrap();
    let unknown = rig
        .control
        .mitm_fetch_module(MitmFetchModuleParams {
            name: Some("nope".to_string()),
        })
        .await
        .unwrap_err();
    assert!(
        unknown.message.contains("no module named nope"),
        "{unknown:?}"
    );
    rig.finish().await;
}

#[tokio::test]
async fn a_shutdown_whose_caller_goes_away_still_tears_down_before_core_init() {
    let rig = Rig::new().await;
    let port = port_to_bind_later();
    rig.write_config(&format!(
        "mixed-port: {port}\nbind-address: 127.0.0.1\nrules:\n  - MATCH,DIRECT\n"
    ));
    rig.apply().await.unwrap();
    rig.control.engine_start(Empty::default()).await.unwrap();
    assert!(
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_err(),
        "mixed-port listener must be bound after engine_start"
    );

    // Poll shutdown once on the current-thread runtime so it seals the arbiter and hands the
    // teardown to its own task, then drop the caller.
    let mut shutdown = Box::pin(rig.engine.shutdown());
    let first_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(shutdown.as_mut(), cx))
    })
    .await;
    assert!(
        first_poll.is_pending(),
        "shutdown must suspend while stopping the active mixed-port listener"
    );
    drop(shutdown);

    rig.control
        .core_init(CoreInitParams {
            home: rig.home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .expect("core.init waits for the teardown the dropped shutdown left running");
    let rebound = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .expect("the teardown released the mixed-port listener");
    drop(rebound);
    rig.finish().await;
}

#[tokio::test]
async fn a_start_whose_request_goes_away_still_reaches_the_state_stream() {
    let rig = Rig::new().await;
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    rig.write_config(&format!(
        "mixed-port: {}\nbind-address: 127.0.0.1\nrules:\n  - MATCH,DIRECT\n",
        taken.local_addr().unwrap().port()
    ));
    rig.apply().await.unwrap();
    let mut watch = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    assert_eq!(watch.snapshot.unwrap().state, EngineState::Configured);

    let mut start = Box::pin(rig.control.engine_start(Empty::default()));
    let first_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(start.as_mut(), cx))
    })
    .await;
    assert!(
        first_poll.is_pending(),
        "the start waits for the task it handed the work to"
    );
    drop(start);
    let status = next(&mut watch.events).await;
    assert_eq!(status.state, EngineState::Running);
    assert!(
        !status.faults.is_empty(),
        "the start's listener fault reached the stream: {status:?}"
    );
    drop(taken);
    rig.finish().await;
}

#[tokio::test]
async fn a_shutdown_whose_request_goes_away_leaves_the_next_lifetime_unconfigured() {
    let rig = Rig::new().await;
    rig.write_config("rules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let mut watch = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap();
    assert_eq!(watch.snapshot.unwrap().state, EngineState::Configured);

    let mut shutdown = Box::pin(rig.control.shutdown());
    let first_poll = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(shutdown.as_mut(), cx))
    })
    .await;
    assert!(first_poll.is_pending(), "the shutdown tears down on a task");
    drop(shutdown);
    while next(&mut watch.events).await.state != EngineState::Created {}

    rig.control
        .core_init(CoreInitParams {
            home: rig.home.to_str().unwrap().to_string(),
            sdk_int: None,
        })
        .await
        .unwrap();
    let status = rig
        .control
        .engine_state(EngineStateParams::default())
        .await
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(status.state, EngineState::Initialized);
    rig.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_warning_says_which_key_and_which_node_it_is_about() {
    let rig = Rig::new().await;
    rig.write_config(
        "proxies:\n  - {name: w, type: vmess, server: 127.0.0.1, port: 1, uuid: u, cipher: auto, network: ws, ws-path: /x}\n",
    );
    let warnings = rig.apply().await.unwrap().warnings;
    let found = warnings
        .iter()
        .find(|warning| warning.code.as_deref() == Some("proxy_option"))
        .unwrap();
    assert_eq!(found.key.as_deref(), Some("ws-path"));
    let subject = found.subject.as_ref().unwrap();
    assert_eq!(
        (subject.kind.as_str(), subject.name.as_str()),
        ("node", "w")
    );
    assert!(found.message.starts_with("w: "), "{}", found.message);
    rig.finish().await;
}

#[tokio::test]
async fn memory_stats_only_read_details_on_request() {
    let rig = Rig::new().await;
    rig.write_config("dns:\n  enable: true\n  cache-max-size: 17\n  cache-algorithm: arc\n  nameserver: [127.0.0.1]\nmitm:\n  enable: true\nrules:\n  - MATCH,DIRECT\n");
    rig.apply().await.unwrap();
    let read = |view| rig.control.core_stats(CoreStatsParams { view });
    let plain = read(None).await.unwrap();
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        json!({"rss":plain.rss})
    );
    let summary = serde_json::to_value(read(Some(StatsView::Summary)).await.unwrap()).unwrap();
    assert!(summary["sharedIdleBytes"].is_u64());
    assert!(summary["rules"]["mainTableBytes"].as_u64().unwrap() > 0);
    assert!(summary["rules"].get("mainCount").is_none());
    assert_eq!(summary["mitm"]["captureBytes"]["used"], 0);
    assert!(summary["mitm"].get("bodyBytes").is_none());
    let rules = &summary["rules"];
    assert!(
        rules["programEstimatedBytes"].as_u64().unwrap()
            > rules["mainTableBytes"].as_u64().unwrap()
    );
    assert!(rules.get("providerCount").is_none());
    assert!(rules.get("providerEstimatedBytes").is_none());
    for key in [
        "connections",
        "dns",
        "runtime",
        "scripts",
        "tun",
        "process",
        "geo",
    ] {
        assert!(summary.get(key).is_none(), "{key}");
    }
    let detail = serde_json::to_value(read(Some(StatsView::Detail)).await.unwrap()).unwrap();
    assert_eq!(detail["rules"]["mainCount"], 1);
    assert_eq!(
        detail["rules"]["programEstimatedBytes"],
        rules["programEstimatedBytes"]
    );
    assert_eq!(detail["rules"]["providerCount"], 0);
    assert_eq!(detail["rules"]["providerEstimatedBytes"], 0);
    assert_eq!(
        detail["geo"],
        json!({"siteCount":0, "siteEstimatedBytes":0})
    );
    assert_eq!(detail["dns"]["cacheEntries"], 0);
    assert_eq!(detail["dns"]["cacheStorageEstimatedBytes"], 0);
    assert!(detail["dns"].get("fakeIpStorageEstimatedBytes").is_none());
    assert!(detail["mitm"].get("cachedLeafCount").is_none());
    #[cfg(target_os = "macos")]
    {
        let process = &detail["process"];
        for key in [
            "physicalFootprintBytes",
            "nativeHeapInUseBytes",
            "nativeHeapReservedBytes",
        ] {
            assert!(process[key].as_u64().unwrap() > 0);
        }
        assert!(process.get("privateCommitBytes").is_none());
    }
    assert_eq!(detail["dns"]["mainCache"], json!({"used":0,"limit":17}));
    assert_eq!(
        detail["connections"],
        json!({"open":0,"udpFlows":0,"natSlots":0,"recordEstimatedBytes":0,"udpStateEstimatedBytes":0})
    );
    assert_eq!(detail["runtime"]["workers"], 1);
    assert!(detail["runtime"]["globalQueueDepth"].is_u64());
    assert!(detail.get("tun").is_none());
    for pool in ["quickJsBytes", "quickJsSlots", "jqSlots", "jqTreeBytes"] {
        assert!(detail["scripts"][pool]["limit"].as_u64().unwrap() > 0);
        assert_eq!(detail["scripts"][pool]["used"], 0);
    }
    assert!(detail["mitm"]["bodyBytes"]["limit"].as_u64().unwrap() > 0);
    assert_eq!(
        detail["mitm"]["captureBytes"],
        summary["mitm"]["captureBytes"]
    );
    rig.finish().await;
}

#[test]
fn memory_stats_accept_legacy_rss_and_optional_views() {
    let old_detail = json!({"rss":7, "mitm":{"captureBytes":{"used":0,"limit":10}},
        "rules":{"mainTableBytes":3,"mainCount":1}, "dns":{"mainCache":{"used":0,"limit":4}},
        "connections":{"open":0,"udpFlows":0,"natSlots":0}});
    let old: CoreStats = serde_json::from_value(old_detail.clone()).unwrap();
    assert_eq!(serde_json::to_value(old).unwrap(), old_detail);
    let legacy = json!({"rss":123});
    let stats: CoreStats = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(stats).unwrap(), legacy);
    for params in [json!({}), json!({"view":null})] {
        assert_eq!(
            serde_json::from_value::<CoreStatsParams>(params)
                .unwrap()
                .view,
            None
        );
    }
    for (name, view) in [
        ("summary", StatsView::Summary),
        ("detail", StatsView::Detail),
    ] {
        let value = json!({"view": name});
        let params = serde_json::from_value::<CoreStatsParams>(value.clone()).unwrap();
        assert_eq!(params.view, Some(view));
        assert_eq!(serde_json::to_value(params).unwrap(), value);
        assert!(serde_json::from_value::<Empty>(value).is_ok());
    }
    assert!(serde_json::from_value::<CoreStatsParams>(json!({"view":"other"})).is_err());
    let objects = [
        r#"{"view":{"summary":null}}"#,
        r#"{"view":{"detail":null}}"#,
    ];
    let accepted = objects.map(|raw| serde_json::from_str::<CoreStatsParams>(raw).ok());
    assert_eq!(accepted, [None, None]);
}
