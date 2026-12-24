#![cfg(windows)]

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use concord_platform::{CallerScope, HomeDir};

const ERROR_PRIVILEGE_NOT_HELD: i32 = 1314;

fn try_symlink_file(original: &Path, link: &Path, test: &str) -> bool {
    match std::os::windows::fs::symlink_file(original, link) {
        Ok(()) => true,
        Err(err) if err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            eprintln!(
                "skipping {test}: symlink_file returned ERROR_PRIVILEGE_NOT_HELD (1314); \
                 run as SYSTEM/Admin or enable Developer Mode"
            );
            false
        }
        Err(err) => panic!("symlink_file failed unexpectedly: {err}"),
    }
}

fn try_symlink_dir(original: &Path, link: &Path, test: &str) -> bool {
    match std::os::windows::fs::symlink_dir(original, link) {
        Ok(()) => true,
        Err(err) if err.raw_os_error() == Some(ERROR_PRIVILEGE_NOT_HELD) => {
            eprintln!(
                "skipping {test}: symlink_dir returned ERROR_PRIVILEGE_NOT_HELD (1314); \
                 run as SYSTEM/Admin or enable Developer Mode"
            );
            false
        }
        Err(err) => panic!("symlink_dir failed unexpectedly: {err}"),
    }
}

fn make_junction(link: &Path, target: &Path) {
    let status = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .status()
        .expect("spawn mklink /J");
    assert!(
        status.success(),
        "mklink /J {} -> {} failed: {status}",
        link.display(),
        target.display()
    );
}

#[test]
fn an_elevated_scoped_read_stays_inside_the_home() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();
    assert!(home.is_elevated());

    let staged = dir.path().join("temp");
    std::fs::create_dir(&staged).unwrap();
    let inside = staged.join("profile.yaml");
    std::fs::write(&inside, b"proxies: []").unwrap();
    let elsewhere = outside.path().join("profile.yaml");
    std::fs::write(&elsewhere, b"proxies: []").unwrap();
    let scope = CallerScope::embedded(Some(Arc::new(home)), false);

    assert_eq!(
        HomeDir::read_scoped(&scope, &inside, 64).unwrap(),
        b"proxies: []"
    );
    let refused = HomeDir::read_scoped(&scope, &elsewhere, 64).unwrap_err();
    assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn elevated_reads_refuse_hard_links() {
    let dir = tempfile::tempdir().unwrap();
    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();
    assert!(home.is_elevated());

    let victim = dir.path().join("victim");
    std::fs::write(&victim, "precious").unwrap();
    std::fs::hard_link(&victim, dir.path().join("cache")).unwrap();

    let read_err = home
        .read("cache")
        .expect_err("hard link read must be rejected when elevated");
    assert_eq!(read_err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(
        home.open_read_entry("cache")
            .err()
            .expect("hard link open_read_entry must be rejected")
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
}

#[test]
fn elevated_writes_and_reads_refuse_junctions_and_keep_target_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "precious").unwrap();

    let junction = dir.path().join("providers");
    make_junction(&junction, outside.path());

    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();

    for (label, result) in [
        ("confine", home.confine("providers/victim.txt").map(|_| ())),
        (
            "write_atomic",
            home.write_atomic("providers/new.yaml", b"evil"),
        ),
        ("touch", home.touch("providers/victim.txt")),
        ("read", home.read("providers/victim.txt").map(|_| ())),
        ("create_dir_all", home.create_dir_all("providers/sub")),
        ("remove_file", home.remove_file("providers/victim.txt")),
    ] {
        let err = result.expect_err(&format!("{label} through junction must fail"));
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{label}");
    }

    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
    assert!(!outside.path().join("new.yaml").exists());
    assert!(!outside.path().join("sub").exists());
}

#[test]
fn elevated_writes_and_reads_refuse_symlinks_and_keep_target_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "precious").unwrap();

    let file_link = dir.path().join("soft.txt");
    let dir_link = dir.path().join("softdir");
    if !try_symlink_file(
        &victim,
        &file_link,
        "elevated_writes_and_reads_refuse_symlinks_and_keep_target_untouched",
    ) || !try_symlink_dir(
        outside.path(),
        &dir_link,
        "elevated_writes_and_reads_refuse_symlinks_and_keep_target_untouched",
    ) {
        return;
    }

    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();

    for (label, result) in [
        ("file touch", home.touch("soft.txt")),
        ("file write_atomic", home.write_atomic("soft.txt", b"evil")),
        ("file read", home.read("soft.txt").map(|_| ())),
        (
            "dir write_atomic",
            home.write_atomic("softdir/new.txt", b"evil"),
        ),
        ("dir touch", home.touch("softdir/victim.txt")),
    ] {
        let err = result.expect_err(&format!("{label} through symlink must fail"));
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{label}");
    }

    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
    assert!(!outside.path().join("new.txt").exists());
}

#[test]
fn validate_root_rejects_system32_and_junction_root_and_pins_root_identity() {
    let current_sid = HomeDir::current_windows_sid().unwrap();
    let owner_for_check = if current_sid.eq_ignore_ascii_case("S-1-5-18") {
        "S-1-5-21-1004336348-1177238915-682003330-1001"
    } else {
        current_sid.as_str()
    };

    let mut sys32 =
        HomeDir::with_windows_guard(r"C:\Windows\System32", Some(owner_for_check)).unwrap();
    let err = sys32
        .validate_root()
        .expect_err("System32 must be rejected as home root");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    let holder = tempfile::tempdir().unwrap();
    let real = holder.path().join("real");
    let link = holder.path().join("root-junction");
    std::fs::create_dir(&real).unwrap();
    make_junction(&link, &real);

    let mut junc_home = HomeDir::with_windows_guard(&link, None).unwrap();
    let err = junc_home
        .validate_root()
        .expect_err("junction root must be rejected");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    assert!(HomeDir::with_windows_guard(&real, Some("S-1-5-18")).is_err());

    let mut home = HomeDir::with_windows_guard(&real, None).unwrap();
    home.validate_root().unwrap();
    home.write_atomic("ok.txt", b"first").unwrap();
    assert_eq!(home.read("ok.txt").unwrap(), b"first");
    home.remove_file("ok.txt").unwrap();
    assert!(!real.join("ok.txt").exists());
    home.write_atomic("f", b"1").unwrap();
    assert_eq!(home.read("f").unwrap(), b"1");
    home.remove_file("f").unwrap();
    assert!(!real.join("f").exists());

    let moved = holder.path().join("moved");
    let outside = tempfile::tempdir().unwrap();
    std::fs::rename(&real, &moved).unwrap();
    make_junction(&real, outside.path());
    let swap_err = home
        .write_atomic("escape.txt", b"bad")
        .expect_err("swapped root junction must fail");
    assert_eq!(swap_err.kind(), io::ErrorKind::PermissionDenied);
    assert!(!outside.path().join("escape.txt").exists());
}

#[test]
fn unprivileged_mode_keeps_normal_user_behavior_for_hard_links_and_regular_io() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let home = HomeDir::unprivileged(dir.path());
    assert!(!home.is_elevated());

    home.write_atomic("profiles/1/config.yaml", b"first")
        .unwrap();
    home.write_atomic("profiles/1/config.yaml", b"second")
        .unwrap();
    assert_eq!(home.read("profiles/1/config.yaml").unwrap(), b"second");

    let linked_target = dir.path().join("linked-target");
    std::fs::write(&linked_target, "head").unwrap();
    std::fs::hard_link(&linked_target, dir.path().join("linked-alias")).unwrap();
    assert_eq!(home.read("linked-alias").unwrap(), b"head");
    home.touch("linked-alias").unwrap();

    let junction = dir.path().join("junc");
    make_junction(&junction, outside.path());
    assert_eq!(
        home.confine("junc/regular.txt").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    let temp = home.create_temp_file(home.root()).unwrap();
    drop(temp);
}

#[test]
fn elevated_touch_and_create_temp_file_refuse_hard_links_junctions_and_symlinks() {
    use std::io::{Read, Seek, Write};
    use std::time::{Duration, UNIX_EPOCH};

    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let old = UNIX_EPOCH + Duration::from_secs(1_000_000_000);

    let set_old = |p: &Path| {
        std::fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(old)
            .unwrap();
    };

    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "precious").unwrap();
    set_old(&victim);

    let local_victim = dir.path().join("local-victim.txt");
    std::fs::write(&local_victim, "precious").unwrap();
    set_old(&local_victim);
    std::fs::hard_link(&local_victim, dir.path().join("linked.txt")).unwrap();

    let regular = dir.path().join("regular.txt");
    std::fs::write(&regular, "ok").unwrap();
    set_old(&regular);

    make_junction(&dir.path().join("providers"), outside.path());
    let has_symlink = try_symlink_file(
        &victim,
        &dir.path().join("soft.txt"),
        "elevated_touch_and_create_temp_file_refuse_hard_links_junctions_and_symlinks",
    );

    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();

    let mut cases = vec![
        ("hard link touch", home.touch("linked.txt")),
        ("junction touch", home.touch("providers/victim.txt")),
        (
            "junction temp",
            home.create_temp_file("providers").map(|_| ()),
        ),
    ];
    if has_symlink {
        cases.push(("symlink touch", home.touch("soft.txt")));
    }
    for (label, res) in cases {
        let err = res.expect_err(&format!("{label} must fail"));
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{label}");
    }

    assert_eq!(std::fs::metadata(&victim).unwrap().modified().unwrap(), old);
    assert_eq!(
        std::fs::metadata(&local_victim)
            .unwrap()
            .modified()
            .unwrap(),
        old
    );
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 1);

    home.touch("regular.txt").unwrap();
    assert!(std::fs::metadata(&regular).unwrap().modified().unwrap() > old);

    let mut file = home.create_temp_file("spill-sub").unwrap();
    file.write_all(b"spilled-data").unwrap();
    file.rewind().unwrap();
    let mut read_back = Vec::new();
    file.read_to_end(&mut read_back).unwrap();
    assert_eq!(read_back, b"spilled-data");
    drop(file);
    assert_eq!(
        std::fs::read_dir(dir.path().join("spill-sub"))
            .unwrap()
            .count(),
        0
    );

    if HomeDir::current_windows_sid()
        .unwrap()
        .eq_ignore_ascii_case("S-1-5-18")
    {
        let mut auto_home = HomeDir::new(dir.path());
        assert!(
            auto_home.is_elevated(),
            "SYSTEM process must auto-enable Windows elevation guard"
        );
        auto_home.validate_root().unwrap();
    }
}

fn run_icacls(args: &[String]) {
    let out = Command::new("icacls")
        .args(args)
        .output()
        .expect("spawn icacls");
    assert!(
        out.status.success(),
        "icacls {:?} failed ({}): stdout={} stderr={}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn elevated_remove_dir_confined_and_remove_dir_never_follow_junctions() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let outside_sub = outside.path().join("3");
    std::fs::create_dir(&outside_sub).unwrap();
    let victim = outside_sub.join("precious.txt");
    std::fs::write(&victim, "keep").unwrap();

    std::fs::create_dir(dir.path().join("profiles")).unwrap();
    make_junction(
        &dir.path().join("profiles").join("providers"),
        outside.path(),
    );

    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();

    assert_eq!(
        home.remove_dir_confined("profiles/providers/3")
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        home.remove_dir("profiles/providers/3").unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");

    let real_parent = dir.path().join("profiles").join("providers_real");
    let real_sub = real_parent.join("3");
    std::fs::create_dir_all(real_sub.join("nested")).unwrap();
    let nested_file = real_sub.join("nested").join("a.txt");
    std::fs::write(&nested_file, "gone").unwrap();
    let mut perms = std::fs::metadata(&nested_file).unwrap().permissions();
    perms.set_readonly(true);
    std::fs::set_permissions(&nested_file, perms).unwrap();
    make_junction(&real_sub.join("escape"), outside.path());

    home.remove_dir_confined("profiles/providers_real/3")
        .unwrap();
    assert!(!real_sub.exists());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");

    home.remove_dir("profiles/providers_real").unwrap();
    assert!(!real_parent.exists());
}

#[test]
fn root_identity_pinning_catches_parent_swap_to_plain_directory() {
    let base = tempfile::tempdir().unwrap();
    let holder = base.path().join("holder");
    let real = holder.join("real");
    let other_holder = base.path().join("other");
    let other_real = other_holder.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::create_dir_all(&other_real).unwrap();

    let mut home = HomeDir::with_windows_guard(&real, None).unwrap();
    home.validate_root().unwrap();
    home.write_atomic("ok.txt", b"before").unwrap();

    let moved = base.path().join("holder_moved");
    std::fs::rename(&holder, &moved).unwrap();
    make_junction(&holder, &other_holder);

    // `real` itself is now a plain directory under the swapped parent, so only `RootIdentity`
    // pinning catches the root swap.
    assert!(
        !std::fs::symlink_metadata(&real)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let err = home
        .write_atomic("escape.txt", b"bad")
        .expect_err("parent-swapped root with plain target dir must fail RootIdentity check");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(!other_real.join("escape.txt").exists());
}

#[test]
#[ignore = "requires SYSTEM"]
fn foreign_owner_file_is_rejected_for_in_place_modification() {
    assert!(
        HomeDir::current_windows_sid()
            .unwrap()
            .eq_ignore_ascii_case("S-1-5-18"),
        "this test requires NT AUTHORITY\\SYSTEM"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut home = HomeDir::with_windows_guard(dir.path(), None).unwrap();
    home.validate_root().unwrap();

    let target = dir.path().join("foreign.txt");
    std::fs::write(&target, "precious").unwrap();
    run_icacls(&[
        target.to_string_lossy().into_owned(),
        "/setowner".to_string(),
        "*S-1-5-19".to_string(),
    ]);

    let err = home
        .touch("foreign.txt")
        .expect_err("touch on foreign-owned file must fail");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
}

/// Run as `NT AUTHORITY\SYSTEM` with `WSH_TEST_USER_SID=<non-admin user SID>`:
/// `WSH_TEST_USER_SID=S-1-5-21-... cargo test -p concord-platform --test windows_home_secure -- --ignored`
#[test]
#[ignore = "requires SYSTEM and WSH_TEST_USER_SID"]
fn administrators_owned_root_requires_explicit_user_write_allow_and_no_deny() {
    assert!(
        HomeDir::current_windows_sid()
            .unwrap()
            .eq_ignore_ascii_case("S-1-5-18"),
        "this test requires NT AUTHORITY\\SYSTEM"
    );
    let Ok(user_sid) = std::env::var("WSH_TEST_USER_SID") else {
        panic!("WSH_TEST_USER_SID must be set when running as SYSTEM");
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_string_lossy().into_owned();

    run_icacls(&[
        root.clone(),
        "/setowner".to_string(),
        "*S-1-5-32-544".to_string(),
    ]);
    run_icacls(&[
        root.clone(),
        "/inheritance:r".to_string(),
        "/grant".to_string(),
        "*S-1-5-32-544:(OI)(CI)F".to_string(),
        "/grant".to_string(),
        "*S-1-5-18:(OI)(CI)F".to_string(),
    ]);

    let mut no_ace = HomeDir::with_windows_guard(dir.path(), Some(&user_sid)).unwrap();
    let err = no_ace
        .validate_root()
        .expect_err("Admin-owned root without user write Allow ACE must fail");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

    run_icacls(&[
        root.clone(),
        "/grant".to_string(),
        format!("*{user_sid}:(OI)(CI)M"),
    ]);
    let mut allowed = HomeDir::with_windows_guard(dir.path(), Some(&user_sid)).unwrap();
    allowed
        .validate_root()
        .expect("Admin-owned root with explicit user write Allow ACE must pass");

    run_icacls(&[
        root,
        "/deny".to_string(),
        format!("*{user_sid}:(OI)(CI)(WD,AD)"),
    ]);
    let mut denied = HomeDir::with_windows_guard(dir.path(), Some(&user_sid)).unwrap();
    let err = denied
        .validate_root()
        .expect_err("Admin-owned root with user write Deny ACE must fail");
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
}
