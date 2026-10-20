//! `stash`: shelve local changes and bring them back later.
//!
//! A stash entry is an ordinary commit (parent: the HEAD it was taken on,
//! tree: the tracked files as they were in the working tree). The stack of
//! entries lives in `.vault/stash`, newest first, one commit id per line.

use std::io::Write;

use crate::apply;
use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::merge3::Labels;
use crate::refs::Head;
use crate::repo::Repo;
use crate::stage;
use crate::status::head_files;
use crate::switch::{self, ResetMode};
use crate::tree::{self, FileMap};
use crate::treemerge::merge_trees;

const STASH_FILE: &str = "stash";

fn read_stack(repo: &Repo) -> Result<Vec<Id>> {
    match repo.read_state(STASH_FILE)? {
        Some(text) => text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| Id::from_hex(l.trim()))
            .collect(),
        None => Ok(Vec::new()),
    }
}

fn write_stack(repo: &Repo, stack: &[Id]) -> Result<()> {
    if stack.is_empty() {
        return repo.clear_state(STASH_FILE);
    }
    let text: String = stack.iter().map(|id| format!("{id}\n")).collect();
    repo.write_state(STASH_FILE, &text)
}

/// Accepts `stash@{2}`, `{2}` or `2`.
pub fn parse_ref(text: &str) -> Result<usize> {
    let inner = text
        .strip_prefix("stash@")
        .unwrap_or(text)
        .trim_matches(|c| c == '{' || c == '}');
    inner.parse().map_err(|_| {
        Error::invalid(format!(
            "{text:?} is not a stash reference like stash@{{0}}"
        ))
    })
}

fn entry(repo: &Repo, n: usize) -> Result<(Id, Commit)> {
    let stack = read_stack(repo)?;
    let id = *stack.get(n).ok_or_else(|| {
        Error::not_found(format!(
            "stash@{{{n}}} (the stash has {} entries)",
            stack.len()
        ))
    })?;
    Ok((id, repo.read_commit(&id)?))
}

fn branch_label(repo: &Repo) -> Result<String> {
    Ok(match repo.head()? {
        Head::Branch(b) => b,
        Head::Detached(_) => "(no branch)".to_string(),
    })
}

/// Save the local changes and restore a clean tree. Returns `None` when
/// there was nothing to save.
pub fn push(
    repo: &Repo,
    message: Option<&str>,
    time: Option<i64>,
    out: &mut dyn Write,
) -> Result<Option<Id>> {
    let head = repo
        .head_commit()?
        .ok_or_else(|| Error::invalid("cannot stash: the current branch has no commits yet"))?;
    let mut index = repo.load_index()?;
    if index.has_conflicts() {
        return Err(Error::invalid("cannot stash with unresolved conflicts"));
    }
    stage::refresh_tracked(repo, &mut index)?;
    let tree_id = tree::build(&repo.store, &index.files)?;
    let head_commit = repo.read_commit(&head)?;
    if head_commit.tree == tree_id {
        writeln!(out, "No local changes to save")?;
        return Ok(None);
    }
    let branch = branch_label(repo)?;
    let text = match message {
        Some(m) => format!("On {branch}: {m}"),
        None => format!(
            "WIP on {branch}: {} {}",
            head.short(8),
            head_commit.summary()
        ),
    };
    let stash = Commit {
        tree: tree_id,
        parents: vec![head],
        author: repo.author()?,
        time: time.unwrap_or_else(|| repo.now()),
        message: format!("{text}\n"),
    };
    let id = stash.write(&repo.store)?;
    let mut stack = read_stack(repo)?;
    stack.insert(0, id);
    write_stack(repo, &stack)?;
    switch::reset_inner(repo, ResetMode::Hard, "HEAD", &mut Vec::new())?;
    writeln!(out, "Saved working directory and index state {text}")?;
    Ok(Some(id))
}

/// `stash list` lines: `stash@{0}: WIP on main: 1234abcd summary`.
pub fn list(repo: &Repo, out: &mut dyn Write) -> Result<usize> {
    let stack = read_stack(repo)?;
    for (n, id) in stack.iter().enumerate() {
        writeln!(
            out,
            "stash@{{{n}}}: {}",
            repo.read_commit(id)?.message.trim_end()
        )?;
    }
    Ok(stack.len())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Applied {
    Clean,
    Conflicted(Vec<String>),
}

/// Re-apply stash entry `n` on top of the current HEAD, leaving the entry in place.
pub fn apply(repo: &Repo, n: usize, out: &mut dyn Write) -> Result<Applied> {
    let (id, stash) = entry(repo, n)?;
    apply::ensure_clean_tracked(repo)?;
    let base_parent = stash
        .parents
        .first()
        .ok_or_else(|| Error::corrupt("stash entry has no parent"))?;
    let base = tree::flatten(&repo.store, &repo.read_commit(base_parent)?.tree)?;
    let theirs = tree::flatten(&repo.store, &stash.tree)?;
    let current = head_files(repo)?;
    let labels = Labels {
        ours: "Updated upstream",
        theirs: "Stashed changes",
    };
    let outcome = merge_trees(&repo.store, &base, &current, &theirs, &labels)?;
    apply::apply_outcome(repo, &current, &outcome)?;
    if !outcome.conflicts.is_empty() {
        apply::report_conflicts(&outcome, out)?;
        writeln!(
            out,
            "The stash entry {} is kept in case you need it again.",
            id.short(8)
        )?;
        let paths = outcome.conflicts.iter().map(|c| c.path.clone()).collect();
        return Ok(Applied::Conflicted(paths));
    }
    unstage_modifications(repo, &current)?;
    writeln!(out, "Applied {}", stash.message.trim_end())?;
    Ok(Applied::Clean)
}

/// Leave edits to tracked files unstaged (only brand-new files stay staged,
/// since an unstaged new file would be invisible to later commands).
fn unstage_modifications(repo: &Repo, head: &FileMap) -> Result<()> {
    let mut index = repo.load_index()?;
    for (path, entry) in head {
        index.files.insert(path.clone(), *entry);
    }
    repo.save_index(&index)
}

/// Apply entry `n` and drop it if that went cleanly.
pub fn pop(repo: &Repo, n: usize, out: &mut dyn Write) -> Result<Applied> {
    let result = apply(repo, n, out)?;
    if result == Applied::Clean {
        drop_entry(repo, n, out)?;
    }
    Ok(result)
}

/// Print the diff a stash entry would apply (against the commit it was taken on).
pub fn show(repo: &Repo, n: usize, out: &mut dyn Write) -> Result<usize> {
    let (_, stash) = entry(repo, n)?;
    let base = stash
        .parents
        .first()
        .ok_or_else(|| Error::corrupt("stash entry has no parent"))?;
    let old = tree::flatten(&repo.store, &repo.read_commit(base)?.tree)?;
    let new = tree::flatten(&repo.store, &stash.tree)?;
    crate::diffview::render(
        repo,
        &crate::diffview::from_files(&old),
        &crate::diffview::from_files(&new),
        &[],
        3,
        out,
    )
}

/// Start a new branch at the commit the entry was taken on, apply the entry
/// there and drop it. If applying conflicts the entry is kept.
pub fn branch(repo: &Repo, name: &str, n: usize, out: &mut dyn Write) -> Result<Applied> {
    let (_, stash) = entry(repo, n)?;
    let base = *stash
        .parents
        .first()
        .ok_or_else(|| Error::corrupt("stash entry has no parent"))?;
    crate::branches::create_branch(repo, name, &base.to_hex())?;
    if let Err(e) = switch::checkout(repo, name, None, out) {
        crate::branches::delete_branch(repo, name, true)?;
        return Err(e);
    }
    pop(repo, n, out)
}

/// Remove entry `n` without applying it.
pub fn drop_entry(repo: &Repo, n: usize, out: &mut dyn Write) -> Result<Id> {
    let (id, _) = entry(repo, n)?;
    let mut stack = read_stack(repo)?;
    stack.remove(n);
    write_stack(repo, &stack)?;
    writeln!(out, "Dropped stash@{{{n}}} ({})", id.short(8))?;
    Ok(id)
}

/// Remove every entry.
pub fn clear(repo: &Repo) -> Result<usize> {
    let n = read_stack(repo)?.len();
    write_stack(repo, &[])?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::CommitOptions;
    use crate::status;
    use crate::testutil::{capture, put, read, repo};

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn base(name: &str) -> Repo {
        let r = repo(name);
        put(&r, "a.txt", "a1\na2\na3\n");
        put(&r, "b.txt", "b\n");
        stage::add(&r, &r.root, &args(&["."])).unwrap();
        let opts = CommitOptions {
            message: "base".into(),
            all: false,
            allow_empty: false,
            time: Some(100),
            amend: false,
        };
        stage::commit(&r, &opts, &mut Vec::new()).unwrap();
        r
    }

    fn commit(r: &Repo, msg: &str, time: i64) {
        let opts = CommitOptions {
            message: msg.into(),
            all: true,
            allow_empty: false,
            time: Some(time),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap();
    }

    #[test]
    fn push_cleans_the_tree_and_pop_restores_everything() {
        let r = base("stash-roundtrip");
        put(&r, "a.txt", "a1\nCHANGED\na3\n");
        std::fs::remove_file(r.root.join("b.txt")).unwrap();
        put(&r, "new.txt", "brand new\n");
        stage::add(&r, &r.root, &args(&["new.txt"])).unwrap();
        put(&r, "untracked.txt", "leave me\n");

        let out = capture(|o| push(&r, None, Some(200), o).map(|_| ()));
        assert!(out.contains("WIP on main: "), "{out}");
        assert_eq!(read(&r, "a.txt"), "a1\na2\na3\n");
        assert_eq!(read(&r, "b.txt"), "b\n");
        assert!(!r.root.join("new.txt").exists());
        assert_eq!(read(&r, "untracked.txt"), "leave me\n");
        assert_eq!(status::print_short_string(&r), "?? untracked.txt\n");

        assert_eq!(pop(&r, 0, &mut Vec::new()).unwrap(), Applied::Clean);
        assert_eq!(read(&r, "a.txt"), "a1\nCHANGED\na3\n");
        assert!(!r.root.join("b.txt").exists());
        assert_eq!(read(&r, "new.txt"), "brand new\n");
        assert_eq!(
            status::print_short_string(&r),
            " M a.txt\n D b.txt\nA  new.txt\n?? untracked.txt\n"
        );
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 0);
    }

    #[test]
    fn nothing_to_stash_is_reported() {
        let r = base("stash-empty");
        let mut out = Vec::new();
        assert_eq!(push(&r, None, Some(200), &mut out).unwrap(), None);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "No local changes to save\n"
        );
        assert!(pop(&r, 0, &mut Vec::new()).is_err());
    }

    #[test]
    fn the_stack_is_last_in_first_out_and_listed_with_messages() {
        let r = base("stash-stack");
        put(&r, "a.txt", "first\n");
        push(&r, Some("first idea"), Some(200), &mut Vec::new()).unwrap();
        put(&r, "a.txt", "second\n");
        push(&r, None, Some(210), &mut Vec::new()).unwrap();
        let text = capture(|o| list(&r, o).map(|_| ()));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("stash@{0}: WIP on main: "), "{text}");
        assert_eq!(lines[1], "stash@{1}: On main: first idea");
        pop(&r, 0, &mut Vec::new()).unwrap();
        assert_eq!(read(&r, "a.txt"), "second\n");
        commit(&r, "keep second", 220);
        // The remaining entry now clashes with the committed text and stays put.
        let res = pop(&r, 0, &mut Vec::new()).unwrap();
        assert_eq!(res, Applied::Conflicted(vec!["a.txt".into()]));
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 1);
    }

    #[test]
    fn apply_keeps_the_entry_and_drop_removes_it() {
        let r = base("stash-apply");
        put(&r, "a.txt", "changed\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        apply(&r, 0, &mut Vec::new()).unwrap();
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 1);
        let out = capture(|o| drop_entry(&r, 0, o).map(|_| ()));
        assert!(out.starts_with("Dropped stash@{0} ("), "{out}");
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 0);
        assert!(drop_entry(&r, 0, &mut Vec::new()).is_err());
    }

    #[test]
    fn popping_onto_moved_history_merges_and_conflicts_keep_the_entry() {
        let r = base("stash-moved");
        put(&r, "a.txt", "a1\na2\nSTASHED\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        put(&r, "b.txt", "b moved on\n");
        commit(&r, "elsewhere", 210);
        assert_eq!(pop(&r, 0, &mut Vec::new()).unwrap(), Applied::Clean);
        assert_eq!(read(&r, "a.txt"), "a1\na2\nSTASHED\n");
        assert_eq!(read(&r, "b.txt"), "b moved on\n");

        // Now a conflicting situation.
        push(&r, None, Some(220), &mut Vec::new()).unwrap();
        put(&r, "a.txt", "a1\na2\nUPSTREAM\n");
        commit(&r, "conflicting upstream", 230);
        let res = pop(&r, 0, &mut Vec::new()).unwrap();
        assert_eq!(res, Applied::Conflicted(vec!["a.txt".into()]));
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 1, "entry must survive");
        assert!(read(&r, "a.txt").contains("<<<<<<< Updated upstream"));
        assert!(read(&r, "a.txt").contains(">>>>>>> Stashed changes"));
    }

    #[test]
    fn applying_onto_a_dirty_tree_is_refused() {
        let r = base("stash-dirty");
        put(&r, "a.txt", "changed\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        put(&r, "b.txt", "dirty\n");
        assert!(apply(&r, 0, &mut Vec::new()).is_err());
        assert_eq!(read(&r, "b.txt"), "dirty\n");
    }

    #[test]
    fn stash_references_parse_in_several_spellings() {
        assert_eq!(parse_ref("stash@{3}").unwrap(), 3);
        assert_eq!(parse_ref("{1}").unwrap(), 1);
        assert_eq!(parse_ref("2").unwrap(), 2);
        assert!(parse_ref("latest").is_err());
    }

    #[test]
    fn show_prints_the_stashed_diff() {
        let r = base("stash-show");
        put(&r, "a.txt", "a1\nCHANGED\na3\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        let text = capture(|o| show(&r, 0, o).map(|_| ()));
        assert!(text.contains("-a2") && text.contains("+CHANGED"), "{text}");
        assert!(!text.contains("b.txt"), "{text}");
        assert!(show(&r, 3, &mut Vec::new()).is_err());
    }

    #[test]
    fn branch_recreates_the_work_where_it_started() {
        let r = base("stash-branch");
        put(&r, "a.txt", "a1\nWIP\na3\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        put(&r, "b.txt", "main moved\n");
        commit(&r, "main moves on", 210);
        let res = branch(&r, "rescue", 0, &mut Vec::new()).unwrap();
        assert_eq!(res, Applied::Clean);
        assert_eq!(r.head().unwrap(), Head::Branch("rescue".into()));
        assert_eq!(read(&r, "a.txt"), "a1\nWIP\na3\n");
        assert_eq!(
            read(&r, "b.txt"),
            "b\n",
            "the new branch starts before main moved on"
        );
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 0);
        assert!(branch(&r, "rescue", 0, &mut Vec::new()).is_err());
    }

    #[test]
    fn clear_empties_the_stack() {
        let r = base("stash-clear");
        put(&r, "a.txt", "x\n");
        push(&r, None, Some(200), &mut Vec::new()).unwrap();
        put(&r, "a.txt", "y\n");
        push(&r, None, Some(210), &mut Vec::new()).unwrap();
        assert_eq!(clear(&r).unwrap(), 2);
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 0);
    }

    #[test]
    fn stashing_is_refused_while_conflicts_are_unresolved() {
        use crate::index::Conflict;
        let r = base("stash-conflicted");
        let mut index = r.load_index().unwrap();
        let entry = index.files["a.txt"];
        index.set_conflict(
            "a.txt",
            Conflict {
                base: Some(entry),
                ours: Some(entry),
                theirs: Some(entry),
            },
        );
        r.save_index(&index).unwrap();
        let err = push(&r, None, Some(200), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("unresolved conflicts"), "{err}");
        assert_eq!(list(&r, &mut Vec::new()).unwrap(), 0);
    }

    #[test]
    fn stashing_needs_a_first_commit() {
        let r = repo("stash-unborn");
        put(&r, "a.txt", "x\n");
        let err = push(&r, None, Some(200), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("no commits yet"), "{err}");
    }
}
