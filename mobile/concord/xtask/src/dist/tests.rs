use super::*;

const OTHER_PIN: &str = "d2fc4bcc4b1b24ee4ad6b4a35ac1e4d9d3d6a4b4a0a8b7a9c0fbd6b0a9c0a111";

fn options(out: &Path, target: &str) -> Options {
    Options {
        easytier: true,
        target: target.to_string(),
        out: out.to_path_buf(),
        plist: None,
        remaps: Vec::new(),
    }
}

fn built(dir: &Path, pin: Option<String>) -> Built {
    let plugin_pin = pin.as_ref().map(|_| hash("plugin"));
    built_with(dir, pin, plugin_pin, &core_bytes())
}

fn core_bytes() -> String {
    format!("core {} {}", hash("library"), hash("plugin"))
}

fn built_with(dir: &Path, pin: Option<String>, plugin_pin: Option<String>, core: &str) -> Built {
    fs::write(dir.join("concord"), core).unwrap();
    fs::write(dir.join("libconcord_tsnet.so"), "library").unwrap();
    fs::write(dir.join("libconcord_easytier.so"), "plugin").unwrap();
    let mut inputs = inputs::Inputs::default();
    inputs.files.insert(dir.join("main.rs"));
    inputs.directories.insert(dir.to_path_buf());
    Built {
        core: dir.join("concord"),
        library: dir.join("libconcord_tsnet.so"),
        pin,
        easytier: Some(easytier::Plugin {
            library: dir.join("libconcord_easytier.so"),
            pin: plugin_pin,
        }),
        version: "0.1.0".to_string(),
        inputs,
    }
}

fn hash(bytes: &str) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn manifest(out: &Path) -> Value {
    serde_json::from_slice(&fs::read(out.join(MANIFEST)).unwrap()).unwrap()
}

#[test]
fn the_manifest_describes_what_was_put_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let options = options(&out, "x86_64-unknown-linux-gnu");
    let run = || publish(&options, &built(temp.path(), Some(hash("library"))));
    run().unwrap();
    let found = manifest(&out);
    assert_eq!(found["schema"], 1);
    assert_eq!(found["target"], "x86_64-unknown-linux-gnu");
    assert_eq!(found["version"], "0.1.0");
    assert_eq!(
        found["core"],
        json!({ "file": "concord", "sha256": hash(&core_bytes()) })
    );
    assert_eq!(found["tsnet"]["sha256"], hash("library"));
    assert_eq!(found["tsnet"]["pinned"], true);
    assert_eq!(
        found["easytier"],
        json!({ "file": "libconcord_easytier.so", "sha256": hash("plugin"), "pinned": true })
    );
    assert_eq!(
        fs::read(out.join("libconcord_easytier.so")).unwrap(),
        b"plugin"
    );
    assert_eq!(
        found["inputs"]["directories"],
        json!([temp.path().to_str().unwrap()])
    );
    assert_eq!(
        fs::read_to_string(out.join("concord")).unwrap(),
        core_bytes()
    );
    assert!(!out.join(".staging").exists());

    let first = fs::metadata(out.join("concord"))
        .unwrap()
        .modified()
        .unwrap();
    run().unwrap();
    let second = fs::metadata(out.join("concord"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(first, second, "an unchanged core is left alone");
}

#[cfg(unix)]
#[test]
fn a_published_file_is_kept_only_if_it_is_the_staged_one() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let options = options(&out, "x86_64-unknown-linux-gnu");
    let pin = Some(hash("library"));
    let made = built(temp.path(), pin.clone());
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let set = |path: &Path, bits| {
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).unwrap();
    };
    set(&made.core, 0o755);
    publish(&options, &made).unwrap();
    assert_eq!(mode(&out.join("concord")), 0o755);

    // The same bytes that an archive gave back without the execute bit.
    set(&out.join("concord"), 0o644);
    publish(&options, &made).unwrap();
    assert_eq!(mode(&out.join("concord")), 0o755);

    // The same bytes behind a link.
    fs::remove_file(out.join("concord")).unwrap();
    std::os::unix::fs::symlink(&made.core, out.join("concord")).unwrap();
    publish(&options, &made).unwrap();
    let found = fs::symlink_metadata(out.join("concord")).unwrap();
    assert!(
        found.file_type().is_file(),
        "a link is replaced by the file"
    );

    // What is right is left alone, with its modification time.
    let before = fs::metadata(out.join("concord"))
        .unwrap()
        .modified()
        .unwrap();
    publish(&options, &made).unwrap();
    let after = fs::metadata(out.join("concord"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(before, after);
}

#[cfg(windows)]
const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

#[cfg(windows)]
#[test]
fn a_link_to_the_staged_bytes_is_not_a_published_file() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let options = options(&out, "x86_64-unknown-linux-gnu");
    let made = built(temp.path(), Some(hash("library")));
    match std::os::windows::fs::symlink_file(&made.core, out.join("concord")) {
        Ok(()) => {}
        Err(err) if err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            eprintln!(
                "skipping: symlink_file returned ERROR_PRIVILEGE_NOT_HELD (1314); \
                 run as SYSTEM/Admin or enable Developer Mode"
            );
            return;
        }
        Err(err) => panic!("symlink_file failed unexpectedly: {err}"),
    }
    publish(&options, &made).unwrap();
    let found = fs::symlink_metadata(out.join("concord")).unwrap();
    assert!(
        found.file_type().is_file(),
        "a link is replaced by the file"
    );
}

#[test]
fn a_pin_that_does_not_fit_the_target_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let publish_to = |target: &str, pin: Option<String>| {
        publish(&options(&out, target), &built(temp.path(), pin))
    };
    let library = Some(hash("library"));
    publish_to("aarch64-apple-darwin", library.clone()).unwrap();
    publish_to("armv7-linux-androideabi", None).unwrap();
    assert_eq!(manifest(&out)["tsnet"]["pinned"], false);
    for (target, pin) in [
        ("aarch64-apple-darwin", Some(OTHER_PIN.to_string())),
        ("aarch64-apple-darwin", None),
        ("armv7-linux-androideabi", library),
    ] {
        assert!(publish_to(target, pin.clone()).is_err(), "{target} {pin:?}");
    }
}

#[test]
fn a_core_that_does_not_hold_both_pins_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let options = options(&out, "x86_64-unknown-linux-gnu");
    let (library, plugin) = (hash("library"), hash("plugin"));
    let publish_with = |plugin_pin: Option<String>, core: &str| {
        let made = built_with(temp.path(), Some(library.clone()), plugin_pin, core);
        publish(&options, &made)
    };
    publish_with(Some(plugin.clone()), &core_bytes()).unwrap();
    for (plugin_pin, core) in [
        (None, core_bytes()),
        (
            Some(OTHER_PIN.to_string()),
            format!("{library} {OTHER_PIN}"),
        ),
        (Some(plugin.clone()), library.clone()),
        (Some(plugin.clone()), plugin.clone()),
    ] {
        assert!(
            publish_with(plugin_pin.clone(), &core).is_err(),
            "{plugin_pin:?} {core}"
        );
    }
}

#[test]
fn a_build_that_fails_leaves_no_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join(MANIFEST), "from an earlier run").unwrap();
    let args = ["--target", "not-a-target", "--out"]
        .map(String::from)
        .into_iter()
        .chain([out.display().to_string()])
        .collect();
    assert!(run(args).is_err());
    assert!(!out.join(MANIFEST).exists());
}

#[test]
fn the_core_and_library_are_taken_from_cargo_messages() {
    let message = |value: Value| value.to_string();
    let script = |pin: &str| {
        message(json!({
            "reason": "build-script-executed",
            "package_id": "path+file:///w/crates/tsnet#concord-tsnet@0.1.0",
            "out_dir": "/t/build/tsnet/out",
            "env": [
                ["CONCORD_TSNET_LIBRARY", "libconcord_tsnet.so"],
                ["CONCORD_TSNET_SHA256", pin],
            ],
        }))
    };
    let core = message(json!({
        "reason": "compiler-artifact",
        "package_id": "path+file:///w/bins/android#concord-android@0.2.0",
        "manifest_path": "/w/bins/android/Cargo.toml",
        "target": { "name": "concord" },
        "filenames": ["/t/release/libconcord.rlib", "/t/release/libconcord.so"],
        "executable": null,
    }));
    let manifest = Path::new("/w/bins/android/Cargo.toml");
    let found = artifacts(&[script(""), core.clone()].join("\n"), manifest).unwrap();
    assert_eq!(found.core, Path::new("/t/release/libconcord.so"));
    assert_eq!(
        found.library,
        Path::new("/t/build/tsnet/out/libconcord_tsnet.so")
    );
    assert_eq!((found.version.as_str(), found.pin), ("0.2.0", None));
    let pinned = artifacts(&[script("ab12"), core.clone()].join("\n"), manifest).unwrap();
    assert_eq!(pinned.pin.as_deref(), Some("ab12"));
    let silent = json!({
        "reason": "build-script-executed",
        "package_id": "path+file:///w/crates/tsnet#concord-tsnet@0.1.0",
        "out_dir": "/t/build/tsnet/out",
        "env": [["CONCORD_TSNET_LIBRARY", "libconcord_tsnet.so"]],
    });
    assert!(artifacts(&[silent.to_string(), core].join("\n"), manifest).is_err());
    assert!(artifacts("", manifest).is_err());
}

#[cfg(unix)]
#[test]
fn cargo_configs_from_the_workspace_up_and_in_cargo_home_are_read() {
    let found = cargo_configs(Path::new("/a/b/w"), Some(Path::new("/h/.cargo")));
    let expected = [
        "/a/b/w/.cargo/config.toml",
        "/a/b/w/.cargo/config",
        "/a/b/.cargo/config.toml",
        "/a/b/.cargo/config",
        "/a/.cargo/config.toml",
        "/a/.cargo/config",
        "/.cargo/config.toml",
        "/.cargo/config",
        "/h/.cargo/config.toml",
        "/h/.cargo/config",
    ];
    assert_eq!(found, expected.map(PathBuf::from));
}

#[test]
fn metadata_names_the_build_directories_and_every_local_package() {
    let found = read_metadata(&json!({
        "workspace_root": "/w",
        "target_directory": "/w/target",
        "build_directory": "/w/target",
        "packages": [
            {"source": null, "manifest_path": "/w/crates/a/Cargo.toml"},
            {"source": null, "manifest_path": "/fork/b/Cargo.toml"},
            {
                "source": "registry+https://github.com/rust-lang/crates.io-index",
                "manifest_path": "/h/.cargo/registry/src/c/Cargo.toml"
            },
        ],
    }));
    assert_eq!(found.build_dirs, [PathBuf::from("/w/target")]);
    let local = ["/w/crates/a/Cargo.toml", "/fork/b/Cargo.toml"];
    assert_eq!(found.local_manifests, local.map(PathBuf::from));
}

#[test]
fn what_cargo_reads_besides_dep_info_is_watched() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("w");
    let home = temp.path().join("h/.cargo");
    let files = [
        workspace.join("Cargo.toml"),
        workspace.join(".cargo/config.toml"),
        temp.path().join(".cargo/config"),
        home.join("config.toml"),
        temp.path().join("fork/Cargo.toml"),
        workspace.join("crates/a/Cargo.toml"),
    ];
    for file in &files {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "x").unwrap();
    }
    let metadata = Metadata {
        build_dirs: vec![workspace.join("target")],
        local_manifests: vec![
            temp.path().join("fork/Cargo.toml"),
            workspace.join("crates/a/Cargo.toml"),
        ],
    };
    let inputs = watched(&workspace, &metadata, Vec::new(), Some(&home)).unwrap();
    for file in &files {
        assert!(
            inputs.files.contains(file),
            "{} is not watched",
            file.display()
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn every_tool_of_a_macos_build_sees_one_deployment_target() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let target = "x86_64-apple-darwin";
    assert!(environment::Toolchain::of(workspace, Some("")).is_err());
    for (host, wanted) in [(None, "13.0"), (Some(""), "13.0"), (Some("14.0"), "14.0")] {
        let deployment = environment::deployment_target(target, |name| {
            (name == "MACOSX_DEPLOYMENT_TARGET").then(|| host.map(str::to_string))?
        });
        assert_eq!(deployment.as_deref(), Some(wanted));
        environment::Toolchain::of(workspace, deployment.as_deref()).unwrap();
        for command in [
            metadata_command(workspace, target, deployment.as_deref()),
            build_command(workspace, target, "desktop", &[], deployment.as_deref()),
        ] {
            let seen = command
                .get_envs()
                .find(|(name, _)| *name == "MACOSX_DEPLOYMENT_TARGET");
            assert_eq!(
                seen,
                Some((
                    OsStr::new("MACOSX_DEPLOYMENT_TARGET"),
                    Some(OsStr::new(wanted))
                ))
            );
        }
    }
}

#[test]
fn metadata_resolves_the_target_alone() {
    let cargo = metadata_command(Path::new("/w"), "aarch64-linux-android", None);
    let args: Vec<&OsStr> = cargo.get_args().collect();
    let filter = args.windows(2).find(|pair| pair[0] == "--filter-platform");
    assert_eq!(
        filter.map(|pair| pair[1]),
        Some(OsStr::new("aarch64-linux-android"))
    );
}

#[test]
fn a_run_that_did_not_ask_for_easytier_publishes_the_core_and_tailscale_alone() {
    let temp = tempfile::tempdir().unwrap();
    let out = temp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let options = Options {
        easytier: false,
        ..options(&out, "x86_64-unknown-linux-gnu")
    };
    let built = Built {
        easytier: None,
        ..built(temp.path(), Some(hash("library")))
    };
    publish(&options, &built).unwrap();
    let found = manifest(&out);
    assert_eq!(found["tsnet"]["pinned"], true);
    assert_eq!(found.get("easytier"), None);
    assert!(!out.join("libconcord_easytier.so").exists());
}

#[test]
fn the_easytier_library_is_built_only_when_asked_for() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"stub\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 3\n\n[[package]]\nname = \"stub\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    let run = |flags: &[&str]| {
        let out = root.join("out").display().to_string();
        let mut args = vec!["--target", "x86_64-unknown-linux-gnu", "--out", &out];
        args.extend(flags);
        let options = parse(args.into_iter().map(String::from).collect()).unwrap();
        build(root, &options).unwrap_err()
    };
    // There is no plugin workspace here, and no core either: only the core's build is reached.
    assert_eq!(run(&[]), "the release build failed");
    assert_ne!(run(&["--easytier"]), "the release build failed");
}

#[test]
fn arguments_are_read_and_unknown_ones_refused() {
    let args = |args: &[&str]| parse(args.iter().map(ToString::to_string).collect());
    let found = args(&[
        "--target",
        "x86_64-apple-darwin",
        "--out",
        "o",
        "--remap",
        "/a=b=.",
    ])
    .unwrap();
    assert!(found.out.is_absolute());
    assert_eq!(found.remaps[0].1, ".");
    assert!(found.remaps[0].0.ends_with("a=b"));
    assert!(args(&["--target", "t"]).is_err());
    assert!(args(&["--out", "o"]).is_err());
    assert!(args(&["--target", "t", "--out", "o", "--what", "x"]).is_err());
    assert!(args(&["--target", "t", "--out", "o", "--remap", "/a=b c"]).is_err());
    assert!(args(&["--target", "t", "--out", "o", "--remap", "/a\u{1f}=b"]).is_err());
}

#[test]
fn only_linux_musl_distributions_select_jemalloc() {
    for (target, expected) in [
        ("aarch64-unknown-linux-musl", true),
        ("x86_64-unknown-linux-musl", true),
        ("aarch64-unknown-linux-gnu", false),
        ("x86_64-unknown-linux-gnu", false),
    ] {
        let command = build_command(Path::new("."), target, "desktop", &[], None);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args.windows(2)
                .any(|pair| pair == ["--features", "jemalloc"]),
            expected,
            "{target}"
        );
    }
}
