//! `rebase`: replay the commits of the current branch on top of another
//! commit, one cherry-pick at a time.
//!
//! Progress lives in `.vault/rebase/`:
//! `head-name` (branch being rebased, or `detached`), `orig-head`, `onto`,
//! `todo` (commits still to replay, oldest first) and `total`.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::apply;
use crate::error::{Error, Result};
use crate::graph;
use crate::history;
use crate::id::Id;
use crate::opstate::{CHERRY_PICK_HEAD, MERGE_MSG, REBASE_DIR};
use crate::pick::{self, Kind, PickOptions, PickResult};
use crate::refs::Head;
use crate::repo::Repo;
use crate::status::head_files;
use crate::switch;

#[derive(Clone, Debug, Default)]
pub struct RebaseOptions {
    pub time: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RebaseResult {
    UpToDate,
    FastForward(Id),
    /// All commits replayed; the branch now points here.
    Done(Id),
    /// Stopped on a conflict while replaying this commit.
    Conflicted(Id, Vec<String>),
}

fn dir(repo: &Repo) -> PathBuf {
    repo.dir.join(REBASE_DIR)
}

fn read_file(repo: &Repo, name: &str) -> Result<String> {
    fs::read_to_string(dir(repo).join(name))
        .map_err(|_| Error::invalid("there is no rebase in progress"))
}

fn write_file(repo: &Repo, name: &str, text: &str) -> Result<()> {
    fs::write(dir(repo).join(name), text)?;
    Ok(())
}

fn read_todo(repo: &Repo) -> Result<Vec<Id>> {
    read_file(repo, "todo")?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Id::from_hex(l.trim()))
        .collect()
}

fn write_todo(repo: &Repo, todo: &[Id]) -> Result<()> {
    let text: String = todo.iter().map(|id| format!("{id}\n")).collect();
    write_file(repo, "todo", &text)
}

/// Commits reachable from `head` but not from `upstream`, oldest first.
pub(crate) fn commits_to_replay(repo: &Repo, head: &Id, upstream: &Id) -> Result<Vec<Id>> {
    let excluded: HashSet<Id> = history::walk(repo, &[*upstream])?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let mut ids: Vec<Id> = graph::topological(repo, &[*head])?
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| !excluded.contains(id))
        .collect();
    ids.reverse();
    Ok(ids)
}

/// `rebase --onto <newbase> <upstream>`: replay the commits that are in HEAD
/// but not in `upstream` on top of `newbase`.
pub fn rebase_onto(
    repo: &Repo,
    newbase: &str,
    upstream: &str,
    opts: &RebaseOptions,
    out: &mut dyn Write,
) -> Result<RebaseResult> {
    repo.ensure_no_operation()?;
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::invalid("cannot rebase: the current branch has no commits yet"))?;
    let (onto, _) = repo.resolve_commit(newbase)?;
    let (exclude, _) = repo.resolve_commit(upstream)?;
    apply::ensure_clean_tracked(repo)?;
    let todo = commits_to_replay(repo, &head, &exclude)?;
    if todo.is_empty() {
        writeln!(
            out,
            "No commits to replay; moving the branch to {}.",
            onto.short(8)
        )?;
        switch::switch_tree(repo, &onto)?;
        repo.advance_head(&onto)?;
        return Ok(RebaseResult::FastForward(onto));
    }
    begin(repo, &head, &onto, &todo, opts, out)
}

/// A short description of a stopped rebase for `status`, if one is running.
pub fn progress_line(repo: &Repo) -> Option<String> {
    let onto = read_file(repo, "onto").ok()?;
    let total: usize = read_file(repo, "total").ok()?.trim().parse().ok()?;
    let left = read_todo(repo).ok()?.len();
    let onto = Id::from_hex(onto.trim()).ok()?;
    Some(format!(
        "You are rebasing onto {}: step {} of {total}.\n  (fix conflicts, then `vault rebase --continue`; \
         or `vault rebase --skip` / `vault rebase --abort`)",
        onto.short(8),
        total - left + 1
    ))
}

/// Start rebasing the current branch onto `spec`.
pub fn rebase(
    repo: &Repo,
    spec: &str,
    opts: &RebaseOptions,
    out: &mut dyn Write,
) -> Result<RebaseResult> {
    repo.ensure_no_operation()?;
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::invalid("cannot rebase: the current branch has no commits yet"))?;
    let (onto, _) = repo.resolve_commit(spec)?;
    apply::ensure_clean_tracked(repo)?;

    if history::is_ancestor(repo, &head, &onto)? {
        if head == onto {
            writeln!(out, "Current branch is up to date.")?;
            return Ok(RebaseResult::UpToDate);
        }
        switch::switch_tree(repo, &onto)?;
        repo.advance_head(&onto)?;
        writeln!(out, "Fast-forwarded to {}", onto.short(8))?;
        return Ok(RebaseResult::FastForward(onto));
    }
    let todo = commits_to_replay(repo, &head, &onto)?;
    let has_merges = {
        let mut any = false;
        for id in &todo {
            any |= repo.read_commit(id)?.parents.len() > 1;
        }
        any
    };
    if history::is_ancestor(repo, &onto, &head)? && !has_merges {
        writeln!(out, "Current branch is up to date.")?;
        return Ok(RebaseResult::UpToDate);
    }

    begin(repo, &head, &onto, &todo, opts, out)
}

/// Record the todo list, move HEAD to `onto` and start replaying.
fn begin(
    repo: &Repo,
    head: &Id,
    onto: &Id,
    todo: &[Id],
    opts: &RebaseOptions,
    out: &mut dyn Write,
) -> Result<RebaseResult> {
    let head_name = match repo.head()? {
        Head::Branch(name) => name,
        Head::Detached(_) => "detached".to_string(),
    };
    fs::create_dir_all(dir(repo))?;
    write_file(repo, "head-name", &head_name)?;
    write_file(repo, "orig-head", &format!("{head}\n"))?;
    write_file(repo, "onto", &format!("{onto}\n"))?;
    write_file(repo, "total", &format!("{}\n", todo.len()))?;
    write_todo(repo, todo)?;

    if let Err(e) = switch::switch_tree(repo, onto) {
        let _ = fs::remove_dir_all(dir(repo));
        return Err(e);
    }
    repo.set_head_detached(onto)?;
    run(repo, opts, out)
}

/// Replay the remaining todo list.
fn run(repo: &Repo, opts: &RebaseOptions, out: &mut dyn Write) -> Result<RebaseResult> {
    let total: usize = read_file(repo, "total")?.trim().parse().unwrap_or(0);
    loop {
        let mut todo = read_todo(repo)?;
        let Some(&id) = todo.first() else {
            return finish(repo, out);
        };
        let commit = repo.read_commit(&id)?;
        let number = total - todo.len() + 1;
        if commit.parents.len() > 1 {
            writeln!(out, "Dropping merge commit {}", id.short(8))?;
            todo.remove(0);
            write_todo(repo, &todo)?;
            continue;
        }
        writeln!(out, "Rebasing ({number}/{total}): {}", commit.summary())?;
        let pick_opts = PickOptions {
            no_commit: false,
            time: opts.time,
        };
        match pick::pick_commit(repo, Kind::CherryPick, &id, &commit, &pick_opts, out)? {
            PickResult::Conflicted(paths) => {
                return Ok(RebaseResult::Conflicted(id, paths));
            }
            PickResult::Committed(_) | PickResult::Empty | PickResult::Staged => {
                todo.remove(0);
                write_todo(repo, &todo)?;
            }
        }
    }
}

/// Move the original branch to the rebased tip and leave rebase mode.
fn finish(repo: &Repo, out: &mut dyn Write) -> Result<RebaseResult> {
    let tip = repo
        .head_commit()?
        .ok_or_else(|| Error::corrupt("rebase finished without a HEAD"))?;
    let name = read_file(repo, "head-name")?;
    let name = name.trim();
    if name != "detached" {
        repo.write_ref(&format!("refs/heads/{name}"), &tip)?;
        repo.set_head_branch(name)?;
        writeln!(out, "Successfully rebased and updated refs/heads/{name}.")?;
    } else {
        writeln!(
            out,
            "Successfully rebased; HEAD is now at {}.",
            tip.short(8)
        )?;
    }
    fs::remove_dir_all(dir(repo))?;
    Ok(RebaseResult::Done(tip))
}

/// Drop the failed commit's markers so the next pick starts clean.
fn clear_pick_state(repo: &Repo) -> Result<()> {
    repo.clear_state(CHERRY_PICK_HEAD)?;
    repo.clear_state(MERGE_MSG)
}

/// `--continue`: commit the resolved conflict and carry on.
pub fn continue_rebase(
    repo: &Repo,
    opts: &RebaseOptions,
    out: &mut dyn Write,
) -> Result<RebaseResult> {
    read_file(repo, "head-name")?;
    let mut todo = read_todo(repo)?;
    if let Some(&id) = todo.first() {
        if let Some(stopped) = repo.read_state_id(CHERRY_PICK_HEAD)? {
            let index = repo.load_index()?;
            if index.has_conflicts() {
                let paths: Vec<&str> = index.conflicts.keys().map(String::as_str).collect();
                return Err(Error::invalid(format!(
                    "unresolved conflicts in:\n\t{}\nresolve them and `vault add` each path first",
                    paths.join("\n\t")
                )));
            }
            let original = repo.read_commit(&stopped)?;
            if index.files == head_files(repo)? {
                writeln!(out, "Dropping {}: it became empty", id.short(8))?;
            } else {
                let message = repo
                    .read_state(MERGE_MSG)?
                    .unwrap_or(original.message.clone());
                pick::commit_index(repo, original.author, message, opts.time, out)?;
            }
            clear_pick_state(repo)?;
            todo.remove(0);
            write_todo(repo, &todo)?;
        }
    }
    run(repo, opts, out)
}

/// `--skip`: throw away the commit that conflicted and carry on.
pub fn skip_rebase(repo: &Repo, opts: &RebaseOptions, out: &mut dyn Write) -> Result<RebaseResult> {
    read_file(repo, "head-name")?;
    let mut todo = read_todo(repo)?;
    if todo.is_empty() {
        return Err(Error::invalid("there is nothing left to skip"));
    }
    crate::merge::restore_head(repo, &mut Vec::new())?;
    clear_pick_state(repo)?;
    todo.remove(0);
    write_todo(repo, &todo)?;
    run(repo, opts, out)
}

/// `--abort`: back to the branch exactly as it was before the rebase.
pub fn abort_rebase(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let orig: Id = Id::from_hex(read_file(repo, "orig-head")?.trim())?;
    let name = read_file(repo, "head-name")?;
    crate::merge::restore_head(repo, &mut Vec::new())?;
    clear_pick_state(repo)?;
    if name.trim() == "detached" {
        repo.set_head_detached(&orig)?;
    } else {
        repo.set_head_branch(name.trim())?;
    }
    switch::reset_inner(
        repo,
        switch::ResetMode::Hard,
        &orig.to_hex(),
        &mut Vec::new(),
    )?;
    fs::remove_dir_all(dir(repo))?;
    writeln!(out, "Rebase aborted; back at {}.", orig.short(8))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches;
    use crate::stage::{self, CommitOptions};
    use crate::status;
    use crate::testutil::{put, read, repo};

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

    fn at(time: i64) -> RebaseOptions {
        RebaseOptions { time: Some(time) }
    }

    /// feature has two commits on top of base; main has one commit on top of base.
    fn diverged(name: &str) -> Repo {
        let r = repo(name);
        commit_files(&r, &[("a.txt", "1\n2\n3\n4\n5\n6\n")], "base", 100);
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        go(&r, "feature");
        commit_files(&r, &[("f1.txt", "feature one\n")], "feature: add f1", 200);
        commit_files(
            &r,
            &[("a.txt", "1\n2\n3\n4\n5\nSIX\n")],
            "feature: edit six",
            210,
        );
        go(&r, "main");
        commit_files(
            &r,
            &[("a.txt", "ONE\n2\n3\n4\n5\n6\n")],
            "main: edit one",
            250,
        );
        go(&r, "feature");
        r
    }

    fn summaries(r: &Repo, n: usize) -> Vec<String> {
        history::walk(r, &[r.head_commit().unwrap().unwrap()])
            .unwrap()
            .into_iter()
            .take(n)
            .map(|(_, c)| c.summary().to_string())
            .collect()
    }

    #[test]
    fn replays_commits_on_top_of_the_new_base_linearly() {
        let r = diverged("rebase-clean");
        let main = r.resolve("main").unwrap();
        let mut out = Vec::new();
        let res = rebase(&r, "main", &at(300), &mut out).unwrap();
        let RebaseResult::Done(tip) = res else {
            panic!("{res:?}")
        };
        assert_eq!(r.head().unwrap(), Head::Branch("feature".into()));
        assert_eq!(r.head_commit().unwrap(), Some(tip));
        assert_eq!(
            summaries(&r, 4),
            [
                "feature: edit six",
                "feature: add f1",
                "main: edit one",
                "base"
            ]
        );
        let chain = history::walk(&r, &[tip]).unwrap();
        assert!(
            chain.iter().all(|(_, c)| c.parents.len() <= 1),
            "history must be linear"
        );
        assert_eq!(chain[2].0, main);
        assert_eq!(read(&r, "a.txt"), "ONE\n2\n3\n4\n5\nSIX\n");
        assert_eq!(read(&r, "f1.txt"), "feature one\n");
        assert!(status::compute(&r).unwrap().is_clean());
        assert!(!r.dir.join(REBASE_DIR).exists());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Rebasing (1/2): feature: add f1"), "{text}");
        assert!(
            text.contains("Successfully rebased and updated refs/heads/feature."),
            "{text}"
        );
    }

    #[test]
    fn behind_branches_fast_forward_and_equal_ones_are_up_to_date() {
        let r = diverged("rebase-ff");
        go(&r, "main");
        branches::create_branch(&r, "old", "HEAD~1").unwrap();
        go(&r, "old");
        let res = rebase(&r, "main", &at(300), &mut Vec::new()).unwrap();
        assert!(matches!(res, RebaseResult::FastForward(_)));
        assert_eq!(r.head_commit().unwrap(), Some(r.resolve("main").unwrap()));
        let res = rebase(&r, "main", &at(310), &mut Vec::new()).unwrap();
        assert_eq!(res, RebaseResult::UpToDate);
    }

    #[test]
    fn a_branch_already_on_top_is_up_to_date() {
        let r = repo("rebase-uptodate");
        commit_files(&r, &[("a.txt", "1\n")], "base", 100);
        commit_files(&r, &[("a.txt", "2\n")], "second", 110);
        let res = rebase(&r, "HEAD~1", &at(300), &mut Vec::new()).unwrap();
        assert_eq!(res, RebaseResult::UpToDate);
    }

    fn conflicting(name: &str) -> Repo {
        let r = repo(name);
        commit_files(&r, &[("f.txt", "1\n2\n3\n")], "base", 100);
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        go(&r, "feature");
        commit_files(&r, &[("f.txt", "1\nFEATURE\n3\n")], "feature edit", 200);
        commit_files(&r, &[("g.txt", "after\n")], "feature adds g", 210);
        go(&r, "main");
        commit_files(&r, &[("f.txt", "1\nMAIN\n3\n")], "main edit", 250);
        go(&r, "feature");
        r
    }

    #[test]
    fn a_conflict_stops_and_continue_finishes_the_rebase() {
        let r = conflicting("rebase-conflict");
        let res = rebase(&r, "main", &at(300), &mut Vec::new()).unwrap();
        let RebaseResult::Conflicted(_, paths) = res else {
            panic!("{res:?}")
        };
        assert_eq!(paths, ["f.txt"]);
        assert_eq!(r.operation_in_progress(), Some("rebase"));
        assert!(r
            .ensure_no_operation()
            .unwrap_err()
            .to_string()
            .contains("rebase --abort"));
        assert!(continue_rebase(&r, &at(310), &mut Vec::new()).is_err());

        put(&r, "f.txt", "1\nRESOLVED\n3\n");
        stage::add(&r, &r.root, &["f.txt".to_string()]).unwrap();
        let res = continue_rebase(&r, &at(320), &mut Vec::new()).unwrap();
        assert!(matches!(res, RebaseResult::Done(_)), "{res:?}");
        assert_eq!(
            summaries(&r, 3),
            ["feature adds g", "feature edit", "main edit"]
        );
        assert_eq!(read(&r, "f.txt"), "1\nRESOLVED\n3\n");
        assert_eq!(read(&r, "g.txt"), "after\n");
        assert_eq!(r.head().unwrap(), Head::Branch("feature".into()));
    }

    #[test]
    fn abort_restores_the_original_branch() {
        let r = conflicting("rebase-abort");
        let orig = r.head_commit().unwrap();
        rebase(&r, "main", &at(300), &mut Vec::new()).unwrap();
        abort_rebase(&r, &mut Vec::new()).unwrap();
        assert_eq!(r.head().unwrap(), Head::Branch("feature".into()));
        assert_eq!(r.head_commit().unwrap(), orig);
        assert_eq!(read(&r, "f.txt"), "1\nFEATURE\n3\n");
        assert!(status::compute(&r).unwrap().is_clean());
        assert!(!r.dir.join(REBASE_DIR).exists());
        assert!(abort_rebase(&r, &mut Vec::new()).is_err());
    }

    #[test]
    fn skip_discards_the_conflicting_commit() {
        let r = conflicting("rebase-skip");
        rebase(&r, "main", &at(300), &mut Vec::new()).unwrap();
        let res = skip_rebase(&r, &at(310), &mut Vec::new()).unwrap();
        assert!(matches!(res, RebaseResult::Done(_)), "{res:?}");
        assert_eq!(summaries(&r, 3), ["feature adds g", "main edit", "base"]);
        assert_eq!(read(&r, "f.txt"), "1\nMAIN\n3\n");
    }

    #[test]
    fn commits_that_are_already_upstream_are_dropped() {
        let r = repo("rebase-dropped");
        commit_files(&r, &[("a.txt", "1\n")], "base", 100);
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        go(&r, "feature");
        commit_files(&r, &[("same.txt", "identical\n")], "feature: add same", 200);
        go(&r, "main");
        commit_files(
            &r,
            &[("same.txt", "identical\n")],
            "main: also adds same",
            250,
        );
        go(&r, "feature");
        let mut out = Vec::new();
        let res = rebase(&r, "main", &at(300), &mut out).unwrap();
        assert!(matches!(res, RebaseResult::Done(_)));
        assert_eq!(summaries(&r, 2), ["main: also adds same", "base"]);
        assert!(String::from_utf8(out).unwrap().contains("already present"));
    }

    #[test]
    fn merge_commits_in_the_range_are_dropped() {
        let r = repo("rebase-merges");
        commit_files(&r, &[("a.txt", "1\n")], "base", 100);
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        branches::create_branch(&r, "side", "HEAD").unwrap();
        go(&r, "side");
        commit_files(&r, &[("side.txt", "s\n")], "side work", 150);
        go(&r, "feature");
        commit_files(&r, &[("f.txt", "f\n")], "feature work", 200);
        crate::merge::merge(
            &r,
            "side",
            &crate::merge::MergeOptions {
                time: Some(210),
                ..Default::default()
            },
            &mut Vec::new(),
        )
        .unwrap();
        go(&r, "main");
        commit_files(&r, &[("m.txt", "m\n")], "main work", 250);
        go(&r, "feature");
        let mut out = Vec::new();
        let res = rebase(&r, "main", &at(300), &mut out).unwrap();
        assert!(matches!(res, RebaseResult::Done(_)), "{res:?}");
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("Dropping merge commit"));
        assert_eq!(read(&r, "f.txt"), "f\n");
        assert_eq!(read(&r, "m.txt"), "m\n");
    }

    #[test]
    fn dirty_trees_and_unborn_branches_are_refused() {
        let r = diverged("rebase-dirty");
        put(&r, "a.txt", "local edit\n");
        assert!(rebase(&r, "main", &at(300), &mut Vec::new()).is_err());
        assert!(!r.dir.join(REBASE_DIR).exists());
        let empty = repo("rebase-unborn");
        assert!(rebase(&empty, "main", &at(300), &mut Vec::new()).is_err());
    }

    #[test]
    fn onto_transplants_a_range_of_commits() {
        // base -> topic1 -> topic2 -> feature1 -> feature2; move the feature
        // commits (but not topic's) onto main.
        let r = repo("rebase-onto");
        commit_files(&r, &[("a.txt", "1\n")], "base", 100);
        branches::create_branch(&r, "topic", "HEAD").unwrap();
        go(&r, "topic");
        commit_files(&r, &[("t1.txt", "t1\n")], "topic one", 110);
        commit_files(&r, &[("t2.txt", "t2\n")], "topic two", 120);
        branches::create_branch(&r, "feature", "HEAD").unwrap();
        go(&r, "feature");
        commit_files(&r, &[("f1.txt", "f1\n")], "feature one", 130);
        commit_files(&r, &[("f2.txt", "f2\n")], "feature two", 140);
        go(&r, "main");
        commit_files(&r, &[("m.txt", "m\n")], "main work", 150);
        go(&r, "feature");

        let res = rebase_onto(&r, "main", "topic", &at(300), &mut Vec::new()).unwrap();
        assert!(matches!(res, RebaseResult::Done(_)), "{res:?}");
        assert_eq!(
            summaries(&r, 4),
            ["feature two", "feature one", "main work", "base"]
        );
        assert!(r.root.join("m.txt").exists() && r.root.join("f2.txt").exists());
        assert!(
            !r.root.join("t1.txt").exists(),
            "topic's commits stay behind"
        );
        assert_eq!(r.head().unwrap(), Head::Branch("feature".into()));
    }

    #[test]
    fn onto_with_nothing_to_replay_moves_the_branch() {
        let r = diverged("rebase-onto-empty");
        let target = r.resolve("main").unwrap();
        let mut out = Vec::new();
        // feature~0 is excluded entirely when upstream is feature itself.
        let res = rebase_onto(&r, "main", "feature", &at(300), &mut out).unwrap();
        assert_eq!(res, RebaseResult::FastForward(target));
        assert_eq!(r.head_commit().unwrap(), Some(target));
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("No commits to replay"));
    }

    #[test]
    fn an_untracked_file_in_the_way_of_a_later_commit_is_never_overwritten() {
        let r = conflicting("rebase-clobber");
        let orig = r.head_commit().unwrap();
        rebase(&r, "main", &at(300), &mut Vec::new()).unwrap();
        // While stopped on the first commit, the user creates a file that the
        // second commit (which adds g.txt) is about to introduce.
        put(&r, "f.txt", "1\nRESOLVED\n3\n");
        put(&r, "g.txt", "precious\n");
        stage::add(&r, &r.root, &["f.txt".to_string()]).unwrap();
        let err = continue_rebase(&r, &at(310), &mut Vec::new()).unwrap_err();
        assert!(
            err.to_string()
                .contains("untracked files would be overwritten"),
            "{err}"
        );
        assert_eq!(read(&r, "g.txt"), "precious\n");
        assert_eq!(r.operation_in_progress(), Some("rebase"));
        abort_rebase(&r, &mut Vec::new()).unwrap();
        assert_eq!(r.head_commit().unwrap(), orig);
        assert_eq!(
            read(&r, "g.txt"),
            "after\n",
            "the tracked file is restored by the abort"
        );
    }
}
