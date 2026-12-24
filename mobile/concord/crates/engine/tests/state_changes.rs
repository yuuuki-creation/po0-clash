#![allow(
    clippy::disallowed_methods,
    reason = "the peer here stands for an unresponsive proxy server, not the core's own sockets"
)]

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use concord_common::sync::lock;
use concord_common::{
    Change, CoreEvent, CoreOptions, EventSink, FindProcessMode, LogLevel, Origin, StateChange,
    TunnelMode,
};
use concord_engine::{
    Engine, EngineConfig, Failure, GeneralPatch, SetupRequest, TunPatch, UpdateRequest,
};
use concord_platform::NativePlatform;
use concord_test_support::notified_until;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

trait UpdateAs {
    async fn update_as(&self, origin: Origin, request: UpdateRequest) -> Result<u64, Failure>;
}

impl UpdateAs for Arc<Engine> {
    async fn update_as(&self, origin: Origin, request: UpdateRequest) -> Result<u64, Failure> {
        let ticket = self.life_ticket()?;
        self.update_with(ticket, origin, request, None).await
    }
}

#[derive(Default)]
struct Changes {
    seen: Mutex<Vec<StateChange>>,
    changed: tokio::sync::Notify,
}

impl EventSink for Changes {
    fn enabled(&self) -> bool {
        true
    }

    fn publish(&self, event: CoreEvent) {
        if let CoreEvent::State(change) = event {
            lock(&self.seen).push(change);
            self.changed.notify_waiters();
        }
    }
}

struct Rig {
    engine: Arc<Engine>,
    changes: Arc<Changes>,
    _home: tempfile::TempDir,
}

impl Rig {
    async fn new(config: &str) -> Rig {
        let changes = Arc::new(Changes::default());
        let engine = Engine::new(EngineConfig {
            sink: changes.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let home = tempfile::tempdir().unwrap();
        engine
            .init_async(home.path().to_str().unwrap(), 0)
            .await
            .unwrap();
        std::fs::write(home.path().join("config.yaml"), config).unwrap();
        engine
            .setup(SetupRequest {
                source: concord_engine::ProfileSource::Working,
                selected: BTreeMap::new(),
                options: CoreOptions::default(),
            })
            .await
            .unwrap();
        Rig {
            engine,
            changes,
            _home: home,
        }
    }

    fn taken(&self) -> Vec<StateChange> {
        std::mem::take(&mut *lock(&self.changes.seen))
    }

    async fn wait_taken(&self, wanted: usize) -> Vec<StateChange> {
        let _ = notified_until(&self.changes.changed, Duration::from_secs(10), || {
            lock(&self.changes.seen).len() >= wanted
        })
        .await;
        self.taken()
    }
}

fn mode(mode: &str) -> UpdateRequest {
    GeneralPatch {
        mode: TunnelMode::parse(mode),
        ..GeneralPatch::default()
    }
    .into()
}

const SELECT: &str = "mixed-port: 0
proxy-groups:
  - {name: G, type: select, proxies: [DIRECT, REJECT]}
rules:
  - MATCH,G
";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_carry_their_origin_and_are_numbered_in_the_order_they_took_effect() {
    let rig = Rig::new(SELECT).await;
    let applied = rig.wait_taken(1).await;
    assert!(matches!(
        applied.as_slice(),
        [StateChange {
            change: Change::Applied,
            origin: Origin::Host,
            ..
        }]
    ));
    let start = applied[0].seq;

    let picked = rig
        .engine
        .select_as(Origin::Controller, "G", "REJECT")
        .await
        .unwrap();
    assert_eq!(picked.seq, start + 1);
    let moved = rig
        .engine
        .update_as(Origin::Host, mode("global"))
        .await
        .unwrap();
    assert_eq!(moved, start + 2);
    let general = rig.engine.general().await.unwrap();
    assert_eq!(
        rig.wait_taken(2).await,
        [
            StateChange {
                seq: start + 1,
                origin: Origin::Controller,
                change: Change::Selected {
                    group: "G".into(),
                    proxy: "REJECT".into(),
                },
            },
            StateChange {
                seq: start + 2,
                origin: Origin::Host,
                change: Change::General(Box::new(general.clone())),
            },
        ]
    );

    let unchanged = rig
        .engine
        .update_as(Origin::Controller, mode("global"))
        .await
        .unwrap();
    assert_eq!(unchanged, start + 2);
    assert_eq!(
        rig.engine
            .select_as(Origin::Host, "G", "REJECT")
            .await
            .unwrap()
            .seq,
        start + 2
    );
    assert!(rig.taken().is_empty());

    assert_eq!(general, rig.engine.general().await.unwrap());
    assert_eq!(general.seq, start + 2);
    assert_eq!(general.mode, TunnelMode::Global);
    assert_eq!(
        general.selections,
        [("G".to_string(), "REJECT".to_string())]
    );
    rig.engine.shutdown().await;
}

/// An HTTP proxy that drops its first client, so a test through it fails and
/// marks the node dead, then signals `probing` on the next client and holds the
/// reply until `release` opens.
async fn gated_proxy() -> (
    u16,
    tokio::sync::watch::Receiver<bool>,
    tokio::sync::watch::Sender<bool>,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (probing_tx, probing_rx) = tokio::sync::watch::channel(false);
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let mut first = true;
        while let Ok((mut stream, _)) = listener.accept().await {
            if std::mem::take(&mut first) {
                drop(stream);
                continue;
            }
            let probing_tx = probing_tx.clone();
            let mut release_rx = release_rx.clone();
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                for (step, reply) in [
                    "HTTP/1.1 200 Connection established\r\n\r\n",
                    "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
                ]
                .into_iter()
                .enumerate()
                {
                    head.clear();
                    while !head.ends_with(b"\r\n\r\n") {
                        if stream.read_exact(&mut byte).await.is_err() {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    if step == 0 {
                        probing_tx.send_replace(true);
                        if release_rx.wait_for(|&open| open).await.is_err() {
                            return;
                        }
                    }
                    if stream.write_all(reply.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, probing_rx, release_tx)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_select_publishes_its_pick_before_it_probes_and_holds_back_no_other_change() {
    let (port, mut probing, release) = gated_proxy().await;
    let rig = Rig::new(&format!(
        "mixed-port: 0
proxies:
  - {{name: slow, type: http, server: 127.0.0.1, port: {port}}}
proxy-groups:
  - {{name: F, type: fallback, proxies: [DIRECT, slow], url: 'http://127.0.0.1:1/', timeout: 200, lazy: true}}
rules:
  - MATCH,F
"
    ))
    .await;
    let dead = rig
        .engine
        .test_delay("slow", "http://127.0.0.1:1/", 200)
        .await;
    assert!(dead.value < 0);
    let _ = rig.wait_taken(1).await;

    let engine = rig.engine.clone();
    let select =
        tokio::spawn(async move { engine.select_as(Origin::Controller, "F", "slow").await });
    tokio::time::timeout(Duration::from_secs(5), probing.wait_for(|&seen| seen))
        .await
        .expect("probe never reached gated proxy")
        .unwrap();
    assert!(!select.is_finished(), "the probe should still be running");
    assert_eq!(
        rig.wait_taken(1).await,
        [StateChange {
            seq: picked_seq(&rig).await,
            origin: Origin::Controller,
            change: Change::Selected {
                group: "F".into(),
                proxy: "slow".into(),
            },
        }],
        "the pick is published before the probe, as mihomo stores it before it tests"
    );

    let moved = tokio::time::timeout(
        Duration::from_secs(5),
        rig.engine.update_as(Origin::Host, mode("direct")),
    )
    .await
    .expect("an update must not wait for another origin's probe")
    .unwrap();

    release.send_replace(true);
    let picked = select.await.unwrap().unwrap();
    assert!(picked.seq < moved);
    let changes = rig.wait_taken(1).await;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].origin, Origin::Host);
    assert_eq!(
        rig.engine.general().await.unwrap().selections,
        [("F".to_string(), "slow".to_string())],
        "a pick whose probe succeeds survives the probe"
    );
    rig.engine.shutdown().await;
}

async fn picked_seq(rig: &Rig) -> u64 {
    rig.engine.general().await.unwrap().seq
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pick_the_core_drops_for_a_dead_node_is_reported_as_its_own_change() {
    let rig = Rig::new(
        "mixed-port: 0
proxies:
  - {name: gone, type: http, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: F, type: fallback, proxies: [DIRECT, gone], url: 'http://127.0.0.1:1/', timeout: 200, lazy: true}
rules:
  - MATCH,F
",
    )
    .await;
    let dead = rig
        .engine
        .test_delay("gone", "http://127.0.0.1:1/", 200)
        .await;
    assert!(dead.value < 0);
    let _ = rig.wait_taken(1).await;

    let picked = rig
        .engine
        .select_as(Origin::Host, "F", "gone")
        .await
        .unwrap();
    let changes = rig.wait_taken(2).await;
    assert_eq!(
        changes,
        [
            StateChange {
                seq: picked.seq,
                origin: Origin::Host,
                change: Change::Selected {
                    group: "F".into(),
                    proxy: "gone".into(),
                },
            },
            StateChange {
                seq: picked.seq + 1,
                origin: Origin::Core,
                change: Change::Selected {
                    group: "F".into(),
                    proxy: String::new(),
                },
            },
        ]
    );
    assert!(
        rig.engine.general().await.unwrap().selections.is_empty(),
        "a host that mirrors the picks must not put the dead one back"
    );
    rig.engine.shutdown().await;
}

/// Every setting `update` can move that a host keeps, each patched alone.
fn patches() -> Vec<(&'static str, UpdateRequest)> {
    fn patch(
        name: &'static str,
        set: impl FnOnce(&mut GeneralPatch),
    ) -> (&'static str, UpdateRequest) {
        let mut patch = GeneralPatch::default();
        set(&mut patch);
        (name, patch.into())
    }
    let cidrs = || Some(vec!["192.168.0.0/16".parse().unwrap()]);
    vec![
        patch("mode", |r| r.mode = Some(TunnelMode::Global)),
        patch("log-level", |r| r.log_level = Some(LogLevel::Debug)),
        patch("allow-lan", |r| r.allow_lan = Some(true)),
        patch("bind-address", |r| {
            r.bind_address = Some("127.0.0.1".into())
        }),
        patch("lan-allowed-ips", |r| r.lan_allowed_ips = cidrs()),
        patch("lan-disallowed-ips", |r| r.lan_disallowed_ips = cidrs()),
        patch("ipv6", |r| r.ipv6 = Some(false)),
        patch("tcp-concurrent", |r| r.tcp_concurrent = Some(true)),
        patch("find-process-mode", |r| {
            r.find_process_mode = Some(FindProcessMode::Always)
        }),
        patch("unified-delay", |r| r.unified_delay = Some(true)),
        patch("authentication", |r| {
            r.authentication = Some(vec!["user:pass".into()])
        }),
        patch("geo-auto-update", |r| r.geo_auto_update = Some(true)),
        patch("geo-update-interval", |r| r.geo_update_interval = Some(12)),
        patch("geox-url", |r| {
            r.geox_url
                .insert("mmdb".into(), "http://127.0.0.1:1/mmdb".into());
        }),
        patch("tun", |r| {
            r.tun = Some(TunPatch {
                enable: false,
                device: Some("utun-k".into()),
                auto_route: Some(false),
            });
        }),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_setting_a_patch_moves_is_a_change_carrying_the_settings_in_force() {
    let rig = Rig::new(SELECT).await;
    let mut seq = rig.wait_taken(1).await[0].seq;
    for (name, request) in patches() {
        let before = rig.engine.general().await.unwrap();
        let answered = rig
            .engine
            .update_as(Origin::Controller, request)
            .await
            .unwrap();
        seq += 1;
        assert_eq!(answered, seq, "{name} moved nothing");
        let after = rig.engine.general().await.unwrap();
        assert_ne!(before, after, "{name}");
        assert_eq!(
            rig.wait_taken(1).await,
            [StateChange {
                seq,
                origin: Origin::Controller,
                change: Change::General(Box::new(after)),
            }],
            "{name}"
        );
    }
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn standalone_restore_respects_membership_and_the_profile_switch() {
    let rig = Rig::new(SELECT).await;
    let apply = || {
        rig.engine.setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::from([("G".to_string(), "REJECT".to_string())]),
            options: CoreOptions::default(),
        })
    };
    let config = rig._home.path().join("config.yaml");
    let file = rig._home.path().join("selected.bin");
    apply().await.unwrap();
    assert_eq!(rig.engine.selections()["G"], "REJECT");
    rig.engine.select("G", "DIRECT").await.unwrap();
    assert!(!file.exists());

    rig.engine.set_profile_controller(true);
    apply().await.unwrap();
    assert!(rig.engine.selections().is_empty());
    rig.engine.select("G", "REJECT").await.unwrap();
    let saved = std::fs::read(&file).unwrap();
    std::fs::write(&config, SELECT.replace("DIRECT, REJECT", "DIRECT")).unwrap();
    apply().await.unwrap();
    assert!(rig.engine.selections().is_empty());
    std::fs::write(
        &config,
        format!("{SELECT}\nprofile: {{store-selected: false}}\n"),
    )
    .unwrap();
    apply().await.unwrap();
    assert!(rig.engine.selections().is_empty());
    rig.engine.select("G", "DIRECT").await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    std::fs::write(&config, SELECT).unwrap();
    apply().await.unwrap();
    assert_eq!(rig.engine.selections()["G"], "REJECT");

    rig.engine.set_profile_controller(false);
    apply().await.unwrap();
    rig.engine.select("G", "DIRECT").await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn a_home_taken_again_after_another_is_read_from_its_own_selection_file() {
    let rig = Rig::new(SELECT).await;
    rig.engine.set_profile_controller(true);
    let apply = || {
        rig.engine.setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
    };
    let init = |home: &std::path::Path| {
        let home = home.to_str().unwrap().to_string();
        let engine = rig.engine.clone();
        async move { engine.init_async(&home, 0).await.unwrap() }
    };
    let file = rig._home.path().join("selected.bin");
    apply().await.unwrap();
    rig.engine.select("G", "REJECT").await.unwrap();
    assert!(file.is_file());

    let other = tempfile::tempdir().unwrap();
    init(other.path()).await;
    // What a new directory under the same name would hold.
    std::fs::remove_file(&file).unwrap();
    init(rig._home.path()).await;
    apply().await.unwrap();
    assert_ne!(
        rig.engine.selections().get("G").map(String::as_str),
        Some("REJECT")
    );
    rig.engine.select("G", "REJECT").await.unwrap();
    assert!(file.is_file());
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn an_unreadable_selection_file_does_not_prevent_apply_or_reload() {
    let rig = Rig::new(SELECT).await;
    let file = rig._home.path().join("selected.bin");
    std::fs::create_dir(&file).unwrap();
    rig.engine.set_profile_controller(true);
    let apply = || {
        rig.engine.setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
    };
    apply().await.unwrap();
    rig.engine.select("G", "REJECT").await.unwrap();
    assert!(file.is_dir());
    apply().await.unwrap();
    assert!(rig.engine.selections().is_empty());
    std::fs::remove_dir(&file).unwrap();
    apply().await.unwrap();
    rig.engine.select("G", "REJECT").await.unwrap();
    assert!(file.is_file());
    rig.engine.shutdown().await;
}

#[tokio::test]
async fn restoring_a_provider_pick_publishes_a_core_selection_after_apply() {
    let initial = "proxies: [{name: late, type: direct}]\nproxy-groups: [{name: G, type: select, proxies: [DIRECT, late]}]\n";
    let rig = Rig::new(initial).await;
    rig.engine.set_profile_controller(true);
    let apply = || {
        rig.engine.setup(SetupRequest {
            source: concord_engine::ProfileSource::Working,
            selected: BTreeMap::new(),
            options: CoreOptions::default(),
        })
    };
    apply().await.unwrap();
    rig.engine.select("G", "late").await.unwrap();
    let _ = rig.wait_taken(1).await;
    std::fs::write(
        rig._home.path().join("nodes.yaml"),
        "proxies: [{name: late, type: direct}]\n",
    )
    .unwrap();
    let profile = "proxy-providers: {p: {type: file, path: nodes.yaml}}
proxy-groups: [{name: G, type: select, proxies: [DIRECT], use: [p]}]
";
    std::fs::write(rig._home.path().join("config.yaml"), profile).unwrap();
    apply().await.unwrap();
    let changes = tokio::time::timeout(Duration::from_secs(5), async {
        let mut changes = Vec::new();
        loop {
            changes.extend(rig.taken());
            if changes
                .iter()
                .any(|change| matches!(change.change, Change::Selected { .. }))
            {
                return changes;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let applied = changes
        .iter()
        .find(|change| matches!(change.change, Change::Applied))
        .unwrap();
    let selected = changes.iter().find(|event| {
        matches!(&event.change, Change::Selected { group, proxy } if group == "G" && proxy == "late")
    }).unwrap();
    assert_eq!(selected.origin, Origin::Core);
    assert!(selected.seq > applied.seq);
    rig.engine.shutdown().await;
}

trait TestDelay {
    async fn test_delay(&self, name: &str, url: &str, timeout: u64) -> concord_common::DelayResult;
}

impl TestDelay for Engine {
    async fn test_delay(&self, name: &str, url: &str, timeout: u64) -> concord_common::DelayResult {
        let (named, expected) = (concord_engine::DelayTarget::Named, Default::default());
        self.prepare_delay(url, expected, timeout)
            .run(&named, name)
            .await
    }
}
