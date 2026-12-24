use std::collections::BTreeSet;
use std::fs;
use std::io::{Error, ErrorKind};
use std::path::Path;

use sha2::{Digest, Sha256};

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Makes `destination` hold `files` from `source`, leaving a file that already has the same
/// bytes alone and removing what is not listed. The Core is hashed from the bytes that are
/// written, and checked before anything is, so a swap between the check and the copy cannot
/// reach `destination`.
pub fn sync_install_dir(
    source: &Path,
    destination: &Path,
    files: &[&str],
    core: &str,
    core_sha256: &str,
) -> Result<(), Error> {
    if core_sha256.is_empty() {
        return Err(Error::other("expected Core SHA256 is empty"));
    }
    let names: BTreeSet<&str> = files.iter().copied().collect();
    let mut contents = Vec::with_capacity(names.len());
    for &name in &names {
        let bytes = fs::read(source.join(name))?;
        if name == core && sha256_hex(&bytes) != core_sha256 {
            return Err(Error::other("Core executable SHA256 mismatch"));
        }
        contents.push((name, bytes));
    }
    fs::create_dir_all(destination)?;
    for (name, bytes) in contents {
        let target = destination.join(name);
        if fs::read(&target).is_ok_and(|held| held == bytes) {
            continue;
        }
        let staged = destination.join(format!("{name}.new"));
        fs::write(&staged, &bytes)?;
        if let Err(error) = fs::rename(&staged, &target) {
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
    }
    for entry in fs::read_dir(destination)? {
        let entry = entry?;
        let listed = entry
            .file_name()
            .to_str()
            .is_some_and(|name| names.contains(name));
        if !listed && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// False when `source` already is `destination`, as when the copy reinstalls itself.
pub fn needs_copy(source: &Path, destination: &Path) -> bool {
    match (fs::canonicalize(source), fs::canonicalize(destination)) {
        (Ok(source), Ok(destination)) => source != destination,
        _ => true,
    }
}

pub fn remove_install_dir(destination: &Path) -> Result<(), Error> {
    match fs::remove_dir_all(destination) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    const HELPER: &str = "Helper.exe";
    const CORE: &str = "Core.exe";
    const LIBRARY: &str = "lib.dll";
    const FILES: [&str; 3] = [HELPER, CORE, LIBRARY];

    struct Dirs(PathBuf);

    impl Dirs {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("helper-copy-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("package")).unwrap();
            let dirs = Dirs(root);
            fs::write(dirs.package().join(HELPER), b"helper v1").unwrap();
            fs::write(dirs.package().join(CORE), b"core v1").unwrap();
            fs::write(dirs.package().join(LIBRARY), b"library v1").unwrap();
            dirs
        }

        fn package(&self) -> PathBuf {
            self.0.join("package")
        }

        fn installed(&self) -> PathBuf {
            self.0.join("installed")
        }
    }

    impl Drop for Dirs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn core_sha256() -> String {
        sha256_hex(b"core v1")
    }

    fn sync(dirs: &Dirs) -> Result<(), Error> {
        sync_install_dir(
            &dirs.package(),
            &dirs.installed(),
            &FILES,
            CORE,
            &core_sha256(),
        )
    }

    fn modified(dirs: &Dirs, name: &str) -> SystemTime {
        fs::metadata(dirs.installed().join(name))
            .unwrap()
            .modified()
            .unwrap()
    }

    fn backdate(dirs: &Dirs, name: &str) -> SystemTime {
        let past = SystemTime::UNIX_EPOCH + Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(dirs.installed().join(name))
            .unwrap()
            .set_modified(past)
            .unwrap();
        past
    }

    #[test]
    fn copies_the_helper_the_core_and_the_library() {
        let dirs = Dirs::new("copies");
        sync(&dirs).unwrap();
        for (name, bytes) in [
            (HELPER, "helper v1"),
            (CORE, "core v1"),
            (LIBRARY, "library v1"),
        ] {
            assert_eq!(
                fs::read_to_string(dirs.installed().join(name)).unwrap(),
                bytes
            );
        }
    }

    #[test]
    fn leaves_an_up_to_date_copy_alone_and_replaces_a_changed_file() {
        let dirs = Dirs::new("up-to-date");
        sync(&dirs).unwrap();
        let past = backdate(&dirs, LIBRARY);
        fs::write(dirs.package().join(HELPER), b"helper v2").unwrap();
        sync(&dirs).unwrap();
        assert_eq!(modified(&dirs, LIBRARY), past);
        assert_eq!(
            fs::read_to_string(dirs.installed().join(HELPER)).unwrap(),
            "helper v2"
        );
    }

    #[test]
    fn writes_nothing_when_the_core_does_not_match() {
        let dirs = Dirs::new("core-mismatch");
        fs::write(dirs.package().join(CORE), b"swapped core").unwrap();
        assert!(sync(&dirs).is_err());
        assert!(!dirs.installed().exists());
    }

    #[test]
    fn refuses_to_copy_without_an_embedded_core_hash() {
        let dirs = Dirs::new("no-hash");
        assert!(sync_install_dir(&dirs.package(), &dirs.installed(), &FILES, CORE, "").is_err());
        assert!(!dirs.installed().exists());
    }

    #[test]
    fn removes_files_that_are_not_listed() {
        let dirs = Dirs::new("stale");
        sync(&dirs).unwrap();
        fs::write(dirs.installed().join("old.dll"), b"old").unwrap();
        sync(&dirs).unwrap();
        assert!(!dirs.installed().join("old.dll").exists());
        assert!(dirs.installed().join(LIBRARY).exists());
    }

    #[test]
    fn copies_from_a_copy_only_when_the_folders_differ() {
        let dirs = Dirs::new("same");
        sync(&dirs).unwrap();
        assert!(needs_copy(&dirs.package(), &dirs.installed()));
        assert!(!needs_copy(&dirs.installed(), &dirs.installed()));
        assert!(needs_copy(&dirs.package(), &dirs.0.join("missing")));
    }

    #[test]
    fn removes_the_copy_and_tolerates_a_missing_one() {
        let dirs = Dirs::new("remove");
        sync(&dirs).unwrap();
        remove_install_dir(&dirs.installed()).unwrap();
        assert!(!dirs.installed().exists());
        remove_install_dir(&dirs.installed()).unwrap();
    }
}
