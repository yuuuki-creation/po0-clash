//! The EasyTier library, built from its own workspace before the core so the core can pin it.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{android, at, environment, inputs};

pub(super) const DIRECTORY: &str = "plugins/easytier";
/// Read by `concord-easytier-host` when the core is compiled.
pub(super) const PIN: &str = "CONCORD_EASYTIER_SHA256";

#[derive(Debug)]
pub(super) struct Plugin {
    pub library: PathBuf,
    pub pin: Option<String>,
}

/// The library, and what its build read.
pub(super) fn build(
    directory: &Path,
    target: &str,
    changes: &[(String, OsString)],
    deployment: Option<&str>,
    sdk: Option<&OsStr>,
) -> Result<(Plugin, Vec<PathBuf>), String> {
    let mut cargo = Command::new(env!("CARGO"));
    environment::pin_deployment_target(&mut cargo, deployment)
        .current_dir(directory)
        .args([
            "build",
            "--release",
            "--locked",
            "--lib",
            "--target",
            target,
        ])
        .arg("--message-format=json-render-diagnostics")
        .envs(changes.iter().map(|(name, value)| (name, value)));
    if let Some(sdk) = sdk {
        cargo.env("SDKROOT", sdk);
    }
    let output = cargo
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .output()
        .map_err(|err| format!("cargo build: {err}"))?;
    if !output.status.success() {
        return Err("the EasyTier library build failed".to_string());
    }
    let manifest = directory.join("Cargo.toml");
    let built = artifact(&String::from_utf8_lossy(&output.stdout), &manifest)?;
    let dep_info = built.with_extension("d");
    let text = fs::read_to_string(&dep_info).map_err(at(&dep_info))?;
    let mut listed =
        inputs::dep_info(&text).map_err(|err| format!("{}: {err}", dep_info.display()))?;
    listed.push(directory.join("Cargo.lock"));

    let library = if target.ends_with("-apple-darwin") {
        signed(&built)?
    } else {
        built
    };
    let pin = if android(target) {
        None
    } else {
        let bytes = fs::read(&library).map_err(at(&library))?;
        Some(
            Sha256::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    };
    Ok((Plugin { library, pin }, listed))
}

fn artifact(messages: &str, manifest: &Path) -> Result<PathBuf, String> {
    messages
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter(|message| {
            message["manifest_path"]
                .as_str()
                .is_some_and(|path| Path::new(path) == manifest)
        })
        .find_map(|message| {
            message["filenames"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .find(|file| {
                    file.extension()
                        .is_some_and(|ext| ext == "so" || ext == "dylib" || ext == "dll")
                })
        })
        .ok_or_else(|| "cargo reported no EasyTier library".to_string())
}

/// The core pins the signed bytes, so a host copies them without signing again. Cargo's own
/// output stays as it linked it.
fn signed(built: &Path) -> Result<PathBuf, String> {
    let name = built.file_name().ok_or("an artifact without a name")?;
    let directory = built.with_file_name("concord-dist");
    fs::create_dir_all(&directory).map_err(at(&directory))?;
    let library = directory.join(name);
    fs::copy(built, &library).map_err(at(built))?;
    let status = Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(&library)
        .status()
        .map_err(|err| format!("codesign: {err}"))?;
    if !status.success() {
        return Err(format!("codesign failed on {}", library.display()));
    }
    Ok(library)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_library_is_taken_from_the_plugin_packages_own_artifact() {
        let message = |manifest: &str, file: &str| {
            json!({
                "reason": "compiler-artifact",
                "manifest_path": manifest,
                "filenames": ["/t/libx.rlib", file],
            })
            .to_string()
        };
        let manifest = Path::new("/w/plugins/easytier/Cargo.toml");
        let messages = [
            message("/w/dep/Cargo.toml", "/t/libdep.so"),
            message(
                "/w/plugins/easytier/Cargo.toml",
                "/t/libconcord_easytier.so",
            ),
        ]
        .join("\n");
        assert_eq!(
            artifact(&messages, manifest).unwrap(),
            Path::new("/t/libconcord_easytier.so")
        );
        assert!(artifact(&message("/w/dep/Cargo.toml", "/t/libdep.so"), manifest).is_err());
    }
}
