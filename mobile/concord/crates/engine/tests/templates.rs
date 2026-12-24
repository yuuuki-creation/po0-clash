//! A profile's template keys, such as `rule-anchor:` holding `domain: &domain {...}`, warn of
//! nothing on each way the profile reaches the core.

use std::path::Path;
use std::sync::Arc;

use concord_common::{CoreEvent, EventSink};
use concord_engine::{Engine, EngineConfig, ProfileSource, SetupRequest, ops};
use concord_platform::{CallerScope, NativePlatform};

const PROFILE: &str = "\
rule-anchor:
  domain: &domain {type: inline, behavior: domain}
proxy-provider-anchor:
  inline: &inline {type: inline, health-check: {enable: false}}
dns:
  enable: false
  cn-dns: &cn [223.5.5.5]
  nameserver: *cn
proxy-providers:
  p1:
    <<: *inline
    payload:
      - {name: a, type: socks5, server: 127.0.0.1, port: 1}
rule-providers:
  cn:
    <<: *domain
    payload: [example.com]
proxy-groups:
  - {name: G, type: select, use: [p1], proxies: [DIRECT]}
rules:
  - RULE-SET,cn,G
  - MATCH,DIRECT
";

const TEMPLATES: [&str; 3] = ["rule-anchor", "proxy-provider-anchor", "cn-dns"];

struct NoEvents;

impl EventSink for NoEvents {
    fn enabled(&self) -> bool {
        false
    }

    fn publish(&self, _event: CoreEvent) {}
}

fn names_a_template(text: &str) -> bool {
    TEMPLATES.iter().any(|template| text.contains(template))
}

async fn applied(engine: &Arc<Engine>, source: ProfileSource) -> Vec<String> {
    engine
        .setup(SetupRequest {
            source,
            selected: Default::default(),
            options: Default::default(),
        })
        .await
        .unwrap();
    engine
        .warnings()
        .iter()
        .map(|w| w.path().to_string())
        .collect()
}

/// The text of every body a host's apply saved under `home`.
fn saved_bodies(home: &Path) -> String {
    let mut text = String::new();
    for entry in std::fs::read_dir(home.join("accepted")).unwrap() {
        text += &String::from_utf8_lossy(&std::fs::read(entry.unwrap().path()).unwrap());
    }
    text
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn template_keys_warn_of_nothing_on_any_way_in() {
    let home = tempfile::tempdir().unwrap();
    let profile = home.path().join("profile.yaml");
    std::fs::write(&profile, PROFILE).unwrap();
    let path = profile.display().to_string();

    let checked = ops::check_config(CallerScope::Standalone, path.clone(), Default::default())
        .await
        .unwrap();
    assert!(checked.is_empty(), "-t warns: {checked:?}");

    let base = concord_config::profile_base(PROFILE.as_bytes(), None).unwrap();
    let inspected = base.config.to_string();
    assert!(!names_a_template(&inspected), "{inspected}");

    let engine = Engine::new(EngineConfig {
        sink: Arc::new(NoEvents),
        host: concord_engine::HostProfile::native(),
        platform: Arc::new(NativePlatform::new()),
    });
    engine
        .init_async(home.path().to_str().unwrap(), 0)
        .await
        .unwrap();

    let warned = applied(&engine, ProfileSource::Whole { path: path.clone() }).await;
    assert!(warned.is_empty(), "a host's apply warns: {warned:?}");
    let saved = saved_bodies(home.path());
    assert!(!names_a_template(&saved), "{saved}");
    let warned = applied(&engine, ProfileSource::Replay { legacy: None }).await;
    assert!(warned.is_empty(), "a replay warns: {warned:?}");

    let recipe = concord_engine::compose::Recipe::of_source(path);
    let warned = applied(&engine, ProfileSource::Recipe(recipe)).await;
    assert!(warned.is_empty(), "a recipe's profile warns: {warned:?}");

    engine.shutdown().await;
}
