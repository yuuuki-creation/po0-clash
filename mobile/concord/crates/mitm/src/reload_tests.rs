use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use concord_common::Tasks;
use concord_common::sync::lock;
use concord_config::mitm::{BodyActionDef, MitmDef};
use serde_json::json;

use crate::config::RawConfig;
use crate::script::testkit::{FakeRuntime, sync_program};
use crate::script::{EVENT_PROFILE_RELOADED, ScriptProgram, ScriptResult, ScriptRuntime};
use crate::testing::{Client, Rig, TestServer, echo, rig_for, start_server};
use crate::{CommitOutcome, PreparedMitm};
use concord_test_support::eventually;

/// A rig whose runtime knows each source in `programs`; the files are written by the test.
async fn rig_knowing(programs: Vec<(&str, Arc<dyn ScriptProgram>)>) -> (TestServer, Rig) {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let mut runtime = FakeRuntime::default();
    for (source, program) in programs {
        runtime.0.insert(source.to_string(), program);
    }
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    (server, rig)
}

fn adds(value: &'static str) -> Arc<dyn ScriptProgram> {
    sync_program(move |invocation| {
        let mut header = invocation.request.as_ref().unwrap().header.clone();
        header.insert("X-Added".into(), vec![value.into()]);
        Ok(ScriptResult {
            header: Some(header),
            ..ScriptResult::default()
        })
    })
}

/// Writes `content` over the file at `path`, of its length, and puts its modification time
/// back, so only its content tells the two apart.
fn replace_in_place(path: &Path, content: &str) {
    let before = std::fs::metadata(path).unwrap();
    assert_eq!(before.len(), content.len() as u64);
    std::fs::write(path, content).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = std::fs::metadata(path).unwrap();
    assert_eq!(after.len(), before.len());
    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
}

fn scripted(path: &str) -> serde_json::Value {
    json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "script": [format!(r"add = type=http-request,pattern=^https://example\.test/,script-path={path}")],
    })
}

async fn prepare(rig: &Rig, def: MitmDef, tasks: &Tasks) -> PreparedMitm {
    let target = crate::testing::target_from_def(def, rig.mitm.current_trust());
    rig.mitm.prepare(target, tasks).await.unwrap()
}

async fn apply(rig: &Rig, def: MitmDef) -> CommitOutcome {
    let tasks = Tasks::current(Default::default(), Default::default());
    let prepared = prepare(rig, def, &tasks).await;
    rig.mitm.commit(prepared, tasks)
}

/// What `/j` got of a two-key JSON body, after the request rewrites.
async fn posted(rig: &Rig) -> String {
    let mut client = rig.client().await;
    let request = client.request(
        "POST",
        "/j",
        &[("content-type", "application/json")],
        r#"{"a":"one","b":"two"}"#,
    );
    let text = client.send(request).await.unwrap().text();
    text.rsplit('|').next().unwrap_or_default().to_string()
}

async fn added(rig: &Rig) -> String {
    let mut client = Client::tls(rig, "example.test", 443, &["http/1.1"])
        .await
        .unwrap();
    let text = client.get("/x").await.text();
    text.split('|').nth(2).unwrap_or_default().to_string()
}

#[tokio::test]
async fn a_script_rewritten_in_place_runs_its_new_content() {
    let (_server, rig) = rig_knowing(vec![("AA", adds("a")), ("BB", adds("b"))]).await;
    let file = rig.resources().join("s.js");
    std::fs::write(&file, "AA").unwrap();
    assert!(rig.config(scripted("s.js")).await.is_empty());
    assert_eq!(added(&rig).await, "a");

    replace_in_place(&file, "BB");
    assert!(rig.config(scripted("s.js")).await.is_empty());
    assert_eq!(added(&rig).await, "b");
}

#[tokio::test]
async fn a_script_that_breaks_and_is_fixed_in_place_runs_again() {
    let (_server, rig) = rig_knowing(vec![("AA", adds("a")), ("BB", adds("b"))]).await;
    let file = rig.resources().join("s.js");
    std::fs::write(&file, "AA").unwrap();
    assert!(rig.config(scripted("s.js")).await.is_empty());

    replace_in_place(&file, "ZZ");
    let errors = rig.config(scripted("s.js")).await;
    assert!(
        errors.len() == 1 && errors[0].contains("SyntaxError: ZZ"),
        "{errors:?}"
    );
    assert_eq!(rig.config(scripted("s.js")).await, errors);
    assert_eq!(added(&rig).await, "");

    replace_in_place(&file, "BB");
    assert!(rig.config(scripted("s.js")).await.is_empty());
    assert_eq!(added(&rig).await, "b");
}

#[tokio::test]
async fn a_missing_script_that_appears_runs() {
    let (_server, rig) = rig_knowing(vec![("AA", adds("a"))]).await;
    let errors = rig.config(scripted("late.js")).await;
    assert!(
        errors.len() == 1 && errors[0].contains("no such file"),
        "{errors:?}"
    );
    assert_eq!(added(&rig).await, "");

    std::fs::write(rig.resources().join("late.js"), "AA").unwrap();
    assert!(rig.config(scripted("late.js")).await.is_empty());
    assert_eq!(added(&rig).await, "a");
}

#[tokio::test]
async fn a_map_local_file_rewritten_in_place_answers_its_new_content() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let file = rig.resources().join("m.txt");
    std::fs::write(&file, "old-body").unwrap();
    let section = json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "map-local": [r#"^https://example\.test/m data-type=file data="m.txt""#],
    });
    let get = || async {
        let mut client = rig.client().await;
        client.get("/m").await.text()
    };
    assert!(rig.config(section.clone()).await.is_empty());
    assert_eq!(get().await, "old-body");

    replace_in_place(&file, "new-body");
    assert!(rig.config(section).await.is_empty());
    assert_eq!(get().await, "new-body");
}

#[tokio::test]
async fn a_jq_file_rewritten_in_place_runs_its_new_filter() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let file = rig.resources().join("f.jq");
    std::fs::write(&file, ".a").unwrap();
    let def = || {
        let raw: RawConfig = serde_json::from_value(json!({
            "enable": true,
            "hostname": ["example.test"],
            "skip-server-cert-verify": true,
            "body-rewrite": [r"http-request-jq ^https://example\.test/ '.'"],
        }))
        .unwrap();
        let mut def = MitmDef::read(&raw);
        def.body_rewrite[0].read.as_mut().unwrap().action = BodyActionDef::JqFile("f.jq".into());
        def
    };
    assert!(apply(&rig, def()).await.errors.is_empty());
    assert_eq!(posted(&rig).await, r#""one""#);

    replace_in_place(&file, ".b");
    assert!(apply(&rig, def()).await.errors.is_empty());
    assert_eq!(posted(&rig).await, r#""two""#);
}

#[tokio::test]
async fn an_unchanged_apply_keeps_the_engine_and_reports_one_reload() {
    let reloads = Arc::new(std::sync::Mutex::new(0usize));
    let counter = {
        let reloads = reloads.clone();
        sync_program(move |_| {
            *lock(&reloads) += 1;
            Ok(ScriptResult::default())
        })
    };
    let (_server, rig) = rig_knowing(vec![("AA", adds("a")), ("EV", counter)]).await;
    std::fs::write(rig.resources().join("s.js"), "AA").unwrap();
    std::fs::write(rig.resources().join("ev.js"), "EV").unwrap();
    let section = || {
        let mut section = scripted("s.js");
        section["script"]
            .as_array_mut()
            .unwrap()
            .push(json!(format!(
                "ev = type=event,event-name={EVENT_PROFILE_RELOADED},script-path=ev.js"
            )));
        section["url-rewrite"] = json!(["^https://example\\.test/bad( _ reject"]);
        section
    };
    let errors = rig.config(section()).await;
    assert_eq!(errors.len(), 1, "{errors:?}");
    rig.mitm.set_running(true);
    let engine = Arc::downgrade(&rig.mitm.engine().unwrap().core);
    let mut client = rig.client().await;
    assert_eq!(client.get("/x").await.status, 200);

    assert_eq!(rig.config(section()).await, errors);
    assert!(eventually(|| *lock(&reloads) == 1).await);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(*lock(&reloads), 1);
    assert!(Arc::ptr_eq(
        &engine.upgrade().unwrap(),
        &rig.mitm.engine().unwrap().core
    ));
    assert_eq!(client.get("/y").await.status, 200);
}

#[tokio::test]
async fn module_resource_errors_on_different_lines_are_distinct() {
    let rig = crate::testing::rig_dialing("127.0.0.1:1".parse().unwrap(), None);
    let tasks = Tasks::current(Default::default(), Default::default());
    let line = "^x data-type=file data=https://cdn.test/private";
    let section = |lines: &[&str]| {
        let mut def = MitmDef::read(&RawConfig {
            enable: true,
            map_local: lines.iter().map(|line| line.to_string()).collect(),
            ..RawConfig::default()
        });
        def.mark_origin(&"Sample".into());
        def
    };
    assert_eq!(apply(&rig, section(&[line])).await.errors.len(), 1);
    for next in [line, "^x data-type=file data=https://cdn.test/other"] {
        let candidate = prepare(&rig, section(&[line, next]), &tasks).await;
        let new = rig.mitm.new_errors(&candidate);
        assert_eq!(new.len(), 1, "{new:?}");
        assert_eq!(new[0].line, 1);
    }
}

#[tokio::test]
async fn an_unchanged_apply_reports_its_own_lines_and_modules() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let section = |local: &str| {
        json!({
            "enable": true,
            "hostname": ["example.test"],
            "url-rewrite": ["^https://a\\.test/( _ reject"],
            "map-local": [local],
        })
    };
    let missing = r#"^https://b\.test/ data-type=file data="gone.txt""#;
    let errors = rig.config(section(missing)).await;
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(rig.config(section(missing)).await, errors);
    let spaced = r#"^https://b\.test/    data-type=file   data="gone.txt""#;
    let respaced = rig.config(section(spaced)).await;
    assert_eq!(respaced.len(), 2, "{respaced:?}");
    assert!(
        respaced[1].contains("/    data-type=file   data="),
        "{respaced:?}"
    );

    let raw: RawConfig = serde_json::from_value(section(missing)).unwrap();
    let def = |origin: &str| {
        let mut def = MitmDef::read(&raw);
        def.mark_origin(&Arc::from(origin));
        def
    };
    let first = apply(&rig, def("One")).await.errors;
    assert_eq!(
        first.len(),
        1,
        "a section's own reading reports what did not read: {first:?}"
    );
    assert_eq!(apply(&rig, def("One")).await.errors, first);
    let renamed = apply(&rig, def("Two")).await.errors;
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert!(renamed[0].starts_with("module Two line "), "{renamed:?}");
    assert_eq!(apply(&rig, MitmDef::read(&raw)).await.all_errors.len(), 2);
}

#[tokio::test]
async fn a_new_trust_store_replaces_an_unchanged_engine() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let section = json!({"enable": true, "hostname": ["example.test"]});
    rig.config(section.clone()).await;
    let old = rig.mitm.engine().unwrap();
    rig.config(section.clone()).await;
    assert!(Arc::ptr_eq(&old, &rig.mitm.engine().unwrap()));

    let raw: RawConfig = serde_json::from_value(section).unwrap();
    let new_trust = concord_tls::TrustStore::new(&[], Vec::new());
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let prepared = rig
        .mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&raw), new_trust),
            &tasks,
        )
        .await
        .unwrap();
    assert!(
        Arc::ptr_eq(&old, &rig.mitm.engine().unwrap()),
        "prepare must not swap trust or engine before commit"
    );
    let _ = rig.mitm.commit(prepared, tasks);
    assert!(!Arc::ptr_eq(&old, &rig.mitm.engine().unwrap()));
}

fn mapped(name: &str) -> serde_json::Value {
    json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "map-local": [format!(r#"^https://example\.test/m data-type=file data="{name}""#)],
    })
}

async fn mapped_body(rig: &Rig) -> String {
    let mut client = rig.client().await;
    client.get("/m").await.text()
}

#[tokio::test]
async fn a_large_map_local_file_is_read_at_each_answer_without_compiling_again() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let file = rig.resources().join("big.bin");
    let size = crate::rules::LOCAL_PIECE * 3 + 7;
    std::fs::write(&file, "a".repeat(size)).unwrap();
    assert!(rig.config(mapped("big.bin")).await.is_empty());
    let engine = rig.mitm.engine().unwrap();
    assert_eq!(mapped_body(&rig).await, "a".repeat(size));

    replace_in_place(&file, &"b".repeat(size));
    assert!(rig.config(mapped("big.bin")).await.is_empty());
    assert!(Arc::ptr_eq(&engine, &rig.mitm.engine().unwrap()));
    assert_eq!(mapped_body(&rig).await, "b".repeat(size));

    std::fs::write(&file, "small").unwrap();
    assert!(rig.config(mapped("big.bin")).await.is_empty());
    assert!(!Arc::ptr_eq(&engine, &rig.mitm.engine().unwrap()));
    assert_eq!(mapped_body(&rig).await, "small");

    std::fs::write(&file, "c".repeat(size)).unwrap();
    assert!(rig.config(mapped("big.bin")).await.is_empty());
    assert_eq!(mapped_body(&rig).await, "c".repeat(size));
}

#[tokio::test]
async fn a_script_larger_than_a_piece_rewritten_in_place_runs_its_new_content() {
    let size = crate::rules::LOCAL_PIECE * 2 + 3;
    let (old, new) = ("A".repeat(size), "B".repeat(size));
    let (_server, rig) = rig_knowing(vec![(&old, adds("a")), (&new, adds("b"))]).await;
    let file = rig.resources().join("s.js");
    std::fs::write(&file, &old).unwrap();
    assert!(rig.config(scripted("s.js")).await.is_empty());
    assert_eq!(added(&rig).await, "a");

    replace_in_place(&file, &new);
    assert!(rig.config(scripted("s.js")).await.is_empty());
    assert_eq!(added(&rig).await, "b");
}

type CompileHook = Arc<dyn Fn(&str) + Send + Sync>;

struct CountingRuntime {
    inner: FakeRuntime,
    compiles: Arc<std::sync::atomic::AtomicUsize>,
    on_compile: Option<CompileHook>,
}

impl ScriptRuntime for CountingRuntime {
    fn compile(
        &self,
        name: &str,
        source: &[u8],
        memory_limit: usize,
    ) -> Result<Arc<dyn ScriptProgram>, crate::script::CompileError> {
        self.compiles
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(hook) = &self.on_compile {
            hook(name);
        }
        self.inner.compile(name, source, memory_limit)
    }
}

#[tokio::test]
async fn the_first_shortcut_hits_again_after_the_second_keeps_the_engine() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let server = start_server(true, &["http/1.1"], echo()).await;
    let compiles = Arc::new(AtomicUsize::new(0));
    let runtime = CountingRuntime {
        inner: FakeRuntime::default(),
        compiles: compiles.clone(),
        on_compile: None,
    };
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("s.js"), "ZZ").unwrap();

    let raw_for = |script_line: &str| -> RawConfig {
        serde_json::from_value(json!({
            "enable": true,
            "hostname": ["example.test"],
            "url-rewrite": ["^https://a\\.test/( _ reject"],
            "script": [script_line],
        }))
        .unwrap()
    };
    let def_for = |script_line: &str, origin: Option<&str>| {
        let mut def = MitmDef::read(&raw_for(script_line));
        if let Some(origin) = origin {
            def.mark_origin(&Arc::from(origin));
        }
        def
    };
    let compact = r"add = type=http-request,pattern=^https://example\.test/,script-path=s.js";
    let spaced = r"add = type=http-request,  pattern=^https://example\.test/,  script-path=s.js";

    let first = apply(&rig, def_for(compact, Some("One"))).await.errors;
    assert_eq!(compiles.load(Ordering::SeqCst), 1);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(first[0].starts_with("module One line "), "{first:?}");
    let engine = rig.mitm.engine().unwrap();

    assert_eq!(
        apply(&rig, def_for(compact, Some("One"))).await.errors,
        first
    );
    assert_eq!(compiles.load(Ordering::SeqCst), 1);

    let renamed = apply(&rig, def_for(compact, Some("Two"))).await.errors;
    assert_eq!(compiles.load(Ordering::SeqCst), 2);
    assert!(Arc::ptr_eq(&engine, &rig.mitm.engine().unwrap()));
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert!(renamed[0].starts_with("module Two line "), "{renamed:?}");

    assert_eq!(
        apply(&rig, def_for(compact, Some("Two"))).await.errors,
        renamed
    );
    assert_eq!(
        compiles.load(Ordering::SeqCst),
        2,
        "first shortcut must hit on repeated apply after second shortcut kept the engine"
    );
    assert!(Arc::ptr_eq(&engine, &rig.mitm.engine().unwrap()));

    let respaced = apply(&rig, MitmDef::read(&raw_for(spaced)))
        .await
        .all_errors;
    assert_eq!(compiles.load(Ordering::SeqCst), 3);
    assert!(Arc::ptr_eq(&engine, &rig.mitm.engine().unwrap()));
    assert_eq!(respaced.len(), 2, "{respaced:?}");
    assert!(respaced[1].contains("  pattern="), "{respaced:?}");

    assert_eq!(
        apply(&rig, MitmDef::read(&raw_for(spaced)))
            .await
            .all_errors,
        respaced
    );
    assert_eq!(compiles.load(Ordering::SeqCst), 3);
    let section_only = apply(&rig, def_for(spaced, None)).await.errors;
    assert_eq!(compiles.load(Ordering::SeqCst), 3);
    assert_eq!(section_only, vec![respaced[1].clone()]);
}

#[tokio::test]
async fn a_file_that_changes_during_compile_and_changes_back_compiles_again() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let server = start_server(true, &["http/1.1"], echo()).await;
    let mut inner = FakeRuntime::default();
    inner.0.insert("HOOK".to_string(), adds("hook"));
    inner.0.insert("AA".to_string(), adds("a"));
    inner.0.insert("BB".to_string(), adds("b"));
    let mutated = Arc::new(AtomicBool::new(false));
    let target_path: Arc<std::sync::Mutex<Option<std::path::PathBuf>>> = Arc::default();
    let hook = {
        let mutated = mutated.clone();
        let target_path = target_path.clone();
        Arc::new(move |name: &str| {
            if name == "hook.js" && !mutated.swap(true, Ordering::SeqCst) {
                let path = lock(&target_path).clone().unwrap();
                replace_in_place(&path, "BB");
            }
        })
    };
    let runtime = CountingRuntime {
        inner,
        compiles: Arc::new(AtomicUsize::new(0)),
        on_compile: Some(hook),
    };
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    let hook_file = rig.resources().join("hook.js");
    let script_file = rig.resources().join("s.js");
    std::fs::write(&hook_file, "HOOK").unwrap();
    std::fs::write(&script_file, "AA").unwrap();
    *lock(&target_path) = Some(script_file.clone());

    let section = json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "script": [
            r"hook = type=http-request,pattern=^https://never\.test/,script-path=hook.js",
            r"add = type=http-request,pattern=^https://example\.test/,script-path=s.js",
        ],
    });
    assert!(rig.config(section.clone()).await.is_empty());
    assert!(mutated.load(Ordering::SeqCst));
    // Single-read preparation snapshots both scripts before compiling, so the first apply compiles
    // the snapshotted "AA" while disk now holds "BB"; the next apply detects the disk change.
    assert_eq!(added(&rig).await, "a");

    assert!(rig.config(section.clone()).await.is_empty());
    assert_eq!(
        added(&rig).await,
        "b",
        "re-applying must recompile because disk changed to BB after the AA snapshot"
    );

    replace_in_place(&script_file, "AA");
    assert!(rig.config(section).await.is_empty());
    assert_eq!(
        added(&rig).await,
        "a",
        "returning s.js to AA must recompile because the engine compiled BB"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn an_in_place_file_update_takes_effect_at_commit_for_script_and_noscript_rules() {
    use std::sync::atomic::AtomicUsize;

    let mut inner = FakeRuntime::default();
    inner.0.insert("AA".to_string(), adds("a"));
    inner.0.insert("BB".to_string(), adds("b"));
    let runtime = CountingRuntime {
        inner,
        compiles: Arc::new(AtomicUsize::new(0)),
        on_compile: None,
    };
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    let script_file = rig.resources().join("s.js");
    std::fs::write(&script_file, "AA").unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());

    // Initial install, then a same-spelling in-place script update. The file changes again after
    // prepare, so commit must install what prepare read.
    let raw: RawConfig = serde_json::from_value(scripted("s.js")).unwrap();
    let p1 = prepare(&rig, MitmDef::read(&raw), &tasks).await;
    assert!(rig.mitm.commit(p1, tasks.clone()).errors.is_empty());
    assert_eq!(added(&rig).await, "a");

    replace_in_place(&script_file, "BB");
    let p2 = prepare(&rig, MitmDef::read(&raw), &tasks).await;
    replace_in_place(&script_file, "AA");
    assert_eq!(
        added(&rig).await,
        "a",
        "live engine must keep old script until commit"
    );
    assert!(rig.mitm.commit(p2, tasks.clone()).errors.is_empty());
    assert_eq!(added(&rig).await, "b");

    // A section with no script: file-based map-local and jq-file body rewrite.
    let map_file = rig.resources().join("m.txt");
    let jq_file = rig.resources().join("f.jq");
    std::fs::write(&map_file, "mapped-v1").unwrap();
    std::fs::write(&jq_file, ".a").unwrap();
    let raw_ns: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "map-local": [r#"^https://example\.test/m data-type=file data="m.txt""#],
        "body-rewrite": [r"http-request-jq ^https://example\.test/j '.'"],
    }))
    .unwrap();
    let make_ns = || {
        let mut d = MitmDef::read(&raw_ns);
        d.body_rewrite[0].read.as_mut().unwrap().action = BodyActionDef::JqFile("f.jq".into());
        d
    };
    let before = rig.mitm.engine().unwrap();
    let p_ns1 = prepare(&rig, make_ns(), &tasks).await;
    assert!(
        Arc::ptr_eq(&before, &rig.mitm.engine().unwrap()),
        "no-script prepare must not swap live engine before commit"
    );
    assert!(rig.mitm.commit(p_ns1, tasks.clone()).errors.is_empty());
    assert_eq!(mapped_body(&rig).await, "mapped-v1");
    assert_eq!(posted(&rig).await, r#""one""#);

    replace_in_place(&map_file, "mapped-v2");
    replace_in_place(&jq_file, ".b");
    let p_ns2 = prepare(&rig, make_ns(), &tasks).await;
    replace_in_place(&map_file, "mapped-v3");
    replace_in_place(&jq_file, ".a");
    assert!(rig.mitm.commit(p_ns2, tasks).errors.is_empty());
    assert_eq!(mapped_body(&rig).await, "mapped-v2");
    assert_eq!(posted(&rig).await, r#""two""#);
}

#[tokio::test(flavor = "current_thread")]
async fn commit_installs_the_ca_prepare_read_without_the_files() {
    let server = start_server(true, &["http/1.1"], echo()).await;
    let rig = rig_for(&server, None);
    let written = crate::ca::generate_ca(rig.mitm.authority().home()).unwrap();

    let raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": written.fingerprint(),
    }))
    .unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());
    let prepared = prepare(&rig, MitmDef::read(&raw), &tasks).await;

    for name in ["ca.crt", "ca.key"] {
        std::fs::remove_file(rig.mitm.authority().dir().join(name)).unwrap();
    }
    let outcome = rig.mitm.commit(prepared, tasks);
    assert!(outcome.errors.is_empty());
    assert_eq!(
        rig.mitm.authority().current().unwrap().fingerprint(),
        written.fingerprint()
    );
}

#[tokio::test]
async fn prepared_ca_does_not_revert_concurrent_certificate_rotation() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let ca_a = rig.mitm.generate_certificate().unwrap();
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());

    // Trigger prepare_ca_for by requesting a fingerprint other than currently loaded A,
    // so PreparedCa captures A at the pre-rotation Authority version.
    let raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "ca-fingerprint": "0000000000000000000000000000000000000000000000000000000000000000",
    }))
    .unwrap();
    let prepared = prepare(&rig, MitmDef::read(&raw), &tasks).await;

    // Host rotates the CA to B after prepare read A but before commit installs PreparedCa.
    let ca_b = rig.mitm.generate_certificate().unwrap();
    assert_ne!(ca_a.fingerprint, ca_b.fingerprint);
    let b_handle = rig.mitm.authority().current().unwrap();

    // Commit the stale prepared reload: Authority version changed, so PreparedCa(A) is discarded.
    let outcome = rig.mitm.commit(prepared, tasks.clone());
    assert!(outcome.errors.is_empty());

    let current_info = rig.mitm.certificate().unwrap().expect("CA B still active");
    assert_eq!(
        current_info.fingerprint, ca_b.fingerprint,
        "host certificate must stay B after committing stale PreparedCa"
    );
    assert!(
        !b_handle.retired().is_cancelled(),
        "live CA B must not be retired by a stale PreparedCa commit"
    );
    let issued_pem = rig.mitm.issue_certificate("example.test").unwrap();
    assert!(issued_pem.contains("BEGIN CERTIFICATE"));
    assert_eq!(
        rig.mitm.authority().current().unwrap().fingerprint(),
        ca_b.fingerprint
    );

    // Re-apply without pinned fingerprint and confirm MitmEngine::authority() serves CA B.
    let raw_unpinned: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
    }))
    .unwrap();
    let prepared_unpinned = prepare(&rig, MitmDef::read(&raw_unpinned), &tasks).await;
    let _ = rig.mitm.commit(prepared_unpinned, tasks);
    let engine_ca = rig
        .mitm
        .engine()
        .expect("engine active")
        .core
        .authority()
        .expect("engine serving CA");
    assert_eq!(engine_ca.ca.fingerprint(), ca_b.fingerprint);
    assert!(!b_handle.retired().is_cancelled());
}

#[tokio::test]
async fn jq_slots_shared_across_production_reloads_and_enforces_tightened_limit() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let tasks = concord_common::Tasks::current(Default::default(), Default::default());

    // 1. Production install gen 1 with script-concurrency = 2 and a jq rule.
    let errors = rig
        .config_on(
            json!({
                "enable": true,
                "hostname": ["example.test"],
                "skip-server-cert-verify": true,
                "limits": {
                    "script-concurrency": 2,
                    "script-memory": 33554432,
                    "capture-bytes": 1048576,
                },
                "body-rewrite": [r"http-response-jq ^http:// '.n = 1'"],
            }),
            tasks.clone(),
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let engine1 = rig.mitm.engine().unwrap();
    assert_eq!(engine1.core.shared.jq.slots.used(), 0);

    // Launch a held, timed-out jq job on gen 1's shared jq_slots (stays active until it exits).
    let gen1_rules = engine1.core.config.rules.body_rewrites.clone();
    let pool = crate::body_pool::BodyPool::new(2048);
    let (content, entered, release) = crate::testing::content_held_at_first_rewrite(b"{}");
    let timed = tokio::time::timeout(
        Duration::from_secs(10),
        crate::rewrite::run_work_off_runtime(
            content,
            gen1_rules,
            1024,
            crate::body_pool::BodyLease::empty(pool),
            Duration::from_millis(1),
            engine1.core.shared.jq.clone(),
            &tasks,
        ),
    )
    .await
    .expect("the caller stops waiting at its budget");
    assert!(timed.is_none());
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .expect("gen 1's jq thread reached its work")
        .unwrap();
    assert_eq!(engine1.core.shared.jq.slots.used(), 1);

    // 2. Production reload gen 2 tightening script-concurrency = 1 while gen 1's jq thread is active.
    let errors = rig
        .config_on(
            json!({
                "enable": true,
                "hostname": ["example.test"],
                "skip-server-cert-verify": true,
                "limits": {
                    "script-concurrency": 1,
                    "script-memory": 16777216,
                    "capture-bytes": 1048576,
                },
                "body-rewrite": [r"http-request-jq ^https://example\.test/ '.b'"],
            }),
            tasks,
        )
        .await;
    assert!(errors.is_empty(), "{errors:?}");
    let engine2 = rig.mitm.engine().unwrap();
    assert!(!Arc::ptr_eq(&engine1, &engine2));
    assert!(Arc::ptr_eq(&engine1.core.shared, &engine2.core.shared));
    assert_eq!(
        engine2.core.shared.jq.slots.used(),
        1,
        "gen 1 timed-out jq thread must stay counted after gen 2 reload"
    );

    let slots = &engine2.core.shared.jq.slots;
    assert_eq!(slots.limit(), 1);
    assert!(
        slots.try_acquire(1).is_none(),
        "gen 1's running jq thread holds the only slot of the tightened limit"
    );

    drop(release);
    tokio::time::timeout(Duration::from_secs(10), async {
        while engine2.core.shared.jq.slots.used() > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("gen 1 timed-out jq thread exited and freed slot");

    assert_eq!(posted(&rig).await, r#""two""#);
}

#[tokio::test]
async fn body_pool_is_shared_across_reloads_and_tightens_limit_without_overlap() {
    let (_server, rig) = rig_knowing(Vec::new()).await;
    let tasks = concord_common::Tasks::current(
        tokio_util::task::TaskTracker::new(),
        tokio_util::sync::CancellationToken::new(),
    );

    // Gen 1: body-buffer = 1024; hold the entire 1024-byte budget across reload.
    let raw_gen1: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "max-body-size": 512,
            "body-buffer": 1024,
            "capture-bytes": 1048576,
        },
        "body-rewrite": [r"http-response ^https://example\.test/a foo bar"],
    }))
    .unwrap();
    let p1 = rig
        .mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&raw_gen1), rig.mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(rig.mitm.commit(p1, tasks.clone()).errors.is_empty());
    let engine1 = rig.mitm.engine().unwrap();
    assert_eq!(engine1.core.shared.bodies.limit(), 1024);
    let held_g1 = engine1.core.shared.bodies.try_acquire(1024).unwrap();
    assert_eq!(engine1.core.shared.bodies.used(), 1024);
    assert_eq!(engine1.core.shared.bodies.available_permits(), 0);

    // Gen 2: reload tightening body-buffer to 512 while Gen 1 still holds 1024 bytes.
    let raw_gen2: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "skip-server-cert-verify": true,
        "limits": {
            "max-body-size": 256,
            "body-buffer": 512,
            "capture-bytes": 1048576,
        },
        "body-rewrite": [r"http-response ^https://example\.test/b foo bar"],
    }))
    .unwrap();
    let p2 = rig
        .mitm
        .prepare(
            crate::testing::target_from_def(MitmDef::read(&raw_gen2), rig.mitm.current_trust()),
            &tasks,
        )
        .await
        .unwrap();
    assert!(rig.mitm.commit(p2, tasks).errors.is_empty());
    let engine2 = rig.mitm.engine().unwrap();
    assert!(!Arc::ptr_eq(&engine1, &engine2));
    assert!(
        Arc::ptr_eq(&engine1.core.shared.bodies, &engine2.core.shared.bodies),
        "body pool must be shared across MitmEngine reloads"
    );
    assert_eq!(engine2.core.shared.bodies.limit(), 512);
    assert_eq!(engine2.core.shared.bodies.used(), 1024);
    assert!(
        engine2.core.shared.bodies.try_acquire(1).is_none(),
        "gen 2 must not overlap past shared limit while gen 1 holds body permits"
    );

    // Async waiter on Gen 2 stays blocked until Gen 1 drops its permit, then acquires immediately.
    let g2_waiter = tokio::spawn({
        let pool = engine2.core.shared.bodies.clone();
        async move { pool.acquire(256).await }
    });
    tokio::task::yield_now().await;
    assert!(
        !g2_waiter.is_finished(),
        "gen 2 acquire must wait while gen 1 holds shared pool"
    );
    drop(held_g1);
    let g2_permit = tokio::time::timeout(Duration::from_secs(2), g2_waiter)
        .await
        .expect("gen 2 waiter woke after gen 1 permit dropped")
        .unwrap();
    assert_eq!(engine2.core.shared.bodies.used(), 256);
    assert!(engine2.core.shared.bodies.try_acquire(257).is_none());
    drop(g2_permit);
    assert_eq!(engine2.core.shared.bodies.used(), 0);
}

#[derive(Default)]
struct BatchRuntime {
    inner: FakeRuntime,
    batches: Arc<std::sync::Mutex<Vec<usize>>>,
    alone: Arc<std::sync::atomic::AtomicUsize>,
}

impl ScriptRuntime for BatchRuntime {
    fn compile(
        &self,
        name: &str,
        source: &[u8],
        memory_limit: usize,
    ) -> Result<Arc<dyn ScriptProgram>, crate::script::CompileError> {
        self.alone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.compile(name, source, memory_limit)
    }

    fn compile_all(
        &self,
        sources: &[(&str, &[u8])],
        memory_limit: usize,
    ) -> Vec<Result<Arc<dyn ScriptProgram>, crate::script::CompileError>> {
        lock(&self.batches).push(sources.len());
        sources
            .iter()
            .map(|(name, source)| self.inner.compile(name, source, memory_limit))
            .collect()
    }
}

#[tokio::test]
async fn a_load_compiles_each_script_once_together_and_every_line_says_why_one_failed() {
    use std::collections::BTreeMap;

    use concord_config::mitm::module::{Environment, ModuleInput, read_module};
    use concord_config::mitm::modules::{AppliedModule, ModuleSpec, compose};

    let server = start_server(true, &["http/1.1"], echo()).await;
    let mut runtime = BatchRuntime::default();
    runtime.inner.0.insert("good".into(), adds("a"));
    let (batches, alone) = (runtime.batches.clone(), runtime.alone.clone());
    let rig = rig_for(&server, Some(Arc::new(runtime) as Arc<dyn ScriptRuntime>));
    std::fs::create_dir_all(rig.resources()).unwrap();
    std::fs::write(rig.resources().join("good.js"), "good").unwrap();
    std::fs::write(rig.resources().join("bad.js"), "bad").unwrap();
    std::fs::write(rig.resources().join("unscheduled.js"), "unscheduled").unwrap();
    std::fs::write(rig.resources().join("unmatched.js"), "unmatched").unwrap();
    let line = |name: &str, file: &str| {
        format!(r"{name} = type=http-request,pattern=^https://{name}\.test/,script-path={file}")
    };
    let raw: RawConfig = serde_json::from_value(json!({
        "enable": true,
        "hostname": ["example.test"],
        "script": [
            line("a", "bad.js"),
            line("b", "good.js"),
            line("c", "bad.js"),
            line("d", "good.js"),
            "e = type=cron,cronexp=never,script-path=unscheduled.js",
        ],
    }))
    .unwrap();
    // Reading a Quantumult X module leaves its script lines' regexes unchecked.
    let text = r"^https://a\.test/( url script-response-body https://cdn.test/unmatched.js";
    let none = BTreeMap::new();
    let environment = Environment {
        system: String::new(),
        language: String::new(),
    };
    let module = AppliedModule {
        spec: ModuleSpec::default(),
        text: text.to_string(),
        def: read_module(
            text,
            &ModuleInput {
                arguments: &none,
                attachments: &none,
                environment: &environment,
            },
        ),
        problem: None,
        refused_rules: Vec::new(),
    };
    let section = compose(&MitmDef::read(&raw), &[module], |_| {
        Some("unmatched.js".to_string())
    });

    let errors = apply(&rig, section).await.errors;

    assert_eq!(*lock(&batches), [2]);
    assert_eq!(alone.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(errors.len(), 4, "{errors:?}");
    let syntax = errors
        .iter()
        .filter(|error| error.contains("SyntaxError: bad"));
    assert_eq!(syntax.count(), 2, "{errors:?}");
    for refused in ["cron expression", "https://cdn.test/unmatched.js"] {
        assert!(
            errors.iter().any(|error| error.contains(refused)),
            "{refused}: {errors:?}"
        );
    }
}
