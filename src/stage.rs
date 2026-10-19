//! Staging files and creating commits.

use std::io::Write;
use std::path::Path;

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::index::Index;
use crate::object::Kind;
use crate::repo::Repo;
use crate::status::head_files;
use crate::tree;
use crate::worktree;

fn stage_file(repo: &Repo, index: &mut Index, rel: &str) -> Result<()> {
    worktree::check_path(rel)?;
    let meta = std::fs::metadata(repo.root.join(rel))?;
    let data = worktree::read_file(repo, rel)?;
    let id = repo.store.write(Kind::Blob, &data)?;
    index.set(rel, worktree::mode_of(&meta), id);
    Ok(())
}

/// Stage the given paths (relative to `cwd`). Directories are staged
/// recursively, honouring `.vaultignore`; paths that no longer exist are
/// removed from the index.
pub fn add(repo: &Repo, cwd: &Path, paths: &[String]) -> Result<usize> {
    if paths.is_empty() {
        return Err(Error::invalid("nothing specified; use `vault add <path>` or `vault add .`"));
    }
    let ignore = worktree::load_ignore(repo);
    let mut index = repo.load_index()?;
    let mut touched = 0;
    for arg in paths {
        let rel = worktree::repo_relative(repo, cwd, arg)?;
        let full = if rel.is_empty() { repo.root.clone() } else { repo.root.join(&rel) };
        if full.is_dir() {
            let files = worktree::walk(repo, &ignore, &rel)?;
            let prefix = if rel.is_empty() { String::new() } else { format!("{rel}/") };
            let gone: Vec<String> = index
                .files
                .keys()
                .filter(|k| k.starts_with(&prefix) && !repo.root.join(k).is_file())
                .cloned()
                .collect();
            for k in gone {
                index.remove(&k);
                touched += 1;
            }
            for f in files {
                stage_file(repo, &mut index, &f)?;
                touched += 1;
            }
        } else if full.is_file() {
            if ignore.is_ignored(&rel, false) && index.get(&rel).is_none() {
                return Err(Error::invalid(format!("{rel} is ignored by .vaultignore")));
            }
            stage_file(repo, &mut index, &rel)?;
            touched += 1;
        } else if index.get(&rel).is_some() {
            index.remove(&rel);
            touched += 1;
        } else {
            return Err(Error::not_found(format!("path {arg:?} matched no files")));
        }
    }
    repo.save_index(&index)?;
    Ok(touched)
}

/// Re-stage every tracked file (and drop deleted ones), like `commit -a`.
pub fn refresh_tracked(repo: &Repo, index: &mut Index) -> Result<()> {
    let tracked: Vec<String> = index.files.keys().cloned().collect();
    for path in tracked {
        if repo.root.join(&path).is_file() {
            stage_file(repo, index, &path)?;
        } else {
            index.remove(&path);
        }
    }
    Ok(())
}

pub struct CommitOptions {
    pub message: String,
    pub all: bool,
    pub allow_empty: bool,
}

pub fn commit(repo: &Repo, opts: &CommitOptions, out: &mut dyn Write) -> Result<Id> {
    let message = opts.message.trim_end();
    if message.trim().is_empty() {
        return Err(Error::invalid("aborting commit due to empty commit message"));
    }
    let author = repo.author()?;
    let mut index = repo.load_index()?;
    if opts.all {
        refresh_tracked(repo, &mut index)?;
        repo.save_index(&index)?;
    }
    let tree_id = tree::build(&repo.store, &index.files)?;
    let parent = repo.head_commit()?;
    let unchanged = match parent {
        Some(p) => repo.read_commit(&p)?.tree == tree_id,
        None => index.files.is_empty(),
    };
    if unchanged && !opts.allow_empty {
        return Err(Error::invalid("nothing to commit, working tree clean"));
    }
    let old_files = head_files(repo)?;
    let commit = Commit {
        tree: tree_id,
        parents: parent.into_iter().collect(),
        author,
        time: repo.now(),
        message: format!("{message}\n"),
    };
    let id = commit.write(&repo.store)?;
    repo.advance_head(&id)?;
    let label = match repo.head()? {
        crate::refs::Head::Branch(b) => b,
        crate::refs::Head::Detached(_) => "detached HEAD".to_string(),
    };
    let root = if parent.is_none() { " (root-commit)" } else { "" };
    writeln!(out, "[{label}{root} {}] {}", id.short(8), commit.summary())?;
    let changes = crate::status::compare(&old_files, &index.files).len();
    writeln!(out, " {changes} file{} changed", if changes == 1 { "" } else { "s" })?;
    Ok(id)
}
