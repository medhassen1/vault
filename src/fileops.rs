//! File-level commands: `rm`, `mv`, `restore` and `clean`.

use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::index::Index;
use crate::object::Kind;
use crate::repo::Repo;
use crate::status;
use crate::worktree;

/// Tracked paths named by `rel`: the file itself, or everything below it.
fn tracked_matches(index: &Index, rel: &str) -> Vec<String> {
    if rel.is_empty() {
        return index.files.keys().cloned().collect();
    }
    let prefix = format!("{rel}/");
    index.files.keys().filter(|k| *k == rel || k.starts_with(&prefix)).cloned().collect()
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RmOptions {
    /// Remove from the index only; keep the file on disk.
    pub cached: bool,
    /// Remove even if the file has local modifications.
    pub force: bool,
    /// Allow removing a directory's contents.
    pub recursive: bool,
}

pub fn rm(repo: &Repo, cwd: &Path, paths: &[String], opts: RmOptions, out: &mut dyn Write) -> Result<usize> {
    if paths.is_empty() {
        return Err(Error::invalid("rm needs at least one path"));
    }
    let mut index = repo.load_index()?;
    let mut doomed: Vec<String> = Vec::new();
    for arg in paths {
        let rel = worktree::repo_relative(repo, cwd, arg)?;
        let matches = tracked_matches(&index, &rel);
        if matches.is_empty() {
            return Err(Error::not_found(format!("tracked path {arg:?}")));
        }
        if (matches.len() > 1 || matches[0] != rel) && !opts.recursive {
            return Err(Error::invalid(format!("{arg:?} is a directory; use -r to remove it")));
        }
        doomed.extend(matches);
    }
    if !opts.force && !opts.cached {
        let dirty: Vec<&String> = doomed
            .iter()
            .filter(|p| {
                repo.root.join(p).is_file()
                    && index.get(p).is_some_and(|e| worktree::hash_file(repo, p).ok().as_ref() != Some(e))
            })
            .collect();
        if !dirty.is_empty() {
            let names: Vec<&str> = dirty.iter().map(|s| s.as_str()).collect();
            return Err(Error::invalid(format!(
                "these files have local modifications (use -f to remove anyway): {}",
                names.join(", ")
            )));
        }
    }
    doomed.sort();
    doomed.dedup();
    for p in &doomed {
        index.remove(p);
        if !opts.cached {
            worktree::remove_file(repo, p)?;
        }
        writeln!(out, "rm '{p}'")?;
    }
    repo.save_index(&index)?;
    Ok(doomed.len())
}

/// Rename a tracked file (or move it into an existing directory).
pub fn mv(repo: &Repo, cwd: &Path, src: &str, dst: &str) -> Result<String> {
    let from = worktree::repo_relative(repo, cwd, src)?;
    let mut to = worktree::repo_relative(repo, cwd, dst)?;
    let mut index = repo.load_index()?;
    let entry = *index
        .get(&from)
        .ok_or_else(|| Error::not_found(format!("tracked file {src:?}")))?;
    if !repo.root.join(&from).is_file() {
        return Err(Error::invalid(format!("{src:?} does not exist on disk")));
    }
    if repo.root.join(&to).is_dir() || to.is_empty() {
        let name = from.rsplit('/').next().unwrap_or(&from);
        to = if to.is_empty() { name.to_string() } else { format!("{to}/{name}") };
    }
    if repo.root.join(&to).exists() || index.get(&to).is_some() {
        return Err(Error::invalid(format!("destination {to:?} already exists")));
    }
    worktree::check_path(&to)?;
    if let Some(parent) = repo.root.join(&to).parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(repo.root.join(&from), repo.root.join(&to))?;
    let mut cur = repo.root.join(&from).parent().map(Path::to_path_buf);
    while let Some(d) = cur {
        if d == repo.root || std::fs::remove_dir(&d).is_err() {
            break;
        }
        cur = d.parent().map(Path::to_path_buf);
    }
    index.remove(&from);
    index.set(&to, entry.0, entry.1);
    repo.save_index(&index)?;
    Ok(to)
}

/// Restore files from the index (working tree) or from HEAD (`staged`).
///
/// Without `staged`, tracked files below each path are rewritten from their
/// staged content. With `staged`, index entries are reset to HEAD's version
/// (or dropped if HEAD lacks the file); the working tree is untouched.
pub fn restore(repo: &Repo, cwd: &Path, paths: &[String], staged: bool) -> Result<usize> {
    if paths.is_empty() {
        return Err(Error::invalid("restore needs at least one path"));
    }
    let mut index = repo.load_index()?;
    let head = status::head_files(repo)?;
    let mut count = 0;
    for arg in paths {
        let rel = worktree::repo_relative(repo, cwd, arg)?;
        if staged {
            let mut names = tracked_matches(&index, &rel);
            let head_index = Index::from_files(head.clone());
            names.extend(tracked_matches(&head_index, &rel));
            names.sort();
            names.dedup();
            if names.is_empty() {
                return Err(Error::not_found(format!("path {arg:?}")));
            }
            for name in names {
                match head.get(&name) {
                    Some(&(mode, id)) => index.set(&name, mode, id),
                    None => {
                        index.remove(&name);
                    }
                }
                count += 1;
            }
        } else {
            let names = tracked_matches(&index, &rel);
            if names.is_empty() {
                return Err(Error::not_found(format!("tracked path {arg:?}")));
            }
            for name in names {
                let (mode, id) = *index.get(&name).expect("matched above");
                let data = repo.store.read_kind(&id, Kind::Blob)?;
                worktree::write_file(repo, &name, mode, &data)?;
                count += 1;
            }
        }
    }
    repo.save_index(&index)?;
    Ok(count)
}

#[cfg(test)]
mod rm_mv_tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{put, read, repo};

    fn setup(name: &str) -> Repo {
        let r = repo(name);
        put(&r, "a.txt", "a");
        put(&r, "dir/b.txt", "b");
        put(&r, "dir/sub/c.txt", "c");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let o = CommitOptions { message: "init".into(), all: false, allow_empty: false, time: Some(1) };
        stage::commit(&r, &o, &mut Vec::new()).unwrap();
        r
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rm_removes_file_and_index_entry() {
        let r = setup("fileops-rm");
        let mut out = Vec::new();
        assert_eq!(rm(&r, &r.root, &args(&["a.txt"]), RmOptions::default(), &mut out).unwrap(), 1);
        assert_eq!(String::from_utf8(out).unwrap(), "rm 'a.txt'\n");
        assert!(!r.root.join("a.txt").exists());
        assert!(r.load_index().unwrap().get("a.txt").is_none());
    }

    #[test]
    fn rm_directory_needs_recursive_and_cached_keeps_file() {
        let r = setup("fileops-rm-dir");
        let mut sink = Vec::new();
        assert!(rm(&r, &r.root, &args(&["dir"]), RmOptions::default(), &mut sink).is_err());
        let o = RmOptions { recursive: true, cached: true, ..Default::default() };
        assert_eq!(rm(&r, &r.root, &args(&["dir"]), o, &mut sink).unwrap(), 2);
        assert!(r.root.join("dir/b.txt").exists(), "--cached keeps the files");
        assert_eq!(r.load_index().unwrap().files.len(), 1);
    }

    #[test]
    fn rm_protects_local_modifications() {
        let r = setup("fileops-rm-dirty");
        put(&r, "a.txt", "edited");
        let mut sink = Vec::new();
        let err = rm(&r, &r.root, &args(&["a.txt"]), RmOptions::default(), &mut sink).unwrap_err();
        assert!(err.to_string().contains("local modifications"), "{err}");
        let force = RmOptions { force: true, ..Default::default() };
        assert!(rm(&r, &r.root, &args(&["a.txt"]), force, &mut sink).is_ok());
        assert!(rm(&r, &r.root, &args(&["nothing"]), force, &mut sink).is_err());
        assert!(rm(&r, &r.root, &[], force, &mut sink).is_err());
    }

    #[test]
    fn mv_renames_and_moves_into_directories() {
        let r = setup("fileops-mv");
        assert_eq!(mv(&r, &r.root, "a.txt", "renamed.txt").unwrap(), "renamed.txt");
        assert_eq!(read(&r, "renamed.txt"), "a");
        assert!(!r.root.join("a.txt").exists());
        assert_eq!(mv(&r, &r.root, "renamed.txt", "dir").unwrap(), "dir/renamed.txt");
        assert_eq!(mv(&r, &r.root, "dir/sub/c.txt", "elsewhere/deep/c.txt").unwrap(), "elsewhere/deep/c.txt");
        assert!(!r.root.join("dir/sub").exists(), "empty source directory pruned");
        let keys: Vec<String> = r.load_index().unwrap().files.keys().cloned().collect();
        assert_eq!(keys, ["dir/b.txt", "dir/renamed.txt", "elsewhere/deep/c.txt"]);
    }

    #[test]
    fn mv_rejects_bad_requests() {
        let r = setup("fileops-mv-bad");
        assert!(mv(&r, &r.root, "missing", "x").is_err());
        assert!(mv(&r, &r.root, "a.txt", "dir/b.txt").is_err(), "destination exists");
        put(&r, "untracked.txt", "u");
        assert!(mv(&r, &r.root, "untracked.txt", "y").is_err());
    }
}

#[cfg(test)]
mod restore_tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{put, read, repo};

    fn setup(name: &str) -> Repo {
        let r = repo(name);
        put(&r, "a.txt", "original");
        put(&r, "dir/b.txt", "bee");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let o = CommitOptions { message: "init".into(), all: false, allow_empty: false, time: Some(1) };
        stage::commit(&r, &o, &mut Vec::new()).unwrap();
        r
    }

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn restore_discards_working_tree_edits() {
        let r = setup("restore-worktree");
        put(&r, "a.txt", "scribble");
        put(&r, "dir/b.txt", "scribble");
        assert_eq!(restore(&r, &r.root, &args(&["a.txt"]), false).unwrap(), 1);
        assert_eq!(read(&r, "a.txt"), "original");
        assert_eq!(read(&r, "dir/b.txt"), "scribble");
        assert_eq!(restore(&r, &r.root, &args(&["dir"]), false).unwrap(), 1);
        assert_eq!(read(&r, "dir/b.txt"), "bee");
        std::fs::remove_file(r.root.join("a.txt")).unwrap();
        restore(&r, &r.root, &args(&["."]), false).unwrap();
        assert_eq!(read(&r, "a.txt"), "original");
        assert!(restore(&r, &r.root, &args(&["nope"]), false).is_err());
    }

    #[test]
    fn restore_staged_resets_the_index_only() {
        let r = setup("restore-staged");
        put(&r, "a.txt", "new content");
        put(&r, "added.txt", "added");
        stage::add(&r, &r.root, &args(&["."])).unwrap();
        restore(&r, &r.root, &args(&["a.txt", "added.txt"]), true).unwrap();
        let st = crate::status::compute(&r).unwrap();
        assert!(st.staged.is_empty(), "{st:?}");
        assert_eq!(st.unstaged.len(), 1);
        assert_eq!(st.untracked, ["added.txt"]);
        assert_eq!(read(&r, "a.txt"), "new content");
        assert!(restore(&r, &r.root, &args(&["ghost"]), true).is_err());
        assert!(restore(&r, &r.root, &[], true).is_err());
    }
}
