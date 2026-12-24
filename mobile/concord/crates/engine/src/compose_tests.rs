#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "tests"
)]

use serde_json::json;

use super::*;

fn home() -> (tempfile::TempDir, Arc<HomeDir>) {
    let dir = tempfile::tempdir().unwrap();
    let home = Arc::new(HomeDir::new(dir.path()));
    (dir, home)
}

fn recipe(value: serde_json::Value) -> Recipe {
    Recipe::from_value(value).unwrap()
}

fn made(
    home: &Arc<HomeDir>,
    recipe: &Recipe,
) -> Result<(ParsedDocument, ComposeReport), ComposeError> {
    let recipe = recipe.clone().relative_to(home.root());
    in_home(home, |reads| compose(reads, &recipe, None)).map(|made| (made.document, made.report))
}

const SOURCE: &str = "proxies:\n  - {name: a, type: ss, server: s, port: 1, cipher: none, password: p}\n\
                      proxy-providers:\n  remote: {type: http, url: 'https://example.com/s', path: ../../escape}\n  \
                      local: {type: file, path: /etc/hosts}\n  inline: {type: inline, payload: []}\n\
                      listeners: [{name: in, type: mixed, port: 1}]\nrules: ['MATCH,a']\n";

#[test]
fn a_recipe_makes_its_document_in_order() {
    let (dir, home) = home();
    std::fs::write(dir.path().join("source.yaml"), SOURCE).unwrap();
    let wanted = recipe(json!({
        "source": {"path": "source.yaml", "inbounds": false},
        "providers": "providers/1",
        "patch": [
            {"op": "replace", "path": "/mode", "value": "global"},
            {"op": "replace", "path": "/tun/enable", "value": true},
        ],
        "host-effects": false,
    }));
    let (document, report) = made(&home, &wanted).unwrap();
    let providers = &document.root["proxy-providers"];
    let path = |name: &str| providers[name]["path"].as_str().unwrap().to_string();
    let under = |name: String| home.join(name).to_str().unwrap().to_string();
    assert_eq!(
        path("remote"),
        under(format!(
            "providers/1/proxies/{}",
            hex(&Md5::digest(b"remote@https://example.com/s"))
        ))
    );
    assert_eq!(
        path("local"),
        under(format!(
            "providers/1/proxies/{}",
            hex(&Md5::digest(b"proxy-providers/local"))
        ))
    );
    assert!(providers["inline"].get("path").is_none());
    assert_eq!(document.root["listeners"], json!([]));
    assert_eq!(document.root["mode"], json!("global"));
    assert_eq!(report.inbounds, 1);
    assert!(report.host_effects.contains(&"/tun/enable".to_string()));
}

#[test]
fn a_failure_names_the_step_and_where() {
    let (dir, home) = home();
    let missing = made(&home, &recipe(json!({"source": {"path": "none.yaml"}}))).unwrap_err();
    assert_eq!(missing.stage, Stage::Source);
    assert_eq!(missing.error.path.as_deref(), Some("/source/path"));
    std::fs::write(dir.path().join("source.yaml"), "rules: x\n").unwrap();
    let patch = json!([{"op": "append", "path": "/rules", "value": ["MATCH,DIRECT"]}]);
    let wrong = made(
        &home,
        &recipe(json!({"source": {"path": "source.yaml"}, "patch": patch})),
    )
    .unwrap_err();
    assert_eq!(wrong.stage, Stage::Patch);
    assert_eq!(wrong.error.path.as_deref(), Some("/rules"));
    let script = made(
        &home,
        &recipe(json!({"source": {"path": "source.yaml"}, "script": "none.js"})),
    )
    .unwrap_err();
    assert_eq!(script.stage, Stage::Script);
    assert_eq!(script.error.path.as_deref(), Some("/script"));
}

#[cfg(feature = "script")]
#[test]
fn a_script_runs_once_per_source_and_script_and_what_it_adds_is_restricted() {
    let (dir, home) = home();
    std::fs::write(dir.path().join("source.yaml"), SOURCE).unwrap();
    let script = "function main(c) {
        c.mode = c.listeners[0].name === 'in' ? 'direct' : 'global';
        c.listeners = [{name: 'x'}];
        return c
    }";
    std::fs::write(dir.path().join("s.js"), script).unwrap();
    let wanted =
        recipe(json!({"source": {"path": "source.yaml", "inbounds": false}, "script": "s.js"}));
    let (document, report) = made(&home, &wanted).unwrap();
    assert_eq!(document.root["mode"], json!("direct"));
    assert_eq!(document.root["listeners"], json!([]));
    assert_eq!(document.rules.as_ref().unwrap(), &["MATCH,a"]);
    assert_eq!(report.inbounds, 1);
    let slot = home.join(cache_slot(&home.join("source.yaml").to_string_lossy()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&slot).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
    }
    let kept = std::fs::read_to_string(&slot).unwrap();
    std::fs::write(&slot, kept.replace("direct", "global")).unwrap();
    assert_eq!(
        made(&home, &wanted).unwrap().0.root["mode"],
        json!("global")
    );
    let mut trusted = wanted.clone();
    trusted.source.inbounds = true;
    let (cached, report) = made(&home, &trusted).unwrap();
    assert_eq!(cached.root["mode"], json!("global"));
    assert_eq!(cached.root["listeners"], json!([{"name": "x"}]));
    assert_eq!(report.inbounds, 0);
    std::fs::write(dir.path().join("s.js"), script.replace("direct", "rule")).unwrap();
    assert_eq!(made(&home, &wanted).unwrap().0.root["mode"], json!("rule"));
    std::fs::write(dir.path().join("s.js"), "function main(c) {}").unwrap();
    assert_eq!(made(&home, &wanted).unwrap().0.root.get("mode"), None);
    let thrown = "function main() { throw new Error('bad') }";
    std::fs::write(dir.path().join("s.js"), thrown).unwrap();
    let error = made(&home, &wanted).unwrap_err();
    assert_eq!(error.stage, Stage::Script);
    assert_eq!(error.error.path.as_deref(), Some("/script"));
    assert!(error.to_string().starts_with("the script: bad"), "{error}");
}

#[cfg(feature = "script")]
#[test]
fn a_kept_output_that_no_longer_reads_is_made_again() {
    let (dir, home) = home();
    std::fs::write(dir.path().join("source.yaml"), SOURCE).unwrap();
    std::fs::write(
        dir.path().join("s.js"),
        "function main(c) { c.mode = 'direct'; return c }",
    )
    .unwrap();
    let wanted = recipe(json!({"source": {"path": "source.yaml"}, "script": "s.js"}));
    made(&home, &wanted).unwrap();
    let slot = home.join(cache_slot(&home.join("source.yaml").to_string_lossy()));
    let kept = std::fs::read_to_string(&slot).unwrap();
    let (key, _) = kept.split_once('\n').unwrap();
    std::fs::write(&slot, format!("{key}\n{{\"mode\": ")).unwrap();
    assert_eq!(
        made(&home, &wanted).unwrap().0.root["mode"],
        json!("direct")
    );
    assert!(std::fs::read_to_string(&slot).unwrap().contains("direct"));
}

#[test]
fn an_empty_source_is_refused_as_an_empty_profile_is() {
    let (dir, home) = home();
    std::fs::write(dir.path().join("source.yaml"), "").unwrap();
    let error = made(&home, &recipe(json!({"source": {"path": "source.yaml"}}))).unwrap_err();
    assert_eq!(error.stage, Stage::Source);
    assert_eq!(error.error.path.as_deref(), Some("/source/path"));
    assert!(error.to_string().contains("empty"), "{error}");
}

#[tokio::test]
async fn a_check_reads_a_recipe_file_from_its_directory_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("source.yaml"), SOURCE).unwrap();
    let recipe = "compose:\n  source: {path: source.yaml}\n  patch:\n    - {op: replace, path: /mode, value: bogus}\n";
    std::fs::write(dir.path().join("recipe.yaml"), recipe).unwrap();
    let path = dir.path().join("recipe.yaml").to_str().unwrap().to_string();
    let context = || crate::ops::LoadContext {
        home: None,
        platform: crate::Platform::TARGET,
    };
    let refused = crate::ops::check_config(
        concord_platform::CallerScope::Standalone,
        path.clone(),
        context(),
    )
    .await
    .unwrap_err();
    assert!(refused.to_string().contains("bogus"), "{refused}");
    let validate = |path: String| {
        crate::ops::validate_config(concord_platform::CallerScope::Standalone, path, context())
    };
    let invalid = validate(path.clone()).await.unwrap().unwrap();
    assert!(invalid.contains("bogus"), "{invalid}");
    std::fs::write(
        dir.path().join("recipe.yaml"),
        recipe.replace("bogus", "global"),
    )
    .unwrap();
    assert_eq!(validate(path.clone()).await.unwrap(), None);
    crate::ops::check_config(concord_platform::CallerScope::Standalone, path, context())
        .await
        .unwrap();
    assert!(!dir.path().join("cache").exists());
}
