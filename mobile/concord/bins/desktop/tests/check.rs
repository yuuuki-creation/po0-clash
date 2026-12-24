use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn check(config: &Path, document: bool) -> (Option<i32>, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_concord"));
    command.args(["-t", "-c"]).arg(config);
    if document {
        command.arg("--document");
    }
    let output = command.output().unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn a_check_prints_the_profile_a_recipe_makes_and_the_step_a_recipe_fails_at() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("source.yaml"),
        "mode: rule\nexternal-controller: 127.0.0.1:9090\nsecret: s\nrules: ['MATCH,DIRECT']\n",
    )
    .unwrap();
    let recipe = home.path().join("recipe.yaml");
    let patched = |entry: &str| {
        format!("compose:\n  source: {{path: source.yaml}}\n  patch:\n    - {entry}\n")
    };
    std::fs::write(
        &recipe,
        patched("{op: replace, path: /mode, value: global}"),
    )
    .unwrap();

    let (status, answer) = check(&recipe, true);
    assert_eq!(status, Some(0), "{answer}");
    assert_eq!(answer["warnings"], serde_json::json!([]));
    let document = answer["document"].as_str().unwrap();
    assert!(document.contains("mode: global"), "{document}");
    assert!(
        !document.contains("external-controller") && !document.contains("secret"),
        "{document}"
    );
    let digest = answer["digest"].as_str().unwrap();
    assert!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "{digest}"
    );
    assert_eq!(check(&recipe, true).1["digest"], digest);
    let (status, answer) = check(&recipe, false);
    assert_eq!(
        (status, answer.get("document")),
        (Some(0), None),
        "{answer}"
    );

    for (entry, reason, said) in [
        (
            "{op: merge, path: /mode, value: [1]}",
            "compose_patch",
            "merge",
        ),
        (
            "{op: replace, path: /dns, value: false}",
            "compose_load",
            "dns",
        ),
    ] {
        std::fs::write(&recipe, patched(entry)).unwrap();
        let (status, answer) = check(&recipe, true);
        assert_eq!(
            (status, &answer["reason"]),
            (Some(1), &reason.into()),
            "{answer}"
        );
        assert!(answer["error"].as_str().unwrap().contains(said), "{answer}");
        let (status, plain) = check(&recipe, false);
        let error = plain["error"].as_str().unwrap();
        assert_eq!(status, Some(1), "{plain}");
        assert_eq!(plain, serde_json::json!({ "error": error }));
        assert!(error.contains(said), "{plain}");
        assert!(!error.starts_with("the profile made"), "{plain}");
    }
}
