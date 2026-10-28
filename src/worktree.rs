//! Reading and writing the working directory.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};
use crate::id::Id;
use crate::ignore::Ignore;
use crate::object::{self, Kind};
use crate::repo::{Repo, IGNORE_FILE};
use crate::tree::Mode;

pub fn load_ignore(repo: &Repo) -> Ignore {
    Ignore::parse(&fs::read_to_string(repo.root.join(IGNORE_FILE)).unwrap_or_default())
}

pub fn mode_of(meta: &fs::Metadata) -> Mode {
    if meta.permissions().mode() & 0o111 != 0 {
        Mode::Exec
    } else {
        Mode::File
    }
}

pub fn check_path(rel: &str) -> Result<()> {
    if rel.contains('\n') || rel.contains('\0') {
        return Err(Error::invalid(format!("unsupported file name: {rel:?}")));
    }
    Ok(())
}

/// A path the walker passed over, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    pub reason: &'static str,
}

/// All non-ignored regular files below `start` (a repo-relative directory, or
/// empty for the root), as sorted repo-relative paths. Symlinks and files
/// whose names Vault cannot represent are skipped.
pub fn walk(repo: &Repo, ignore: &Ignore, start: &str) -> Result<Vec<String>> {
    Ok(walk_report(repo, ignore, start)?.0)
}

/// As [`walk`], also reporting what was skipped (and why) so callers such
/// as `add` can warn about it.
pub fn walk_report(
    repo: &Repo,
    ignore: &Ignore,
    start: &str,
) -> Result<(Vec<String>, Vec<Skipped>)> {
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    let base = if start.is_empty() {
        repo.root.clone()
    } else {
        repo.root.join(start)
    };
    walk_dir(&base, start, ignore, &mut out, &mut skipped)?;
    out.sort();
    skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok((out, skipped))
}

fn walk_dir(
    dir: &Path,
    rel: &str,
    ignore: &Ignore,
    out: &mut Vec<String>,
    skipped: &mut Vec<Skipped>,
) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(|e| with_path(e, rel))? {
        let entry = entry?;
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(n) => {
                skipped.push(Skipped {
                    path: format!(
                        "{}{}",
                        if rel.is_empty() {
                            String::new()
                        } else {
                            format!("{rel}/")
                        },
                        n.to_string_lossy()
                    ),
                    reason: "the file name is not valid UTF-8",
                });
                continue;
            }
        };
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            if !ignore.is_ignored(&path, false) {
                skipped.push(Skipped {
                    path,
                    reason: "symbolic links are not supported",
                });
            }
        } else if ty.is_dir() {
            if !ignore.is_ignored(&path, true) {
                walk_dir(&entry.path(), &path, ignore, out, skipped)?;
            }
        } else if ty.is_file() && !ignore.is_ignored(&path, false) {
            if check_path(&path).is_err() {
                skipped.push(Skipped {
                    path: path.escape_debug().to_string(),
                    reason: "the file name contains a newline or NUL",
                });
            } else {
                out.push(path);
            }
        }
    }
    Ok(())
}

/// Add the path to an I/O error so the message says which file it was about.
pub fn with_path(e: std::io::Error, rel: &str) -> Error {
    if rel.is_empty() {
        return Error::Io(e);
    }
    Error::Io(std::io::Error::new(e.kind(), format!("{rel}: {e}")))
}

/// Hash a working file as a blob without storing it.
pub fn hash_file(repo: &Repo, rel: &str) -> Result<(Mode, Id)> {
    let path = repo.root.join(rel);
    let meta = fs::metadata(&path).map_err(|e| with_path(e, rel))?;
    let data = fs::read(&path).map_err(|e| with_path(e, rel))?;
    Ok((mode_of(&meta), object::hash(Kind::Blob, &data)))
}

/// Make a user-supplied path (relative to `cwd`) repo-relative, resolving
/// `.` and `..` lexically. `""` means the repository root.
pub fn repo_relative(repo: &Repo, cwd: &Path, arg: &str) -> Result<String> {
    let joined = if Path::new(arg).is_absolute() {
        PathBuf::from(arg)
    } else {
        cwd.join(arg)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in joined.components() {
        match c {
            Component::Prefix(_) | Component::RootDir => parts.clear(),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(n) => parts.push(n.to_string_lossy().into_owned()),
        }
    }
    let abs = PathBuf::from("/").join(parts.join("/"));
    let rel = abs
        .strip_prefix(&repo.root)
        .map_err(|_| Error::invalid(format!("{arg} is outside the repository")))?;
    Ok(rel.to_string_lossy().into_owned())
}

pub fn read_file(repo: &Repo, rel: &str) -> Result<Vec<u8>> {
    fs::read(repo.root.join(rel)).map_err(|e| with_path(e, rel))
}

/// Write a file, creating parent directories and applying the exec bit.
pub fn write_file(repo: &Repo, rel: &str, mode: Mode, data: &[u8]) -> Result<()> {
    let path = repo.root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    if path.is_dir() {
        return Err(Error::invalid(format!(
            "cannot overwrite directory {rel} with a file"
        )));
    }
    fs::write(&path, data)?;
    let bits = if mode == Mode::Exec { 0o755 } else { 0o644 };
    fs::set_permissions(&path, fs::Permissions::from_mode(bits))?;
    Ok(())
}

/// Delete a file and any directories left empty above it.
pub fn remove_file(repo: &Repo, rel: &str) -> Result<()> {
    let path = repo.root.join(rel);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    let mut cur = path.parent().map(Path::to_path_buf);
    while let Some(d) = cur {
        if d == repo.root || fs::remove_dir(&d).is_err() {
            break;
        }
        cur = d.parent().map(Path::to_path_buf);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    fn repo() -> Repo {
        Repo::init(&temp_dir("worktree")).unwrap()
    }

    #[test]
    fn walk_skips_vault_ignored_and_symlinks() {
        let r = repo();
        write_file(&r, "a.txt", Mode::File, b"a").unwrap();
        write_file(&r, "src/main.rs", Mode::File, b"m").unwrap();
        write_file(&r, "target/out.o", Mode::File, b"o").unwrap();
        write_file(&r, "notes.log", Mode::File, b"l").unwrap();
        std::os::unix::fs::symlink("a.txt", r.root.join("link")).unwrap();
        let ig = Ignore::parse("target/\n*.log\n");
        assert_eq!(walk(&r, &ig, "").unwrap(), ["a.txt", "src/main.rs"]);
        assert_eq!(walk(&r, &ig, "src").unwrap(), ["src/main.rs"]);
    }

    #[test]
    fn hashing_matches_blob_hash_and_detects_exec() {
        let r = repo();
        write_file(&r, "run.sh", Mode::Exec, b"#!/bin/sh\n").unwrap();
        write_file(&r, "plain", Mode::File, b"hi").unwrap();
        let (m, id) = hash_file(&r, "run.sh").unwrap();
        assert_eq!(m, Mode::Exec);
        assert_eq!(id, object::hash(Kind::Blob, b"#!/bin/sh\n"));
        assert_eq!(hash_file(&r, "plain").unwrap().0, Mode::File);
    }

    #[test]
    fn relative_path_resolution() {
        let r = repo();
        let cwd = r.root.join("src");
        assert_eq!(repo_relative(&r, &cwd, "main.rs").unwrap(), "src/main.rs");
        assert_eq!(
            repo_relative(&r, &cwd, "../README.md").unwrap(),
            "README.md"
        );
        assert_eq!(repo_relative(&r, &cwd, ".").unwrap(), "src");
        assert_eq!(repo_relative(&r, &r.root, ".").unwrap(), "");
        assert!(repo_relative(&r, &cwd, "../../elsewhere").is_err());
        let abs = r.root.join("x/y").to_string_lossy().into_owned();
        assert_eq!(repo_relative(&r, &cwd, &abs).unwrap(), "x/y");
    }

    #[test]
    fn remove_prunes_empty_directories() {
        let r = repo();
        write_file(&r, "a/b/c.txt", Mode::File, b"c").unwrap();
        write_file(&r, "a/keep.txt", Mode::File, b"k").unwrap();
        remove_file(&r, "a/b/c.txt").unwrap();
        assert!(!r.root.join("a/b").exists());
        assert!(r.root.join("a/keep.txt").exists());
        remove_file(&r, "a/missing").unwrap();
    }

    #[test]
    fn rejects_unrepresentable_names() {
        assert!(check_path("ok name.txt").is_ok());
        assert!(check_path("bad\nname").is_err());
    }
}

#[cfg(test)]
mod walk_report_tests {
    use super::*;
    use crate::testutil::{put, repo};

    #[test]
    fn unrepresentable_files_are_reported_not_fatal() {
        let r = repo("walk-report");
        put(&r, "ok.txt", "x");
        std::os::unix::fs::symlink("ok.txt", r.root.join("link")).unwrap();
        fs::write(r.root.join("bad\nname"), "x").unwrap();
        let ignore = load_ignore(&r);
        let (files, skipped) = walk_report(&r, &ignore, "").unwrap();
        assert_eq!(files, vec!["ok.txt".to_string()]);
        assert_eq!(skipped.len(), 2);
        assert!(skipped
            .iter()
            .any(|s| s.path == "link" && s.reason.contains("symbolic")));
        assert!(skipped
            .iter()
            .any(|s| s.path.contains("bad\\nname") && s.reason.contains("newline")));
        assert_eq!(walk(&r, &ignore, "").unwrap(), files);
    }

    #[test]
    fn errors_name_the_file() {
        let r = repo("walk-errors");
        let err = read_file(&r, "missing.txt").unwrap_err().to_string();
        assert!(err.contains("missing.txt"), "{err}");
        let err = hash_file(&r, "also-missing").unwrap_err().to_string();
        assert!(err.contains("also-missing"), "{err}");
    }
}
