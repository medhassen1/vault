//! `vault merge`: fast-forwards, true merges, `--abort` and `--continue`.

use std::io::Write;

use crate::apply;
use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::history;
use crate::id::Id;
use crate::merge3::Labels;
use crate::mergebase::merge_bases;
use crate::opstate::{MERGE_HEAD, MERGE_MSG, SQUASH_MSG};
use crate::refs::Head;
use crate::repo::Repo;
use crate::stage::{self, CommitOptions};
use crate::status::head_files;
use crate::switch;
use crate::tree::{self, FileMap};
use crate::treemerge::{merge_trees, Outcome};
use crate::worktree;

#[derive(Clone, Debug, Default)]
pub struct MergeOptions {
    /// Create a merge commit even when a fast-forward is possible.
    pub no_ff: bool,
    /// Refuse to create a merge commit; only fast-forwards are allowed.
    pub ff_only: bool,
    /// Stage the merged result but stop before committing it.
    pub no_commit: bool,
    /// Stage the combined changes without recording a merge: the next
    /// `commit` has one parent and a prepared message.
    pub squash: bool,
    /// Commit message for the merge commit.
    pub message: Option<String>,
    /// Override the commit time (unix seconds).
    pub time: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MergeResult {
    UpToDate,
    FastForward(Id),
    Merged(Id),
    /// Merged cleanly and staged; waiting for `commit` (`--no-commit`).
    Staged,
    /// Changes staged for a single ordinary commit (`--squash`).
    Squashed,
    /// The merge stopped with these conflicted paths.
    Conflicted(Vec<String>),
}

fn files_of(repo: &Repo, id: &Id) -> Result<FileMap> {
    tree::flatten(&repo.store, &repo.read_commit(id)?.tree)
}

/// Merge several common ancestors into one virtual ancestor (the "recursive"
/// strategy). Conflicts inside the virtual merge are committed as-is, markers
/// and all, exactly so that later real merges see a consistent base.
fn virtual_ancestor(repo: &Repo, bases: &[Id]) -> Result<Id> {
    let labels = Labels {
        ours: "ancestor A",
        theirs: "ancestor B",
    };
    let mut acc = bases[0];
    for next in &bases[1..] {
        let base = base_files(repo, &acc, next)?;
        let outcome = merge_trees(
            &repo.store,
            &base,
            &files_of(repo, &acc)?,
            &files_of(repo, next)?,
            &labels,
        )?;
        let mut merged = outcome.merged;
        for c in outcome.conflicts {
            let id = repo.store.write(crate::object::Kind::Blob, &c.worktree.1)?;
            merged.insert(c.path, (c.worktree.0, id));
        }
        let a = repo.read_commit(&acc)?;
        let b = repo.read_commit(next)?;
        let virtual_commit = Commit {
            tree: tree::build(&repo.store, &merged)?,
            parents: vec![acc, *next],
            author: "vault <vault@localhost>".to_string(),
            time: a.time.max(b.time),
            message: "virtual merge base\n".to_string(),
        };
        acc = virtual_commit.write(&repo.store)?;
    }
    Ok(acc)
}

/// The file map to use as the merge base between two commits.
pub fn base_files(repo: &Repo, a: &Id, b: &Id) -> Result<FileMap> {
    let bases = merge_bases(repo, a, b)?;
    match bases.len() {
        0 => Err(Error::invalid("refusing to merge unrelated histories")),
        1 => files_of(repo, &bases[0]),
        _ => files_of(repo, &virtual_ancestor(repo, &bases)?),
    }
}

fn current_label(repo: &Repo) -> Result<String> {
    Ok(match repo.head()? {
        Head::Branch(name) => name,
        Head::Detached(_) => "HEAD".to_string(),
    })
}

fn default_message(repo: &Repo, spec: &str) -> Result<String> {
    let is_branch = repo.read_ref(&format!("refs/heads/{spec}"))?.is_some();
    Ok(if is_branch {
        format!("Merge branch '{spec}'")
    } else {
        format!("Merge commit '{spec}'")
    })
}

/// Merge `spec` into the current branch.
pub fn merge(
    repo: &Repo,
    spec: &str,
    opts: &MergeOptions,
    out: &mut dyn Write,
) -> Result<MergeResult> {
    repo.ensure_no_operation()?;
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::invalid("cannot merge: the current branch has no commits yet"))?;
    let (theirs, _) = repo.resolve_commit(spec)?;
    apply::ensure_clean_tracked(repo)?;

    if history::is_ancestor(repo, &theirs, &head)? {
        writeln!(out, "Already up to date.")?;
        return Ok(MergeResult::UpToDate);
    }
    if !opts.no_ff && !opts.squash && history::is_ancestor(repo, &head, &theirs)? {
        switch::switch_tree(repo, &theirs)?;
        repo.advance_head(&theirs)?;
        writeln!(out, "Updating {}..{}", head.short(8), theirs.short(8))?;
        writeln!(out, "Fast-forward")?;
        return Ok(MergeResult::FastForward(theirs));
    }

    if opts.ff_only {
        return Err(Error::invalid(
            "not possible to fast-forward: the histories have diverged",
        ));
    }
    let base = base_files(repo, &head, &theirs)?;
    let current = head_files(repo)?;
    let labels_ours = current_label(repo)?;
    let labels = Labels {
        ours: &labels_ours,
        theirs: spec,
    };
    let outcome = merge_trees(
        &repo.store,
        &base,
        &current,
        &files_of(repo, &theirs)?,
        &labels,
    )?;
    apply::apply_outcome(repo, &current, &outcome)?;
    for r in &outcome.followed_renames {
        writeln!(
            out,
            "Carried edits across the rename {} -> {}",
            r.from, r.to
        )?;
    }

    if opts.squash {
        let mut text = String::from("Squashed commit of the following:\n");
        for id in crate::rebase::commits_to_replay(repo, &theirs, &head)?
            .iter()
            .rev()
        {
            let c = repo.read_commit(id)?;
            text.push_str(&format!("\ncommit {id}\n    {}\n", c.summary()));
        }
        repo.write_state(SQUASH_MSG, &text)?;
        if outcome.conflicts.is_empty() {
            writeln!(
                out,
                "Squash commit -- not updating HEAD; run `vault commit` to record it."
            )?;
            return Ok(MergeResult::Squashed);
        }
        apply::report_conflicts(&outcome, out)?;
        writeln!(
            out,
            "Automatic squash failed; fix conflicts, `vault add` them and run `vault commit`."
        )?;
        return Ok(MergeResult::Conflicted(conflict_paths(&outcome)));
    }

    let message = match &opts.message {
        Some(m) => m.clone(),
        None => default_message(repo, spec)?,
    };
    repo.write_state(MERGE_HEAD, &format!("{theirs}\n"))?;
    if outcome.conflicts.is_empty() {
        repo.write_state(MERGE_MSG, &format!("{message}\n"))?;
        if opts.no_commit {
            writeln!(
                out,
                "Automatic merge went well; stopped before committing as requested."
            )?;
            return Ok(MergeResult::Staged);
        }
        let id = finish(repo, opts.time, out)?;
        return Ok(MergeResult::Merged(id));
    }
    let paths: Vec<String> = outcome.conflicts.iter().map(|c| c.path.clone()).collect();
    repo.write_state(
        MERGE_MSG,
        &format!("{message}\n\nConflicts:\n\t{}\n", paths.join("\n\t")),
    )?;
    apply::report_conflicts(&outcome, out)?;
    writeln!(
        out,
        "Automatic merge failed; fix conflicts and then commit the result."
    )?;
    Ok(MergeResult::Conflicted(paths))
}

fn finish(repo: &Repo, time: Option<i64>, out: &mut dyn Write) -> Result<Id> {
    let opts = CommitOptions {
        message: String::new(),
        all: false,
        allow_empty: true,
        time,
        amend: false,
    };
    stage::commit(repo, &opts, out)
}

/// `merge --continue`: commit the resolved merge.
pub fn continue_merge(repo: &Repo, time: Option<i64>, out: &mut dyn Write) -> Result<Id> {
    if !repo.state_exists(MERGE_HEAD) {
        return Err(Error::invalid("there is no merge in progress"));
    }
    finish(repo, time, out)
}

/// `merge --abort`: put everything back the way it was before the merge.
pub fn abort(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    if !repo.state_exists(MERGE_HEAD) {
        return Err(Error::invalid("there is no merge to abort"));
    }
    restore_head(repo, out)?;
    repo.clear_state(MERGE_HEAD)?;
    repo.clear_state(MERGE_MSG)?;
    Ok(())
}

/// Hard-reset to HEAD, also removing files that only exist because of a
/// half-applied operation (conflicted or newly staged paths).
pub fn restore_head(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let head_tree = head_files(repo)?;
    let index = repo.load_index()?;
    for path in index.conflicts.keys().chain(index.files.keys()) {
        if !head_tree.contains_key(path) {
            worktree::remove_file(repo, path)?;
        }
    }
    switch::reset_inner(repo, switch::ResetMode::Hard, "HEAD", out)
}

/// Used by tests and by cherry-pick/rebase to describe an outcome briefly.
pub fn conflict_paths(outcome: &Outcome) -> Vec<String> {
    outcome.conflicts.iter().map(|c| c.path.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches;
    use crate::status;
    use crate::testutil::{capture, put, raw_commit, read, repo};

    /// Write files, stage everything and commit at a fixed time.
    fn commit_files(r: &Repo, files: &[(&str, &str)], msg: &str, time: i64) -> Id {
        for (path, text) in files {
            put(r, path, text);
        }
        stage::add(r, &r.root, &[".".to_string()]).unwrap();
        let opts = CommitOptions {
            message: msg.into(),
            all: true,
            allow_empty: false,
            time: Some(time),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap()
    }

    fn go(r: &Repo, target: &str) {
        switch::checkout(r, target, None, &mut Vec::new()).unwrap();
    }

    fn branch(r: &Repo, name: &str) {
        branches::create_branch(r, name, "HEAD").unwrap();
    }

    fn opts(time: i64) -> MergeOptions {
        MergeOptions {
            time: Some(time),
            ..MergeOptions::default()
        }
    }

    /// main has `base`; `topic` branched from it. Returns with main checked out.
    fn fork(name: &str) -> Repo {
        let r = repo(name);
        commit_files(
            &r,
            &[("f.txt", "1\n2\n3\n4\n5\n6\n"), ("keep.txt", "k\n")],
            "base",
            100,
        );
        branch(&r, "topic");
        r
    }

    #[test]
    fn already_up_to_date() {
        let r = fork("merge-uptodate");
        let mut out = Vec::new();
        let res = merge(&r, "topic", &opts(300), &mut out).unwrap();
        assert_eq!(res, MergeResult::UpToDate);
        assert_eq!(String::from_utf8(out).unwrap(), "Already up to date.\n");
    }

    #[test]
    fn fast_forwards_when_head_is_an_ancestor() {
        let r = fork("merge-ff");
        go(&r, "topic");
        let tip = commit_files(&r, &[("new.txt", "n\n")], "topic work", 200);
        go(&r, "main");
        assert!(!r.root.join("new.txt").exists());
        let mut out = Vec::new();
        let res = merge(&r, "topic", &opts(300), &mut out).unwrap();
        assert_eq!(res, MergeResult::FastForward(tip));
        assert_eq!(r.head_commit().unwrap(), Some(tip));
        assert_eq!(read(&r, "new.txt"), "n\n");
        assert!(String::from_utf8(out).unwrap().contains("Fast-forward"));
    }

    #[test]
    fn no_ff_forces_a_merge_commit() {
        let r = fork("merge-noff");
        go(&r, "topic");
        let tip = commit_files(&r, &[("new.txt", "n\n")], "topic work", 200);
        go(&r, "main");
        let base = r.head_commit().unwrap().unwrap();
        let o = MergeOptions {
            no_ff: true,
            ..opts(300)
        };
        let MergeResult::Merged(id) = merge(&r, "topic", &o, &mut Vec::new()).unwrap() else {
            panic!("expected a merge commit");
        };
        assert_eq!(r.read_commit(&id).unwrap().parents, [base, tip]);
    }

    #[test]
    fn ff_only_refuses_diverged_history_but_allows_fast_forwards() {
        let r = fork("merge-ffonly");
        go(&r, "topic");
        commit_files(&r, &[("new.txt", "n\n")], "topic work", 200);
        go(&r, "main");
        let only = MergeOptions {
            ff_only: true,
            ..opts(300)
        };
        let res = merge(&r, "topic", &only, &mut Vec::new()).unwrap();
        assert!(matches!(res, MergeResult::FastForward(_)));
        go(&r, "topic");
        commit_files(&r, &[("more.txt", "m\n")], "diverge topic", 310);
        go(&r, "main");
        commit_files(&r, &[("main.txt", "m\n")], "diverge main", 320);
        let err = merge(&r, "topic", &only, &mut Vec::new()).unwrap_err();
        assert!(
            err.to_string().contains("not possible to fast-forward"),
            "{err}"
        );
        assert!(!r.state_exists(MERGE_HEAD));
    }

    #[test]
    fn no_commit_stages_the_result_and_waits() {
        let r = fork("merge-nocommit");
        go(&r, "topic");
        let theirs = commit_files(&r, &[("t.txt", "t\n")], "topic work", 200);
        go(&r, "main");
        let ours = commit_files(&r, &[("m.txt", "m\n")], "main work", 250);
        let o = MergeOptions {
            no_commit: true,
            ..opts(300)
        };
        let res = merge(&r, "topic", &o, &mut Vec::new()).unwrap();
        assert_eq!(res, MergeResult::Staged);
        assert_eq!(r.head_commit().unwrap(), Some(ours));
        assert!(r.state_exists(MERGE_HEAD));
        assert_eq!(read(&r, "t.txt"), "t\n");
        let st = status::compute(&r).unwrap();
        assert_eq!(st.staged.len(), 1);
        // The user may still adjust the result before concluding.
        put(&r, "t.txt", "t adjusted\n");
        stage::add(&r, &r.root, &["t.txt".to_string()]).unwrap();
        let id = continue_merge(&r, Some(320), &mut Vec::new()).unwrap();
        assert_eq!(r.read_commit(&id).unwrap().parents, [ours, theirs]);
        assert_eq!(read(&r, "t.txt"), "t adjusted\n");
    }

    #[test]
    fn squash_stages_everything_for_one_ordinary_commit() {
        let r = fork("merge-squash");
        go(&r, "topic");
        commit_files(&r, &[("t1.txt", "one\n")], "topic first", 200);
        commit_files(&r, &[("t2.txt", "two\n")], "topic second", 210);
        go(&r, "main");
        let ours = commit_files(&r, &[("m.txt", "m\n")], "main work", 250);
        let o = MergeOptions {
            squash: true,
            ..opts(300)
        };
        let res = merge(&r, "topic", &o, &mut Vec::new()).unwrap();
        assert_eq!(res, MergeResult::Squashed);
        assert_eq!(r.head_commit().unwrap(), Some(ours));
        assert!(
            !r.state_exists(MERGE_HEAD),
            "a squash records no second parent"
        );
        assert_eq!(status::compute(&r).unwrap().staged.len(), 2);

        let opts = CommitOptions {
            message: String::new(),
            all: false,
            allow_empty: false,
            time: Some(320),
            amend: false,
        };
        let id = stage::commit(&r, &opts, &mut Vec::new()).unwrap();
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents, [ours]);
        assert!(
            c.message.starts_with("Squashed commit of the following:"),
            "{}",
            c.message
        );
        assert!(c.message.contains("    topic first") && c.message.contains("    topic second"));
        assert!(!r.state_exists(crate::opstate::SQUASH_MSG));
    }

    #[test]
    fn squashing_a_descendant_does_not_fast_forward() {
        let r = fork("merge-squash-ff");
        go(&r, "topic");
        commit_files(&r, &[("t.txt", "t\n")], "topic work", 200);
        go(&r, "main");
        let before = r.head_commit().unwrap();
        let o = MergeOptions {
            squash: true,
            ..opts(300)
        };
        assert_eq!(
            merge(&r, "topic", &o, &mut Vec::new()).unwrap(),
            MergeResult::Squashed
        );
        assert_eq!(r.head_commit().unwrap(), before);
        assert_eq!(read(&r, "t.txt"), "t\n");
    }

    #[test]
    fn squash_conflicts_are_resolved_with_a_plain_commit_and_reset_cleans_up() {
        let (r, ours, _) = conflicted_repo("merge-squash-conflict");
        let o = MergeOptions {
            squash: true,
            ..opts(300)
        };
        let res = merge(&r, "topic", &o, &mut Vec::new()).unwrap();
        assert_eq!(res, MergeResult::Conflicted(vec!["f.txt".to_string()]));
        assert!(!r.state_exists(MERGE_HEAD));
        assert!(r.state_exists(crate::opstate::SQUASH_MSG));
        switch::reset(&r, switch::ResetMode::Hard, "HEAD", &mut Vec::new()).unwrap();
        assert!(!r.state_exists(crate::opstate::SQUASH_MSG));
        assert_eq!(read(&r, "f.txt"), "1\n2\nOURS\n4\n5\n6\n");
        assert_eq!(r.head_commit().unwrap(), Some(ours));
    }

    #[test]
    fn custom_messages_and_non_branch_names_shape_the_merge_message() {
        let r = fork("merge-messages");
        go(&r, "topic");
        commit_files(&r, &[("t.txt", "t\n")], "topic work", 200);
        r.write_ref("refs/tags/v1", &r.head_commit().unwrap().unwrap())
            .unwrap();
        go(&r, "main");
        commit_files(&r, &[("m.txt", "m\n")], "main work", 250);
        let MergeResult::Merged(id) = merge(&r, "v1", &opts(300), &mut Vec::new()).unwrap() else {
            panic!("expected a merge commit");
        };
        assert_eq!(r.read_commit(&id).unwrap().summary(), "Merge commit 'v1'");

        go(&r, "topic");
        commit_files(&r, &[("t2.txt", "t2\n")], "more topic", 310);
        go(&r, "main");
        let custom = MergeOptions {
            message: Some("Bring in the second batch".into()),
            ..opts(320)
        };
        let MergeResult::Merged(id) = merge(&r, "topic", &custom, &mut Vec::new()).unwrap() else {
            panic!("expected a merge commit");
        };
        assert_eq!(
            r.read_commit(&id).unwrap().summary(),
            "Bring in the second batch"
        );
    }

    #[test]
    fn merging_into_a_detached_head_labels_conflicts_with_head() {
        let (r, ours, _) = conflicted_repo("merge-detached");
        r.set_head_detached(&ours).unwrap();
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        assert!(
            read(&r, "f.txt").contains("<<<<<<< HEAD\n"),
            "{}",
            read(&r, "f.txt")
        );
    }

    #[test]
    fn independent_changes_make_a_clean_merge_commit() {
        let r = fork("merge-clean");
        go(&r, "topic");
        let theirs = commit_files(&r, &[("f.txt", "1\n2\n3\n4\n5\nSIX\n")], "edit six", 200);
        go(&r, "main");
        let ours = commit_files(&r, &[("f.txt", "ONE\n2\n3\n4\n5\n6\n")], "edit one", 250);
        let mut out = Vec::new();
        let MergeResult::Merged(id) = merge(&r, "topic", &opts(300), &mut out).unwrap() else {
            panic!("expected a clean merge");
        };
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents, [ours, theirs]);
        assert_eq!(c.summary(), "Merge branch 'topic'");
        assert_eq!(read(&r, "f.txt"), "ONE\n2\n3\n4\n5\nSIX\n");
        assert!(status::compute(&r).unwrap().is_clean());
        assert!(!r.state_exists(MERGE_HEAD));
    }

    #[test]
    fn additions_and_deletions_on_both_sides_merge() {
        let r = fork("merge-files");
        go(&r, "topic");
        std::fs::remove_file(r.root.join("keep.txt")).unwrap();
        commit_files(&r, &[("theirs.txt", "t\n")], "theirs", 200);
        go(&r, "main");
        commit_files(&r, &[("ours.txt", "o\n")], "ours", 250);
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        assert!(!r.root.join("keep.txt").exists());
        assert_eq!(read(&r, "theirs.txt"), "t\n");
        assert_eq!(read(&r, "ours.txt"), "o\n");
    }

    fn conflicted_repo(name: &str) -> (Repo, Id, Id) {
        let r = fork(name);
        go(&r, "topic");
        let theirs = commit_files(&r, &[("f.txt", "1\n2\nTHEIRS\n4\n5\n6\n")], "theirs", 200);
        go(&r, "main");
        let ours = commit_files(&r, &[("f.txt", "1\n2\nOURS\n4\n5\n6\n")], "ours", 250);
        (r, ours, theirs)
    }

    #[test]
    fn conflicts_stop_the_merge_with_markers_and_stages() {
        let (r, ours, theirs) = conflicted_repo("merge-conflict");
        let mut out = Vec::new();
        let res = merge(&r, "topic", &opts(300), &mut out).unwrap();
        assert_eq!(res, MergeResult::Conflicted(vec!["f.txt".to_string()]));
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("CONFLICT (content): Merge conflict in f.txt"),
            "{text}"
        );
        assert!(text.contains("Automatic merge failed"), "{text}");
        assert_eq!(
            read(&r, "f.txt"),
            "1\n2\n<<<<<<< main\nOURS\n=======\nTHEIRS\n>>>>>>> topic\n4\n5\n6\n"
        );
        let index = r.load_index().unwrap();
        let c = &index.conflicts["f.txt"];
        assert!(c.base.is_some() && c.ours.is_some() && c.theirs.is_some());
        assert_eq!(r.read_state_id(MERGE_HEAD).unwrap(), Some(theirs));
        assert_eq!(r.head_commit().unwrap(), Some(ours));
        let st = capture(|o| status::print_short(&r, o));
        assert_eq!(st, "UU f.txt\n");
    }

    #[test]
    fn resolving_and_continuing_completes_the_merge() {
        let (r, ours, theirs) = conflicted_repo("merge-resolve");
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        // Committing before resolving is refused.
        assert!(continue_merge(&r, Some(310), &mut Vec::new()).is_err());
        put(&r, "f.txt", "1\n2\nBOTH\n4\n5\n6\n");
        stage::add(&r, &r.root, &["f.txt".to_string()]).unwrap();
        let id = continue_merge(&r, Some(320), &mut Vec::new()).unwrap();
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents, [ours, theirs]);
        assert!(c.summary().starts_with("Merge branch 'topic'"));
        assert!(c.message.contains("Conflicts:\n\tf.txt"));
        assert!(!r.state_exists(MERGE_HEAD) && !r.state_exists(MERGE_MSG));
        assert!(status::compute(&r).unwrap().is_clean());
    }

    #[test]
    fn abort_restores_the_pre_merge_state() {
        let (r, ours, _) = conflicted_repo("merge-abort");
        go_dirty_new_file(&r);
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        abort(&r, &mut Vec::new()).unwrap();
        assert_eq!(read(&r, "f.txt"), "1\n2\nOURS\n4\n5\n6\n");
        assert_eq!(r.head_commit().unwrap(), Some(ours));
        assert!(!r.state_exists(MERGE_HEAD));
        assert!(!r.load_index().unwrap().has_conflicts());
        let st = status::compute(&r).unwrap();
        assert!(st.staged.is_empty() && st.unstaged.is_empty() && st.unmerged.is_empty());
        assert!(abort(&r, &mut Vec::new()).is_err());
    }

    fn go_dirty_new_file(r: &Repo) {
        // An untracked file unrelated to the merge must survive an abort.
        put(r, "scratch.txt", "keep me\n");
    }

    #[test]
    fn abort_removes_files_the_merge_brought_in() {
        let r = fork("merge-abort-new");
        go(&r, "topic");
        commit_files(
            &r,
            &[("f.txt", "1\n2\nT\n4\n5\n6\n"), ("added.txt", "a\n")],
            "theirs",
            200,
        );
        go(&r, "main");
        commit_files(&r, &[("f.txt", "1\n2\nO\n4\n5\n6\n")], "ours", 250);
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        assert!(r.root.join("added.txt").exists());
        abort(&r, &mut Vec::new()).unwrap();
        assert!(!r.root.join("added.txt").exists());
    }

    #[test]
    fn a_dirty_tree_blocks_the_merge() {
        let r = fork("merge-dirty");
        go(&r, "topic");
        commit_files(&r, &[("new.txt", "n\n")], "theirs", 200);
        go(&r, "main");
        put(&r, "keep.txt", "edited locally\n");
        let err = merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("keep.txt"), "{err}");
        assert!(!r.state_exists(MERGE_HEAD));
    }

    #[test]
    fn untracked_files_in_the_way_block_the_merge() {
        let r = fork("merge-clobber");
        go(&r, "topic");
        commit_files(&r, &[("new.txt", "from topic\n")], "theirs", 200);
        go(&r, "main");
        commit_files(&r, &[("other.txt", "o\n")], "ours", 250);
        put(&r, "new.txt", "precious local file\n");
        let err = merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap_err();
        assert!(
            err.to_string()
                .contains("untracked files would be overwritten"),
            "{err}"
        );
        assert_eq!(read(&r, "new.txt"), "precious local file\n");
    }

    #[test]
    fn modify_delete_conflict_keeps_the_modified_file() {
        let r = fork("merge-moddel");
        go(&r, "topic");
        std::fs::remove_file(r.root.join("keep.txt")).unwrap();
        commit_files(&r, &[("x.txt", "x\n")], "delete keep", 200);
        go(&r, "main");
        commit_files(&r, &[("keep.txt", "modified\n")], "modify keep", 250);
        let res = merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        assert_eq!(res, MergeResult::Conflicted(vec!["keep.txt".to_string()]));
        assert_eq!(read(&r, "keep.txt"), "modified\n");
        // Resolve by deleting.
        crate::fileops::rm(
            &r,
            &r.root,
            &["keep.txt".to_string()],
            crate::fileops::RmOptions {
                force: true,
                ..Default::default()
            },
            &mut Vec::new(),
        )
        .unwrap();
        continue_merge(&r, Some(400), &mut Vec::new()).unwrap();
        assert!(!r.root.join("keep.txt").exists());
    }

    #[test]
    fn unrelated_histories_are_refused() {
        let r = fork("merge-unrelated");
        let stranger = raw_commit(&r, &[], 1, "stranger");
        r.write_ref("refs/heads/alien", &stranger).unwrap();
        let err = merge(&r, "alien", &opts(300), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("unrelated histories"), "{err}");
    }

    #[test]
    fn a_second_merge_cannot_start_while_one_is_pending() {
        let (r, _, _) = conflicted_repo("merge-twice");
        merge(&r, "topic", &opts(300), &mut Vec::new()).unwrap();
        let err = merge(&r, "topic", &opts(310), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("merge is in progress"), "{err}");
    }

    #[test]
    fn criss_cross_history_merges_through_a_virtual_base() {
        let r = repo("merge-crisscross");
        let lines =
            |a: &str, b: &str, c: &str, d: &str| format!("{a}\n-\n-\n{b}\n-\n-\n{c}\n-\n-\n{d}\n");
        commit_files(&r, &[("f.txt", &lines("a", "b", "c", "d"))], "base", 100);
        branch(&r, "left");
        branch(&r, "right");
        go(&r, "left");
        commit_files(
            &r,
            &[("f.txt", &lines("A", "b", "c", "d"))],
            "left edits a",
            110,
        );
        go(&r, "right");
        commit_files(
            &r,
            &[("f.txt", &lines("a", "b", "C", "d"))],
            "right edits c",
            120,
        );
        // Cross merges: each side merges the other's tip.
        go(&r, "left");
        merge(&r, "right", &opts(130), &mut Vec::new()).unwrap();
        go(&r, "right");
        merge(&r, "left~1", &opts(140), &mut Vec::new()).unwrap();
        // Further independent work on each side.
        commit_files(
            &r,
            &[("f.txt", &lines("A", "B", "C", "d"))],
            "right edits b",
            150,
        );
        go(&r, "left");
        commit_files(
            &r,
            &[("f.txt", &lines("A", "b", "C", "D"))],
            "left edits d",
            160,
        );
        let l = r.resolve("left").unwrap();
        let rt = r.resolve("right").unwrap();
        assert!(
            merge_bases(&r, &l, &rt).unwrap().len() >= 2,
            "need a criss-cross"
        );
        let res = merge(&r, "right", &opts(170), &mut Vec::new()).unwrap();
        assert!(matches!(res, MergeResult::Merged(_)), "{res:?}");
        assert_eq!(read(&r, "f.txt"), lines("A", "B", "C", "D"));
    }
}
