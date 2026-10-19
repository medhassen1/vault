//! Comparing HEAD, the index and the working tree.

use std::collections::BTreeSet;
use std::io::Write;

use crate::error::Result;
use crate::refs::Head;
use crate::repo::Repo;
use crate::tree::{self, FileMap};
use crate::worktree;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Added,
    Modified,
    Deleted,
}

impl Change {
    fn label(self) -> &'static str {
        match self {
            Change::Added => "new file:",
            Change::Modified => "modified:",
            Change::Deleted => "deleted:",
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub staged: Vec<(Change, String)>,
    pub unstaged: Vec<(Change, String)>,
    pub untracked: Vec<String>,
}

impl Status {
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

/// The file map of the commit HEAD points at (empty on an unborn branch).
pub fn head_files(repo: &Repo) -> Result<FileMap> {
    match repo.head_commit()? {
        Some(id) => tree::flatten(&repo.store, &repo.read_commit(&id)?.tree),
        None => Ok(FileMap::new()),
    }
}

/// Differences between two file maps, sorted by path.
pub fn compare(old: &FileMap, new: &FileMap) -> Vec<(Change, String)> {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut out = Vec::new();
    for p in paths {
        match (old.get(p), new.get(p)) {
            (None, Some(_)) => out.push((Change::Added, p.clone())),
            (Some(_), None) => out.push((Change::Deleted, p.clone())),
            (Some(a), Some(b)) if a != b => out.push((Change::Modified, p.clone())),
            _ => {}
        }
    }
    out
}

pub fn compute(repo: &Repo) -> Result<Status> {
    let head = head_files(repo)?;
    let index = repo.load_index()?;
    let staged = compare(&head, &index.files);

    let mut unstaged = Vec::new();
    for (path, entry) in &index.files {
        if !repo.root.join(path).is_file() {
            unstaged.push((Change::Deleted, path.clone()));
        } else if worktree::hash_file(repo, path)? != *entry {
            unstaged.push((Change::Modified, path.clone()));
        }
    }

    let ignore = worktree::load_ignore(repo);
    let mut untracked: Vec<String> = Vec::new();
    for path in worktree::walk(repo, &ignore, "")? {
        if index.files.contains_key(&path) {
            continue;
        }
        // Collapse a wholly untracked directory into one `dir/` line.
        let mut shown = path.clone();
        let parts: Vec<&str> = path.split('/').collect();
        for depth in 1..parts.len() {
            let dir = parts[..depth].join("/");
            let prefix = format!("{dir}/");
            if !index.files.keys().any(|k| k.starts_with(&prefix)) {
                shown = prefix;
                break;
            }
        }
        if untracked.last() != Some(&shown) {
            untracked.push(shown);
        }
    }
    Ok(Status { staged, unstaged, untracked })
}

pub fn print(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let st = compute(repo)?;
    match repo.head()? {
        Head::Branch(name) => writeln!(out, "On branch {name}")?,
        Head::Detached(id) => writeln!(out, "HEAD detached at {}", id.short(8))?,
    }
    if repo.head_commit()?.is_none() {
        writeln!(out, "\nNo commits yet")?;
    }
    if !st.staged.is_empty() {
        writeln!(out, "\nChanges to be committed:")?;
        for (c, p) in &st.staged {
            writeln!(out, "\t{:<10} {p}", c.label())?;
        }
    }
    if !st.unstaged.is_empty() {
        writeln!(out, "\nChanges not staged for commit:")?;
        for (c, p) in &st.unstaged {
            writeln!(out, "\t{:<10} {p}", c.label())?;
        }
    }
    if !st.untracked.is_empty() {
        writeln!(out, "\nUntracked files:")?;
        for p in &st.untracked {
            writeln!(out, "\t{p}")?;
        }
    }
    if st.is_clean() {
        writeln!(out, "\nnothing to commit, working tree clean")?;
    }
    Ok(())
}
