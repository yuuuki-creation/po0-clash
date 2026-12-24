//! The environment of a release build of the core.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Toolchain {
    pub commit: String,
    pub sysroot: PathBuf,
}

impl Toolchain {
    /// The compiler the cargo that built xtask uses, which need not be on PATH.
    pub fn of(workspace: &Path, deployment: Option<&str>) -> Result<Self, String> {
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| {
            let beside = Path::new(env!("CARGO"))
                .with_file_name(format!("rustc{}", std::env::consts::EXE_SUFFIX));
            if beside.is_file() {
                beside.into()
            } else {
                "rustc".into()
            }
        });
        let ask = |args: &[&str]| {
            let output = pin_deployment_target(&mut Command::new(&rustc), deployment)
                .current_dir(workspace)
                .args(args)
                .output()
                .map_err(|err| format!("rustc {args:?}: {err}"))?;
            if !output.status.success() {
                return Err(format!(
                    "rustc {args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        };
        let verbose = ask(&["-vV"])?;
        let commit = verbose
            .lines()
            .find_map(|line| line.strip_prefix("commit-hash: "))
            .unwrap_or("unknown")
            .to_string();
        Ok(Self {
            commit,
            sysroot: PathBuf::from(ask(&["--print", "sysroot"])?),
        })
    }
}

/// What an unset `MACOSX_DEPLOYMENT_TARGET` becomes. Without it the core keeps rustc's default
/// and cgo's clang takes the building machine's SDK, so the Tailscale library would refuse to
/// load on any older macOS. It is the oldest macOS the Go release in `crates/tsnet/go/go.mod`
/// supports, which its linker also defaults to.
const MACOS_MINIMUM: &str = "13.0";

const DEPLOYMENT_TARGET: &str = "MACOSX_DEPLOYMENT_TARGET";

/// The `MACOSX_DEPLOYMENT_TARGET` every process of a build for `target` sees: the host's, else
/// `MACOS_MINIMUM` for an Apple target. rustc refuses an empty one, so that counts as unset.
pub fn deployment_target(target: &str, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    env(DEPLOYMENT_TARGET)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            target
                .ends_with("-apple-darwin")
                .then(|| MACOS_MINIMUM.to_string())
        })
}

pub fn pin_deployment_target<'a>(
    command: &'a mut Command,
    deployment: Option<&str>,
) -> &'a mut Command {
    match deployment {
        Some(value) => command.env(DEPLOYMENT_TARGET, value),
        None => command.env_remove(DEPLOYMENT_TARGET),
    }
}

pub struct Request<'a> {
    pub workspace: &'a Path,
    pub target: &'a str,
    /// The host's own directories and what they are to be called.
    pub remaps: &'a [(PathBuf, String)],
    /// Where cargo writes, which holds build scripts' outputs such as `BoringSSL`'s sources.
    pub build_dirs: &'a [PathBuf],
    pub plist: Option<&'a Path>,
}

/// `strip` leaves panic locations and C `__FILE__` in rodata, and `profile.*.trim-paths` is
/// unstable on the pinned toolchain, so the paths are remapped here. C code also gets `NDEBUG`,
/// as `BoringSSL`, AWS-LC and quickjs-ng release builds do: cc never defines it and cmake-rs drops
/// it under Visual Studio, and a live `assert` aborts the whole core.
pub fn release(
    request: &Request<'_>,
    toolchain: &Toolchain,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<(String, OsString)>, String> {
    let prefixes = path_prefixes(request, toolchain, &env);
    // Both flag lists are built from these, and encoded rustflags are split at U+001F.
    if let Some((from, to)) = prefixes
        .iter()
        .find(|(from, to)| from.contains('\x1f') || to.contains('\x1f'))
    {
        return Err(format!(
            "{from:?}={to:?} cannot be told to the compiler: it holds U+001F"
        ));
    }
    // The two build scripts read this and not the host's `CONCORD_TSNET_REQUIRED` and
    // `CONCORD_MACOS_INFO_PLIST`, which a cargo config may set in forms no override can match.
    let release = request.plist.map_or_else(OsString::new, Into::into);
    let triple = request.target.replace('-', "_");
    let (name, value) = rustflags(
        &prefixes,
        &format!("CARGO_TARGET_{}_RUSTFLAGS", triple.to_uppercase()),
        &env,
    );
    let mut changes: Vec<(String, OsString)> = vec![
        ("CONCORD_DIST_RELEASE".into(), release),
        (name, value.into()),
    ];
    for kind in ["CFLAGS", "CXXFLAGS"] {
        let name = format!("{kind}_{triple}");
        let mut flags: Vec<String> = baseline(request.target)
            .map(str::to_string)
            .into_iter()
            .collect();
        flags.extend(env(&name));
        if !request.target.ends_with("-msvc") {
            flags.extend(
                prefixes
                    .iter()
                    .filter(|(from, _)| !splits(from))
                    .map(|(from, to)| format!("-ffile-prefix-map={from}={to}")),
            );
        }
        flags.push("-DNDEBUG".to_string());
        changes.push((name, flags.join(" ").into()));
    }
    Ok(changes)
}

/// rustc compiles these targets for baseline x86-64, while a C compiler given no `-march` takes
/// its distribution's default, which can be x86-64-v3. A host that sets the instruction set in
/// its own C flags answers for the result.
fn baseline(target: &str) -> Option<&'static str> {
    let mut parts = target.split('-');
    let x86_64 = parts.next() == Some("x86_64");
    let _vendor = parts.next();
    (x86_64 && parts.next() == Some("linux")).then_some("-march=x86-64")
}

/// `CARGO_HOME`, or `.cargo` in the home directory cargo itself reads: `USERPROFILE` on
/// Windows and `HOME` elsewhere, an empty value counting as unset. A relative one is taken from
/// the current directory, as cargo takes it.
pub fn cargo_home(env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let set = |name: &str| env(name).filter(|value| !value.is_empty());
    let dir = set("CARGO_HOME").map(PathBuf::from).or_else(|| {
        set(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(|home| PathBuf::from(home).join(".cargo"))
    })?;
    Some(std::path::absolute(&dir).unwrap_or(dir))
}

/// The compiler applies the last matching prefix, so the prefixes go from shortest to longest:
/// a directory inside another, such as a host's remap inside the workspace, wins over it.
fn path_prefixes(
    request: &Request<'_>,
    toolchain: &Toolchain,
    env: &impl Fn(&str) -> Option<String>,
) -> Vec<(String, String)> {
    let home = env("HOME")
        .or_else(|| env("USERPROFILE"))
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let cargo_home = cargo_home(env);
    let mut directories: Vec<(PathBuf, String)> = Vec::new();
    directories.extend(home.map(|home| (home, "~".to_string())));
    directories.extend_from_slice(request.remaps);
    directories.push((request.workspace.to_path_buf(), ".".to_string()));
    directories.extend(
        request
            .build_dirs
            .iter()
            .map(|dir| (dir.clone(), "/target".to_string())),
    );
    directories.extend(cargo_home.map(|dir| (dir, "/cargo".to_string())));
    directories.push((
        toolchain.sysroot.join("lib/rustlib/src/rust"),
        format!("/rustc/{}", toolchain.commit),
    ));
    let mut prefixes: Vec<(String, String)> = directories
        .into_iter()
        .flat_map(|(directory, placeholder)| {
            spellings(&directory)
                .into_iter()
                .map(move |spelling| (spelling, placeholder.clone()))
        })
        .collect();
    prefixes.sort_by_key(|(from, _)| from.len());
    prefixes
}

/// A path as it was given and with its symbolic links resolved: compilers see either.
fn spellings(directory: &Path) -> Vec<String> {
    let absolute = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    let given = absolute.to_string_lossy().into_owned();
    let mut out = vec![given.clone()];
    if let Ok(resolved) = std::fs::canonicalize(&absolute) {
        let resolved = resolved.to_string_lossy();
        let resolved = resolved.strip_prefix(r"\\?\").unwrap_or(&resolved);
        if resolved != given {
            out.push(resolved.to_string());
        }
    }
    out
}

/// Cargo splits the target variable on whitespace, as it does `RUSTFLAGS`.
fn rustflags(
    prefixes: &[(String, String)],
    target_variable: &str,
    env: &impl Fn(&str) -> Option<String>,
) -> (String, String) {
    let encoded = env("CARGO_ENCODED_RUSTFLAGS");
    let plain = env("RUSTFLAGS");
    let mut flags: Vec<String> = match encoded.as_deref().filter(|flags| !flags.is_empty()) {
        Some(flags) => flags.split('\x1f').map(str::to_string).collect(),
        None => plain
            .clone()
            .or_else(|| env(target_variable))
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_string)
            .collect(),
    };
    flags.extend(
        prefixes
            .iter()
            .map(|(from, to)| format!("--remap-path-prefix={from}={to}")),
    );
    if encoded.is_some() || plain.is_some() || prefixes.iter().any(|(from, _)| splits(from)) {
        ("CARGO_ENCODED_RUSTFLAGS".to_string(), flags.join("\x1f"))
    } else {
        (target_variable.to_string(), flags.join(" "))
    }
}

fn splits(path: &str) -> bool {
    path.contains(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn changes(target: &str, workspace: &str, env: &[(&str, &str)]) -> Vec<(String, OsString)> {
        try_changes(target, workspace, "/hm/u/host", env).unwrap()
    }

    fn try_changes(
        target: &str,
        workspace: &str,
        remap: &str,
        env: &[(&str, &str)],
    ) -> Result<Vec<(String, OsString)>, String> {
        let env: HashMap<&str, &str> = env.iter().copied().collect();
        let toolchain = Toolchain {
            commit: "abc".to_string(),
            sysroot: PathBuf::from("/toolchain"),
        };
        let remaps = [(PathBuf::from(remap), ".".to_string())];
        let request = Request {
            workspace: Path::new(workspace),
            target,
            remaps: &remaps,
            build_dirs: &[],
            plist: None,
        };
        release(&request, &toolchain, |name| {
            env.get(name).map(ToString::to_string)
        })
    }

    fn value<'a>(changes: &'a [(String, OsString)], name: &str) -> Option<&'a str> {
        let found = changes.iter().find(|(key, _)| key == name);
        found.and_then(|(_, value)| value.to_str())
    }

    #[cfg(unix)]
    #[test]
    fn specific_prefixes_go_last_into_the_target_variables() {
        let inside = [(PathBuf::from("/w/crates"), "/src".to_string())];
        let request = Request {
            workspace: Path::new("/w"),
            target: "aarch64-apple-darwin",
            remaps: &inside,
            build_dirs: &[],
            plist: None,
        };
        let toolchain = Toolchain {
            commit: "abc".to_string(),
            sysroot: PathBuf::from("/toolchain"),
        };
        let found = release(&request, &toolchain, |_| None).unwrap();
        let last_match = |name: &str, flag: &str| {
            value(&found, name)
                .unwrap()
                .split(' ')
                .rev()
                .filter_map(|word| word.strip_prefix(flag))
                .find(|mapping| {
                    let (from, _) = mapping.split_once('=').unwrap();
                    Path::new("/w/crates/tun/src/lib.rs").starts_with(from)
                })
                .map(ToString::to_string)
        };
        let wanted = Some("/w/crates=/src".to_string());
        assert_eq!(
            last_match(
                "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS",
                "--remap-path-prefix="
            ),
            wanted
        );
        assert_eq!(
            last_match("CFLAGS_aarch64_apple_darwin", "-ffile-prefix-map="),
            wanted
        );

        let found = changes(
            "aarch64-apple-darwin",
            "/hm/u/host/concord",
            &[
                ("HOME", "/hm/u"),
                ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", "-Cfoo"),
                ("CFLAGS_aarch64_apple_darwin", "-mbar"),
            ],
        );
        assert_eq!(
            value(&found, "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS"),
            Some(
                "-Cfoo --remap-path-prefix=/hm/u=~ --remap-path-prefix=/hm/u/host=. \
                 --remap-path-prefix=/hm/u/.cargo=/cargo \
                 --remap-path-prefix=/hm/u/host/concord=. \
                 --remap-path-prefix=/toolchain/lib/rustlib/src/rust=/rustc/abc"
            )
        );
        let cflags = value(&found, "CFLAGS_aarch64_apple_darwin").unwrap();
        assert!(
            cflags.starts_with("-mbar -ffile-prefix-map=/hm/u=~ "),
            "{cflags}"
        );
        assert!(cflags.ends_with(" -DNDEBUG"), "{cflags}");
        assert!(value(&found, "CXXFLAGS_aarch64_apple_darwin").is_some());
    }

    #[cfg(unix)]
    #[test]
    fn the_build_directories_are_named_wherever_they_are() {
        let build_dirs = [PathBuf::from("/hm/u/caches/t"), PathBuf::from("/scratch/b")];
        let request = Request {
            workspace: Path::new("/hm/u/host/concord"),
            target: "aarch64-linux-android",
            remaps: &[],
            build_dirs: &build_dirs,
            plist: None,
        };
        let toolchain = Toolchain {
            commit: "abc".to_string(),
            sysroot: PathBuf::from("/toolchain"),
        };
        let found = release(&request, &toolchain, |name| {
            (name == "HOME").then(|| "/hm/u".to_string())
        })
        .unwrap();
        for (name, flag) in [
            (
                "CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS",
                "--remap-path-prefix=",
            ),
            ("CFLAGS_aarch64_linux_android", "-ffile-prefix-map="),
        ] {
            for (source, wanted) in [
                (
                    "/hm/u/caches/t/release/build/boring-sys/out/a.c",
                    "/hm/u/caches/t=/target",
                ),
                (
                    "/scratch/b/release/build/boring-sys/out/a.c",
                    "/scratch/b=/target",
                ),
            ] {
                let last = value(&found, name)
                    .unwrap()
                    .split(' ')
                    .rev()
                    .filter_map(|word| word.strip_prefix(flag))
                    .find(|mapping| {
                        Path::new(source).starts_with(mapping.split_once('=').unwrap().0)
                    });
                assert_eq!(last, Some(wanted), "{name} {source}");
            }
        }
    }

    #[test]
    fn cargo_home_is_read_as_cargo_reads_it() {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let other = if cfg!(windows) { "HOME" } else { "USERPROFILE" };
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let (c, h, o) = (format!("{root}c"), format!("{root}h"), format!("{root}o"));
        let found = |env: &[(&str, &str)]| {
            let env: HashMap<&str, &str> = env.iter().copied().collect();
            cargo_home(|name| env.get(name).map(ToString::to_string))
        };
        assert_eq!(
            found(&[("CARGO_HOME", &c), (home, &h)]),
            Some(PathBuf::from(&c))
        );
        assert_eq!(
            found(&[("CARGO_HOME", ""), (home, &h)]),
            Some(Path::new(&h).join(".cargo"))
        );
        assert_eq!(found(&[(home, ""), (other, &o)]), None);
        assert_eq!(
            found(&[("CARGO_HOME", "c")]),
            Some(std::env::current_dir().unwrap().join("c"))
        );
    }

    #[test]
    fn the_release_is_one_variable_that_carries_the_plist() {
        let found = changes("aarch64-apple-darwin", "/w", &[]);
        assert_eq!(value(&found, "CONCORD_DIST_RELEASE"), Some(""));
        let request = Request {
            workspace: Path::new("/w"),
            target: "aarch64-apple-darwin",
            remaps: &[],
            build_dirs: &[],
            plist: Some(Path::new("/a b/Info.plist")),
        };
        let toolchain = Toolchain {
            commit: "abc".to_string(),
            sysroot: PathBuf::from("/toolchain"),
        };
        let found = release(&request, &toolchain, |_| None).unwrap();
        assert_eq!(
            value(&found, "CONCORD_DIST_RELEASE"),
            Some("/a b/Info.plist")
        );
        assert!(value(&found, "CONCORD_TSNET_REQUIRED").is_none());
        assert!(value(&found, "CONCORD_MACOS_INFO_PLIST").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_mapping_that_encoded_flags_would_split_is_refused() {
        let refused = try_changes("x86_64-unknown-linux-gnu", "/w", "/a\u{1f}b", &[]);
        assert!(refused.unwrap_err().contains("U+001F"));
        let from_the_environment = try_changes(
            "x86_64-unknown-linux-gnu",
            "/w",
            "/r",
            &[("HOME", "/h\u{1f}")],
        );
        assert!(from_the_environment.is_err());
    }

    #[cfg(unix)]
    #[test]
    fn existing_or_spaced_flags_go_encoded() {
        let existing = changes(
            "x86_64-unknown-linux-gnu",
            "/w",
            &[("RUSTFLAGS", "--cfg a")],
        );
        let flags = value(&existing, "CARGO_ENCODED_RUSTFLAGS").unwrap();
        assert!(
            flags.starts_with("--cfg\x1fa\x1f--remap-path-prefix="),
            "{flags}"
        );

        let spaced = changes("x86_64-unknown-linux-gnu", "/a b/w", &[]);
        assert!(value(&spaced, "CARGO_ENCODED_RUSTFLAGS").is_some());
        let cflags = value(&spaced, "CFLAGS_x86_64_unknown_linux_gnu").unwrap();
        assert!(!cflags.contains("/a b/w"), "{cflags}");
    }

    #[test]
    fn a_macos_build_has_a_fixed_minimum_unless_the_host_sets_one() {
        let resolved = |target: &str, host: Option<&str>| {
            deployment_target(target, |name| {
                (name == DEPLOYMENT_TARGET).then(|| host.map(str::to_string))?
            })
        };
        for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
            for host in [None, Some("")] {
                assert_eq!(resolved(target, host).as_deref(), Some("13.0"));
            }
            assert_eq!(resolved(target, Some("14.0")).as_deref(), Some("14.0"));
        }
        for target in ["x86_64-unknown-linux-gnu", "aarch64-linux-android"] {
            for host in [None, Some("")] {
                assert_eq!(resolved(target, host), None, "{target}");
            }
            assert_eq!(resolved(target, Some("14.0")).as_deref(), Some("14.0"));
        }
    }

    #[test]
    fn c_code_for_linux_x86_64_is_compiled_for_the_baseline() {
        for target in [
            "x86_64-unknown-linux-gnu",
            "x86_64-unknown-linux-musl",
            "x86_64-oe-linux-gnu",
        ] {
            let triple = target.replace('-', "_");
            let found = changes(target, "/w", &[]);
            for kind in ["CFLAGS", "CXXFLAGS"] {
                let flags = value(&found, &format!("{kind}_{triple}")).unwrap();
                assert!(flags.starts_with("-march=x86-64 "), "{target}: {flags}");
            }
        }
        for target in [
            "aarch64-unknown-linux-gnu",
            "x86_64-linux-android",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ] {
            let found = changes(target, "/w", &[]);
            for kind in ["CFLAGS", "CXXFLAGS"] {
                let name = format!("{kind}_{}", target.replace('-', "_"));
                let flags = value(&found, &name).unwrap();
                assert!(!flags.contains("-march"), "{target}: {flags}");
            }
        }
    }

    #[test]
    fn msvc_takes_no_prefix_map() {
        let found = changes("x86_64-pc-windows-msvc", "/w", &[("HOME", "/hm/u")]);
        assert_eq!(
            value(&found, "CFLAGS_x86_64_pc_windows_msvc"),
            Some("-DNDEBUG")
        );
    }
}
