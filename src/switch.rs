//! Moving between commits: `checkout` and `reset`.

use std::collections::BTreeSet;
use std::io::Write;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::refs::{check_ref_name, Head};
use crate::repo::Repo;
use crate::status::head_files;
use crate::tree::{self, FileMap};
use crate::worktree;

pub(crate) fn commit_files(repo: &Repo, id: &Id) -> Result<FileMap> {
    tree::flatten(&repo.store, &repo.read_commit(id)?.tree)
}

pub(crate) fn write_entry(repo: &Repo, path: &str, entry: &(tree::Mode, Id)) -> Result<()> {
    let data = repo.store.read_kind(&entry.1, Kind::Blob)?;
    worktree::write_file(repo, path, entry.0, &data)
}

/// Replace the working tree and index with the commit `target`, but only
/// for paths that differ between HEAD and `target`. Refuses (changing
/// nothing) if that would lose local work.
pub(crate) fn switch_tree(repo: &Repo, target: &Id) -> Result<()> {
    let from = head_files(repo)?;
    let to = commit_files(repo, target)?;
    let mut index = repo.load_index()?;
    if index.has_conflicts() {
        return Err(Error::invalid(
            "you have unmerged paths; resolve them or give up with `vault merge --abort`",
        ));
    }
    let paths: BTreeSet<&String> = from.keys().chain(to.keys()).collect();
    let changed: Vec<&String> = paths
        .into_iter()
        .filter(|p| from.get(*p) != to.get(*p))
        .collect();

    let mut conflicts = Vec::new();
    for &p in &changed {
        if index.get(p) != from.get(p) {
            conflicts.push(format!("{p} (staged changes)"));
            continue;
        }
        let on_disk = repo.root.join(p).is_file();
        match from.get(p) {
            Some(entry) if on_disk && worktree::hash_file(repo, p)? != *entry => {
                conflicts.push(format!("{p} (local modifications)"))
            }
            None if on_disk => conflicts.push(format!("{p} (untracked file in the way)")),
            _ => {}
        }
    }
    if !conflicts.is_empty() {
        return Err(Error::invalid(format!(
            "checkout would overwrite local changes:\n\t{}\ncommit, stash or discard them first",
            conflicts.join("\n\t")
        )));
    }

    for &p in &changed {
        if !to.contains_key(p) {
            worktree::remove_file(repo, p)?;
            index.remove(p);
        }
    }
    for &p in &changed {
        if let Some(entry) = to.get(p) {
            write_entry(repo, p, entry)?;
            index.set(p, entry.0, entry.1);
        }
    }
    repo.save_index(&index)
}

pub fn checkout(
    repo: &Repo,
    target: &str,
    create: Option<&str>,
    out: &mut dyn Write,
) -> Result<()> {
    repo.ensure_no_operation()?;
    if let Some(name) = create {
        check_ref_name(name)?;
        let full = format!("refs/heads/{name}");
        if repo.read_ref(&full)?.is_some() {
            return Err(Error::invalid(format!(
                "a branch named {name:?} already exists"
            )));
        }
        if target == "HEAD" && repo.head_commit()?.is_none() {
            repo.set_head_branch(name)?;
        } else {
            let id = repo.resolve(target)?;
            switch_tree(repo, &id)?;
            repo.write_ref(&full, &id)?;
            repo.set_head_branch(name)?;
        }
        writeln!(out, "Switched to a new branch '{name}'")?;
        return Ok(());
    }

    if check_ref_name(target).is_ok() {
        if let Some(id) = repo.read_ref(&format!("refs/heads/{target}"))? {
            if repo.head()? == Head::Branch(target.to_string()) {
                writeln!(out, "Already on '{target}'")?;
                return Ok(());
            }
            switch_tree(repo, &id)?;
            repo.set_head_branch(target)?;
            writeln!(out, "Switched to branch '{target}'")?;
            return Ok(());
        }
    }
    let id = repo.resolve(target)?;
    let commit = repo.read_commit(&id)?;
    switch_tree(repo, &id)?;
    repo.set_head_detached(&id)?;
    writeln!(
        out,
        "Note: switching to '{target}'. You are in 'detached HEAD' state."
    )?;
    writeln!(out, "HEAD is now at {} {}", id.short(8), commit.summary())?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetMode {
    /// Move the branch only.
    Soft,
    /// Move the branch and reset the index.
    Mixed,
    /// Move the branch, reset the index and overwrite tracked files.
    Hard,
}

/// `reset` as the user runs it: not allowed in the middle of a rebase, which
/// owns the branch pointer until it finishes or is aborted.
pub fn reset(repo: &Repo, mode: ResetMode, spec: &str, out: &mut dyn Write) -> Result<()> {
    if repo.operation_in_progress() == Some("rebase") {
        return Err(Error::invalid(
            "a rebase is in progress; finish it or run `vault rebase --abort` first",
        ));
    }
    reset_inner(repo, mode, spec, out)
}

/// The reset itself, for callers (abort, stash) that manage operation state.
pub(crate) fn reset_inner(
    repo: &Repo,
    mode: ResetMode,
    spec: &str,
    out: &mut dyn Write,
) -> Result<()> {
    let id = repo.resolve(spec)?;
    let commit = repo.read_commit(&id)?;
    let to = commit_files(repo, &id)?;
    if mode == ResetMode::Hard {
        let old = repo.load_index()?;
        for path in old.files.keys().filter(|p| !to.contains_key(*p)) {
            worktree::remove_file(repo, path)?;
        }
        for (path, entry) in &to {
            let intact =
                repo.root.join(path).is_file() && worktree::hash_file(repo, path)? == *entry;
            if !intact {
                write_entry(repo, path, entry)?;
            }
        }
    }
    if mode != ResetMode::Soft {
        repo.save_index(&crate::index::Index::from_files(to))?;
    }
    repo.advance_head(&id)?;
    // Moving the branch ends any half-finished merge, cherry-pick or revert;
    // otherwise the next commit would silently pick up the stale state.
    if mode != ResetMode::Soft {
        repo.clear_state(crate::opstate::SQUASH_MSG)?;
        for marker in [
            crate::opstate::MERGE_HEAD,
            crate::opstate::CHERRY_PICK_HEAD,
            crate::opstate::REVERT_HEAD,
        ] {
            if repo.state_exists(marker) {
                repo.clear_state(marker)?;
                repo.clear_state(crate::opstate::MERGE_MSG)?;
            }
        }
    }
    if mode == ResetMode::Hard {
        writeln!(out, "HEAD is now at {} {}", id.short(8), commit.summary())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches;
    use crate::stage::{self, CommitOptions};
    use crate::status;
    use crate::testutil::{capture, put, read, repo};

    fn commit(r: &Repo, msg: &str) -> Id {
        stage::add(r, &r.root, &[".".to_string()]).unwrap();
        let opts = CommitOptions {
            message: msg.into(),
            all: false,
            allow_empty: false,
            time: Some(1),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap()
    }

    fn co(r: &Repo, target: &str) -> Result<String> {
        let mut buf = Vec::new();
        checkout(r, target, None, &mut buf)?;
        Ok(String::from_utf8(buf).unwrap())
    }

    /// main: a.txt=1 -> a.txt=2,b.txt ; feature: branched from first commit, adds c.txt
    fn two_branches(name: &str) -> Repo {
        let r = repo(name);
        put(&r, "a.txt", "1");
        commit(&r, "one");
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        put(&r, "a.txt", "2");
        put(&r, "dir/b.txt", "b");
        commit(&r, "two");
        r
    }

    #[test]
    fn switching_branches_updates_files_and_index() {
        let r = two_branches("switch-branches");
        assert_eq!(co(&r, "feature").unwrap(), "Switched to branch 'feature'\n");
        assert_eq!(read(&r, "a.txt"), "1");
        assert!(!r.root.join("dir").exists(), "empty directory pruned");
        assert!(status::compute(&r).unwrap().is_clean());
        assert_eq!(co(&r, "main").unwrap(), "Switched to branch 'main'\n");
        assert_eq!(read(&r, "a.txt"), "2");
        assert_eq!(read(&r, "dir/b.txt"), "b");
        assert!(status::compute(&r).unwrap().is_clean());
        assert_eq!(co(&r, "main").unwrap(), "Already on 'main'\n");
    }

    #[test]
    fn detached_checkout_by_revision() {
        let r = two_branches("switch-detached");
        let out = co(&r, "HEAD~1").unwrap();
        assert!(
            out.contains("detached HEAD") && out.contains("HEAD is now at"),
            "{out}"
        );
        assert_eq!(read(&r, "a.txt"), "1");
        assert!(matches!(r.head().unwrap(), Head::Detached(_)));
        assert!(co(&r, "no-such-thing").is_err());
    }

    #[test]
    fn dirty_files_block_the_switch_but_unrelated_edits_survive() {
        let r = two_branches("switch-dirty");
        put(&r, "a.txt", "locally edited");
        let err = co(&r, "feature").unwrap_err().to_string();
        assert!(err.contains("a.txt (local modifications)"), "{err}");
        assert_eq!(r.head().unwrap(), Head::Branch("main".into()));
        assert_eq!(read(&r, "a.txt"), "locally edited");

        stage::add(&r, &r.root, &["a.txt".to_string()]).unwrap();
        assert!(co(&r, "feature")
            .unwrap_err()
            .to_string()
            .contains("staged changes"));

        // A file that is the same on both branches may be modified freely.
        let r = two_branches("switch-unrelated");
        branches::create_branch(&r, "other", "HEAD").unwrap();
        put(&r, "dir/b.txt", "b modified locally");
        assert!(co(&r, "other").is_ok());
        assert_eq!(read(&r, "dir/b.txt"), "b modified locally");
    }

    #[test]
    fn untracked_file_in_the_way_blocks() {
        let r = two_branches("switch-untracked");
        co(&r, "feature").unwrap();
        put(&r, "dir/b.txt", "my own file");
        let err = co(&r, "main").unwrap_err().to_string();
        assert!(
            err.contains("dir/b.txt (untracked file in the way)"),
            "{err}"
        );
        assert_eq!(read(&r, "dir/b.txt"), "my own file");
    }

    #[test]
    fn checkout_new_branch() {
        let r = two_branches("switch-new");
        let mut buf = Vec::new();
        checkout(&r, "HEAD~1", Some("topic"), &mut buf).unwrap();
        assert_eq!(read(&r, "a.txt"), "1");
        assert_eq!(r.head().unwrap(), Head::Branch("topic".into()));
        assert_eq!(r.resolve("topic").unwrap(), r.resolve("feature").unwrap());
        assert!(checkout(&r, "HEAD", Some("topic"), &mut buf).is_err());
        assert!(checkout(&r, "HEAD", Some("bad name"), &mut buf).is_err());
    }

    #[test]
    fn checkout_new_branch_on_unborn_head() {
        let r = repo("switch-unborn");
        let mut buf = Vec::new();
        checkout(&r, "HEAD", Some("trunk"), &mut buf).unwrap();
        assert_eq!(r.head().unwrap(), Head::Branch("trunk".into()));
        assert!(r.head_commit().unwrap().is_none());
    }

    #[test]
    fn reset_soft_mixed_hard() {
        let r = two_branches("switch-reset");
        let second = r.resolve("HEAD").unwrap();
        let first = r.resolve("HEAD~1").unwrap();

        reset(&r, ResetMode::Soft, "HEAD~1", &mut Vec::new()).unwrap();
        assert_eq!(r.head_commit().unwrap(), Some(first));
        assert_eq!(read(&r, "a.txt"), "2");
        let st = status::compute(&r).unwrap();
        assert_eq!(st.staged.len(), 2, "changes stay staged");

        reset(&r, ResetMode::Mixed, "HEAD", &mut Vec::new()).unwrap();
        let st = status::compute(&r).unwrap();
        assert!(st.staged.is_empty());
        assert_eq!(
            st.unstaged.len(),
            1,
            "a.txt modified, relative to the index"
        );
        assert_eq!(st.untracked, ["dir/"]);

        put(&r, "scratch.txt", "keep me");
        let out = capture(|o| reset(&r, ResetMode::Hard, &second.to_hex(), o));
        assert!(out.starts_with("HEAD is now at "), "{out}");
        assert_eq!(r.head_commit().unwrap(), Some(second));
        assert_eq!(read(&r, "a.txt"), "2");
        assert_eq!(read(&r, "scratch.txt"), "keep me");
        reset(&r, ResetMode::Hard, "HEAD~1", &mut Vec::new()).unwrap();
        assert_eq!(read(&r, "a.txt"), "1");
        assert!(!r.root.join("dir").exists());
        assert_eq!(status::compute(&r).unwrap().untracked, ["scratch.txt"]);
    }

    #[test]
    fn reset_discards_local_modifications_when_hard() {
        let r = two_branches("switch-reset-dirty");
        put(&r, "a.txt", "garbage");
        reset(&r, ResetMode::Hard, "HEAD", &mut Vec::new()).unwrap();
        assert_eq!(read(&r, "a.txt"), "2");
        assert!(status::compute(&r).unwrap().is_clean());
        assert!(reset(&r, ResetMode::Hard, "nonexistent", &mut Vec::new()).is_err());
    }

    #[test]
    fn checkout_refuses_while_paths_are_unmerged() {
        use crate::index::Conflict;
        let r = repo("switch-unmerged");
        put(&r, "f.txt", "x\n");
        let first = commit(&r, "first");
        branches::create_branch(&r, "other", "HEAD").unwrap();
        let mut index = r.load_index().unwrap();
        let entry = index.files["f.txt"];
        index.set_conflict(
            "f.txt",
            Conflict {
                base: Some(entry),
                ours: Some(entry),
                theirs: Some(entry),
            },
        );
        r.save_index(&index).unwrap();
        let err = checkout(&r, "other", None, &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("unmerged paths"), "{err}");
        assert_eq!(r.head_commit().unwrap(), Some(first));
    }

    #[test]
    fn reset_ends_a_pending_merge_so_the_next_commit_is_ordinary() {
        let r = repo("switch-reset-merge");
        put(&r, "f.txt", "x\n");
        let first = commit(&r, "first");
        r.write_state(crate::opstate::MERGE_HEAD, &format!("{first}\n"))
            .unwrap();
        r.write_state(crate::opstate::MERGE_MSG, "Merge branch 'x'\n")
            .unwrap();
        reset(&r, ResetMode::Hard, "HEAD", &mut Vec::new()).unwrap();
        assert!(!r.state_exists(crate::opstate::MERGE_HEAD));
        assert!(!r.state_exists(crate::opstate::MERGE_MSG));
        // A soft reset leaves the merge alone: it only moves the branch.
        r.write_state(crate::opstate::MERGE_HEAD, &format!("{first}\n"))
            .unwrap();
        reset(&r, ResetMode::Soft, "HEAD", &mut Vec::new()).unwrap();
        assert!(r.state_exists(crate::opstate::MERGE_HEAD));
    }

    #[test]
    fn checkout_and_reset_respect_operations_in_progress() {
        let r = repo("switch-operations");
        put(&r, "f.txt", "x\n");
        let first = commit(&r, "first");
        branches::create_branch(&r, "other", "HEAD").unwrap();
        r.write_state(crate::opstate::CHERRY_PICK_HEAD, &format!("{first}\n"))
            .unwrap();
        let err = checkout(&r, "other", None, &mut Vec::new()).unwrap_err();
        assert!(
            err.to_string().contains("cherry-pick is in progress"),
            "{err}"
        );
        r.clear_state(crate::opstate::CHERRY_PICK_HEAD).unwrap();

        std::fs::create_dir(r.dir.join(crate::opstate::REBASE_DIR)).unwrap();
        let err = reset(&r, ResetMode::Hard, "HEAD", &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("rebase --abort"), "{err}");
        // The internal variant used by abort is not blocked.
        reset_inner(&r, ResetMode::Hard, "HEAD", &mut Vec::new()).unwrap();
    }
}
