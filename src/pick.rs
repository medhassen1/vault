//! `cherry-pick` and `revert`: replay (or undo) a single commit.
//!
//! Both are a three-way merge between HEAD and the commit's change; they
//! differ only in which side plays "base" and which plays "theirs".

use std::io::Write;

use crate::apply;
use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::merge3::Labels;
use crate::opstate::{CHERRY_PICK_HEAD, MERGE_MSG, REVERT_HEAD};
use crate::refs::Head;
use crate::repo::Repo;
use crate::status::head_files;
use crate::tree::{self, FileMap};
use crate::treemerge::merge_trees;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    CherryPick,
    Revert,
}

impl Kind {
    fn marker(self) -> &'static str {
        match self {
            Kind::CherryPick => CHERRY_PICK_HEAD,
            Kind::Revert => REVERT_HEAD,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::CherryPick => "cherry-pick",
            Kind::Revert => "revert",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PickOptions {
    /// Apply the change to the index and working tree without committing.
    pub no_commit: bool,
    pub time: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PickResult {
    Committed(Id),
    /// Changes were staged but not committed (`--no-commit`).
    Staged,
    /// The change was already present, so there is nothing to commit.
    Empty,
    /// The pick stopped on these conflicted paths.
    Conflicted(Vec<String>),
}

fn files_of(repo: &Repo, c: &Commit) -> Result<FileMap> {
    tree::flatten(&repo.store, &c.tree)
}

/// Write a commit from the current index on top of HEAD, move the branch and
/// print the usual `[branch id] summary` line.
pub(crate) fn commit_index(
    repo: &Repo,
    author: String,
    message: String,
    time: Option<i64>,
    out: &mut dyn Write,
) -> Result<Id> {
    let index = repo.load_index()?;
    let commit = Commit {
        tree: tree::build(&repo.store, &index.files)?,
        parents: repo.head_commit()?.into_iter().collect(),
        author,
        time: time.unwrap_or_else(|| repo.now()),
        message,
    };
    let id = commit.write(&repo.store)?;
    repo.advance_head(&id)?;
    let label = match repo.head()? {
        Head::Branch(b) => b,
        Head::Detached(_) => "detached HEAD".to_string(),
    };
    writeln!(out, "[{label} {}] {}", id.short(8), commit.summary())?;
    Ok(id)
}

fn revert_message(c: &Commit, id: &Id) -> String {
    format!("Revert \"{}\"\n\nThis reverts commit {id}.\n", c.summary())
}

/// For `A..B`, the non-merge commits reachable from B but not A, oldest
/// first. Anything that is not a range yields `None`.
pub fn expand_range(repo: &Repo, spec: &str) -> Result<Option<Vec<Id>>> {
    if repo.resolve(spec).is_ok() {
        return Ok(None);
    }
    let Some((from, to)) = spec.split_once("..") else {
        return Ok(None);
    };
    let from = repo.resolve(if from.is_empty() { "HEAD" } else { from })?;
    let to = repo.resolve(if to.is_empty() { "HEAD" } else { to })?;
    let mut ids = Vec::new();
    for id in crate::rebase::commits_to_replay(repo, &to, &from)? {
        if repo.read_commit(&id)?.parents.len() < 2 {
            ids.push(id);
        }
    }
    Ok(Some(ids))
}

/// Replay or undo `spec` on top of HEAD.
pub fn pick(
    repo: &Repo,
    kind: Kind,
    spec: &str,
    opts: &PickOptions,
    out: &mut dyn Write,
) -> Result<PickResult> {
    repo.ensure_no_operation()?;
    if repo.head_commit()?.is_none() {
        return Err(Error::invalid(format!(
            "cannot {}: the current branch has no commits yet",
            kind.name()
        )));
    }
    let (id, picked) = repo.resolve_commit(spec)?;
    apply::ensure_clean_tracked(repo)?;
    pick_commit(repo, kind, &id, &picked, opts, out)
}

/// The shared core, also used by rebase (which has done its own checks).
pub(crate) fn pick_commit(
    repo: &Repo,
    kind: Kind,
    id: &Id,
    picked: &Commit,
    opts: &PickOptions,
    out: &mut dyn Write,
) -> Result<PickResult> {
    if picked.parents.len() > 1 {
        return Err(Error::invalid(format!(
            "commit {} is a merge; {} of merges is not supported",
            id.short(8),
            kind.name()
        )));
    }
    let parent_files = match picked.parents.first() {
        Some(p) => files_of(repo, &repo.read_commit(p)?)?,
        None => FileMap::new(),
    };
    let picked_files = files_of(repo, picked)?;
    let (base, theirs) = match kind {
        Kind::CherryPick => (parent_files, picked_files),
        Kind::Revert => (picked_files, parent_files),
    };
    let theirs_label = format!("{} ({})", id.short(8), picked.summary());
    let labels = Labels {
        ours: "HEAD",
        theirs: &theirs_label,
    };
    let current = head_files(repo)?;
    let outcome = merge_trees(&repo.store, &base, &current, &theirs, &labels)?;
    apply::apply_outcome(repo, &current, &outcome)?;

    let message = match kind {
        Kind::CherryPick => picked.message.clone(),
        Kind::Revert => revert_message(picked, id),
    };
    if !outcome.conflicts.is_empty() {
        repo.write_state(kind.marker(), &format!("{id}\n"))?;
        repo.write_state(MERGE_MSG, &message)?;
        apply::report_conflicts(&outcome, out)?;
        writeln!(
            out,
            "{} stopped; fix conflicts, `vault add` them, then run `vault {} --continue`.",
            kind.name(),
            kind.name()
        )?;
        let paths = outcome.conflicts.iter().map(|c| c.path.clone()).collect();
        return Ok(PickResult::Conflicted(paths));
    }
    if opts.no_commit {
        return Ok(PickResult::Staged);
    }
    finish(repo, kind, picked, id, message, opts.time, out)
}

fn finish(
    repo: &Repo,
    kind: Kind,
    picked: &Commit,
    id: &Id,
    message: String,
    time: Option<i64>,
    out: &mut dyn Write,
) -> Result<PickResult> {
    let index = repo.load_index()?;
    let head = head_files(repo)?;
    if index.files == head {
        writeln!(
            out,
            "nothing to commit: the changes of {} are already present",
            id.short(8)
        )?;
        return Ok(PickResult::Empty);
    }
    let author = match kind {
        Kind::CherryPick => picked.author.clone(),
        Kind::Revert => repo.author()?,
    };
    Ok(PickResult::Committed(commit_index(
        repo, author, message, time, out,
    )?))
}

/// Which pick is waiting to be continued, with the commit it concerns.
fn pending(repo: &Repo) -> Result<(Kind, Id)> {
    for kind in [Kind::CherryPick, Kind::Revert] {
        if let Some(id) = repo.read_state_id(kind.marker())? {
            return Ok((kind, id));
        }
    }
    Err(Error::invalid(
        "there is no cherry-pick or revert in progress",
    ))
}

/// `--continue`: commit the resolved pick.
pub fn continue_pick(repo: &Repo, time: Option<i64>, out: &mut dyn Write) -> Result<PickResult> {
    let (kind, id) = pending(repo)?;
    let index = repo.load_index()?;
    if index.has_conflicts() {
        let paths: Vec<&str> = index.conflicts.keys().map(String::as_str).collect();
        return Err(Error::invalid(format!(
            "unresolved conflicts in:\n\t{}\nresolve them and `vault add` each path first",
            paths.join("\n\t")
        )));
    }
    let picked = repo.read_commit(&id)?;
    let message = repo.read_state(MERGE_MSG)?.unwrap_or_default();
    let result = finish(repo, kind, &picked, &id, message, time, out)?;
    repo.clear_state(kind.marker())?;
    repo.clear_state(MERGE_MSG)?;
    Ok(result)
}

/// `--abort`: forget the pick and restore the pre-pick state.
pub fn abort_pick(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    let (kind, _) = pending(repo)?;
    crate::merge::restore_head(repo, out)?;
    repo.clear_state(kind.marker())?;
    repo.clear_state(MERGE_MSG)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches;
    use crate::stage::{self, CommitOptions};
    use crate::status;
    use crate::switch;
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

    fn at(time: i64) -> PickOptions {
        PickOptions {
            no_commit: false,
            time: Some(time),
        }
    }

    /// main: base -> edit a; topic: base -> feature (touches b.txt and a.txt line 1).
    fn setup(name: &str) -> (Repo, Id) {
        let r = repo(name);
        commit_files(&r, &[("a.txt", "1\n2\n3\n"), ("b.txt", "b\n")], "base", 100);
        branches::create_branch(&r, "topic", "HEAD").unwrap();
        switch::checkout(&r, "topic", None, &mut Vec::new()).unwrap();
        let feature = commit_files(&r, &[("b.txt", "b\nmore b\n")], "feature: extend b", 200);
        switch::checkout(&r, "main", None, &mut Vec::new()).unwrap();
        commit_files(&r, &[("a.txt", "ONE\n2\n3\n")], "main: edit a", 250);
        (r, feature)
    }

    #[test]
    fn cherry_pick_replays_the_change_and_keeps_the_author() {
        let (r, feature) = setup("pick-clean");
        let id = match pick(&r, Kind::CherryPick, "topic", &at(300), &mut Vec::new()).unwrap() {
            PickResult::Committed(id) => id,
            other => panic!("{other:?}"),
        };
        let picked = r.read_commit(&id).unwrap();
        let original = r.read_commit(&feature).unwrap();
        assert_eq!(picked.message, original.message);
        assert_eq!(picked.author, original.author);
        assert_eq!(picked.parents.len(), 1);
        assert_eq!(read(&r, "b.txt"), "b\nmore b\n");
        assert_eq!(read(&r, "a.txt"), "ONE\n2\n3\n");
        assert!(status::compute(&r).unwrap().is_clean());
    }

    #[test]
    fn revert_undoes_a_commit_with_a_standard_message() {
        let (r, _) = setup("pick-revert");
        let id = match pick(&r, Kind::Revert, "HEAD", &at(300), &mut Vec::new()).unwrap() {
            PickResult::Committed(id) => id,
            other => panic!("{other:?}"),
        };
        assert_eq!(read(&r, "a.txt"), "1\n2\n3\n");
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.summary(), "Revert \"main: edit a\"");
        assert!(c.message.contains("This reverts commit "));
    }

    #[test]
    fn no_commit_stages_without_committing() {
        let (r, _) = setup("pick-nocommit");
        let before = r.head_commit().unwrap();
        let opts = PickOptions {
            no_commit: true,
            time: None,
        };
        let res = pick(&r, Kind::CherryPick, "topic", &opts, &mut Vec::new()).unwrap();
        assert_eq!(res, PickResult::Staged);
        assert_eq!(r.head_commit().unwrap(), before);
        let st = status::compute(&r).unwrap();
        assert_eq!(st.staged.len(), 1);
    }

    #[test]
    fn picking_an_already_applied_change_is_empty() {
        let (r, _) = setup("pick-empty");
        pick(&r, Kind::CherryPick, "topic", &at(300), &mut Vec::new()).unwrap();
        let mut out = Vec::new();
        let res = pick(&r, Kind::CherryPick, "topic", &at(310), &mut out).unwrap();
        assert_eq!(res, PickResult::Empty);
        assert!(String::from_utf8(out).unwrap().contains("already present"));
    }

    fn conflicting(name: &str) -> Repo {
        let r = repo(name);
        commit_files(&r, &[("f.txt", "1\n2\n3\n")], "base", 100);
        branches::create_branch(&r, "topic", "HEAD").unwrap();
        switch::checkout(&r, "topic", None, &mut Vec::new()).unwrap();
        commit_files(&r, &[("f.txt", "1\nTOPIC\n3\n")], "topic edit", 200);
        switch::checkout(&r, "main", None, &mut Vec::new()).unwrap();
        commit_files(&r, &[("f.txt", "1\nMAIN\n3\n")], "main edit", 250);
        r
    }

    #[test]
    fn conflicting_pick_stops_and_can_be_continued() {
        let r = conflicting("pick-conflict");
        let mut out = Vec::new();
        let res = pick(&r, Kind::CherryPick, "topic", &at(300), &mut out).unwrap();
        assert_eq!(res, PickResult::Conflicted(vec!["f.txt".into()]));
        assert!(r.state_exists(CHERRY_PICK_HEAD));
        assert!(read(&r, "f.txt").contains("<<<<<<< HEAD"));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("cherry-pick --continue"), "{text}");
        assert!(continue_pick(&r, Some(310), &mut Vec::new()).is_err());

        put(&r, "f.txt", "1\nBOTH\n3\n");
        stage::add(&r, &r.root, &["f.txt".to_string()]).unwrap();
        let res = continue_pick(&r, Some(320), &mut Vec::new()).unwrap();
        let PickResult::Committed(id) = res else {
            panic!("{res:?}")
        };
        assert_eq!(r.read_commit(&id).unwrap().summary(), "topic edit");
        assert!(!r.state_exists(CHERRY_PICK_HEAD) && !r.state_exists(MERGE_MSG));
    }

    #[test]
    fn conflicting_revert_can_be_aborted() {
        let r = conflicting("pick-abort");
        // Reverting the older topic-side edit onto main conflicts with main's edit.
        commit_files(&r, &[("f.txt", "1\nMAIN2\n3\n")], "main again", 260);
        let first_main = r.resolve("HEAD~1").unwrap();
        let res = pick(
            &r,
            Kind::Revert,
            &first_main.to_hex(),
            &at(300),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(res, PickResult::Conflicted(_)), "{res:?}");
        assert!(r.state_exists(REVERT_HEAD));
        abort_pick(&r, &mut Vec::new()).unwrap();
        assert_eq!(read(&r, "f.txt"), "1\nMAIN2\n3\n");
        assert!(!r.state_exists(REVERT_HEAD));
        assert!(abort_pick(&r, &mut Vec::new()).is_err());
    }

    #[test]
    fn merge_commits_cannot_be_picked() {
        let (r, _) = setup("pick-merge");
        crate::merge::merge(
            &r,
            "topic",
            &crate::merge::MergeOptions::default(),
            &mut Vec::new(),
        )
        .unwrap();
        let err = pick(&r, Kind::CherryPick, "HEAD", &at(400), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("is a merge"), "{err}");
    }

    #[test]
    fn ranges_expand_to_non_merge_commits_oldest_first() {
        let r = repo("pick-range");
        commit_files(&r, &[("a.txt", "1\n")], "one", 100);
        commit_files(&r, &[("a.txt", "2\n")], "two", 110);
        commit_files(&r, &[("a.txt", "3\n")], "three", 120);
        let ids = expand_range(&r, "HEAD~2..HEAD").unwrap().unwrap();
        let names: Vec<String> = ids
            .iter()
            .map(|i| r.read_commit(i).unwrap().summary().to_string())
            .collect();
        assert_eq!(names, ["two", "three"]);
        assert_eq!(expand_range(&r, "HEAD").unwrap(), None);
        assert_eq!(expand_range(&r, "plain-text").unwrap(), None);
        assert!(expand_range(&r, "HEAD..nope").is_err());
        assert!(expand_range(&r, "HEAD..HEAD").unwrap().unwrap().is_empty());
    }

    #[test]
    fn a_dirty_tree_blocks_picking() {
        let (r, _) = setup("pick-dirty");
        put(&r, "a.txt", "local edit\n");
        assert!(pick(&r, Kind::CherryPick, "topic", &at(300), &mut Vec::new()).is_err());
    }
}
