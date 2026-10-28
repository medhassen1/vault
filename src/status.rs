//! Comparing HEAD, the index and the working tree.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use crate::error::Result;
use crate::opstate;
use crate::refs::Head;
use crate::rename::{self, Rename};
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
    /// Paths with unresolved merge conflicts.
    pub unmerged: Vec<String>,
}

impl Status {
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty()
            && self.unstaged.is_empty()
            && self.untracked.is_empty()
            && self.unmerged.is_empty()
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
    let mut staged = compare(&head, &index.files);
    staged.retain(|(_, p)| !index.conflicts.contains_key(p));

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
        if index.files.contains_key(&path) || index.conflicts.contains_key(&path) {
            continue;
        }
        // Collapse a wholly untracked directory into one `dir/` line.
        let mut shown = path.clone();
        let parts: Vec<&str> = path.split('/').collect();
        for depth in 1..parts.len() {
            let dir = parts[..depth].join("/");
            let prefix = format!("{dir}/");
            let tracked_inside = index
                .files
                .keys()
                .chain(index.conflicts.keys())
                .any(|k| k.starts_with(&prefix));
            if !tracked_inside {
                shown = prefix;
                break;
            }
        }
        if untracked.last() != Some(&shown) {
            untracked.push(shown);
        }
    }
    Ok(Status {
        staged,
        unstaged,
        untracked,
        unmerged: index.conflicts.keys().cloned().collect(),
    })
}

fn code(c: Option<Change>) -> char {
    match c {
        Some(Change::Added) => 'A',
        Some(Change::Modified) => 'M',
        Some(Change::Deleted) => 'D',
        None => ' ',
    }
}

/// What `status` says about an operation that has stopped part way.
fn operation_hint(repo: &Repo, st: &Status) -> Result<Option<String>> {
    if let Some(line) = crate::rebase::progress_line(repo) {
        return Ok(Some(line));
    }
    if repo.state_exists(opstate::MERGE_HEAD) {
        return Ok(Some(if st.unmerged.is_empty() {
            "All conflicts fixed but you are still merging.\n  (use `vault commit` to conclude the merge)"
                .to_string()
        } else {
            "You are in the middle of a merge.\n  (use `vault merge --abort` to give up)"
                .to_string()
        }));
    }
    for (marker, command, verb) in [
        (opstate::CHERRY_PICK_HEAD, "cherry-pick", "cherry-picking"),
        (opstate::REVERT_HEAD, "revert", "reverting"),
    ] {
        if let Some(id) = repo.read_state_id(marker)? {
            return Ok(Some(format!(
                "You are currently {verb} commit {}.\n  (fix conflicts, `vault add` them, then `vault {command} --continue`)",
                id.short(8)
            )));
        }
    }
    Ok(None)
}

/// Staged deletions and additions that are really moves.
fn staged_renames(repo: &Repo) -> Result<Vec<Rename>> {
    let index = repo.load_index()?;
    rename::detect(&repo.store, &head_files(repo)?, &index.files)
}

/// Two-column porcelain form: `XY path` with X for the index, Y for the tree.
pub fn print_short(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    print_short_opts(repo, false, out)
}

/// As [`print_short`]; with `renames`, a staged move is one `R  old -> new` row.
pub fn print_short_opts(repo: &Repo, renames: bool, out: &mut dyn Write) -> Result<()> {
    let mut st = compute(repo)?;
    let moves = if renames {
        staged_renames(repo)?
    } else {
        Vec::new()
    };
    st.staged
        .retain(|(_, p)| !moves.iter().any(|m| &m.from == p || &m.to == p));
    let mut rows: BTreeMap<&str, (Option<Change>, Option<Change>)> = BTreeMap::new();
    for (c, p) in &st.staged {
        rows.entry(p).or_default().0 = Some(*c);
    }
    for (c, p) in &st.unstaged {
        rows.entry(p).or_default().1 = Some(*c);
    }
    for path in &st.unmerged {
        writeln!(out, "UU {path}")?;
    }
    let mut lines: BTreeMap<String, String> = rows
        .into_iter()
        .map(|(path, (x, y))| (path.to_string(), format!("{}{} {path}", code(x), code(y))))
        .collect();
    for m in &moves {
        lines.insert(m.to.clone(), format!("R  {} -> {}", m.from, m.to));
    }
    for line in lines.values() {
        writeln!(out, "{line}")?;
    }
    for p in &st.untracked {
        writeln!(out, "?? {p}")?;
    }
    Ok(())
}

/// The short status as a string; convenient for tests and scripts.
pub fn print_short_string(repo: &Repo) -> String {
    let mut buf = Vec::new();
    print_short(repo, &mut buf).expect("writing to memory cannot fail");
    String::from_utf8_lossy(&buf).into_owned()
}

pub fn print(repo: &Repo, out: &mut dyn Write) -> Result<()> {
    print_opts(repo, false, out)
}

/// As [`print()`]; with `renames`, staged moves are listed as `renamed: old -> new`.
pub fn print_opts(repo: &Repo, renames: bool, out: &mut dyn Write) -> Result<()> {
    let mut st = compute(repo)?;
    let moves = if renames {
        staged_renames(repo)?
    } else {
        Vec::new()
    };
    st.staged
        .retain(|(_, p)| !moves.iter().any(|m| &m.from == p || &m.to == p));
    match repo.head()? {
        Head::Branch(name) => {
            writeln!(out, "On branch {name}")?;
            if let Some((up, rel)) = crate::upstream::relation(repo, &name)? {
                writeln!(out, "{}", crate::upstream::describe(&up, &rel))?;
            }
        }
        Head::Detached(id) => writeln!(out, "HEAD detached at {}", id.short(8))?,
    }
    if repo.head_commit()?.is_none() {
        writeln!(out, "\nNo commits yet")?;
    }
    if let Some(hint) = operation_hint(repo, &st)? {
        writeln!(out, "{hint}")?;
    }
    if !st.unmerged.is_empty() {
        writeln!(out, "\nYou have unmerged paths.")?;
        writeln!(
            out,
            "  (fix conflicts, then `vault add <path>` to mark them resolved)"
        )?;
        writeln!(out, "\nUnmerged paths:")?;
        for p in &st.unmerged {
            writeln!(out, "\tboth modified: {p}")?;
        }
    }
    if !st.staged.is_empty() || !moves.is_empty() {
        writeln!(out, "\nChanges to be committed:")?;
        let mut lines: BTreeMap<String, String> = st
            .staged
            .iter()
            .map(|(c, p)| (p.clone(), format!("\t{:<10} {p}", c.label())))
            .collect();
        for m in &moves {
            lines.insert(
                m.to.clone(),
                format!("\t{:<10} {} -> {}", "renamed:", m.from, m.to),
            );
        }
        for line in lines.values() {
            writeln!(out, "{line}")?;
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
    if st.is_clean() && moves.is_empty() {
        writeln!(out, "\nnothing to commit, working tree clean")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{capture, put, repo};

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn do_commit(r: &Repo) {
        let opts = CommitOptions {
            message: "c".into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap();
    }

    #[test]
    fn fresh_repo_is_clean_and_unborn() {
        let r = repo("status-fresh");
        let out = capture(|o| print(&r, o));
        assert!(
            out.contains("On branch main") && out.contains("No commits yet"),
            "{out}"
        );
        assert!(out.contains("nothing to commit, working tree clean"));
    }

    #[test]
    fn classifies_staged_unstaged_and_untracked() {
        let r = repo("status-classes");
        put(&r, "a.txt", "a");
        put(&r, "b.txt", "b");
        stage::add(&r, &r.root, &args(&["."])).unwrap();
        do_commit(&r);
        put(&r, "a.txt", "a2");
        stage::add(&r, &r.root, &args(&["a.txt"])).unwrap();
        put(&r, "b.txt", "b2");
        put(&r, "c.txt", "c");
        std::fs::remove_file(r.root.join("a.txt")).unwrap();
        let st = compute(&r).unwrap();
        assert_eq!(st.staged, [(Change::Modified, "a.txt".to_string())]);
        assert_eq!(
            st.unstaged,
            [
                (Change::Deleted, "a.txt".to_string()),
                (Change::Modified, "b.txt".to_string())
            ]
        );
        assert_eq!(st.untracked, ["c.txt"]);
        let out = capture(|o| print(&r, o));
        assert!(
            out.contains("Changes to be committed:\n\tmodified:  a.txt"),
            "{out}"
        );
        assert!(out.contains("Untracked files:\n\tc.txt"), "{out}");
    }

    #[test]
    fn untracked_directories_collapse() {
        let r = repo("status-collapse");
        put(&r, "tracked/x", "x");
        stage::add(&r, &r.root, &args(&["tracked"])).unwrap();
        put(&r, "newdir/a", "a");
        put(&r, "newdir/deep/b", "b");
        put(&r, "tracked/new", "n");
        let st = compute(&r).unwrap();
        assert_eq!(st.untracked, ["newdir/", "tracked/new"]);
    }

    #[test]
    fn exec_bit_change_shows_as_modification() {
        let r = repo("status-exec");
        put(&r, "run.sh", "#!/bin/sh\n");
        stage::add(&r, &r.root, &args(&["run.sh"])).unwrap();
        do_commit(&r);
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            r.root.join("run.sh"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(
            compute(&r).unwrap().unstaged,
            [(Change::Modified, "run.sh".to_string())]
        );
    }

    #[test]
    fn short_format() {
        let r = repo("status-short");
        put(&r, "both.txt", "1");
        put(&r, "gone.txt", "1");
        stage::add(&r, &r.root, &args(&["."])).unwrap();
        do_commit(&r);
        put(&r, "both.txt", "2");
        stage::add(&r, &r.root, &args(&["both.txt"])).unwrap();
        put(&r, "both.txt", "3");
        std::fs::remove_file(r.root.join("gone.txt")).unwrap();
        put(&r, "new.txt", "n");
        stage::add(&r, &r.root, &args(&["new.txt"])).unwrap();
        put(&r, "loose.txt", "l");
        let out = capture(|o| print_short(&r, o));
        assert_eq!(out, "MM both.txt\n D gone.txt\nA  new.txt\n?? loose.txt\n");
    }

    #[test]
    fn conflicted_paths_are_reported_as_unmerged_only() {
        use crate::index::Conflict;
        let r = repo("status-unmerged");
        put(&r, "clash.txt", "base\n");
        put(&r, "other.txt", "o\n");
        stage::add(&r, &r.root, &args(&["."])).unwrap();
        let opts = CommitOptions {
            message: "base".into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        stage::commit(&r, &opts, &mut Vec::new()).unwrap();

        let mut index = r.load_index().unwrap();
        let entry = index.files["clash.txt"];
        index.set_conflict(
            "clash.txt",
            Conflict {
                base: Some(entry),
                ours: Some(entry),
                theirs: None,
            },
        );
        r.save_index(&index).unwrap();
        put(&r, "clash.txt", "<<<<<<< marker\n");

        let st = compute(&r).unwrap();
        assert_eq!(st.unmerged, ["clash.txt"]);
        assert!(st.staged.is_empty() && st.untracked.is_empty() && st.unstaged.is_empty());
        assert!(!st.is_clean());
        assert_eq!(capture(|o| print_short(&r, o)), "UU clash.txt\n");
        let long = capture(|o| print(&r, o));
        assert!(
            long.contains("Unmerged paths:\n\tboth modified: clash.txt"),
            "{long}"
        );
    }

    #[test]
    fn compare_reports_sorted_changes() {
        use crate::id::Id;
        use crate::tree::Mode;
        let mut old = FileMap::new();
        let mut new = FileMap::new();
        old.insert("a".into(), (Mode::File, Id([1; 32])));
        old.insert("b".into(), (Mode::File, Id([2; 32])));
        new.insert("b".into(), (Mode::File, Id([3; 32])));
        new.insert("c".into(), (Mode::File, Id([4; 32])));
        let c = compare(&old, &new);
        assert_eq!(
            c,
            [
                (Change::Deleted, "a".to_string()),
                (Change::Modified, "b".to_string()),
                (Change::Added, "c".to_string())
            ]
        );
    }
}
