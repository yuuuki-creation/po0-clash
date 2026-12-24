//! The decisions of `build.rs`.

// A build script runs on the build host, and Android's libc has no `AT_EACCESS` to compile it with.
#![cfg(not(target_os = "android"))]

#[path = "../build_plan.rs"]
mod build_plan;

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use build_plan::{Compiler, GoTarget};

fn target(os: &str, arch: &str) -> GoTarget {
    build_plan::go_target(os, "", arch).unwrap()
}

fn keys(environment: &[(String, OsString)]) -> BTreeSet<&str> {
    let keys: BTreeSet<&str> = environment.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(keys.len(), environment.len(), "a variable is set twice");
    keys
}

#[test]
fn each_platform_concord_ships_has_a_go_target() {
    for (os, arch, go_os, go_arch, arm) in [
        ("macos", "aarch64", "darwin", "arm64", None),
        ("macos", "x86_64", "darwin", "amd64", None),
        ("windows", "x86_64", "windows", "amd64", None),
        ("windows", "aarch64", "windows", "arm64", None),
        ("linux", "x86_64", "linux", "amd64", None),
        ("linux", "aarch64", "linux", "arm64", None),
        ("android", "aarch64", "android", "arm64", None),
        ("android", "x86_64", "android", "amd64", None),
        ("android", "arm", "android", "arm", Some("7")),
    ] {
        let found = target(os, arch);
        assert_eq!((found.os, found.arch, found.arm), (go_os, go_arch, arm));
    }
    assert_eq!(build_plan::go_target("ios", "", "aarch64"), None);
    assert_eq!(build_plan::go_target("linux", "", "arm"), None);
    assert_eq!(build_plan::go_target("linux", "ohos", "aarch64"), None);
}

/// Programs a build looks for, each a file made to be run, in a directory on a `PATH`.
struct Tools {
    dir: tempfile::TempDir,
    path: OsString,
}

impl Tools {
    fn with(names: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            make_program(&dir.path().join(name));
        }
        let path = std::env::join_paths([dir.path()]).unwrap();
        Self { dir, path }
    }

    fn program(&self, name: &str) -> String {
        let suffixed = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        self.dir.path().join(suffixed).to_str().unwrap().to_string()
    }
}

fn make_program(path: &Path) {
    let mut path = path.as_os_str().to_owned();
    path.push(std::env::consts::EXE_SUFFIX);
    std::fs::write(&path, "").unwrap();
    make_program_exact(Path::new(&path));
}

fn make_program_exact(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[test]
fn the_compiler_follows_the_target() {
    let tools = Tools::with(&[
        "clang",
        "gcc",
        "aarch64-w64-mingw32-clang",
        "ndk-clang",
        "cc",
    ]);
    let compiler =
        |os: &str, arch: &str, native: bool, named: Option<&str>, minimum: Option<&str>| {
            build_plan::c_compiler(
                &target(os, arch),
                native,
                named.map(OsStr::new),
                minimum,
                Some(tools.path.as_os_str()),
            )
        };
    let program = |found: Result<Compiler, build_plan::Refusal>| found.unwrap().program;
    let joined = |words: &[&str]| {
        build_plan::join_command(&words.iter().map(ToString::to_string).collect::<Vec<_>>())
            .unwrap()
    };
    let clang = tools.program("clang");
    let mac = compiler("macos", "x86_64", false, Some("other-cc"), Some("12.0")).unwrap();
    assert_eq!(mac.program, Path::new(&clang));
    assert_eq!(
        mac.command,
        joined(&[&clang, "-arch", "x86_64", "-mmacosx-version-min=12.0"])
    );
    assert_eq!(mac.link_flags.as_deref(), Some("-mmacosx-version-min=12.0"));
    assert_eq!(
        compiler("macos", "aarch64", true, None, None),
        Ok(Compiler {
            program: PathBuf::from(&clang),
            command: joined(&[&clang, "-arch", "arm64"]),
            link_flags: None
        })
    );
    // On Windows `CC_<target>` names the MSVC compiler of the Rust build.
    assert_eq!(
        program(compiler("windows", "x86_64", true, Some("cl.exe"), None)),
        Path::new(&tools.program("gcc"))
    );
    assert_eq!(
        program(compiler("windows", "aarch64", true, Some("cl.exe"), None)),
        Path::new(&tools.program("aarch64-w64-mingw32-clang"))
    );
    assert_eq!(
        program(compiler("android", "arm", false, Some("ndk-clang"), None)),
        Path::new(&tools.program("ndk-clang"))
    );
    assert_eq!(
        program(compiler("linux", "x86_64", true, None, None)),
        Path::new(&tools.program("cc"))
    );
    assert!(compiler("linux", "aarch64", false, None, None).is_err());
    assert!(compiler("android", "aarch64", false, None, None).is_err());
    let empty = OsString::new();
    let missing =
        build_plan::c_compiler(&target("linux", "x86_64"), true, None, None, Some(&empty));
    assert!(missing.is_err());
}

#[test]
fn only_a_darwin_target_takes_the_macos_minimum() {
    let tools = Tools::with(&[
        "clang",
        "gcc",
        "aarch64-w64-mingw32-clang",
        "cc",
        "ndk-clang",
    ]);
    for (os, arch) in [
        ("linux", "x86_64"),
        ("linux", "aarch64"),
        ("windows", "x86_64"),
        ("windows", "aarch64"),
        ("android", "aarch64"),
        ("android", "arm"),
        ("android", "x86_64"),
    ] {
        let named = (os == "android").then_some("ndk-clang");
        let found = build_plan::c_compiler(
            &target(os, arch),
            os != "android",
            named.map(OsStr::new),
            Some("12.0"),
            Some(tools.path.as_os_str()),
        )
        .unwrap();
        let alone = found.program.to_str().unwrap().to_string();
        assert_eq!(
            found.command,
            build_plan::join_command(&[alone]).unwrap(),
            "{os} {arch}"
        );
        assert_eq!(found.link_flags, None, "{os} {arch}");
    }
}

#[cfg(unix)]
#[test]
fn a_file_that_this_process_cannot_run_does_not_hide_the_program_after_it() {
    use std::os::unix::fs::PermissionsExt;
    let (plain, runnable) = (Tools::with(&[]), Tools::with(&["cc"]));
    let mode = |path: &Path, bits| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
    };
    let shadow = plain.dir.path().join("cc");
    let path = std::env::join_paths([plain.dir.path(), runnable.dir.path()]).unwrap();
    let found = || build_plan::find(Path::new("cc"), Some(&path));
    let expected = Some(PathBuf::from(runnable.program("cc")));
    // Nobody may run it; then only its group and others may, which is not this user.
    for bits in [0o644, 0o011] {
        std::fs::write(&shadow, "").unwrap();
        mode(&shadow, bits);
        let this_user_may = rustix::fs::accessat(
            rustix::fs::CWD,
            &shadow,
            rustix::fs::Access::EXEC_OK,
            rustix::fs::AtFlags::EACCESS,
        );
        if this_user_may.is_ok() {
            eprintln!("{bits:o}: this process runs anything with an execute bit: skipped");
            continue;
        }
        assert_eq!(found(), expected, "{bits:o}");
        assert_eq!(build_plan::find(&shadow, Some(&path)), None, "{bits:o}");
    }
    std::fs::remove_file(&shadow).unwrap();
    std::fs::create_dir(plain.dir.path().join("go")).unwrap();
    assert_eq!(build_plan::find(Path::new("go"), Some(&path)), None);
}

#[cfg(windows)]
#[test]
fn only_the_exe_of_a_name_is_a_program() {
    let tools = Tools::with(&["tool"]);
    std::fs::write(tools.dir.path().join("plain"), "").unwrap();
    std::fs::write(tools.dir.path().join("tool"), "").unwrap();
    let path = Some(tools.path.as_os_str());
    assert_eq!(
        build_plan::find(Path::new("tool"), path),
        Some(PathBuf::from(tools.program("tool")))
    );
    assert_eq!(build_plan::find(Path::new("plain"), path), None);
    let explicit = tools.dir.path().join("tool");
    assert_eq!(
        build_plan::find(&explicit, None),
        Some(PathBuf::from(tools.program("tool")))
    );
    std::fs::write(tools.dir.path().join("only.cmd"), "").unwrap();
    assert_eq!(build_plan::find(Path::new("only"), path), None);
}

#[cfg(unix)]
#[test]
fn a_compiler_named_in_bytes_that_are_not_text_is_refused_not_replaced_by_cc() {
    use std::os::unix::ffi::OsStrExt;
    let tools = Tools::with(&["cc"]);
    let compiler = |named: &OsStr| {
        build_plan::c_compiler(
            &target("linux", "x86_64"),
            true,
            Some(named),
            None,
            Some(tools.path.as_os_str()),
        )
    };
    let missing = compiler(OsStr::from_bytes(b"/nowhere/\xffcc"));
    assert!(missing.unwrap_err().0.contains("needs the C compiler"));
    // Some file systems refuse such a name; then only the case above can be checked.
    let odd = tools.dir.path().join(OsStr::from_bytes(b"\xffcc"));
    if std::fs::write(&odd, "").is_ok() {
        make_program_exact(&odd);
        let refused = compiler(odd.as_os_str()).unwrap_err();
        assert!(refused.0.contains("not UTF-8"), "{refused}");
    }
}

#[test]
fn the_compiler_reaches_cgo_as_one_program() {
    let sdk = vec![
        "/Android SDK/clang".to_string(),
        "-g".to_string(),
        "it's".to_string(),
    ];
    assert_eq!(
        build_plan::join_command(&sdk).unwrap(),
        "'/Android SDK/clang' -g \"it's\""
    );
    assert!(build_plan::join_command(&["a 'b\"".to_string()]).is_err());

    let tools = Tools::with(&[]);
    let spaced = tools.dir.path().join("Android SDK");
    std::fs::create_dir(&spaced).unwrap();
    make_program(&spaced.join("ndk clang"));
    let spaced_program = spaced
        .join(format!("ndk clang{}", std::env::consts::EXE_SUFFIX))
        .to_str()
        .unwrap()
        .to_string();
    let android = target("android", "arm");
    let path_with_spaces = |name: &str| {
        build_plan::c_compiler(
            &android,
            false,
            Some(OsStr::new(name)),
            None,
            Some(tools.path.as_os_str()),
        )
    };
    let found = path_with_spaces(&spaced_program).unwrap();
    assert_eq!(
        found.command,
        build_plan::join_command(std::slice::from_ref(&spaced_program)).unwrap()
    );
    assert_eq!(found.program, Path::new(&spaced_program));
    for command in [
        format!("{spaced_program} -g"),
        format!("'{spaced_program}'"),
        "ndk-clang --target=x".to_string(),
    ] {
        let refused = path_with_spaces(&command).unwrap_err();
        assert!(refused.0.contains("one program"), "{command}: {refused}");
    }
}

const FETCHED: &[(&str, &str)] = &[
    ("GOCACHE", "/cache"),
    ("GOMODCACHE", "/mod"),
    ("GOPATH", "/path"),
    ("GOPROXY", "direct"),
    ("GOSUMDB", "sum.golang.org"),
    ("GOPRIVATE", "private.test"),
    ("GONOPROXY", "private.test"),
    ("GONOSUMDB", "private.test"),
    ("GOVCS", "public:git"),
    ("GOAUTH", "netrc"),
    ("GOINSECURE", ""),
];

#[test]
fn go_sees_the_listed_variables_and_no_others() {
    assert_eq!(
        FETCHED.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        build_plan::FETCH_SETTINGS
    );
    let fetched: Vec<_> = FETCHED
        .iter()
        .map(|(name, value)| (*name, (*value).to_string()))
        .collect();
    let android = target("android", "arm");
    let compiler = Compiler {
        program: PathBuf::from("/bin/ndk-clang"),
        command: "ndk-clang".to_string(),
        link_flags: None,
    };
    // A caller that has every variable, so what the result leaves out was left out on purpose.
    let environment = build_plan::go_environment(
        |name| Some(format!("caller {name}").into()),
        &fetched,
        &android,
        &compiler,
        Path::new("/work"),
    );
    let expected: BTreeSet<&str> = "SDKROOT DEVELOPER_DIR MACOSX_DEPLOYMENT_TARGET \
        HOME XDG_CONFIG_HOME APPDATA \
        GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM GIT_CONFIG_NOSYSTEM GIT_SSH GIT_SSH_COMMAND \
        GIT_SSH_VARIANT GIT_ASKPASS GIT_TERMINAL_PROMPT GIT_SSL_CAINFO GIT_SSL_CAPATH \
        GIT_PROXY_COMMAND GIT_ALLOW_PROTOCOL SSH_AUTH_SOCK SSH_ASKPASS NETRC \
        HTTP_PROXY HTTPS_PROXY NO_PROXY ALL_PROXY http_proxy https_proxy no_proxy all_proxy \
        SSL_CERT_FILE SSL_CERT_DIR PATH USERPROFILE LOCALAPPDATA SystemRoot \
        GOCACHE GOMODCACHE GOPATH GOPROXY GOSUMDB GOPRIVATE GONOPROXY GONOSUMDB GOVCS GOAUTH \
        TMPDIR TMP TEMP GOTMPDIR \
        CGO_ENABLED GOOS GOARCH GOARM CC GOTOOLCHAIN GOENV GOWORK GOFLAGS"
        .split_whitespace()
        .collect();
    assert_eq!(keys(&environment), expected);

    let value = |name: &str| {
        let found = environment.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.to_str().unwrap())
    };
    for inherited in ["HOME", "XDG_CONFIG_HOME", "APPDATA", "PATH"] {
        assert_eq!(
            value(inherited),
            Some(format!("caller {inherited}").as_str())
        );
    }
    assert_eq!(value("GOARM"), Some("7"));
    assert_eq!(value("GOTMPDIR"), Some("/work"));
    assert_eq!(value("GOENV"), Some("off"));
}

#[test]
fn go_starts_from_nothing_but_what_the_plan_lists() {
    // `cargo test` runs this with CARGO_* and more in its own environment.
    let (program, arguments) = if cfg!(windows) {
        let system = std::env::var("SystemRoot").unwrap();
        (format!("{system}\\System32\\cmd.exe"), vec!["/c", "set"])
    } else {
        ("/usr/bin/env".to_string(), vec![])
    };
    let output = build_plan::go_command(
        Path::new(&program),
        Path::new("."),
        &[("ONLY_THIS".to_string(), "1".into())],
    )
    .args(arguments)
    .output()
    .unwrap();
    assert!(output.status.success());
    let seen = String::from_utf8_lossy(&output.stdout);
    assert!(
        seen.contains("ONLY_THIS=1"),
        "the listed variable did not reach the program"
    );
    assert!(
        !seen.contains("CARGO_PKG_NAME"),
        "the program inherited Cargo's environment"
    );
}

#[test]
fn an_unset_variable_stays_unset() {
    let environment = build_plan::go_environment(
        |_| None,
        &[],
        &target("macos", "aarch64"),
        &Compiler {
            program: PathBuf::from("/bin/clang"),
            command: "clang".to_string(),
            link_flags: Some("-mmacosx-version-min=12.0".to_string()),
        },
        Path::new("/work"),
    );
    let expected: BTreeSet<&str> = "TMPDIR TMP TEMP GOTMPDIR CGO_ENABLED GOOS GOARCH CC \
        CGO_LDFLAGS GOTOOLCHAIN GOENV GOWORK GOFLAGS"
        .split_whitespace()
        .collect();
    assert_eq!(keys(&environment), expected);
}

#[test]
fn cgo_compiles_for_the_baseline_on_linux_amd64() {
    let flags = |os, arch| {
        let environment = build_plan::go_environment(
            |_| None,
            &[],
            &target(os, arch),
            &Compiler {
                program: PathBuf::from("/bin/cc"),
                command: "cc".to_string(),
                link_flags: None,
            },
            Path::new("/work"),
        );
        let found = environment.into_iter().find(|(key, _)| key == "CGO_CFLAGS");
        found.map(|(_, value)| value.into_string().unwrap())
    };
    assert_eq!(
        flags("linux", "x86_64").as_deref(),
        Some("-march=x86-64 -O2 -g")
    );
    for (os, arch) in [
        ("linux", "aarch64"),
        ("android", "x86_64"),
        ("macos", "x86_64"),
        ("windows", "x86_64"),
    ] {
        assert_eq!(flags(os, arch), None, "{os} {arch}");
    }
}

#[test]
fn the_library_is_named_as_the_loader_looks_for_it() {
    assert_eq!(
        build_plan::library_name(std::env::consts::OS),
        concord_tsnet::LIBRARY_NAME
    );
}

#[test]
fn the_script_declares_what_changes_the_library() {
    assert_eq!(
        build_plan::watched_variables("aarch64-linux-android"),
        [
            "CONCORD_DIST_RELEASE",
            "CONCORD_TSNET_REQUIRED",
            "CONCORD_TSNET_SHA256",
            "GO",
            "CC_aarch64_linux_android",
            "SDKROOT",
            "DEVELOPER_DIR",
            "MACOSX_DEPLOYMENT_TARGET",
        ]
    );
}

#[test]
fn go_reads_the_toolchain_and_the_vendored_sources_from_the_module_file() {
    let Some(go) = which_go() else {
        eprintln!("no go on PATH: skipped");
        return;
    };
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("go");
    let mut environment = vec![
        ("GOTOOLCHAIN".to_string(), "local".into()),
        ("GOENV".to_string(), "off".into()),
        ("GOWORK".to_string(), "off".into()),
        ("GOFLAGS".to_string(), "-mod=readonly".into()),
    ];
    environment.extend(std::env::var_os("SystemRoot").map(|root| ("SystemRoot".to_string(), root)));
    let output = build_plan::go_command(&go, &sources, &environment)
        .args(["mod", "edit", "-json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "go mod edit -json exited with {}",
        output.status
    );
    let found = build_plan::module(&String::from_utf8_lossy(&output.stdout), &sources).unwrap();
    assert!(found.toolchain.is_some_and(|name| name.starts_with("go1.")));
    let vendored = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("vendor/tailscale");
    assert!(found.local_replacements.contains(&vendored));
    assert!(vendored.join("tsnet/tsnet.go").is_file());
}

#[test]
fn only_local_replacements_are_watched() {
    let printed = r#"{
        "Module": {"Path": "concord/tsnet"},
        "Toolchain": "go1.27.3",
        "Require": [{"Path": "a.test/x", "Version": "v1.0.0"}],
        "Replace": [
            {"Old": {"Path": "a.test/x"}, "New": {"Path": "../x"}},
            {"Old": {"Path": "a.test/y"}, "New": {"Path": "./my dir/y"}},
            {"Old": {"Path": "a.test/z"}, "New": {"Path": "b.test/z", "Version": "v1.0.0"}}
        ]
    }"#;
    assert_eq!(
        build_plan::module(printed, Path::new("/repo/go")),
        Ok(build_plan::Module {
            toolchain: Some("go1.27.3".to_string()),
            local_replacements: vec![PathBuf::from("/repo/x"), PathBuf::from("/repo/go/my dir/y")],
        })
    );
    let bare = build_plan::module(r#"{"Module": {"Path": "m"}}"#, Path::new("/repo")).unwrap();
    assert_eq!((bare.toolchain, bare.local_replacements), (None, vec![]));
    assert!(build_plan::module("go: error", Path::new("/repo")).is_err());
}

#[test]
fn the_settings_are_read_by_name() {
    let printed = format!(
        "{{{}}}",
        FETCHED
            .iter()
            .map(|(name, value)| format!("\"{name}\": \"{value}\""))
            .collect::<Vec<_>>()
            .join(",")
    );
    let found = build_plan::settings(&printed).unwrap();
    assert_eq!(found.len(), FETCHED.len());
    assert_eq!(found[3], ("GOPROXY", "direct".to_string()));
    assert!(build_plan::settings(r#"{"GOCACHE": "/cache"}"#).is_err());
    assert!(build_plan::settings("GOCACHE=/cache").is_err());
}

#[test]
fn asking_go_for_its_settings_leaves_the_users_alone() {
    let Some(go) = which_go() else {
        eprintln!("no go on PATH: skipped");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let saved = temp.path().join("env");
    // Saved flags that would make `go env` delete the settings it is asked for.
    let content = "GOPROXY=https://proxy.test\nGOFLAGS=-u\n";
    std::fs::write(&saved, content).unwrap();
    let mut command = build_plan::settings_command(&go, temp.path(), temp.path());
    let flags = command.get_envs().find(|(name, _)| *name == "GOFLAGS");
    assert_eq!(
        flags,
        Some((OsStr::new("GOFLAGS"), Some(OsStr::new("-mod=readonly"))))
    );
    let output = command
        .env("GOENV", &saved)
        // The caller's own value would answer before the saved file does.
        .env_remove("GOPROXY")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "go env -json exited with {}",
        output.status
    );
    let found = build_plan::settings(&String::from_utf8_lossy(&output.stdout)).unwrap();
    assert!(found.contains(&("GOPROXY", "https://proxy.test".to_string())));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), content);
}

fn which_go() -> Option<PathBuf> {
    let name = std::env::var_os("GO").unwrap_or_else(|| "go".into());
    build_plan::find(Path::new(&name), std::env::var_os("PATH").as_deref())
}

#[test]
fn a_path_cargo_cannot_carry_on_one_line_is_refused() {
    assert_eq!(build_plan::cargo_path(Path::new("/a b/c")), Ok("/a b/c"));
    for bad in ["/a\nb", "/a\rb", " /a", "/a "] {
        assert!(build_plan::cargo_path(Path::new(bad)).is_err(), "{bad:?}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let raw = Path::new(std::ffi::OsStr::from_bytes(b"/a\xffb"));
        assert!(build_plan::cargo_path(raw).is_err());
    }
}

#[test]
fn only_a_required_build_outside_android_pins() {
    assert!(build_plan::pins(true, "macos"));
    assert!(build_plan::pins(true, "windows"));
    assert!(!build_plan::pins(true, "android"));
    assert!(!build_plan::pins(false, "linux"));
}

#[test]
fn a_dist_release_is_required_whatever_the_public_variable_says() {
    let required = |dist: Option<&str>, public: Option<&str>| {
        build_plan::required(dist.map(OsStr::new), public.map(OsStr::new))
    };
    assert!(!required(None, None));
    assert!(!required(None, Some("0")));
    assert!(required(None, Some("1")));
    assert!(required(Some(""), None));
    assert!(required(Some("/a/Info.plist"), Some("0")));
}

#[test]
fn only_a_build_that_pins_nothing_takes_a_pin_from_its_caller() {
    let host =
        |required, given: Option<&str>| build_plan::host_pin(required, given.map(OsStr::new));
    assert!(host(false, None).is_ok());
    assert!(host(false, Some("e3b0c442")).is_ok());
    assert!(
        host(false, Some(""))
            .unwrap_err()
            .0
            .contains("set but empty")
    );
    assert!(host(true, Some("")).is_ok());
}
