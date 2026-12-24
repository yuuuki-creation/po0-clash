#![allow(
    clippy::disallowed_methods,
    reason = "the dashboards here are the outside world, not the core's own sockets"
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use concord_api::{
    Control, ControlOptions, ControlService, Delivery, EventBus, LogBridge, Origin, Reload,
};
use concord_common::sync::lock;
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::types::*;
use concord_test_support::port_to_bind_later;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::layer::SubscriberExt;

const PATIENCE: Duration = Duration::from_secs(10);

const PROFILE: &str = "mixed-port: 0
proxies:
  - {name: local, type: socks5, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: G, type: select, proxies: [DIRECT, local, REJECT]}
  - {name: auto, type: url-test, proxies: [DIRECT, local], url: 'http://127.0.0.1:1/', lazy: true}
rules:
  - DOMAIN-SUFFIX,example.test,REJECT
  - MATCH,G
";

/// The home's `config.yaml`, applied whole.
fn whole(home: &std::path::Path) -> ConfigApplyParams {
    whole_with(home, ApplySetup::default())
}

/// The home's `config.yaml`, applied whole with `setup`.
fn whole_with(home: &std::path::Path, setup: ApplySetup) -> ConfigApplyParams {
    ConfigApplyParams {
        source: ApplySource::Whole {
            path: home.join("config.yaml").to_str().unwrap().to_string(),
            setup,
        },
    }
}

struct Rig {
    control: Arc<Control>,
    bus: Arc<EventBus>,
    port: u16,
    secret: &'static str,
    stop: CancellationToken,
    served: tokio::task::JoinHandle<()>,
    _dir: tempfile::TempDir,
}

impl Rig {
    async fn new(profile_controller: bool) -> Rig {
        Rig::with_profile(profile_controller, PROFILE).await
    }

    async fn with_profile(profile_controller: bool, profile: &str) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new();
        let engine = Engine::new(EngineConfig {
            sink: bus.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let control = Control::new(
            engine,
            bus.clone(),
            ControlOptions {
                profile_controller,
                ..ControlOptions::default()
            },
        );
        control
            .core_init(CoreInitParams {
                home: dir.path().to_str().unwrap().to_string(),
                sdk_int: None,
            })
            .await
            .unwrap();
        let port = port_to_bind_later();
        let secret = "s3cret";
        let mut profile = profile.to_string();
        if profile_controller {
            profile.push_str(&format!(
                "external-controller: 127.0.0.1:{port}\nsecret: {secret}\n"
            ));
        }
        std::fs::write(dir.path().join("config.yaml"), profile).unwrap();
        if profile_controller {
            control
                .reload_profile_as(Origin::Host, Reload::Started)
                .await
                .unwrap();
        } else {
            control.config_apply(whole(dir.path())).await.unwrap();
        }
        let stop = CancellationToken::new();
        let served = tokio::spawn(concord_controller::serve(control.clone(), stop.clone()));
        let rig = Rig {
            control,
            bus,
            port,
            secret,
            stop,
            served,
            _dir: dir,
        };
        if !profile_controller {
            rig.listen(port).await;
        }
        rig.wait_open(port).await;
        rig
    }

    async fn listen(&self, port: u16) {
        self.control
            .config_patch(ConfigPatchParams {
                external_controller: Some(format!("127.0.0.1:{port}")),
                secret: Some(self.secret.to_string()),
                ..ConfigPatchParams::default()
            })
            .await
            .unwrap();
    }

    async fn wait_open(&self, port: u16) {
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the controller did not open {port}");
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Reply {
        let auth = format!("Bearer {}", self.secret);
        raw(self.port, method, path, &[("Authorization", &auth)], body).await
    }
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| panic!("not JSON: {}", self.body))
    }
}

async fn raw(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Reply {
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    raw_text(port, method, path, headers, &body).await
}

async fn raw_text(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Reply {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    timeout(PATIENCE, stream.read_to_end(&mut bytes))
        .await
        .expect("the reply did not end")
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Reply {
        status,
        head: head.to_ascii_lowercase(),
        body: body.to_string(),
    }
}

/// The first JSON line of a chunked push.
async fn first_line(port: u16, path: &str, secret: &str) -> Value {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut reader = BufReader::new(stream);
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {secret}\r\n\r\n");
    reader
        .get_mut()
        .write_all(request.as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    loop {
        line.clear();
        timeout(PATIENCE, reader.read_line(&mut line))
            .await
            .expect("no line arrived")
            .unwrap();
        if line.trim_start().starts_with('{') {
            return serde_json::from_str(line.trim()).unwrap();
        }
    }
}

async fn state_events(control: &Control) -> concord_api::EventStream<CoreEvent> {
    control
        .events_watch(EventsWatchParams {
            state: true,
            ..EventsWatchParams::default()
        })
        .await
        .unwrap()
        .events
}

async fn next_change(
    events: &mut concord_api::EventStream<CoreEvent>,
) -> (ChangeOrigin, StateChangeKind) {
    loop {
        match timeout(PATIENCE, events.next()).await {
            Ok(Some(Delivery::Event {
                data: CoreEvent::StateChanged { origin, change, .. },
                ..
            })) => return (origin, change),
            Ok(Some(Delivery::Event { .. })) => {}
            other => panic!("no state change: {:?}", other.map(|item| item.is_some())),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_secret_guards_every_route_and_a_websocket_may_pass_it_as_a_token() {
    let rig = Rig::new(false).await;
    let open = raw(rig.port, "GET", "/", &[], None).await;
    assert_eq!(open.status, 401);
    assert_eq!(open.json(), json!({ "message": "Unauthorized" }));
    let hello = rig.call("GET", "/", None).await;
    assert_eq!(hello.json(), json!({ "hello": "concord" }));
    let version = rig.call("GET", "/version", None).await.json();
    assert_eq!(version["meta"], true);
    assert!(version["version"].as_str().unwrap().starts_with('v'));

    let url = format!("ws://127.0.0.1:{}/memory?token={}", rig.port, rig.secret);
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let first = timeout(PATIENCE, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let first: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(first, json!({ "inuse": 0, "oslimit": 0 }));
    let refused = format!("ws://127.0.0.1:{}/memory?token=wrong", rig.port);
    assert!(tokio_tungstenite::connect_async(refused).await.is_err());
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_preflight_needs_no_secret_and_gets_mihomos_cors() {
    let rig = Rig::new(false).await;
    let reply = raw(
        rig.port,
        "OPTIONS",
        "/proxies",
        &[
            ("Origin", "http://board"),
            ("Access-Control-Request-Method", "PUT"),
            ("Access-Control-Request-Headers", "authorization"),
        ],
        None,
    )
    .await;
    assert_eq!(reply.status, 200);
    assert!(reply.head.contains("access-control-allow-origin: *"));
    assert!(reply.head.contains("access-control-allow-methods: put"));
    let actual = raw(rig.port, "GET", "/", &[("Origin", "http://board")], None).await;
    assert!(actual.head.contains("access-control-allow-origin: *"));
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_that_lists_origins_lets_only_those_call_from_a_browser() {
    let rig = Rig::new(false).await;
    // A settings change drops the listener with every connection it accepted and binds again,
    // so once this one ends, the next connection can only reach the new listener.
    let mut held = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    rig.control
        .config_patch(ConfigPatchParams {
            external_controller_cors: Some(ControllerCorsPatch {
                allow_origins: Some(vec!["http://board".into()]),
                allow_private_network: None,
            }),
            ..ConfigPatchParams::default()
        })
        .await
        .unwrap();
    let ended = timeout(PATIENCE, held.read(&mut [0; 1]))
        .await
        .expect("the old listener stayed up");
    assert!(!matches!(ended, Ok(1..)), "{ended:?}");
    rig.wait_open(rig.port).await;
    let listed = from_origin(&rig, "http://board").await;
    assert!(
        listed
            .head
            .contains("access-control-allow-origin: http://board")
    );
    let other = from_origin(&rig, "http://other").await;
    assert!(!other.head.contains("access-control-allow-origin"));
    rig.control.shutdown().await;
}

const LISTED_CORS: &str =
    "external-controller-cors: {allow-origins: ['http://board'], allow-private-network: false}\n";

async fn from_origin(rig: &Rig, origin: &str) -> Reply {
    raw(rig.port, "GET", "/", &[("Origin", origin)], None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_on_its_own_takes_the_allowed_origins_from_its_profile() {
    let rig = Rig::with_profile(true, &format!("{PROFILE}{LISTED_CORS}")).await;
    let listed = from_origin(&rig, "http://board").await;
    assert!(
        listed
            .head
            .contains("access-control-allow-origin: http://board")
    );
    let other = from_origin(&rig, "http://other").await;
    assert!(!other.head.contains("access-control-allow-origin"));
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_embedded_core_ignores_the_profiles_allowed_origins_and_notes_it() {
    let rig = Rig::with_profile(false, &format!("{PROFILE}{LISTED_CORS}")).await;
    let applied = rig
        .control
        .config_apply(whole(rig._dir.path()))
        .await
        .unwrap();
    assert!(
        applied.warnings.iter().any(|warning| {
            warning.code.as_deref() == Some("host_owned_key")
                && warning.level == "info"
                && warning.path == "external-controller-cors"
        }),
        "{:?}",
        applied.warnings
    );
    let other = from_origin(&rig, "http://other").await;
    assert!(other.head.contains("access-control-allow-origin: *"));
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn proxies_list_groups_and_nodes_and_a_pick_reaches_the_host_as_a_change() {
    let rig = Rig::new(false).await;
    let proxies = rig.call("GET", "/proxies", None).await.json();
    let group = &proxies["proxies"]["G"];
    assert_eq!(group["type"], "Selector");
    assert_eq!(group["now"], "DIRECT");
    assert_eq!(group["all"], json!(["DIRECT", "local", "REJECT"]));
    assert_eq!(proxies["proxies"]["local"]["type"], "Socks5");
    assert!(proxies["proxies"]["local"]["history"].is_array());
    assert!(proxies["proxies"]["GLOBAL"].is_object());
    assert_eq!(rig.call("GET", "/proxies/nope", None).await.status, 404);

    let mut events = state_events(&rig.control).await;
    let put = rig
        .call("PUT", "/proxies/G", Some(json!({ "name": "REJECT" })))
        .await;
    assert_eq!(put.status, 204);
    assert_eq!(
        next_change(&mut events).await,
        (
            ChangeOrigin::Controller,
            StateChangeKind::Selected {
                group: "G".into(),
                proxy: "REJECT".into()
            }
        )
    );
    assert_eq!(
        rig.call("GET", "/proxies/G", None).await.json()["now"],
        "REJECT"
    );
    let general = rig.control.config_general(Empty {}).await.unwrap();
    assert_eq!(
        general.selections.get("G").map(String::as_str),
        Some("REJECT")
    );

    let leaf = rig
        .call("PUT", "/proxies/local", Some(json!({ "name": "x" })))
        .await;
    assert_eq!(leaf.status, 400);
    assert_eq!(leaf.json(), json!({ "message": "Must be a Selector" }));
    let missing = rig
        .call("PUT", "/proxies/G", Some(json!({ "name": "nope" })))
        .await;
    assert_eq!(missing.status, 400);

    let groups = rig.call("GET", "/group", None).await.json();
    let names: Vec<&str> = groups["proxies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"G") && names.contains(&"auto") && !names.contains(&"local"));
    assert_eq!(rig.call("GET", "/group/local", None).await.status, 404);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delay_test_answers_as_mihomo_does() {
    let rig = Rig::new(false).await;
    let missing_timeout = rig
        .call("GET", "/proxies/local/delay?url=http://127.0.0.1:1/", None)
        .await;
    assert_eq!(missing_timeout.status, 400);
    let failed = rig
        .call(
            "GET",
            "/proxies/local/delay?url=http%3A%2F%2F127.0.0.1%3A1%2F&timeout=500",
            None,
        )
        .await;
    assert!(
        failed.status == 503 || failed.status == 504,
        "{}",
        failed.status
    );
    let group = rig
        .call(
            "GET",
            "/group/auto/delay?url=http://127.0.0.1:1/&timeout=500",
            None,
        )
        .await;
    assert_eq!(group.status, 504);
    assert_eq!(
        group.json(),
        json!({ "message": "get delay: all proxies timeout" })
    );
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_body_over_the_message_limit_is_refused_without_waiting_for_it() {
    let rig = Rig::new(false).await;
    let mut stream = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    let request = format!(
        "PATCH /configs HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\
         Authorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{{}}",
        rig.secret,
        concord_proto::MAX_MESSAGE + 1
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    let read = timeout(PATIENCE, stream.read_to_end(&mut reply)).await;
    assert!(
        read.is_ok(),
        "the server waited for the whole declared body"
    );
    let text = String::from_utf8_lossy(&reply);
    assert!(text.starts_with("HTTP/1.1 400"), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_patch_changes_what_concord_changes_live_and_refuses_the_rest_whole() {
    let rig = Rig::new(false).await;
    let configs = rig.call("GET", "/configs", None).await.json();
    assert_eq!(configs["mode"], "rule");
    assert_eq!(configs["log-level"], "info");
    assert!(configs["tun"].is_object());

    let mut events = state_events(&rig.control).await;
    let patch = rig
        .call("PATCH", "/configs", Some(json!({ "mode": "global" })))
        .await;
    assert_eq!(patch.status, 204);
    let (origin, change) = next_change(&mut events).await;
    assert_eq!(origin, ChangeOrigin::Controller);
    assert!(
        matches!(change, StateChangeKind::General(ref general) if general.mode == TunnelMode::Global)
    );
    assert_eq!(
        rig.call("GET", "/configs", None).await.json()["mode"],
        "global"
    );

    let refused = rig
        .call(
            "PATCH",
            "/configs",
            Some(json!({ "mode": "direct", "port": 7890 })),
        )
        .await;
    assert_eq!(refused.status, 400);
    assert!(refused.json()["message"].as_str().unwrap().contains("port"));
    assert_eq!(
        rig.call("GET", "/configs", None).await.json()["mode"],
        "global"
    );
    let refused = rig
        .call(
            "PATCH",
            "/configs",
            Some(json!({ "mode": "everything", "allow-lan": true })),
        )
        .await;
    assert_eq!(refused.status, 400);
    let configs = rig.call("GET", "/configs", None).await.json();
    assert_eq!(configs["mode"], "global");
    assert_eq!(configs["allow-lan"], false, "{configs}");

    let tun = rig
        .call(
            "PATCH",
            "/configs",
            Some(json!({ "tun": { "enable": true } })),
        )
        .await;
    assert_eq!(tun.status, 400);
    let reload = rig
        .call("PUT", "/configs", Some(json!({ "path": "" })))
        .await;
    assert_eq!(reload.status, 405);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_patch_checks_each_duplicate_before_changing_the_running_config() {
    let rig = Rig::new(true).await;
    let auth = format!("Bearer {}", rig.secret);
    let headers = [("Authorization", auth.as_str())];
    let patch = async |body: &str| raw_text(rig.port, "PATCH", "/configs", &headers, body).await;
    let before = rig.call("GET", "/configs", None).await.json();
    let ipv6 = !before["ipv6"].as_bool().unwrap();
    for body in [
        format!(r#"{{"mode":"global","ipv6":[],"ipv6":{ipv6}}}"#),
        format!(r#"{{"mode":"global","IPv6":"wrong","ipv6":{ipv6}}}"#),
        r#"{"mode":"global","tun":{"enable":[],"enable":false}}"#.to_string(),
        r#"{"mode":"global","tun":{"device":[]},"TUN":{"device":"utun-k"}}"#.to_string(),
        r#"{"mode":"sideways","MODE":"global"}"#.to_string(),
        r#"{"mode":"global","find-process-mode":"invalid","Find-Process-Mode":"always"}"#
            .to_string(),
        r#"{"mode":"global","lan-allowed-ips":["10.0.0.0/8","bad"],"LAN-ALLOWED-IPS":[]}"#
            .to_string(),
        r#"{"mode":"global","lan-disallowed-ips":["::/129"],"LAN-DISALLOWED-IPS":[]}"#.to_string(),
    ] {
        let refused = patch(&body).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        let active = rig.call("GET", "/configs", None).await.json();
        assert_eq!(active["mode"], before["mode"], "{body}");
        assert_eq!(active["ipv6"], before["ipv6"], "{body}");
        assert_eq!(active["tun"], before["tun"], "{body}");
        assert_eq!(
            active["find-process-mode"], before["find-process-mode"],
            "{body}"
        );
        assert_eq!(
            active["lan-allowed-ips"], before["lan-allowed-ips"],
            "{body}"
        );
        assert_eq!(
            active["lan-disallowed-ips"], before["lan-disallowed-ips"],
            "{body}"
        );
    }

    let legal = format!(r#"{{"ipv6":{},"IPv6":{ipv6},"Mode":"global"}}"#, !ipv6);
    assert_eq!(patch(&legal).await.status, 204);
    let active = rig.call("GET", "/configs", None).await.json();
    assert_eq!(active["mode"], "global");
    assert_eq!(active["ipv6"], ipv6);
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_patch_folds_known_keys_and_preserves_unknown_tun_keys() {
    let rig = Rig::new(true).await;
    let auth = format!("Bearer {}", rig.secret);
    let headers = [("Authorization", auth.as_str())];
    let patch = async |body: &str| raw_text(rig.port, "PATCH", "/configs", &headers, body).await;
    let before = rig.call("GET", "/configs", None).await.json();
    for body in [
        r#"{"mode":"global","find-proceſs-mode":[]}"#,
        r#"{"mode":"global","tun":{"vendor-opt":1,"VENDOR-OPT":null}}"#,
    ] {
        let refused = patch(body).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        let active = rig.call("GET", "/configs", None).await.json();
        assert_eq!(active["mode"], before["mode"], "{body}");
        assert_eq!(
            active["find-process-mode"], before["find-process-mode"],
            "{body}"
        );
        assert_eq!(active["tun"], before["tun"], "{body}");
    }
    let legal = r#"{"mode":"global","Find-Proceſs-Mode":"ALWAYS","tun":{"StacK":[],"vendor-opt":1,"vendor-opt":null}}"#;
    assert_eq!(patch(legal).await.status, 204);
    let active = rig.call("GET", "/configs", None).await.json();
    assert_eq!(active["mode"], "global");
    assert_eq!(active["find-process-mode"], "always");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_on_its_own_takes_the_controller_from_its_profile_and_reloads_a_payload() {
    let rig = Rig::new(true).await;
    assert_eq!(rig.call("GET", "/", None).await.status, 200);
    let pick = rig
        .call("PUT", "/proxies/G", Some(json!({ "name": "REJECT" })))
        .await;
    assert_eq!(pick.status, 204, "{}", pick.body);
    let payload = format!("{PROFILE}mode: direct\n");
    let reload = rig
        .call("PUT", "/configs", Some(json!({ "payload": payload })))
        .await;
    assert_eq!(reload.status, 204, "{}", reload.body);
    let configs = rig.call("GET", "/configs", None).await.json();
    assert_eq!(configs["mode"], "direct", "{configs}");
    assert_eq!(
        rig.call("GET", "/proxies/G", None).await.json()["now"],
        "REJECT",
        "a reload keeps the picks, as mihomo's cache file does"
    );
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tun_stack_is_neither_reported_nor_refused() {
    let rig = Rig::with_profile(true, &format!("{PROFILE}tun: {{stack: system}}\n")).await;
    let reported = |configs: Value| configs["tun"].get("stack").cloned();
    assert_eq!(
        reported(rig.call("GET", "/configs", None).await.json()),
        None
    );
    for stack in [json!("gvisor"), json!("bogus"), json!(1)] {
        let patch = json!({ "tun": { "enable": false, "stack": stack } });
        assert_eq!(rig.call("PATCH", "/configs", Some(patch)).await.status, 204);
    }
    assert_eq!(
        reported(rig.call("GET", "/configs", None).await.json()),
        None
    );
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_connections_and_providers_have_mihomos_shape() {
    let rig = Rig::new(false).await;
    let rules = rig.call("GET", "/rules", None).await.json();
    let first = &rules["rules"][0];
    assert_eq!(first["index"], 0);
    assert_eq!(first["payload"], "example.test");
    assert_eq!(first["proxy"], "REJECT");
    assert_eq!(first["size"], -1);

    let connections = rig.call("GET", "/connections", None).await.json();
    for key in ["downloadTotal", "uploadTotal", "connections", "memory"] {
        assert!(connections.get(key).is_some(), "{key}");
    }
    assert_eq!(rig.call("DELETE", "/connections", None).await.status, 204);
    assert_eq!(
        rig.call("DELETE", "/connections/123", None).await.status,
        204
    );

    let providers = rig.call("GET", "/providers/proxies", None).await.json();
    assert_eq!(
        providers["providers"]["default"]["vehicleType"],
        "Compatible"
    );
    assert_eq!(
        rig.call("GET", "/providers/rules", None).await.json(),
        json!({ "providers": {} })
    );
    assert_eq!(
        rig.call("GET", "/providers/proxies/nope", None)
            .await
            .status,
        404
    );

    let traffic = first_line(rig.port, "/traffic", rig.secret).await;
    for key in ["up", "down", "upTotal", "downTotal"] {
        assert!(traffic.get(key).is_some(), "{key}");
    }
    assert_eq!(
        rig.call("POST", "/cache/fakeip/flush", None).await.status,
        204
    );
    assert_eq!(rig.call("POST", "/restart", None).await.status, 501);
    assert_eq!(rig.call("GET", "/nowhere", None).await.status, 404);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_address_moves_the_controller_and_an_empty_one_closes_it() {
    let rig = Rig::new(false).await;
    let moved = port_to_bind_later();
    rig.listen(moved).await;
    rig.wait_open(moved).await;
    assert!(TcpStream::connect(("127.0.0.1", rig.port)).await.is_err());
    rig.control
        .config_patch(ConfigPatchParams {
            external_controller: Some(String::new()),
            ..ConfigPatchParams::default()
        })
        .await
        .unwrap();
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", moved)).await.is_err() {
            rig.control.shutdown().await;
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the controller stayed open");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_controller_returns_only_after_its_sessions_end() {
    let mut rig = Rig::new(false).await;
    let stream = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    let mut reader = BufReader::new(stream);
    let request = format!(
        "GET /traffic HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
        rig.secret
    );
    reader
        .get_mut()
        .write_all(request.as_bytes())
        .await
        .unwrap();
    let mut head = String::new();
    timeout(PATIENCE, reader.read_line(&mut head))
        .await
        .expect("the push did not start")
        .unwrap();
    rig.stop.cancel();
    timeout(PATIENCE, &mut rig.served)
        .await
        .expect("serve did not return")
        .unwrap();
    let mut rest = Vec::new();
    timeout(PATIENCE, reader.read_to_end(&mut rest))
        .await
        .expect("the push outlived the controller")
        .unwrap();
    assert!(TcpStream::connect(("127.0.0.1", rig.port)).await.is_err());
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_controller_outlives_an_engine_stop() {
    let rig = Rig::new(false).await;
    rig.control.engine_start(Empty {}).await.unwrap();
    rig.control.engine_stop(Empty {}).await.unwrap();
    assert_eq!(rig.call("GET", "/proxies", None).await.status, 200);
    rig.control.shutdown().await;
}

/// Serves whatever `body` holds at the time of each request.
#[tokio::test]
async fn connections_past_the_limit_wait_for_a_place() {
    let rig = Rig::new(false).await;
    let mut socket = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    let upgrade = format!(
        "GET /traffic?token={} HTTP/1.1\r\nHost: a\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        rig.secret
    );
    socket.write_all(upgrade.as_bytes()).await.unwrap();
    assert!(read_http_head(&mut socket).await);
    let mut idle = Vec::new();
    for _ in 1..256 {
        idle.push(TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap());
    }
    let mut waiting = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    waiting
        .write_all(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n")
        .await
        .unwrap();
    let mut byte = [0];
    assert!(
        timeout(Duration::from_millis(300), waiting.read(&mut byte))
            .await
            .is_err(),
        "a connection past the limit was served"
    );
    drop(socket);
    timeout(PATIENCE, waiting.read_exact(&mut byte))
        .await
        .expect("the WebSocket's place was not given back")
        .unwrap();
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_client_that_stalls_is_dropped() {
    let rig = Rig::new(false).await;
    let mut idle = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    idle.write_all(b"GET / HTTP/1.1\r\nHost: a\r\n\r\n")
        .await
        .unwrap();
    assert!(read_http_head(&mut idle).await);
    let mut body = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    let request = format!(
        "PATCH /configs HTTP/1.1\r\nHost: a\r\nAuthorization: Bearer {}\r\n\
         Expect: 100-continue\r\nContent-Length: 10\r\n\r\n",
        rig.secret
    );
    body.write_all(request.as_bytes()).await.unwrap();
    assert!(read_http_head(&mut body).await);
    // Both of the controller's timers are set; only they and the guard remain.
    tokio::time::pause();
    let guard = Duration::from_secs(300);
    let mut rest = Vec::new();
    timeout(guard, idle.read_to_end(&mut rest))
        .await
        .expect("an idle connection was kept")
        .unwrap();
    rest.clear();
    timeout(guard, body.read_to_end(&mut rest))
        .await
        .expect("a stalled body was waited for")
        .unwrap();
    assert!(rest.starts_with(b"HTTP/1.1 400"), "{rest:?}");
    tokio::time::resume();
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_websocket_that_declares_a_long_frame_is_closed() {
    let rig = Rig::new(false).await;
    let mut socket = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
    let upgrade = format!(
        "GET /traffic?token={} HTTP/1.1\r\nHost: a\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        rig.secret
    );
    socket.write_all(upgrade.as_bytes()).await.unwrap();
    assert!(read_http_head(&mut socket).await);
    // A masked text frame's header declaring 1 MiB, and none of its payload.
    socket
        .write_all(&[0x81, 0xff, 0, 0, 0, 0, 0, 0x10, 0, 0, 1, 2, 3, 4])
        .await
        .unwrap();
    timeout(Duration::from_secs(5), async {
        let mut buf = [0; 1024];
        while matches!(socket.read(&mut buf).await, Ok(1..)) {}
    })
    .await
    .expect("the controller waited for the frame");
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_connections_interval_has_a_floor() {
    let rig = Rig::new(false).await;
    let url = format!(
        "ws://127.0.0.1:{}/connections?interval=1&token={}",
        rig.port, rig.secret
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut frames = 0;
    let _ = timeout(Duration::from_millis(500), async {
        while socket.next().await.is_some() {
            frames += 1;
        }
    })
    .await;
    assert!((1..=7).contains(&frames), "{frames} frames in 500 ms");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_two_providers_share_reaches_the_one_the_path_names() {
    let answering = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let answers = answering.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = answering.accept().await {
            tokio::spawn(serve_http_connect_204(stream));
        }
    });
    let nodes = |kind: &str, port: u16, extra: &str| {
        format!("proxies:\n  - {{name: n, type: {kind}, server: 127.0.0.1, port: {port}}}\n{extra}")
    };
    let rules = |domain: &str| format!("payload:\n  - '{domain}'\n");
    let first = Arc::new(Mutex::new(nodes("socks5", 1, "")));
    let second = Arc::new(Mutex::new(nodes("http", answers, "")));
    let ruled = Arc::new(Mutex::new(rules("example.test")));
    let (socks, http, domains) = (
        subscription(first.clone()).await,
        subscription(second.clone()).await,
        subscription(ruled.clone()).await,
    );
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
proxy-providers:
  first: {{type: http, url: 'http://{socks}/p', path: providers/1.yaml, interval: 0}}
  second: {{type: http, url: 'http://{http}/p', path: providers/2.yaml, interval: 0}}
rule-providers:
  first: {{type: http, behavior: domain, url: 'http://{domains}/r', path: providers/r.yaml}}
proxy-groups:
  - {{name: Only, type: select, use: [second]}}
  - {{name: Both, type: select, use: [first, second]}}
rules:
  - RULE-SET,first,REJECT
  - MATCH,DIRECT
"
        ),
    )
    .await;
    let count = async || {
        let listed = rig.call("GET", "/providers/rules", None).await.json();
        listed["providers"]["first"]["ruleCount"].clone()
    };
    let members = async || {
        let listed = rig
            .call("GET", "/providers/proxies/first", None)
            .await
            .json();
        listed["proxies"].as_array().map_or(0, Vec::len)
    };
    for (provider, kind) in [("first", "Socks5"), ("second", "Http")] {
        let path = format!("/providers/proxies/{provider}");
        let update = rig.call("PUT", &path, None).await;
        assert_eq!(update.status, 204, "{}", update.body);
        let member = rig.call("GET", &format!("{path}/n"), None).await.json();
        assert_eq!(member["type"], kind, "{member}");
    }
    let update = rig.call("PUT", "/providers/rules/first", None).await;
    assert_eq!(update.status, 204, "{}", update.body);

    *lock(&first) = nodes("socks5", 1, "  - {name: m, type: direct}\n");
    *lock(&ruled) = "payload:\n  - 'a.test'\n  - 'b.test'\n".to_string();
    let rules_before = count().await;
    let update = rig.call("PUT", "/providers/proxies/first", None).await;
    assert_eq!(update.status, 204, "{}", update.body);
    assert_eq!((members().await, count().await), (2, rules_before));
    *lock(&first) = nodes("socks5", 1, "");
    let update = rig.call("PUT", "/providers/rules/first", None).await;
    assert_eq!(update.status, 204, "{}", update.body);
    assert_eq!((members().await, count().await), (2, json!(2)));

    *lock(&second) = nodes("http", answers, "  - {name: m, type: direct}\n");
    let missing = rig.call("PUT", "/providers/rules/second", None).await;
    assert_eq!(missing.status, 404, "{}", missing.body);
    let listed = rig
        .call("GET", "/providers/proxies/second", None)
        .await
        .json();
    assert_eq!(
        listed["proxies"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );

    // `Only` takes the node of `second`; a rule reaches the one of `first` by the name.
    let query = "url=http://127.0.0.1:80/&timeout=2000";
    for (path, status) in [
        (
            format!("/providers/proxies/second/n/healthcheck?{query}"),
            200,
        ),
        (
            format!("/providers/proxies/first/n/healthcheck?{query}"),
            503,
        ),
        (format!("/group/Only/delay?{query}"), 200),
        (
            format!("/providers/proxies/first/none/healthcheck?{query}"),
            404,
        ),
        ("/providers/proxies/first/none/healthcheck".to_string(), 404),
    ] {
        let tested = rig.call("GET", &path, None).await;
        assert_eq!(tested.status, status, "{path}: {}", tested.body);
    }
    let both = rig
        .call("GET", &format!("/group/Both/delay?{query}"), None)
        .await;
    assert_eq!(both.status, 200, "{}", both.body);
    assert!(both.json()["n"].as_i64() > Some(0), "{}", both.body);
    // Each already has the tests above; the group adds one to both.
    for (provider, count) in [("first", 2), ("second", 3)] {
        let path = format!("/providers/proxies/{provider}/n");
        let node = rig.call("GET", &path, None).await.json();
        let tests = &node["extra"]["http://127.0.0.1:80/"]["history"];
        assert_eq!(
            tests.as_array().map(Vec::len),
            Some(count),
            "{provider}: {node}"
        );
    }
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_reload_body_of_the_wrong_type_changes_nothing() {
    let rig = Rig::new(true).await;
    let auth = format!("Bearer {}", rig.secret);
    let headers = [("Authorization", auth.as_str())];
    let put = |body| raw_text(rig.port, "PUT", "/configs", &headers, body);
    for body in [
        r#"["mode: global\nrules: ['MATCH,REJECT']", null]"#,
        r#"[null, "mode: global\nrules: ['MATCH,REJECT']"]"#,
        r#"{"path": 1}"#,
        r#"{"Path": 1}"#,
        r#"{"PAYLOAD": [], "payload": "mode: global"}"#,
        r#"{"Payload":[],"Payload":"mode: global"}"#,
        r#"{"payload": "rules: []", "path": []}"#,
        "[]",
    ] {
        let working = rig._dir.path().join("config.yaml");
        let before = std::fs::read(&working).unwrap();
        let refused = put(body).await;
        assert_eq!(refused.status, 400, "{body}: {}", refused.body);
        assert_eq!(std::fs::read(&working).unwrap(), before, "{body}");
        let running = rig.call("GET", "/configs", None).await.json();
        assert_eq!(running["mode"], "rule", "{body}: {running}");
    }
    let applied = put(r#"{"payload":"mode: rule","PAYLOAD":"mode: rule","payload":"mode: global","Payload":null,"Path":"/ignored.yaml"}"#).await;
    assert_eq!(applied.status, 204, "{}", applied.body);
    let running = rig.call("GET", "/configs", None).await.json();
    assert_eq!(running["mode"], "global");
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_proxy_delay_keeps_the_callers_timeout_over_the_nodes_own() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(600)).await;
                serve_http_connect_204(stream).await;
            });
        }
    });
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
proxies:
  - {{name: s, type: http, server: 127.0.0.1, port: {slow}}}
proxy-groups:
  - {{name: Timed, type: url-test, proxies: [s], url: 'http://127.0.0.1:80/', timeout: 9000, lazy: true}}
rules:
  - MATCH,DIRECT
"
        ),
    )
    .await;
    for (path, status) in [("/proxies/s", 504), ("/group/Timed", 200)] {
        let path = format!("{path}/delay?url=http://127.0.0.1:80/&timeout=100");
        let tested = rig.call("GET", &path, None).await;
        assert_eq!(tested.status, status, "{path}: {}", tested.body);
    }
    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_websocket_of_another_version_is_told_which_to_use() {
    let rig = Rig::new(false).await;
    for (headers, status, told) in [
        (
            "Connection: Upgrade\r\nSec-WebSocket-Version: 8",
            "426",
            true,
        ),
        (
            "Connection: close\r\nSec-WebSocket-Version: 13",
            "400",
            false,
        ),
        (
            "Connection: Upgrade\r\nSec-WebSocket-Version: \u{e9}",
            "426",
            true,
        ),
    ] {
        let mut socket = TcpStream::connect(("127.0.0.1", rig.port)).await.unwrap();
        let upgrade = format!(
            "GET /traffic?token={} HTTP/1.1\r\nHost: a\r\nUpgrade: websocket\r\n{headers}\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
            rig.secret
        );
        socket.write_all(upgrade.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).await.unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
        assert!(head.starts_with(&format!("http/1.1 {status}")), "{head}");
        assert_eq!(head.contains("sec-websocket-version: 13"), told, "{head}");
    }
    rig.control.shutdown().await;
}

async fn subscription(body: Arc<Mutex<String>>) -> SocketAddr {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let body = lock(&body).clone();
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
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    addr
}

fn provider_nodes(groups: &ProxyGroups) -> Vec<&str> {
    groups
        .nodes
        .iter()
        .filter(|node| node.provider.as_deref() == Some("sub"))
        .map(|node| node.name.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_update_from_a_dashboard_reaches_the_host_through_the_proxy_feed() {
    let body = Arc::new(Mutex::new(
        "proxies:\n  - {name: one, type: socks5, server: 127.0.0.1, port: 1}\n".to_string(),
    ));
    let server = subscription(body.clone()).await;
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
geox-url: {{mmdb: 'http://{server}/m', asn: 'http://{server}/a', geosite: 'http://{server}/g'}}
proxy-providers:
  sub: {{type: http, url: 'http://{server}/p', path: providers/p.yaml, interval: 0}}
proxy-groups:
  - {{name: G, type: select, use: [sub]}}
rules:
  - MATCH,DIRECT
"
        ),
    )
    .await;
    for _ in 0..200 {
        let groups = rig.control.proxy_groups(Empty {}).await.unwrap();
        if provider_nodes(&groups) == ["one"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let mut feed = rig
        .control
        .proxy_watch(ProxyWatchParams::default())
        .await
        .unwrap();
    let mut resources = rig
        .control
        .events_watch(EventsWatchParams::default())
        .await
        .unwrap()
        .events;
    assert_eq!(provider_nodes(feed.snapshot.as_ref().unwrap()), ["one"]);
    *lock(&body) =
        "proxies:\n  - {name: two, type: socks5, server: 127.0.0.1, port: 1}\n".to_string();
    let update = rig.call("PUT", "/providers/proxies/sub", None).await;
    assert_eq!(update.status, 204, "{}", update.body);

    let delta = loop {
        match timeout(PATIENCE, feed.events.next()).await {
            Ok(Some(Delivery::Event { data, .. })) if !data.nodes.is_empty() => break data,
            Ok(Some(_)) => {}
            other => panic!("no proxy delta: {:?}", other.map(|item| item.is_some())),
        }
    };
    assert!(delta.nodes.iter().any(|node| node.name == "two"));
    assert!(delta.removed.iter().any(|name| name == "one"));
    let groups = rig.control.proxy_groups(Empty {}).await.unwrap();
    assert_eq!(provider_nodes(&groups), ["two"]);
    let provider = rig.call("GET", "/providers/proxies/sub", None).await.json();
    assert_eq!(provider["proxies"][0]["name"], "two");
    while next_resource(&mut resources).await
        != (
            ResourceKind::ProxyProvider,
            "sub".into(),
            ResourcePhase::Updating,
        )
    {}
    assert_eq!(
        next_resource(&mut resources).await,
        (
            ResourceKind::ProxyProvider,
            "sub".into(),
            ResourcePhase::Updated
        )
    );

    let geo = rig.call("POST", "/configs/geo", None).await;
    assert_eq!(
        geo.status, 500,
        "the server answers with a provider, not a database"
    );
    let mut failed = Vec::new();
    while failed.len() < 3 {
        let (kind, name, phase) = next_resource(&mut resources).await;
        assert_eq!(kind, ResourceKind::Geo);
        if phase == ResourcePhase::Failed {
            failed.push(name);
        }
    }
    failed.sort();
    assert_eq!(failed, ["ASN", "GEOSITE", "MMDB"]);
    rig.control.shutdown().await;
}

async fn next_resource(
    events: &mut concord_api::EventStream<CoreEvent>,
) -> (ResourceKind, String, ResourcePhase) {
    loop {
        match timeout(PATIENCE, events.next()).await {
            Ok(Some(Delivery::Event {
                data:
                    CoreEvent::ResourceUpdate {
                        kind, name, phase, ..
                    },
                ..
            })) => return (kind, name, phase),
            Ok(Some(Delivery::Event { .. })) => {}
            other => panic!("no resource update: {:?}", other.map(|item| item.is_some())),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_log_stream_filters_by_the_level_it_asks_for_and_not_the_profiles() {
    let rig = Rig::with_profile(false, &format!("log-level: warning\n{PROFILE}")).await;
    let _logging = tracing::subscriber::set_default(tracing_subscriber::registry().with(
        LogBridge::new(rig.bus.gate().clone(), rig.bus.clone(), false),
    ));
    let reading = tokio::spawn(first_line(rig.port, "/logs?level=info", rig.secret));
    timeout(PATIENCE, async {
        while rig.bus.topic_counts()[0] == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the log stream did not open");
    tracing::debug!("below what the stream asked for");
    tracing::info!("[TCP] below the profile's level");
    let line = reading.await.unwrap();
    assert_eq!(
        line,
        json!({"type": "info", "payload": "[TCP] below the profile's level"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plain_get_connections_snapshots_without_subscribing_and_matches_websocket() {
    let proxy = port_to_bind_later();
    let rig = Rig::with_profile(
        false,
        &format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"),
    )
    .await;
    rig.control.engine_start(Empty {}).await.unwrap();

    let empty = rig.call("GET", "/connections", None).await.json();
    assert_eq!(empty["connections"], json!([]));
    assert_eq!(rig.bus.topic_counts()[4], 0);
    assert_eq!(rig.bus.subscribers(), 0);

    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let mut clients = Vec::new();
    let mut peers = Vec::new();
    for idx in 0..12usize {
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        client
            .write_all(format!("CONNECT 127.0.0.1:{target_port} HTTP/1.1\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut ok = [0u8; 39];
        client.read_exact(&mut ok).await.unwrap();
        let (mut far, _) = target.accept().await.unwrap();
        let payload = format!("msg-{idx:02}");
        client.write_all(payload.as_bytes()).await.unwrap();
        let mut received = vec![0u8; payload.len()];
        far.read_exact(&mut received).await.unwrap();
        clients.push(client);
        peers.push(far);
    }

    let get_body = rig.call("GET", "/connections", None).await.json();
    assert_eq!(rig.bus.topic_counts()[4], 0);
    assert_eq!(rig.bus.subscribers(), 0);
    let get_conns = get_body["connections"].as_array().unwrap();
    assert_eq!(get_conns.len(), 12);
    let ids: Vec<u64> = get_conns
        .iter()
        .map(|item| item["id"].as_str().unwrap().parse::<u64>().unwrap())
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");
    assert!(get_body["uploadTotal"].as_i64().unwrap() >= 72);
    assert!(get_body["memory"].is_u64());

    let url = format!(
        "ws://127.0.0.1:{}/connections?token={}",
        rig.port, rig.secret
    );
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let first = timeout(PATIENCE, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ws_body: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(rig.bus.topic_counts()[4], 0);
    assert_eq!(rig.bus.subscribers(), 0);
    assert_eq!(get_body["connections"], ws_body["connections"]);
    assert_eq!(get_body["uploadTotal"], ws_body["uploadTotal"]);
    assert_eq!(get_body["downloadTotal"], ws_body["downloadTotal"]);

    assert_eq!(
        rig.call("DELETE", "/connections/not-a-number", None)
            .await
            .status,
        204
    );
    assert_eq!(
        rig.call("DELETE", "/connections/999999999", None)
            .await
            .status,
        204
    );
    let target_id = ids[0];
    assert_eq!(
        rig.call("DELETE", &format!("/connections/{target_id}"), None)
            .await
            .status,
        204
    );
    timeout(PATIENCE, async {
        loop {
            let after = rig.call("GET", "/connections", None).await.json();
            let list = after["connections"].as_array().unwrap();
            if list.len() == 11
                && !list
                    .iter()
                    .any(|item| item["id"].as_str() == Some(&target_id.to_string()))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("DELETE /connections/{id} did not close the connection");

    drop((socket, clients, peers));
    rig.control.shutdown().await;
}

async fn open_proxied(proxy: u16, target: &TcpListener) -> (TcpStream, TcpStream) {
    let target_port = target.local_addr().unwrap().port();
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    client
        .write_all(format!("CONNECT 127.0.0.1:{target_port} HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut ok = [0u8; 39];
    client.read_exact(&mut ok).await.unwrap();
    let (far, _) = target.accept().await.unwrap();
    (client, far)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connections_rest_and_ws_emit_matching_wire_bytes() {
    let proxy = port_to_bind_later();
    let rig = Rig::with_profile(
        false,
        &format!("mixed-port: {proxy}\nrules:\n  - MATCH,DIRECT\n"),
    )
    .await;
    rig.control.engine_start(Empty {}).await.unwrap();

    let empty_reply = rig.call("GET", "/connections", None).await;
    assert_eq!(empty_reply.status, 200);
    let empty_rest = empty_reply.body.strip_suffix('\n').unwrap();
    let empty_rest_mem = serde_json::from_str::<Value>(empty_rest).unwrap()["memory"]
        .as_u64()
        .unwrap();
    assert_eq!(
        empty_rest,
        format!(
            r#"{{"downloadTotal":0,"uploadTotal":0,"connections":[],"memory":{empty_rest_mem}}}"#
        )
    );

    let ws_url = format!(
        "ws://127.0.0.1:{}/connections?interval=200&token={}",
        rig.port, rig.secret
    );
    let (mut empty_socket, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let empty_ws_frame = timeout(PATIENCE, empty_socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let empty_ws = empty_ws_frame.to_text().unwrap();
    let empty_ws_mem = serde_json::from_str::<Value>(empty_ws).unwrap()["memory"]
        .as_u64()
        .unwrap();
    assert_eq!(
        empty_ws,
        format!(
            r#"{{"downloadTotal":0,"uploadTotal":0,"connections":[],"memory":{empty_ws_mem}}}"#
        )
    );
    drop(empty_socket);

    let mut watch_with = rig
        .control
        .connection_watch(ConnectionWatchParams {
            counters: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut watch_without = rig
        .control
        .connection_watch(ConnectionWatchParams {
            counters: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(watch_with.snapshot.as_ref().unwrap().connections.is_empty());
    assert!(
        watch_without
            .snapshot
            .as_ref()
            .unwrap()
            .connections
            .is_empty()
    );

    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let mut clients = Vec::new();
    let mut peers = Vec::new();
    for idx in 0..3usize {
        let (mut client, mut far) = open_proxied(proxy, &target).await;
        let payload = format!("payload-{idx}");
        client.write_all(payload.as_bytes()).await.unwrap();
        let mut received = vec![0u8; payload.len()];
        far.read_exact(&mut received).await.unwrap();
        clients.push(client);
        peers.push(far);
    }

    let mut seen_with = 0usize;
    let mut seen_without = 0usize;
    timeout(PATIENCE, async {
        while seen_with < 3 {
            if let Some(Delivery::Event { data, .. }) = watch_with.events.next().await {
                seen_with += data.opened.len();
            }
        }
        while seen_without < 3 {
            if let Some(Delivery::Event { data, .. }) = watch_without.events.next().await {
                assert!(
                    data.counters.is_empty(),
                    "counters=false must not emit live counter updates while connections are open"
                );
                seen_without += data.opened.len();
            }
        }
    })
    .await
    .unwrap();

    let (mut socket, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let ws_first = timeout(PATIENCE, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ws_raw = ws_first.to_text().unwrap();

    let rest_reply = rig.call("GET", "/connections", None).await;
    assert_eq!(rest_reply.status, 200);
    let rest_raw = rest_reply.body.strip_suffix('\n').unwrap();

    let (rest_prefix, rest_mem_tail) = rest_raw.rsplit_once(",\"memory\":").unwrap();
    let (ws_prefix, ws_mem_tail) = ws_raw.rsplit_once(",\"memory\":").unwrap();
    assert_eq!(rest_prefix, ws_prefix);
    assert!(
        rest_mem_tail
            .strip_suffix('}')
            .unwrap()
            .parse::<u64>()
            .is_ok()
    );
    assert!(
        ws_mem_tail
            .strip_suffix('}')
            .unwrap()
            .parse::<u64>()
            .is_ok()
    );

    let parsed: Value = serde_json::from_str(rest_raw).unwrap();
    let top_keys: Vec<&str> = parsed
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        top_keys,
        ["downloadTotal", "uploadTotal", "connections", "memory"]
    );
    assert_eq!(parsed["connections"].as_array().unwrap().len(), 3);

    drop((socket, watch_with, watch_without, clients, peers));
    rig.control.shutdown().await;
}

async fn read_http_head(stream: &mut TcpStream) -> bool {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read_exact(&mut byte).await.is_err() {
            return false;
        }
        head.push(byte[0]);
    }
    true
}

async fn serve_http_connect_204(mut stream: TcpStream) {
    if !read_http_head(&mut stream).await {
        return;
    }
    if stream
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await
        .is_err()
    {
        return;
    }
    while read_http_head(&mut stream).await {
        if stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
            .await
            .is_err()
        {
            return;
        }
    }
}

fn group_delay_profile(nodes: &[(String, u16)]) -> String {
    let mut profile = String::from("mixed-port: 0\nproxies:\n");
    for (name, port) in nodes {
        profile.push_str(&format!(
            "  - {{name: {name}, type: http, server: 127.0.0.1, port: {port}}}\n"
        ));
    }
    profile.push_str("proxy-groups:\n  - {name: G, type: select, proxies: [");
    for (idx, (name, _)) in nodes.iter().enumerate() {
        if idx > 0 {
            profile.push_str(", ");
        }
        profile.push_str(name);
    }
    profile.push_str("]}\nrules:\n  - MATCH,DIRECT\n");
    profile
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_delay_caps_concurrent_probes() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let arrived = Arc::new(AtomicUsize::new(0));
    let (arrived_tx, mut arrived_rx) = tokio::sync::watch::channel(0usize);
    let (release_wave1_tx, release_wave1_rx) = tokio::sync::watch::channel(false);
    let (release_wave2_tx, release_wave2_rx) = tokio::sync::watch::channel(false);

    let accept_task = {
        let arrived = arrived.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let seen = arrived.fetch_add(1, Ordering::SeqCst) + 1;
                let _ = arrived_tx.send(seen);
                let mut wave1 = release_wave1_rx.clone();
                let mut wave2 = release_wave2_rx.clone();
                tokio::spawn(async move {
                    if seen <= 10 {
                        let _ = wave1.wait_for(|&go| go).await;
                    } else if seen <= 20 {
                        let _ = wave2.wait_for(|&go| go).await;
                    }
                    serve_http_connect_204(stream).await;
                });
            }
        })
    };

    let nodes: Vec<(String, u16)> = (0..25)
        .map(|idx| (format!("n{idx:02}"), proxy_port))
        .collect();
    let rig = Rig::with_profile(false, &group_delay_profile(&nodes)).await;
    let port = rig.port;
    let secret = rig.secret;
    let request = tokio::spawn(async move {
        let auth = format!("Bearer {secret}");
        raw(
            port,
            "GET",
            "/group/G/delay?url=http://127.0.0.1:80/generate_204&timeout=5000",
            &[("Authorization", &auth)],
            None,
        )
        .await
    });

    timeout(PATIENCE, arrived_rx.wait_for(|&count| count >= 10))
        .await
        .expect("first wave of 10 probes did not arrive")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        arrived.load(Ordering::SeqCst),
        10,
        "an 11th probe started while the first wave of 10 was still in flight"
    );

    let _ = release_wave1_tx.send(true);
    timeout(PATIENCE, arrived_rx.wait_for(|&count| count >= 20))
        .await
        .expect("second wave of 10 probes did not arrive")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        arrived.load(Ordering::SeqCst),
        20,
        "a 21st probe started while the second wave of 10 was still in flight"
    );

    let _ = release_wave2_tx.send(true);
    let reply = timeout(PATIENCE, request)
        .await
        .expect("group delay did not complete")
        .unwrap();
    assert_eq!(reply.status, 200, "{}", reply.body);
    let body = reply.json();
    let delays = body.as_object().unwrap();
    assert_eq!(delays.len(), nodes.len(), "{body}");
    for (name, _) in &nodes {
        assert!(delays[name].as_i64().unwrap() > 0, "{name}: {body}");
    }
    assert_eq!(arrived.load(Ordering::SeqCst), nodes.len());

    accept_task.abort();
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn group_delay_timeout_applies_per_probe_after_queueing() {
    let blackhole = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let blackhole_port = blackhole.local_addr().unwrap().port();
    let blackhole_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = blackhole.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                while matches!(stream.read(&mut buf).await, Ok(1..)) {}
            });
        }
    });

    let fast = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let fast_port = fast.local_addr().unwrap().port();
    let first_fast_at = Arc::new(Mutex::new(None::<Instant>));
    let fast_task = {
        let first_fast_at = first_fast_at.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = fast.accept().await {
                let mut recorded = lock(&first_fast_at);
                if recorded.is_none() {
                    *recorded = Some(Instant::now());
                }
                drop(recorded);
                tokio::spawn(serve_http_connect_204(stream));
            }
        })
    };

    let mut nodes = Vec::with_capacity(15);
    for idx in 0..10 {
        nodes.push((format!("slow{idx:02}"), blackhole_port));
    }
    for idx in 0..5 {
        nodes.push((format!("fast{idx:02}"), fast_port));
    }
    let rig = Rig::with_profile(false, &group_delay_profile(&nodes)).await;

    let started = Instant::now();
    let reply = rig
        .call(
            "GET",
            "/group/G/delay?url=http://127.0.0.1:80/generate_204&timeout=400",
            None,
        )
        .await;
    assert_eq!(reply.status, 200, "{}", reply.body);

    let first_fast = lock(&first_fast_at).expect("queued fast probes never ran");
    let queued_for = first_fast.saturating_duration_since(started);
    assert!(
        queued_for >= Duration::from_millis(300),
        "fast probes started after only {queued_for:?} instead of queueing behind 10 slow probes"
    );

    let body = reply.json();
    let delays = body.as_object().unwrap();
    assert_eq!(delays.len(), 5, "{body}");
    for idx in 0..5 {
        let name = format!("fast{idx:02}");
        assert!(delays[&name].as_i64().unwrap() > 0, "{name}: {body}");
    }
    for idx in 0..10 {
        assert!(!delays.contains_key(&format!("slow{idx:02}")), "{body}");
    }

    blackhole_task.abort();
    fast_task.abort();
    rig.control.shutdown().await;
}

async fn expect_rejected_via_proxy(proxy: u16, target: &str) {
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
        .await
        .unwrap();
    client
        .write_all(format!("CONNECT {target} HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut ok = [0u8; 39];
    timeout(PATIENCE, client.read_exact(&mut ok))
        .await
        .expect("CONNECT reply timed out")
        .unwrap();
    let mut buf = [0u8; 16];
    let n = timeout(PATIENCE, client.read(&mut buf))
        .await
        .expect("rejected stream did not close")
        .unwrap();
    assert_eq!(n, 0, "expected rejected connection to close with EOF");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_extra_counts_hits_and_misses_and_patch_disable_toggles_until_reload() {
    let proxy = port_to_bind_later();
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let profile = format!(
        "mixed-port: {proxy}\n\
         rules:\n\
           - DST-PORT,{target_port},REJECT\n\
           - MATCH,DIRECT\n"
    );
    let rig = Rig::with_profile(true, &profile).await;
    rig.control.engine_start(Empty {}).await.unwrap();

    let initial = rig.call("GET", "/rules", None).await.json();
    let r0 = &initial["rules"][0]["extra"];
    let r1 = &initial["rules"][1]["extra"];
    assert_eq!(
        r0,
        &json!({
            "disabled": false,
            "hitCount": 0,
            "hitAt": "1970-01-01T00:00:00Z",
            "missCount": 0,
            "missAt": "1970-01-01T00:00:00Z",
        })
    );
    assert_eq!(r1, r0);

    // First connection hits rule 0 (REJECT); rule 1 is not evaluated.
    let target_addr = format!("127.0.0.1:{target_port}");
    expect_rejected_via_proxy(proxy, &target_addr).await;

    let after_hit = rig.call("GET", "/rules", None).await.json();
    assert_eq!(after_hit["rules"][0]["extra"]["hitCount"], 1);
    assert_eq!(after_hit["rules"][0]["extra"]["missCount"], 0);
    assert_ne!(
        after_hit["rules"][0]["extra"]["hitAt"],
        "1970-01-01T00:00:00Z"
    );
    assert_eq!(after_hit["rules"][1]["extra"]["hitCount"], 0);
    assert_eq!(after_hit["rules"][1]["extra"]["missCount"], 0);

    // Disable rule 0 via PATCH /rules/disable; traffic now falls through to rule 1 (DIRECT).
    let disable = rig
        .call("PATCH", "/rules/disable", Some(json!({ "0": true })))
        .await;
    assert_eq!(disable.status, 204, "{}", disable.body);

    let (client, far) = open_proxied(proxy, &target).await;
    drop((client, far));

    let after_disable = rig.call("GET", "/rules", None).await.json();
    assert_eq!(after_disable["rules"][0]["extra"]["disabled"], true);
    assert_eq!(after_disable["rules"][0]["extra"]["hitCount"], 1);
    assert_eq!(after_disable["rules"][0]["extra"]["missCount"], 0);
    assert_eq!(after_disable["rules"][1]["extra"]["hitCount"], 1);
    assert_ne!(
        after_disable["rules"][1]["extra"]["hitAt"],
        "1970-01-01T00:00:00Z"
    );

    // Re-enable rule 0: traffic is rejected again and hitCount increments.
    let enable = rig
        .call("PATCH", "/rules/disable", Some(json!({ "0": false })))
        .await;
    assert_eq!(enable.status, 204, "{}", enable.body);
    expect_rejected_via_proxy(proxy, &target_addr).await;
    let after_reenable = rig.call("GET", "/rules", None).await.json();
    assert_eq!(after_reenable["rules"][0]["extra"]["disabled"], false);
    assert_eq!(after_reenable["rules"][0]["extra"]["hitCount"], 2);

    // Out-of-range / negative / empty payloads succeed with 204; malformed payloads get 400.
    assert_eq!(
        rig.call(
            "PATCH",
            "/rules/disable",
            Some(json!({ "-1": true, "99": true }))
        )
        .await
        .status,
        204
    );
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({})))
            .await
            .status,
        204
    );
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({ "abc": true })))
            .await
            .status,
        400
    );
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({ "0": "yes" })))
            .await
            .status,
        400
    );
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!([true])))
            .await
            .status,
        400
    );

    // Disable rule 0, then clear it via null (Go encoding/json map[int]bool treats null as false).
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({ "0": true })))
            .await
            .status,
        204
    );
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({ "0": null })))
            .await
            .status,
        204
    );
    assert_eq!(
        rig.call("GET", "/rules", None).await.json()["rules"][0]["extra"]["disabled"],
        false
    );

    // Disable rule 0 again, then reload via PUT /configs: disabled and counters reset.
    assert_eq!(
        rig.call("PATCH", "/rules/disable", Some(json!({ "0": true })))
            .await
            .status,
        204
    );
    let reload = rig
        .call("PUT", "/configs", Some(json!({ "payload": profile })))
        .await;
    assert_eq!(reload.status, 204, "{}", reload.body);
    let after_reload = rig.call("GET", "/rules", None).await.json();
    assert_eq!(after_reload["rules"][0]["extra"]["disabled"], false);
    assert_eq!(after_reload["rules"][0]["extra"]["hitCount"], 0);
    assert_eq!(after_reload["rules"][1]["extra"]["hitCount"], 0);

    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_controller_allows_patch_rules_disable() {
    let proxy = port_to_bind_later();
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let profile = format!(
        "mixed-port: {proxy}\n\
         rules:\n\
           - DST-PORT,{target_port},REJECT\n\
           - MATCH,DIRECT\n"
    );
    let rig = Rig::with_profile(false, &profile).await;
    rig.control.engine_start(Empty {}).await.unwrap();

    let disable = rig
        .call("PATCH", "/rules/disable", Some(json!({ "0": true })))
        .await;
    assert_eq!(disable.status, 204, "{}", disable.body);

    let (client, far) = open_proxied(proxy, &target).await;
    drop((client, far));

    let rules = rig.call("GET", "/rules", None).await.json();
    assert_eq!(rules["rules"][0]["extra"]["disabled"], true);
    assert_eq!(rules["rules"][1]["extra"]["hitCount"], 1);

    assert_eq!(rig.call("GET", "/rules/disable", None).await.status, 405);

    rig.control.shutdown().await;
}

#[tokio::test]
async fn a_selection_succeeds_when_its_file_cannot_be_written_and_retries_later() {
    let rig = Rig::new(true).await;
    let file = rig._dir.path().join("selected.bin");
    std::fs::create_dir(&file).unwrap();
    let choose = || rig.call("PUT", "/proxies/G", Some(json!({"name": "REJECT"})));
    assert_eq!(choose().await.status, 204);
    assert_eq!(
        rig.call("GET", "/proxies/G", None).await.json()["now"],
        "REJECT"
    );
    std::fs::remove_dir(&file).unwrap();
    assert_eq!(choose().await.status, 204);
    assert!(file.is_file());
    rig.stop.cancel();
    rig.served.await.unwrap();
}

/// The status the controller answers a `GET /version` with, or `None` when nothing answered.
async fn status(port: u16, secret: &str) -> Option<u16> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    let request = format!(
        "GET /version HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nAuthorization: Bearer {secret}\r\n\r\n"
    );
    let mut reply = Vec::new();
    stream.write_all(request.as_bytes()).await.ok()?;
    timeout(PATIENCE, stream.read_to_end(&mut reply))
        .await
        .ok()?
        .ok()?;
    std::str::from_utf8(reply.get(9..12)?).ok()?.parse().ok()
}

async fn takes_the_new_secret(rig: &Rig, new: &str, change: impl std::future::Future<Output = ()>) {
    assert_eq!(status(rig.port, rig.secret).await, Some(200));
    change.await;
    timeout(PATIENCE, async {
        while status(rig.port, rig.secret).await == Some(200) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the old secret was still admitted");
    timeout(PATIENCE, async {
        while status(rig.port, new).await != Some(200) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("the new secret was never admitted");
    assert_eq!(status(rig.port, rig.secret).await, Some(401));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rotated_secret_takes_effect() {
    let rig = Rig::new(false).await;
    takes_the_new_secret(&rig, "tightened", async {
        rig.control
            .config_apply(whole_with(
                rig._dir.path(),
                ApplySetup {
                    host: Some(HostSettings {
                        secret: Some("tightened".into()),
                        ..HostSettings::default()
                    }),
                    ..ApplySetup::default()
                },
            ))
            .await
            .unwrap();
    })
    .await;
    rig.stop.cancel();
    rig.served.await.unwrap();
}

fn with_controller(profile: &str, port: u16, secret: &str) -> String {
    format!("{profile}external-controller: 127.0.0.1:{port}\nsecret: {secret}\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_profile_load_takes_its_secret() {
    let rig = Rig::new(true).await;
    takes_the_new_secret(&rig, "tightened", async {
        std::fs::write(
            rig._dir.path().join("config.yaml"),
            with_controller(PROFILE, rig.port, "tightened"),
        )
        .unwrap();
        rig.control
            .reload_profile_as(Origin::Host, Reload::Started)
            .await
            .unwrap();
    })
    .await;
    rig.stop.cancel();
    rig.served.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dashboard_reload_beside_a_profile_load_leaves_the_controller_to_the_load() {
    let rig = Rig::new(true).await;
    for round in 0..20 {
        let (loaded, dashboard) = (format!("loaded{round}"), format!("dashboard{round}"));
        std::fs::write(
            rig._dir.path().join("config.yaml"),
            with_controller(PROFILE, rig.port, &loaded),
        )
        .unwrap();
        let load = rig.control.reload_profile_as(Origin::Host, Reload::Started);
        let reload = async {
            tokio::time::sleep(Duration::from_millis(2)).await;
            rig.control
                .reload_profile_as(
                    Origin::Controller,
                    Reload::Text(with_controller(PROFILE, rig.port, &dashboard)),
                )
                .await
        };
        let (load, reload) = tokio::join!(load, reload);
        load.unwrap();
        reload.unwrap();
        assert_eq!(
            rig.control.external_controller().borrow().secret,
            loaded,
            "round {round}"
        );
    }
    rig.stop.cancel();
    rig.served.await.unwrap();
}

/// Holds every request until `release` is cancelled, then answers it with what no database is.
async fn held_server() -> (
    SocketAddr,
    tokio::sync::mpsc::UnboundedReceiver<()>,
    CancellationToken,
) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (asked, requests) = tokio::sync::mpsc::unbounded_channel();
    let release = CancellationToken::new();
    let held = release.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let asked = asked.clone();
            let held = held.clone();
            tokio::spawn(async move {
                if !read_http_head(&mut stream).await {
                    return;
                }
                let _ = asked.send(());
                held.cancelled().await;
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope",
                    )
                    .await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (addr, requests, release)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_geo_update_is_answered_with_its_own_outcome() {
    use concord_common::EventSink as _;

    let (server, mut asked, release) = held_server().await;
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
geox-url: {{mmdb: 'http://{server}/m', asn: 'http://{server}/a', geosite: 'http://{server}/g'}}
rules:
  - MATCH,DIRECT
"
        ),
    )
    .await;
    let auth = format!("Bearer {}", rig.secret);
    let port = rig.port;
    let mut post = tokio::spawn(async move {
        raw(
            port,
            "POST",
            "/configs/geo",
            &[("Authorization", &auth)],
            None,
        )
        .await
    });
    for _ in 0..3 {
        timeout(PATIENCE, asked.recv()).await.unwrap().unwrap();
    }

    for kind in ["MMDB", "ASN", "GEOSITE"] {
        rig.bus.publish(concord_common::CoreEvent::Resource(
            concord_common::ResourceUpdate {
                kind: concord_common::ResourceKind::Geo,
                name: kind.into(),
                phase: concord_common::ResourcePhase::Updated,
            },
        ));
    }
    assert!(
        timeout(Duration::from_millis(500), &mut post)
            .await
            .is_err(),
        "another update's outcome answered for downloads that have not finished"
    );

    release.cancel();
    let reply = timeout(PATIENCE, post).await.unwrap().unwrap();
    assert_eq!(reply.status, 500, "{}", reply.body);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_default_provider_keeps_a_profile_node_that_a_provider_node_hides() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let node = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_http_connect_204(stream));
        }
    });
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
proxies:
  - {{name: shared, type: http, server: 127.0.0.1, port: {node}}}
proxy-providers:
  sub:
    type: inline
    payload:
      - {{name: shared, type: socks5, server: 127.0.0.1, port: 1}}
proxy-groups:
  - {{name: G, type: select, use: [sub]}}
rules:
  - MATCH,DIRECT
"
        ),
    )
    .await;

    let own = |provider: &Value| {
        let members = provider["proxies"].as_array().unwrap();
        let found = members.iter().find(|member| member["name"] == "shared");
        found.map(|member| member["type"].clone())
    };
    let provider = rig.call("GET", "/providers/proxies/default", None).await;
    assert_eq!(
        own(&provider.json()),
        Some(json!("Http")),
        "{}",
        provider.body
    );
    let all = rig.call("GET", "/providers/proxies", None).await.json();
    assert_eq!(own(&all["providers"]["default"]), Some(json!("Http")));
    let member = rig
        .call("GET", "/providers/proxies/default/shared", None)
        .await;
    assert_eq!(member.status, 200, "{}", member.body);
    assert_eq!(member.json()["type"], "Http");
    let delay = rig
        .call(
            "GET",
            "/providers/proxies/default/shared/healthcheck?url=http://probe.test/&timeout=3000",
            None,
        )
        .await;
    assert_eq!(delay.status, 200, "{}", delay.body);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_patch_with_a_value_the_core_cannot_take_changes_nothing() {
    let rig = Rig::new(false).await;
    let patches = [
        ("negative interval", json!({ "geoUpdateInterval": -1 })),
        (
            "unknown geo key",
            json!({ "geoxUrl": { "nope": "http://127.0.0.1:1/" } }),
        ),
        (
            "auth without a separator",
            json!({ "authentication": ["a:b", "nope"] }),
        ),
    ];
    for (what, patch) in patches {
        let mut params: ConfigPatchParams = serde_json::from_value(patch).unwrap();
        assert_ne!(params, ConfigPatchParams::default(), "{what}");
        params.mode = Some(TunnelMode::Global);
        assert!(rig.control.config_patch(params).await.is_err(), "{what}");
        let configs = rig.call("GET", "/configs", None).await.json();
        assert_eq!(configs["mode"], "rule", "{what}");
    }
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_moves_the_global_listener_settings_only_when_forced() {
    let (first, second) = (port_to_bind_later(), port_to_bind_later());
    let profile = |head: String| PROFILE.replace("mixed-port: 0", &head);
    let rig = Rig::with_profile(true, &profile(format!("mixed-port: {first}"))).await;
    let next = with_controller(
        &profile(format!(
            "mixed-port: {second}\nallow-lan: true\nmode: global"
        )),
        rig.port,
        rig.secret,
    );

    let body = Some(json!({ "payload": next }));
    let reply = rig.call("PUT", "/configs", body.clone()).await;
    assert_eq!(reply.status, 204, "{}", reply.body);
    let configs = rig.call("GET", "/configs", None).await.json();
    assert_eq!(configs["mode"], "global");
    assert_eq!(configs["mixed-port"], first);
    assert_eq!(configs["allow-lan"], false);

    let reply = rig.call("PUT", "/configs?force=true", body).await;
    assert_eq!(reply.status, 204, "{}", reply.body);
    let configs = rig.call("GET", "/configs", None).await.json();
    assert_eq!(configs["mixed-port"], second);
    assert_eq!(configs["allow-lan"], true);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_provider_request_stays_with_the_provider_it_found_across_a_reload() {
    let body = Arc::new(Mutex::new(
        "proxies:\n  - {name: one, type: socks5, server: 127.0.0.1, port: 1}\n".to_string(),
    ));
    let server = subscription(body.clone()).await;
    let rig = Rig::with_profile(
        false,
        &format!(
            "mixed-port: 0
proxy-providers:
  sub: {{type: http, url: 'http://{server}/p', path: providers/p.yaml, interval: 0}}
proxy-groups:
  - {{name: G, type: select, use: [sub]}}
rules:
  - MATCH,DIRECT
"
        ),
    )
    .await;
    for _ in 0..200 {
        let groups = rig.control.proxy_groups(Empty {}).await.unwrap();
        if provider_nodes(&groups) == ["one"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let found = rig.control.listed_proxy_provider("sub").unwrap();
    std::fs::write(
        rig._dir.path().join("config.yaml"),
        "mixed-port: 0
proxy-providers:
  sub:
    type: inline
    payload:
      - {name: other, type: socks5, server: 127.0.0.1, port: 1}
proxy-groups:
  - {name: G, type: select, use: [sub]}
rules:
  - MATCH,DIRECT
",
    )
    .unwrap();
    rig.control
        .config_apply(whole(rig._dir.path()))
        .await
        .unwrap();

    assert!(rig.control.listed_proxy_provider("sub").is_none());
    assert_eq!(found.info().vehicle_type, "HTTP");
    let names: Vec<_> = found
        .members()
        .into_iter()
        .map(|(node, _)| node.name)
        .collect();
    assert_eq!(names, ["one"]);
    assert!(found.member("other").is_none());
    assert!(found.target("other").is_none());
    *lock(&body) =
        "proxies:\n  - {name: two, type: socks5, server: 127.0.0.1, port: 1}\n".to_string();
    let updated = found.update().await;
    let names: Vec<_> = found
        .members()
        .into_iter()
        .map(|(node, _)| node.name)
        .collect();
    assert_eq!(names, ["two"], "{updated:?}");
    let inline = rig.control.provider_members("sub");
    assert_eq!(inline.len(), 1, "{updated:?}");
    assert_eq!(inline[0].0.name, "other");
    rig.control.shutdown().await;
}

async fn refused(port: u16) -> bool {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_on_its_own_opens_no_controller_on_its_first_apply() {
    for kind in ["whole", "compose"] {
        let dir = tempfile::tempdir().unwrap();
        let bus = EventBus::new();
        let engine = Engine::new(EngineConfig {
            sink: bus.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let options = ControlOptions {
            profile_controller: true,
            ..ControlOptions::default()
        };
        let control = Control::new(engine, bus, options);
        let home = dir.path().to_str().unwrap().to_string();
        let init = CoreInitParams {
            home,
            sdk_int: None,
        };
        control.core_init(init).await.unwrap();
        let stop = CancellationToken::new();
        let served = tokio::spawn(concord_controller::serve(control.clone(), stop.clone()));
        let port = port_to_bind_later();
        let listening = format!("{PROFILE}external-controller: 0.0.0.0:{port}\n");
        std::fs::write(dir.path().join("config.yaml"), &listening).unwrap();
        let path = dir.path().join("config.yaml").to_str().unwrap().to_string();
        let setup = ApplySetup::default();
        let source = match kind {
            "whole" => ApplySource::Whole { path, setup },
            _ => ApplySource::Compose {
                compose: json!({"source": {"path": path}}),
                setup,
            },
        };
        control
            .config_apply(ConfigApplyParams { source })
            .await
            .unwrap();
        assert_eq!(control.external_controller().borrow().address, "", "{kind}");
        assert!(refused(port).await, "{kind}");
        stop.cancel();
        served.await.unwrap();
        control.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_on_its_own_keeps_its_controller_through_an_apply() {
    let rig = Rig::new(true).await;
    let elsewhere = port_to_bind_later();
    let profile = format!("{PROFILE}external-controller: 127.0.0.1:{elsewhere}\n");
    std::fs::write(rig._dir.path().join("config.yaml"), profile).unwrap();
    rig.control
        .config_apply(whole(rig._dir.path()))
        .await
        .unwrap();
    assert_eq!(rig.call("GET", "/", None).await.status, 200);
    assert!(refused(elsewhere).await);
    rig.control.shutdown().await;
}
