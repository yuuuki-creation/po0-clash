#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn run_fails_when_no_cell_completes_a_trial() {
    let dir =
        Scratch(std::env::temp_dir().join(format!("concord-bench-exit-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&dir.0);
    std::fs::create_dir_all(&dir.0).unwrap();
    let core = dir.0.join("core");
    std::fs::write(&core, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&core, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = dir.0.join("out");

    let output = Command::new(env!("CARGO_BIN_EXE_concord-bench"))
        .args(["run", "--cases", "direct", "--workloads", "tcp-down,tcp-rr"])
        .args(["--rounds", "1", "--duration", "1", "--warmup", "0"])
        .arg("--core")
        .arg(format!("broken=mihomo:{}", core.display()))
        .arg("--out")
        .arg(&out)
        .stdin(Stdio::null())
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr:\n{stderr}");
    assert!(
        stderr.contains("error: no trial completed in any of 2 cells"),
        "stderr:\n{stderr}"
    );
    let raw = std::fs::read(out.join("results.json")).unwrap();
    let results: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    for cell in results["cells"].as_array().unwrap() {
        let error = cell["errors"][0].as_str().unwrap();
        assert!(error.contains("broken exited during start"), "{error}");
    }
    assert!(out.join("report.md").is_file());
}
