#![allow(
    clippy::disallowed_methods,
    reason = "the dashboards here are the outside world, not the core's own sockets"
)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use concord_api::{Control, ControlOptions, ControlService, EventBus, Origin, Reload};
use concord_engine::{Engine, EngineConfig};
use concord_platform::NativePlatform;
use concord_proto::types::*;
use concord_test_support::port_to_bind_later;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const PATIENCE: Duration = Duration::from_secs(10);
const SECRET: &str = "s3cret";
const PRIVATE: &str = "not-for-the-dashboard";

struct Rig {
    control: Arc<Control>,
    port: u16,
    _stop: tokio_util::sync::DropGuard,
    dir: tempfile::TempDir,
}

struct Reply {
    status: u16,
    head: String,
    body: String,
}

fn write(home: &Path, name: &str, text: &str) {
    let path = home.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl Rig {
    /// A core that owns its profile, which is `extra` beside the controller's address and secret.
    async fn standalone(extra: &str) -> Rig {
        let rig = Rig::new(true).await;
        rig.load(extra).await.unwrap();
        rig.wait_open().await;
        rig
    }

    async fn embedded(profile: &str) -> (Rig, ConfigApplyResult) {
        let rig = Rig::new(false).await;
        write(rig.home(), "config.yaml", profile);
        let applied = rig
            .control
            .config_apply(ConfigApplyParams {
                source: ApplySource::Whole {
                    path: rig.home().join("config.yaml").to_str().unwrap().into(),
                    setup: Default::default(),
                },
            })
            .await
            .unwrap();
        rig.control
            .config_patch(ConfigPatchParams {
                external_controller: Some(format!("127.0.0.1:{}", rig.port)),
                secret: Some(SECRET.to_string()),
                ..ConfigPatchParams::default()
            })
            .await
            .unwrap();
        rig.wait_open().await;
        (rig, applied)
    }

    async fn new(profile_controller: bool) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "ui/index.html", "the dashboard");
        write(dir.path(), "ui/assets/app.js", "run()");
        write(dir.path(), "ui/zash/index.html", "the named dashboard");
        write(dir.path(), "private.txt", PRIVATE);
        let bus = EventBus::new();
        let engine = Engine::new(EngineConfig {
            sink: bus.clone(),
            host: concord_engine::HostProfile::native(),
            platform: Arc::new(NativePlatform::new()),
        });
        let control = Control::new(
            engine,
            bus,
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
        let stop = CancellationToken::new();
        tokio::spawn(concord_controller::serve(control.clone(), stop.clone()));
        Rig {
            control,
            port: port_to_bind_later(),
            _stop: stop.drop_guard(),
            dir,
        }
    }

    fn home(&self) -> &Path {
        self.dir.path()
    }

    fn profile(&self, extra: &str) -> String {
        format!(
            "mixed-port: 0\nexternal-controller: 127.0.0.1:{}\nsecret: {SECRET}\n{extra}",
            self.port
        )
    }

    /// What `concord run` does at its start and on SIGHUP.
    async fn load(&self, extra: &str) -> Result<(), String> {
        write(self.home(), "config.yaml", &self.profile(extra));
        self.control
            .reload_profile_as(Origin::Host, Reload::Started)
            .await
            .map(drop)
            .map_err(|err| err.message)
    }

    async fn wait_open(&self) {
        for _ in 0..200 {
            if TcpStream::connect(("127.0.0.1", self.port)).await.is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the controller did not open {}", self.port);
    }

    async fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> Option<Reply> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).await.ok()?;
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut bytes = Vec::new();
        timeout(PATIENCE, stream.read_to_end(&mut bytes))
            .await
            .expect("the reply did not end")
            .ok()?;
        let text = String::from_utf8(bytes).unwrap();
        let (head, body) = text.split_once("\r\n\r\n")?;
        Some(Reply {
            status: head.split(' ').nth(1)?.parse().ok()?,
            head: head.to_ascii_lowercase(),
            body: body.to_string(),
        })
    }

    async fn anonymous(&self, method: &str, path: &str) -> Reply {
        self.send(method, path, "", "").await.unwrap()
    }

    async fn get(&self, path: &str) -> Reply {
        self.anonymous("GET", path).await
    }

    async fn authorized(&self, method: &str, path: &str) -> Reply {
        let auth = format!("Authorization: Bearer {SECRET}\r\n");
        self.send(method, path, &auth, "").await.unwrap()
    }

    /// A changed directory moves the listener, so the old one may still answer for a moment.
    async fn settles_on(&self, path: &str, status: u16, body: &str) {
        let mut last = None;
        for _ in 0..200 {
            if let Some(reply) = self.send("GET", path, "", "").await {
                if reply.status == status && reply.body.contains(body) {
                    return;
                }
                last = Some((reply.status, reply.body));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{path} never answered {status} {body:?}: {last:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_dashboard_is_served_without_the_secret_at_mihomos_paths() {
    let rig = Rig::standalone("external-ui: ui\n").await;

    let bare = rig.get("/ui?from=bookmark").await;
    assert_eq!(bare.status, 307);
    assert!(bare.head.contains("\r\nlocation: /ui/"), "{}", bare.head);

    let index = rig.get("/ui/").await;
    assert_eq!((index.status, index.body.as_str()), (200, "the dashboard"));
    assert!(
        index
            .head
            .contains("content-type: text/html; charset=utf-8")
    );

    let script = rig.get("/ui/assets/app.js?v=2").await;
    assert_eq!((script.status, script.body.as_str()), (200, "run()"));
    assert!(
        script
            .head
            .contains("content-type: text/javascript; charset=utf-8")
    );

    let named = rig.get("/ui/index.html").await;
    assert_eq!(named.status, 301);
    assert!(named.head.contains("\r\nlocation: ./"), "{}", named.head);

    let directory = rig.get("/ui/assets").await;
    assert_eq!(directory.status, 301);
    assert!(
        directory.head.contains("\r\nlocation: assets/"),
        "{}",
        directory.head
    );

    assert_eq!(rig.get("/ui/missing.js").await.status, 404);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_of_many_chunks_and_a_range_of_it_arrive_whole() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    let text: String = (0..40_000).map(|n| format!("{n:07}\n")).collect();
    write(rig.home(), "ui/big.txt", &text);

    let whole = rig.get("/ui/big.txt").await;
    assert_eq!(whole.status, 200);
    assert!(
        whole
            .head
            .contains(&format!("content-length: {}", text.len()))
    );
    assert!(whole.body == text);

    let part = rig
        .send("GET", "/ui/big.txt", "Range: bytes=8-15\r\n", "")
        .await
        .unwrap();
    assert_eq!((part.status, part.body.as_str()), (206, "0000001\n"));
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_get_under_the_prefix_as_sent_goes_without_the_secret() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    assert_eq!(rig.get("/ui/").await.status, 200);
    for path in [
        "/",
        "/uix",
        "/uix/",
        "/ui.html",
        "/ui-private/index.html",
        "/UI/",
        "//ui/",
        "/%75i/",
        "/ui%2f",
        "/ui%2findex.html",
        "/version",
        "/configs",
        "/proxies",
        "/proxies/GLOBAL",
        "/proxies/GLOBAL/delay",
        "/group",
        "/group/GLOBAL/delay",
        "/rules",
        "/connections",
        "/providers/proxies",
        "/providers/rules",
        "/traffic",
        "/memory",
        "/logs",
        "/dns/query?name=a.test",
        "/upgrade/ui",
        "/restart",
        "/debug",
        "/storage",
    ] {
        assert_eq!(rig.get(path).await.status, 401, "GET {path}");
    }
    for (method, path) in [
        ("PUT", "/configs"),
        ("PATCH", "/configs"),
        ("PUT", "/proxies/GLOBAL"),
        ("DELETE", "/connections"),
        ("PATCH", "/rules/disable"),
        ("POST", "/cache/dns/flush"),
        ("POST", "/cache/fakeip/flush"),
        ("POST", "/upgrade/ui"),
        ("POST", "/ui/"),
        ("PUT", "/ui/index.html"),
        ("DELETE", "/ui"),
    ] {
        assert_eq!(
            rig.anonymous(method, path).await.status,
            401,
            "{method} {path}"
        );
    }
    assert_eq!(rig.authorized("POST", "/ui/").await.status, 405);
    assert_eq!(rig.authorized("DELETE", "/ui").await.status, 405);
    assert_eq!(rig.authorized("GET", "/%75i/").await.status, 404);
    assert_eq!(rig.authorized("GET", "/version").await.status, 200);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_api_path_behind_the_prefix_stays_a_file_name() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    for path in [
        "/ui/../configs",
        "/ui/../version",
        "/ui/%2e%2e/proxies",
        "/ui/..%2fconnections",
        "/ui/version",
    ] {
        let reply = rig.get(path).await;
        assert_eq!(
            (reply.status, reply.body.as_str()),
            (404, "404 page not found\n"),
            "{path}"
        );
    }
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_spelling_of_a_path_leaves_the_directory() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    let absolute = rig.home().join("private.txt");
    let absolute = absolute.to_str().unwrap();
    let encoded = absolute.replace('/', "%2f").replace('\\', "%5c");
    let mut paths: Vec<String> = [
        "/ui/../private.txt",
        "/ui/../../private.txt",
        "/ui/assets/../../private.txt",
        "/ui/./../private.txt",
        "/ui/%2e%2e/private.txt",
        "/ui/%2E%2E/private.txt",
        "/ui/.%2e/private.txt",
        "/ui/..%2fprivate.txt",
        "/ui/..%2Fprivate.txt",
        "/ui/%2e%2e%2fprivate.txt",
        "/ui/assets%2f..%2f..%2fprivate.txt",
        "/ui/..%5cprivate.txt",
        "/ui/%2e%2e%5cprivate.txt",
        "/ui/%252e%252e/private.txt",
        "/ui/..%252fprivate.txt",
        "/ui/%00/../../private.txt",
        "/ui/../config.yaml",
        "/ui/..%2fconfig.yaml",
        "/ui/%2e%2e/config.yaml",
    ]
    .map(String::from)
    .into();
    paths.push(format!("/ui/{encoded}"));
    paths.push(format!("/ui/%2f{encoded}"));
    if cfg!(unix) {
        paths.push(format!("/ui/{absolute}"));
        paths.push(format!("/ui//{absolute}"));
    }
    for path in paths {
        let reply = rig.get(&path).await;
        assert!(!reply.body.contains(PRIVATE), "{path}: {}", reply.body);
        assert!(!reply.body.contains(SECRET), "{path}: {}", reply.body);
        assert!(
            matches!(reply.status, 301 | 400 | 404),
            "{path}: {} {}",
            reply.status,
            reply.body
        );
    }
    rig.control.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_symlink_under_the_directory_is_not_followed() {
    use std::os::unix::fs::symlink;

    let rig = Rig::standalone("external-ui: ui\n").await;
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "out.txt", PRIVATE);
    write(outside.path(), "index.html", PRIVATE);
    let ui = rig.home().join("ui");
    symlink(outside.path(), ui.join("outside")).unwrap();
    symlink(rig.home().join("private.txt"), ui.join("file.txt")).unwrap();
    symlink(rig.home(), ui.join("up")).unwrap();
    for path in [
        "/ui/outside",
        "/ui/outside/",
        "/ui/outside/out.txt",
        "/ui/file.txt",
        "/ui/up/private.txt",
        "/ui/up/config.yaml",
    ] {
        let reply = rig.get(path).await;
        assert_eq!(reply.status, 404, "{path}: {}", reply.body);
    }

    std::fs::remove_file(ui.join("index.html")).unwrap();
    symlink(rig.home().join("private.txt"), ui.join("index.html")).unwrap();
    assert!(!rig.get("/ui/").await.body.contains(PRIVATE));
    rig.control.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_directory_replaced_by_a_symlink_after_the_load_is_not_followed() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    assert_eq!(rig.get("/ui/").await.status, 200);
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "out.txt", PRIVATE);
    let ui = rig.home().join("ui");
    std::fs::rename(&ui, rig.home().join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path(), &ui).unwrap();
    let reply = rig.get("/ui/out.txt").await;
    assert_eq!(reply.status, 404, "{}", reply.body);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_directory_replaced_by_a_file_after_the_load_is_not_served() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    assert_eq!(rig.get("/ui/").await.status, 200);
    let ui = rig.home().join("ui");
    std::fs::rename(&ui, rig.home().join("moved")).unwrap();
    std::fs::write(&ui, PRIVATE).unwrap();
    for path in ["/ui/.", "/ui/%2e", "/ui/x/..", "/ui/"] {
        let reply = rig.get(path).await;
        assert_eq!(reply.status, 404, "{path}: {}", reply.body);
    }
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_directory_that_does_not_exist_yet_is_served_once_it_does() {
    let rig = Rig::standalone("external-ui: later\n").await;
    assert_eq!(rig.get("/ui/").await.status, 404);
    write(rig.home(), "later/index.html", "unpacked afterwards");
    assert_eq!(rig.get("/ui/").await.body, "unpacked afterwards");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn external_ui_name_leaves_the_served_directory_where_it_is() {
    let rig = Rig::standalone("external-ui: ui\nexternal-ui-name: zash\n").await;
    assert_eq!(rig.get("/ui/").await.body, "the dashboard");
    assert_eq!(rig.get("/ui/zash/").await.body, "the named dashboard");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_directory_that_could_expose_other_files_refuses_the_profile() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    let outside = tempfile::tempdir().unwrap();
    let quoted = |path: &Path| format!("external-ui: '{}'\n", path.display());
    let refused: Vec<(String, &str)> = vec![
        ("external-ui: ..\n".into(), "external-ui: "),
        ("external-ui: ../elsewhere\n".into(), "external-ui: "),
        ("external-ui: ui/../..\n".into(), "external-ui: "),
        (quoted(outside.path()), "external-ui: "),
        ("external-ui: private.txt\n".into(), "external-ui: "),
        ("external-ui: private.txt/dist\n".into(), "external-ui: "),
        (
            "external-ui: ui\nexternal-ui-name: ..\n".into(),
            "external-ui-name: ",
        ),
        (
            "external-ui: ui\nexternal-ui-name: ../zash\n".into(),
            "external-ui-name: ",
        ),
        (
            "external-ui: ui\nexternal-ui-name: zash/../../x\n".into(),
            "external-ui-name: ",
        ),
        (
            format!("external-ui-name: '{}'\n", outside.path().display()),
            "external-ui-name: ",
        ),
    ];
    #[cfg(unix)]
    let refused = {
        let mut refused = refused;
        std::os::unix::fs::symlink(outside.path(), rig.home().join("linked")).unwrap();
        std::os::unix::fs::symlink(rig.home().join("ui"), rig.home().join("alias")).unwrap();
        for dir in ["linked", "linked/dist", "alias"] {
            refused.push((format!("external-ui: {dir}\n"), "external-ui: "));
        }
        refused
    };
    for (extra, key) in refused {
        let err = rig.load(&extra).await.expect_err(&extra);
        assert!(err.contains(key), "{extra}: {err}");
        let kept = rig.get("/ui/").await;
        assert_eq!(
            (kept.status, kept.body.as_str()),
            (200, "the dashboard"),
            "{extra}"
        );
    }
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_directory_outside_the_home_refuses_the_profile() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "index.html", PRIVATE);
    // Resolved, so that no symlink on the way to it is what refuses it.
    let outside = std::fs::canonicalize(outside.path()).unwrap();
    let loaded = rig
        .load(&format!("external-ui: '{}'\n", outside.display()))
        .await;
    let err = loaded.expect_err("an existing directory outside the home was accepted");
    assert!(err.contains("external-ui: "), "{err}");
    assert_eq!(rig.get("/ui/").await.body, "the dashboard");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_home_directory_itself_is_served_as_mihomo_serves_it() {
    for spelling in [".", "ui/..", "home"] {
        let rig = Rig::standalone("external-ui: ui\n").await;
        let dir = match spelling {
            "home" => rig.home().display().to_string(),
            relative => relative.to_owned(),
        };
        rig.load(&format!("external-ui: '{dir}'\n")).await.unwrap();
        rig.settles_on("/ui/private.txt", 200, PRIVATE).await;
        assert_eq!(rig.get("/ui/config.yaml").await.status, 200, "{spelling}");
        assert_eq!(rig.get("/version").await.status, 401, "{spelling}");
        rig.control.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reload_moves_and_closes_the_entry() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    assert_eq!(rig.get("/ui/").await.body, "the dashboard");
    rig.load("external-ui: ui/zash\n").await.unwrap();
    rig.settles_on("/ui/", 200, "the named dashboard").await;
    rig.load("").await.unwrap();
    rig.settles_on("/ui/", 401, "Unauthorized").await;
    assert_eq!(rig.authorized("GET", "/ui/").await.status, 501);
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_put_through_the_api_does_not_move_the_entry() {
    let rig = Rig::standalone("external-ui: ui\n").await;
    write(rig.home(), "other/index.html", "another directory");
    let body = serde_json::json!({ "payload": rig.profile("external-ui: other\n") }).to_string();
    let auth = format!("Authorization: Bearer {SECRET}\r\n");
    let put = rig.send("PUT", "/configs", &auth, &body).await.unwrap();
    assert_eq!(put.status, 204, "{}", put.body);
    let served = rig
        .control
        .external_controller()
        .borrow()
        .external_ui
        .clone();
    let served = served.expect("the entry stays open");
    assert_eq!(served.path().file_name(), Some("ui".as_ref()));
    assert_eq!(rig.get("/ui/").await.body, "the dashboard");
    rig.control.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_external_ui_the_path_answers_as_any_other() {
    for extra in ["", "external-ui: ''\n", "external-ui-name: zash\n"] {
        let rig = Rig::standalone(extra).await;
        for path in ["/ui", "/ui/", "/ui/index.html"] {
            assert_eq!(rig.get(path).await.status, 401, "{extra}: {path}");
            assert_eq!(
                rig.authorized("GET", path).await.status,
                501,
                "{extra}: {path}"
            );
        }
        rig.control.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_embedded_core_ignores_the_profiles_external_ui() {
    for profile in [
        "external-ui: ui\nexternal-ui-name: zash\n",
        "external-ui: ..\nexternal-ui-name: ../zash\n",
    ] {
        let (rig, applied) = Rig::embedded(profile).await;
        for key in ["external-ui", "external-ui-name"] {
            assert!(
                applied.warnings.iter().any(|warning| warning.path == key
                    && warning.code.as_deref() == Some("host_owned_key")),
                "{profile}: {key}: {:?}",
                applied.warnings
            );
        }
        assert!(
            rig.control
                .external_controller()
                .borrow()
                .external_ui
                .is_none()
        );
        assert_eq!(rig.get("/ui/").await.status, 401);
        assert_eq!(rig.authorized("GET", "/ui/").await.status, 501);
        rig.control.shutdown().await;
    }
}
