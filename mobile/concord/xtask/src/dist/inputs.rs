//! What a host watches to know when to run `dist` again. A directory in the list stands for its
//! child names alone, which is how Flutter's hook runner compares one, so every directory in the
//! workspace a source could appear in is listed beside the files. Outside the workspace only
//! files are listed, and a directory there is refused.

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

const ALWAYS: &[&str] = &["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "cmake"];

#[derive(Debug, Default)]
pub struct Inputs {
    pub files: BTreeSet<PathBuf>,
    pub directories: BTreeSet<PathBuf>,
}

/// The paths a cargo dep-info file lists: `output: input input`, a space in a path escaped.
/// Cargo writes them relative only under `build.dep-info-basedir`, and then from a base the file
/// does not name.
pub fn dep_info(text: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for (output, inputs) in text.lines().filter_map(|line| line.split_once(": ")) {
        refuse_relative(Path::new(output))?;
        let mut path = String::new();
        let mut chars = inputs.chars().peekable();
        while let Some(next) = chars.next() {
            match next {
                '\\' if chars.peek() == Some(&' ') => path.extend(chars.next()),
                ' ' => out.push(std::mem::take(&mut path)),
                other => path.push(other),
            }
        }
        out.push(path);
    }
    let paths: Vec<PathBuf> = out
        .into_iter()
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    for path in &paths {
        refuse_relative(path)?;
    }
    Ok(paths)
}

fn refuse_relative(path: &Path) -> Result<(), String> {
    if path.is_absolute() {
        return Ok(());
    }
    Err(format!(
        "dep-info lists the relative path {}: dist does not support `build.dep-info-basedir`; \
         remove that setting",
        path.display()
    ))
}

/// Lists what is outside the build directories. Symbolic links are resolved to decide where a
/// path is, but it is listed by the name the build reached it through, spelled from `workspace`
/// as given: a link pointed elsewhere later is still the same name. A file outside the workspace
/// is listed by that name alone; a directory outside it is refused, since its listing would
/// have to be walked somewhere dist does not own.
pub fn collect(workspace: &Path, build_dirs: &[PathBuf], listed: &[PathBuf]) -> io::Result<Inputs> {
    let mut walk = Walk {
        workspace,
        root: std::fs::canonicalize(workspace)?,
        build_dirs: build_dirs
            .iter()
            .filter_map(|dir| std::fs::canonicalize(dir).ok())
            .collect(),
        walked: BTreeSet::new(),
        descending: Vec::new(),
        inputs: Inputs::default(),
    };
    let always = ALWAYS.iter().map(|path| workspace.join(path));
    for path in listed.iter().cloned().chain(always) {
        match walk.place(&path)? {
            Place::Inside(relative) => {
                walk.add(&relative)?;
                walk.parents(&relative);
            }
            Place::Outside(named) => {
                walk.inputs.files.insert(named);
            }
            Place::Skipped => {}
        }
    }
    Ok(walk.inputs)
}

enum Place {
    Inside(PathBuf),
    Outside(PathBuf),
    Skipped,
}

struct Walk<'a> {
    workspace: &'a Path,
    root: PathBuf,
    build_dirs: Vec<PathBuf>,
    walked: BTreeSet<PathBuf>,
    /// The resolved directories being read, so a link back up stops instead of looping.
    descending: Vec<PathBuf>,
    inputs: Inputs,
}

impl Walk<'_> {
    fn place(&self, path: &Path) -> io::Result<Place> {
        let Ok(real) = std::fs::canonicalize(path) else {
            return Ok(Place::Skipped);
        };
        if self.build_dirs.iter().any(|dir| real.starts_with(dir)) {
            return Ok(Place::Skipped);
        }
        let named = accessed(path)?;
        let Ok(inside) = real.strip_prefix(&self.root) else {
            if real.is_dir() {
                return Err(io::Error::other(format!(
                    "{} is a directory outside the workspace {}, and dist watches none there: \
                     put it in the workspace, or have the build depend on its files instead",
                    path.display(),
                    self.workspace.display()
                )));
            }
            return Ok(Place::Outside(named));
        };
        if inside.components().any(|part| part.as_os_str() == ".git") {
            return Ok(Place::Skipped);
        }
        let name = named
            .strip_prefix(self.workspace)
            .or_else(|_| named.strip_prefix(&self.root))
            .map_err(|_| {
                io::Error::other(format!(
                    "{} reaches the workspace through a name outside it",
                    path.display()
                ))
            })?;
        Ok(Place::Inside(name.to_path_buf()))
    }

    fn add(&mut self, relative: &Path) -> io::Result<()> {
        let spelled = self.workspace.join(relative);
        if !spelled.is_dir() {
            self.inputs.files.insert(spelled);
            return Ok(());
        }
        if !self.walked.insert(relative.to_path_buf()) {
            return Ok(());
        }
        if !relative.as_os_str().is_empty() {
            self.inputs.directories.insert(spelled.clone());
        }
        let real = std::fs::canonicalize(&spelled)?;
        if self.descending.contains(&real) {
            return Ok(());
        }
        self.descending.push(real);
        for entry in std::fs::read_dir(&spelled)? {
            match self.place(&entry?.path())? {
                Place::Inside(child) => self.add(&child)?,
                Place::Outside(named) => {
                    self.inputs.files.insert(named);
                }
                Place::Skipped => {}
            }
        }
        self.descending.pop();
        Ok(())
    }

    /// Up to the workspace, itself left out, with the manifest each level may hold.
    fn parents(&mut self, relative: &Path) {
        let above = relative
            .ancestors()
            .skip(1)
            .filter(|dir| !dir.as_os_str().is_empty());
        for directory in above {
            let directory = self.workspace.join(directory);
            let manifest = directory.join("Cargo.toml");
            if manifest.is_file() {
                self.inputs.files.insert(manifest);
            }
            self.inputs.directories.insert(directory);
        }
    }
}

/// The name the build used: `.` dropped and `..` taking back the component before it, which
/// holds only when that component is not a symbolic link.
fn accessed(path: &Path) -> io::Result<PathBuf> {
    let mut named = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                let link = std::fs::symlink_metadata(&named)
                    .is_ok_and(|found| found.file_type().is_symlink());
                if link || !named.pop() {
                    return Err(io::Error::other(format!(
                        "{}: its `..` follows a symbolic link or leaves the root, so the name \
                         the build used cannot be listed",
                        path.display()
                    )));
                }
            }
            other => named.push(other),
        }
    }
    Ok(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = if cfg!(windows) { "C:\\w\\" } else { "/w/" };

    #[test]
    fn dep_info_keeps_escaped_spaces_and_drive_letters() {
        let found = dep_info(&format!(
            "{ROOT}concord: {ROOT}a.rs {ROOT}with\\ space/b.rs\n\n"
        ))
        .unwrap();
        let expected = [format!("{ROOT}a.rs"), format!("{ROOT}with space/b.rs")];
        assert_eq!(found, expected.map(PathBuf::from));
    }

    #[test]
    fn a_relative_dep_info_path_is_refused() {
        for text in [
            format!("{ROOT}concord: {ROOT}a.rs crates/b.rs\n"),
            format!("concord: {ROOT}a.rs\n"),
        ] {
            let refused = dep_info(&text).unwrap_err();
            assert!(refused.contains("build.dep-info-basedir"), "{refused}");
        }
    }

    #[test]
    fn directories_expand_and_parents_are_listed() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("w");
        for file in [
            "Cargo.toml",
            "Cargo.lock",
            "vendor/ts/Cargo.toml",
            "vendor/ts/tsnet/tsnet.go",
            "vendor/ts/tsnet/sub/deep.go",
            "xtask/src/main.rs",
            "xtask/Cargo.toml",
            "cmake/a.cmake",
            "target/release/build/out/gen.rs",
            "unused/other.rs",
        ] {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        let outside = temp.path().join("registry.rs");
        std::fs::write(&outside, "x").unwrap();
        let listed = [
            root.join("vendor/ts/tsnet"),
            root.join("xtask/src/main.rs"),
            root.join("target/release/build/out/gen.rs"),
            root.join("missing.rs"),
            outside.clone(),
        ];
        let inputs = collect(&root, &[root.join("target")], &listed).unwrap();
        let files = [
            "Cargo.lock",
            "Cargo.toml",
            "cmake/a.cmake",
            "vendor/ts/Cargo.toml",
            "vendor/ts/tsnet/sub/deep.go",
            "vendor/ts/tsnet/tsnet.go",
            "xtask/Cargo.toml",
            "xtask/src/main.rs",
        ];
        let mut files: BTreeSet<PathBuf> = files.map(|file| root.join(file)).into();
        files.insert(outside);
        assert_eq!(inputs.files, files);
        let directories = [
            "cmake",
            "vendor",
            "vendor/ts",
            "vendor/ts/tsnet",
            "vendor/ts/tsnet/sub",
            "xtask",
            "xtask/src",
        ];
        assert_eq!(
            inputs.directories,
            directories.map(|dir| root.join(dir)).into()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            for dir in ["cores", "assets", "crates/engine/src"] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            for (name, text) in [("cores/a", "A"), ("cores/b", "B")] {
                std::fs::write(root.join(name), text).unwrap();
            }
            let core = root.join("core");
            let ca = root.join("assets/ca.crt");
            symlink(root.join("cores/a"), &core).unwrap();
            symlink(root.join("cores/a"), &ca).unwrap();
            symlink(root.join("vendor/ts"), root.join("linked")).unwrap();
            symlink(root.join("vendor/ts"), root.join("vendor/ts/tsnet/sub/up")).unwrap();
            symlink(temp.path().join("registry.rs"), root.join("away.rs")).unwrap();
            symlink(root.join("target/release"), root.join("built")).unwrap();
            let listed = [
                core.clone(),
                root.join("crates/engine/src/../../../assets/ca.crt"),
                root.join("linked/tsnet/tsnet.go"),
                root.join("vendor/ts/tsnet"),
                root.join("away.rs"),
                root.join("built/build/out/gen.rs"),
            ];
            let inputs = collect(&root, &[root.join("target")], &listed).unwrap();
            let reads =
                |file: &&PathBuf, text: &str| std::fs::read_to_string(file).unwrap() == text;
            let named: Vec<&PathBuf> = inputs
                .files
                .iter()
                .filter(|file| reads(file, "A"))
                .collect();
            assert_eq!(named, [&ca, &core]);
            for link in [&ca, &core] {
                std::fs::remove_file(link).unwrap();
                symlink(root.join("cores/b"), link).unwrap();
            }
            assert!(named.iter().all(|file| reads(file, "B")));

            assert!(inputs.files.contains(&root.join("linked/tsnet/tsnet.go")));
            assert!(inputs.directories.contains(&root.join("linked/tsnet")));
            assert!(
                inputs
                    .directories
                    .contains(&root.join("vendor/ts/tsnet/sub/up"))
            );
            assert!(
                inputs
                    .files
                    .contains(&root.join("vendor/ts/tsnet/sub/up/Cargo.toml"))
            );
            assert!(inputs.files.contains(&root.join("away.rs")));
            for gone in ["built", "built/build/out/gen.rs"] {
                let gone = root.join(gone);
                assert!(!inputs.files.contains(&gone) && !inputs.directories.contains(&gone));
            }

            let away = temp.path().join("fork");
            std::fs::create_dir_all(away.join("sub")).unwrap();
            std::fs::write(away.join("sub/fork.go"), "x").unwrap();
            symlink(&away, root.join("vendor/ts/tsnet/sub/fork")).unwrap();
            for (listed, named) in [
                (away.join("sub"), away.join("sub")),
                (
                    root.join("vendor/ts/tsnet"),
                    root.join("vendor/ts/tsnet/sub/fork"),
                ),
            ] {
                let refused = collect(&root, &[], &[listed]).unwrap_err().to_string();
                assert!(
                    refused.starts_with(&format!("{} is a directory outside", named.display())),
                    "{refused}"
                );
                assert!(refused.contains("put it in the workspace"), "{refused}");
            }
            std::fs::remove_file(root.join("vendor/ts/tsnet/sub/fork")).unwrap();

            let through_a_link = [root.join("linked/../ts/tsnet/tsnet.go")];
            let refused = collect(&root, &[], &through_a_link).unwrap_err();
            assert!(refused.to_string().contains("symbolic link"), "{refused}");
        }
    }
}
