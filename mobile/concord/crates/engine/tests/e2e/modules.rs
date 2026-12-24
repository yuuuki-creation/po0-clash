use std::sync::atomic::AtomicU16;

use concord_common::ResourceKind;
use concord_config::mitm::modules::{RESOURCES_DIR, stored_name};
use concord_engine::mitm_types::{FailureReason, ModuleStatus, ResourceState};
use tokio::time::{Instant, sleep};

use super::http_rules::{Io, ask, body_of, plain_echo_server, read_head};
use super::*;

/// Serves `body` at every path with the status the test sets, counting the requests.
struct Files {
    status: Arc<AtomicU16>,
    asked: Arc<AtomicUsize>,
    port: u16,
}

async fn file_server(status: u16) -> Files {
    file_server_of(status, "{\"local\":1}").await
}

async fn file_server_of(status: u16, body: &'static str) -> Files {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let files = Files {
        status: Arc::new(AtomicU16::new(status)),
        asked: Arc::new(AtomicUsize::new(0)),
        port,
    };
    let (answer, asked) = (files.status.clone(), files.asked.clone());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let (answer, asked) = (answer.clone(), asked.clone());
            tokio::spawn(async move {
                if read_head(&mut stream).await.is_none() {
                    return;
                }
                asked.fetch_add(1, Ordering::SeqCst);
                let status = answer.load(Ordering::SeqCst);
                let body = if status == 200 { body } else { "" };
                let response = format!(
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    files
}

/// Through the core over SOCKS to the plain origin at `port`.
async fn open(rig: &Rig, port: u16) -> Box<dyn Io> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, rig.mixed))
        .await
        .unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut method = [0u8; 2];
    stream.read_exact(&mut method).await.unwrap();
    let mut request = vec![5, 1, 0, 3, 9];
    request.extend_from_slice(b"localhost");
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await.unwrap();
    let mut reply = [0u8; 10];
    stream.read_exact(&mut reply).await.unwrap();
    Box::new(stream)
}

fn config(origin: u16, files: u16, a_port: u16, b_port: u16) -> String {
    let module = format!(
        "#!name=Local\n\
         [Rule]\n\
         URL-REGEX,^http://localhost:\\d+/viaproxy,PROXY\n\
         DOMAIN,never.test,Nowhere\n\
         [Map Local]\n\
         ^http://localhost:\\d+/local data-type=file data=\"http://127.0.0.1:{files}/body.json\"\n\
         [MITM]\n\
         hostname = %APPEND% localhost:{origin}\n"
    );
    let indented: String = module
        .lines()
        .map(|line| format!("        {line}\n"))
        .collect();
    format!(
        "proxies:\n  - {{name: A, type: socks5, server: 127.0.0.1, port: {a_port}}}\n  \
         - {{name: B, type: socks5, server: 127.0.0.1, port: {b_port}}}\n\
         mitm:\n  enable: true\n  module-policy: {{PROXY: B}}\n  modules:\n    \
         - name: local\n      text: |\n{indented}\
         rules:\n  - MATCH,A\n"
    )
}

/// Asks for `/local` on fresh connections until the map-local file answers it: the section is
/// composed again just after the file is stored, which winds the connections down.
async fn answered_locally(rig: &Rig, origin: u16) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let mut stream = open(rig, origin).await;
        let answer = ask(&mut stream, origin, "/local", None).await;
        if matches!(&answer, Some((200, _, body)) if body == "{\"local\":1}") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "/local never answered locally: {answer:?}"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

async fn module(rig: &Rig) -> ModuleStatus {
    rig.engine.mitm().module_status().unwrap().remove(0)
}

/// Waits until the module's file reaches `state`.
async fn until(rig: &Rig, state: ResourceState) -> ModuleStatus {
    let ok = rig
        .events
        .wait_for(PATIENCE, || {
            rig.engine
                .mitm()
                .module_status()
                .unwrap()
                .remove(0)
                .resources[0]
                .state
                == state
        })
        .await;
    let status = module(rig).await;
    assert!(ok, "never {state:?}: {status:?}");
    status
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_rule_goes_ahead_of_the_profiles_through_the_mapped_policy() {
    let origin = plain_echo_server().await.port();
    let files = file_server(200).await;
    let (a_port, a) = upstream_socks().await;
    let (b_port, b) = upstream_socks().await;
    let rig = Rig::new();
    rig.apply(&config(origin, files.port, a_port, b_port))
        .await
        .unwrap();
    rig.engine.start_listeners().await;
    until(&rig, ResourceState::Ok).await;
    answered_locally(&rig, origin).await;
    let mut stream = open(&rig, origin).await;
    assert_eq!(
        body_of(&mut stream, origin, "/viaproxy").await,
        (200, "/viaproxy|".to_string())
    );
    assert_eq!(body_of(&mut stream, origin, "/other").await.0, 200);
    assert_eq!(lock(&b).len(), 1);
    assert!(!lock(&a).is_empty());
    let status = module(&rig).await;
    assert_eq!(status.refused_rules[0].line, 4, "{status:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_never_fetched_is_fetched_on_apply_and_takes_effect() {
    let origin = plain_echo_server().await.port();
    let files = file_server(200).await;
    let (a_port, _) = upstream_socks().await;
    let rig = Rig::new();
    let config = config(origin, files.port, a_port, a_port);
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let status = until(&rig, ResourceState::Ok).await;
    let file = status.resources[0].file.clone().unwrap();
    let stored = rig.home.path().join("mitm/resources").join(&file);
    assert_eq!(std::fs::read_to_string(stored).unwrap(), "{\"local\":1}");
    answered_locally(&rig, origin).await;
    let updates: Vec<ResourcePhase> = lock(&rig.events.seen)
        .iter()
        .filter_map(|event| match event {
            CoreEvent::Resource(update)
                if update.kind == ResourceKind::MitmModule && &*update.name == "local" =>
            {
                Some(update.phase.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(updates, [ResourcePhase::Updating, ResourcePhase::Updated]);

    rig.apply(&config).await.unwrap();
    sleep(Duration::from_millis(200)).await;
    assert_eq!(files.asked.load(Ordering::SeqCst), 1);
    assert_eq!(module(&rig).await.resources[0].state, ResourceState::Ok);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_failed_to_fetch_takes_effect_once_fetched_again() {
    let origin = plain_echo_server().await.port();
    let files = file_server(404).await;
    let (a_port, _) = upstream_socks().await;
    let rig = Rig::new();
    rig.apply(&config(origin, files.port, a_port, a_port))
        .await
        .unwrap();
    rig.engine.start_listeners().await;
    let status = until(&rig, ResourceState::Failed).await;
    let error = status.resources[0].error.as_ref().unwrap();
    assert_eq!(
        (error.reason, error.status),
        (FailureReason::Http, Some(404))
    );
    assert!(status.resources[0].file.is_none());
    let mut stream = open(&rig, origin).await;
    assert_eq!(
        body_of(&mut stream, origin, "/local").await,
        (200, "/local|".to_string())
    );

    files.status.store(200, Ordering::SeqCst);
    rig.engine
        .mitm()
        .fetch_module(Some("local".into()))
        .unwrap();
    until(&rig, ResourceState::Ok).await;
    answered_locally(&rig, origin).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stash_script_carried_in_the_text_runs_from_memory_without_disk_write() {
    let text = "name: Inline\n\
                  http:\n  script:\n    - match: ^https://a\\.test/\n      name: inline\n      type: request\n\
                  script-providers:\n  inline:\n    payload: '$done({})'\n";
    let indented: String = text
        .lines()
        .map(|line| format!("        {line}\n"))
        .collect();
    let rig = Rig::new();
    rig.apply(&format!(
        "mitm:\n  enable: true\n  modules:\n    - name: inline\n      text: |\n{indented}\
         rules:\n  - MATCH,DIRECT\n"
    ))
    .await
    .unwrap();
    let status = module(&rig).await;
    assert!(status.in_force, "{status:?}");
    let inline_name = stored_name("inline.js", b"$done({})");
    assert!(
        !rig.home
            .path()
            .join(RESOURCES_DIR)
            .join(&inline_name)
            .exists(),
        "inline script must stay in candidate memory and not write to mitm/resources/"
    );
    assert!(
        !rig.home
            .path()
            .join(RESOURCES_DIR)
            .join("managed")
            .join(&inline_name)
            .exists(),
        "inline script must stay in candidate memory and not write to mitm/resources/managed/"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_turned_off_keeps_its_file_until_the_host_no_longer_lists_it() {
    let origin = plain_echo_server().await.port();
    let files = file_server(200).await;
    let (a_port, _) = upstream_socks().await;
    let rig = Rig::new();
    let on = config(origin, files.port, a_port, a_port);
    let off = on.replacen(
        "- name: local\n",
        "- name: local\n      enabled: false\n",
        1,
    );
    rig.apply(&off).await.unwrap();
    rig.engine.start_listeners().await;
    sleep(Duration::from_millis(200)).await;
    let status = module(&rig).await;
    assert!(!status.enabled && !status.in_force, "{status:?}");
    assert_eq!(
        status.resources[0].state,
        ResourceState::Missing,
        "{status:?}"
    );
    assert_eq!(files.asked.load(Ordering::SeqCst), 0);

    rig.apply(&on).await.unwrap();
    let file = until(&rig, ResourceState::Ok).await.resources[0]
        .file
        .clone()
        .unwrap();
    let stored = rig.home.path().join(RESOURCES_DIR).join(&file);
    let index = rig.home.path().join("mitm/module-resources.json");
    let name = file.strip_prefix("managed/").unwrap();
    let indexed = || std::fs::read_to_string(&index).unwrap().contains(name);
    rig.apply(&off).await.unwrap();
    assert!(indexed());

    let without = |mitm: &str| format!("mitm:\n{mitm}rules:\n  - MATCH,DIRECT\n");
    for kept in ["  enable: true\n", "  enable: false\n  modules: []\n"] {
        rig.apply(&without(kept)).await.unwrap();
        assert!(indexed(), "{kept}");
    }
    rig.apply(&without("  enable: true\n  modules: []\n"))
        .await
        .unwrap();
    assert!(!indexed());
    assert!(
        stored.is_file(),
        "nothing is removed while the home is open"
    );

    rig.engine.shutdown().await;
    let home = rig.home.path().to_str().unwrap();
    rig.engine.init_async(home, 0).await.unwrap();
    assert!(!stored.is_file());
}

/// A SOCKS request through the core for `host:port`, the answer left unread past its reply.
async fn ask_for(rig: &Rig, host: &str, port: u16) {
    let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, rig.mixed)).await else {
        return;
    };
    let mut request = vec![5, 1, 0, 3, u8::try_from(host.len()).unwrap()];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    let mut method = [0u8; 2];
    let mut reply = [0u8; 10];
    let _ = stream.write_all(&[5, 1, 0]).await;
    let _ = stream.read_exact(&mut method).await;
    let _ = stream.write_all(&request).await;
    let _ = timeout(PATIENCE, stream.read_exact(&mut reply)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stash_and_surge_rule_sets_match_by_their_own_behavior_and_format() {
    let (a_port, a) = upstream_socks().await;
    let (b_port, _) = upstream_socks().await;
    let (server, _) = http_server(HashMap::from([("/ads.txt", ".own.test\n".to_string())])).await;
    let rig = Rig::new();
    let config = format!(
        "proxies:\n  - {{name: A, type: socks5, server: 127.0.0.1, port: {a_port}}}\n  \
         - {{name: B, type: socks5, server: 127.0.0.1, port: {b_port}}}\n\
         mitm:\n  enable: true\n  modules:\n    - name: stash\n      text: |\n        name: Sets\n        \
         rules:\n          - RULE-SET,cidrs,A\n        rule-providers:\n          cidrs:\n            \
         type: inline\n            behavior: ipcidr\n            payload: [192.0.2.1/32]\n    \
         - name: surge\n      text: |\n        [Rule]\n        DOMAIN-SET,http://{server}/ads.txt,A\n\
         rules:\n  - MATCH,B\n"
    );
    rig.apply(&config).await.unwrap();
    rig.engine.start_listeners().await;
    let wanted = ["192.0.2.1:9".to_string(), "own.test:80".to_string()];
    let deadline = Instant::now() + Duration::from_secs(10);
    while !wanted.iter().all(|target| lock(&a).contains(target)) && Instant::now() < deadline {
        ask_for(&rig, "192.0.2.1", 9).await;
        ask_for(&rig, "own.test", 80).await;
        sleep(Duration::from_millis(200)).await;
    }
    let seen = lock(&a).clone();
    assert!(
        wanted.iter().all(|target| seen.contains(target)),
        "A saw {seen:?}"
    );
    rig.engine.shutdown().await;
}

#[cfg(feature = "script")]
const SCRIPTED: &str = "$done({response: {status: 200, body: 'scripted'}})";

#[cfg(feature = "script")]
/// Quantumult X's script rewrites, each kind once, as a rewrite snippet writes them, then a
/// Surge script; every script is fetched from `files`.
fn script_modules(origin: u16, files: u16) -> [String; 2] {
    let qx = format!(
        "# > sample\n\
         ^http://localhost:\\d+/echo url script-echo-response http://127.0.0.1:{files}/echo.js\n\
         ^http://localhost:\\d+/analyze url script-analyze-echo-response http://127.0.0.1:{files}/a.js\n\
         ^http://localhost:\\d+/qh url script-request-header http://127.0.0.1:{files}/qh.js\n\
         ^http://localhost:\\d+/qb url script-request-body http://127.0.0.1:{files}/qb.js\n\
         ^http://localhost:\\d+/sh url script-response-header http://127.0.0.1:{files}/sh.js\n\
         ^http://localhost:\\d+/sb url script-response-body http://127.0.0.1:{files}/sb.js\n\
         0 9 * * * http://127.0.0.1:{files}/task.js, tag=task\n\
         hostname = localhost:{origin}\n"
    );
    let surge = format!(
        "#!name=Surge\n\
         [Script]\n\
         surge = type=http-request,pattern=^http://localhost:\\d+/surge,script-path=http://127.0.0.1:{files}/surge.js\n\
         [MITM]\n\
         hostname = %APPEND% localhost:{origin}\n"
    );
    [qx, surge]
}

fn modules_config(texts: &[String], a_port: u16) -> String {
    let mut modules = String::new();
    for (index, text) in texts.iter().enumerate() {
        modules.push_str(&format!("    - name: m{index}\n      text: |\n"));
        for line in text.lines() {
            modules.push_str(&format!("        {line}\n"));
        }
    }
    format!(
        "proxies:\n  - {{name: A, type: socks5, server: 127.0.0.1, port: {a_port}}}\n\
         mitm:\n  enable: true\n  modules:\n{modules}\
         rules:\n  - MATCH,A\n"
    )
}

#[cfg(feature = "script")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fetched_script_of_any_format_reads_as_its_stored_file() {
    let origin = plain_echo_server().await.port();
    let files = file_server_of(200, SCRIPTED).await;
    let (a_port, _) = upstream_socks().await;
    let texts = script_modules(origin, files.port);
    let rig = Rig::new();
    let unfetched = rig
        .engine
        .mitm()
        .read_module(&texts[0], &BTreeMap::new(), &BTreeMap::new(), String::new())
        .unwrap();
    let issues = &unfetched.issues["script"];
    assert_eq!(issues.len(), 7, "{issues:?}");
    assert!(
        issues
            .iter()
            .all(|issue| issue.message.ends_with("has not been downloaded")),
        "{issues:?}"
    );

    rig.apply(&modules_config(&texts, a_port)).await.unwrap();
    rig.engine.start_listeners().await;
    let fetched = rig
        .events
        .wait_for(PATIENCE, || {
            rig.engine
                .mitm()
                .module_status()
                .unwrap()
                .iter()
                .flat_map(|module| &module.resources)
                .all(|resource| resource.state == ResourceState::Ok)
        })
        .await;
    let status = rig.engine.mitm().module_status().unwrap();
    assert!(fetched, "never fetched: {status:?}");
    assert_eq!(status[0].resources.len(), 7, "{status:?}");
    for (text, scripts) in texts.iter().zip([7, 1]) {
        let view = rig
            .engine
            .mitm()
            .read_module(text, &BTreeMap::new(), &BTreeMap::new(), String::new())
            .unwrap();
        assert!(view.issues.is_empty(), "{:?}", view.issues);
        assert_eq!(view.views["script"].len(), scripts, "{text}");
    }
    for path in ["/echo", "/surge"] {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let mut stream = open(&rig, origin).await;
            let answer = ask(&mut stream, origin, path, None).await;
            if matches!(&answer, Some((200, _, body)) if body == "scripted") {
                break;
            }
            assert!(Instant::now() < deadline, "{path}: {answer:?}");
            sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_module_resource_refreshes_independently_per_module_and_retries_next_batch() {
    let origin = plain_echo_server().await.port();
    let files = file_server(404).await;
    let (a_port, _) = upstream_socks().await;
    let text = format!(
        "#!name=Shared\n\
         [Map Local]\n\
         ^http://localhost:\\d+/local data-type=file data=\"http://127.0.0.1:{}/shared.json\"\n\
         [MITM]\n\
         hostname = %APPEND% localhost:{origin}\n",
        files.port
    );
    let texts = [text.clone(), text];
    let rig = Rig::new();
    rig.apply(&modules_config(&texts, a_port)).await.unwrap();
    rig.engine.start_listeners().await;

    let phases_of = |name: &str| -> Vec<ResourcePhase> {
        lock(&rig.events.seen)
            .iter()
            .filter_map(|event| match event {
                CoreEvent::Resource(update)
                    if update.kind == ResourceKind::MitmModule && &*update.name == name =>
                {
                    Some(update.phase.clone())
                }
                _ => None,
            })
            .collect()
    };

    assert!(
        rig.events
            .wait_for(PATIENCE, || phases_of("m0").len() >= 2
                && phases_of("m1").len() >= 2)
            .await,
        "initial failed batch did not finish"
    );
    assert_eq!(files.asked.load(Ordering::SeqCst), 2);
    let mut failed_events = 0usize;
    for name in ["m0", "m1"] {
        let phases = phases_of(name);
        assert!(
            matches!(
                phases.as_slice(),
                [
                    ResourcePhase::Updating,
                    ResourcePhase::Failed(_) | ResourcePhase::Unchanged
                ]
            ),
            "{name}: {phases:?}"
        );
        if matches!(phases.get(1), Some(ResourcePhase::Failed(_))) {
            failed_events += 1;
        }
    }
    assert!(
        failed_events >= 1,
        "at least the accepted refresh must emit Failed on 404"
    );
    for status in rig.engine.mitm().module_status().unwrap() {
        assert_eq!(
            status.resources[0].state,
            ResourceState::Failed,
            "module {} must see committed 404 failure",
            status.name
        );
    }

    files.status.store(200, Ordering::SeqCst);
    rig.engine.mitm().fetch_module(None).unwrap();
    assert!(
        rig.events
            .wait_for(PATIENCE, || phases_of("m0").len() >= 4
                && phases_of("m1").len() >= 4)
            .await,
        "retry batch did not finish"
    );
    assert_eq!(files.asked.load(Ordering::SeqCst), 4);
    for name in ["m0", "m1"] {
        let phases = phases_of(name);
        assert!(
            matches!(
                &phases[2..4],
                [
                    ResourcePhase::Updating,
                    ResourcePhase::Updated | ResourcePhase::Unchanged
                ]
            ),
            "{name}: {phases:?}"
        );
    }

    rig.engine.mitm().fetch_module(None).unwrap();
    assert!(
        rig.events
            .wait_for(PATIENCE, || phases_of("m0").len() >= 6
                && phases_of("m1").len() >= 6)
            .await,
        "unchanged batch did not finish"
    );
    assert_eq!(files.asked.load(Ordering::SeqCst), 6);
    for name in ["m0", "m1"] {
        let phases = phases_of(name);
        assert_eq!(
            &phases[4..6],
            &[ResourcePhase::Updating, ResourcePhase::Unchanged],
            "{name}: {phases:?}"
        );
    }
}
