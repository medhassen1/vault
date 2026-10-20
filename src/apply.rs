//! Writing the result of a tree merge into the working tree and index.
//!
//! Shared by merge, cherry-pick, revert, rebase and stash: each of them
//! computes an [`Outcome`] against the current HEAD and applies it here.

use crate::error::{Error, Result};
use crate::object::Kind;
use crate::repo::Repo;
use crate::status;
use crate::tree::FileMap;
use crate::treemerge::{ConflictKind, Outcome};
use crate::worktree;

/// Fail unless the index matches HEAD and no tracked file has local edits.
/// Untracked files are fine (they are checked later, path by path).
pub fn ensure_clean_tracked(repo: &Repo) -> Result<()> {
    let st = status::compute(repo)?;
    if !st.unmerged.is_empty() {
        return Err(Error::invalid(
            "you have unmerged paths; resolve them or give up with `vault merge --abort`",
        ));
    }
    if !st.staged.is_empty() || !st.unstaged.is_empty() {
        let mut paths: Vec<&str> = st
            .staged
            .iter()
            .chain(st.unstaged.iter())
            .map(|(_, p)| p.as_str())
            .collect();
        paths.sort();
        paths.dedup();
        return Err(Error::invalid(format!(
            "local changes would be overwritten:\n\t{}\ncommit or stash them first",
            paths.join("\n\t")
        )));
    }
    Ok(())
}

/// Untracked working-tree files that applying `outcome` would overwrite.
fn clobbered(repo: &Repo, current: &FileMap, outcome: &Outcome) -> Vec<String> {
    let incoming = outcome
        .merged
        .iter()
        .filter(|(p, e)| current.get(*p) != Some(*e))
        .map(|(p, _)| p)
        .chain(outcome.conflicts.iter().map(|c| &c.path));
    let mut hits: Vec<String> = incoming
        .filter(|p| !current.contains_key(*p) && repo.root.join(p).exists())
        .cloned()
        .collect();
    hits.sort();
    hits
}

/// Apply `outcome` on top of `current` (the file map HEAD and the index
/// both hold). Returns the number of paths touched.
pub fn apply_outcome(repo: &Repo, current: &FileMap, outcome: &Outcome) -> Result<usize> {
    let hits = clobbered(repo, current, outcome);
    if !hits.is_empty() {
        return Err(Error::invalid(format!(
            "untracked files would be overwritten:\n\t{}\nmove or remove them first",
            hits.join("\n\t")
        )));
    }
    let mut index = repo.load_index()?;
    let mut touched = 0;
    let conflicted = |p: &str| outcome.conflicts.iter().any(|c| c.path == p);
    for path in current.keys() {
        if !outcome.merged.contains_key(path) && !conflicted(path) {
            worktree::remove_file(repo, path)?;
            index.remove(path);
            touched += 1;
        }
    }
    for (path, entry) in &outcome.merged {
        if current.get(path) == Some(entry) {
            continue;
        }
        let data = repo.store.read_kind(&entry.1, Kind::Blob)?;
        worktree::write_file(repo, path, entry.0, &data)?;
        index.set(path, entry.0, entry.1);
        touched += 1;
    }
    for c in &outcome.conflicts {
        worktree::write_file(repo, &c.path, c.worktree.0, &c.worktree.1)?;
        index.set_conflict(&c.path, c.stages.clone());
        touched += 1;
    }
    repo.save_index(&index)?;
    Ok(touched)
}

/// One `CONFLICT (...)` line per conflicted path, as printed by merge-like commands.
pub fn report_conflicts(outcome: &Outcome, out: &mut dyn std::io::Write) -> Result<()> {
    for c in &outcome.conflicts {
        match c.kind {
            ConflictKind::ModifyDelete => writeln!(
                out,
                "CONFLICT (modify/delete): {} was deleted on one side and modified on the other",
                c.path
            )?,
            kind => writeln!(
                out,
                "CONFLICT ({}): Merge conflict in {}",
                kind.label(),
                c.path
            )?,
        }
    }
    Ok(())
}
