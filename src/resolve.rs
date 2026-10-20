//! Helpers for settling merge conflicts: picking a whole side for a path.

use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::index::Conflict;
use crate::object::Kind;
use crate::repo::Repo;
use crate::tree::Mode;
use crate::worktree;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
}

impl Side {
    fn pick(self, c: &Conflict) -> Option<(Mode, crate::id::Id)> {
        match self {
            Side::Ours => c.ours,
            Side::Theirs => c.theirs,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Side::Ours => "ours",
            Side::Theirs => "theirs",
        }
    }
}

/// Replace each conflicted path in the working tree with one side's version
/// (or delete it if that side deleted it). The paths stay conflicted until
/// they are staged with `add` or `rm`.
pub fn take_side(
    repo: &Repo,
    cwd: &Path,
    side: Side,
    paths: &[String],
    out: &mut dyn Write,
) -> Result<usize> {
    let index = repo.load_index()?;
    if paths.is_empty() {
        return Err(Error::invalid(format!(
            "--{} needs at least one conflicted path",
            side.name()
        )));
    }
    let mut targets = Vec::new();
    for arg in paths {
        let rel = worktree::repo_relative(repo, cwd, arg)?;
        let conflict = index
            .conflicts
            .get(&rel)
            .ok_or_else(|| Error::invalid(format!("{rel:?} has no merge conflict")))?;
        targets.push((rel, side.pick(conflict)));
    }
    for (rel, version) in &targets {
        match version {
            Some((mode, id)) => {
                let data = repo.store.read_kind(id, Kind::Blob)?;
                worktree::write_file(repo, rel, *mode, &data)?;
                writeln!(out, "Took {} for '{rel}'", side.name())?;
            }
            None => {
                worktree::remove_file(repo, rel)?;
                writeln!(out, "Took {} for '{rel}' (deleted there)", side.name())?;
            }
        }
    }
    Ok(targets.len())
}

/// `ls-files -u`: one `mode id stage<TAB>path` line per conflict stage.
pub fn list_unmerged(repo: &Repo, out: &mut dyn Write) -> Result<usize> {
    let index = repo.load_index()?;
    let mut lines = 0;
    for (path, c) in &index.conflicts {
        for (stage, entry) in [(1, c.base), (2, c.ours), (3, c.theirs)] {
            if let Some((mode, id)) = entry {
                writeln!(out, "{} {id} {stage}\t{path}", mode.octal())?;
                lines += 1;
            }
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::{self, MergeOptions};
    use crate::stage::{self, CommitOptions};
    use crate::switch;
    use crate::testutil::{capture, put, read, repo};

    fn commit(r: &Repo, files: &[(&str, &str)], msg: &str, time: i64) {
        for (p, t) in files {
            put(r, p, t);
        }
        stage::add(r, &r.root, &[".".to_string()]).unwrap();
        let opts = CommitOptions {
            message: msg.into(),
            all: true,
            allow_empty: false,
            time: Some(time),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap();
    }

    fn conflicted(name: &str) -> Repo {
        let r = repo(name);
        commit(
            &r,
            &[("f.txt", "1\n2\n3\n"), ("gone.txt", "g\n")],
            "base",
            100,
        );
        crate::branches::create_branch(&r, "topic", "HEAD").unwrap();
        switch::checkout(&r, "topic", None, &mut Vec::new()).unwrap();
        std::fs::remove_file(r.root.join("gone.txt")).unwrap();
        commit(&r, &[("f.txt", "1\nTHEIRS\n3\n")], "topic", 200);
        switch::checkout(&r, "main", None, &mut Vec::new()).unwrap();
        commit(
            &r,
            &[("f.txt", "1\nOURS\n3\n"), ("gone.txt", "edited\n")],
            "main",
            250,
        );
        let opts = MergeOptions {
            time: Some(300),
            ..Default::default()
        };
        merge::merge(&r, "topic", &opts, &mut Vec::new()).unwrap();
        r
    }

    #[test]
    fn taking_a_side_rewrites_the_file_but_leaves_it_conflicted() {
        let r = conflicted("resolve-sides");
        let mut out = Vec::new();
        take_side(&r, &r.root, Side::Theirs, &["f.txt".into()], &mut out).unwrap();
        assert_eq!(read(&r, "f.txt"), "1\nTHEIRS\n3\n");
        assert!(r.load_index().unwrap().conflicts.contains_key("f.txt"));
        take_side(&r, &r.root, Side::Ours, &["f.txt".into()], &mut out).unwrap();
        assert_eq!(read(&r, "f.txt"), "1\nOURS\n3\n");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Took theirs for 'f.txt'"), "{text}");
    }

    #[test]
    fn a_side_that_deleted_the_file_removes_it() {
        let r = conflicted("resolve-deleted");
        let text =
            capture(|o| take_side(&r, &r.root, Side::Theirs, &["gone.txt".into()], o).map(|_| ()));
        assert!(text.contains("(deleted there)"), "{text}");
        assert!(!r.root.join("gone.txt").exists());
    }

    #[test]
    fn only_conflicted_paths_are_accepted() {
        let r = conflicted("resolve-errors");
        let err = take_side(
            &r,
            &r.root,
            Side::Ours,
            &["nope.txt".into()],
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("has no merge conflict"), "{err}");
        assert!(take_side(&r, &r.root, Side::Ours, &[], &mut Vec::new()).is_err());
    }

    #[test]
    fn unmerged_listing_shows_each_stage() {
        let r = conflicted("resolve-list");
        let text = capture(|o| list_unmerged(&r, o).map(|_| ()));
        let rows: Vec<&str> = text.lines().collect();
        // f.txt has all three stages; gone.txt has base and ours only.
        assert_eq!(rows.len(), 5, "{text}");
        assert!(
            rows[0].ends_with("1\tf.txt")
                && rows[1].ends_with("2\tf.txt")
                && rows[2].ends_with("3\tf.txt")
        );
        assert!(rows[3].ends_with("1\tgone.txt") && rows[4].ends_with("2\tgone.txt"));
        assert!(rows[0].starts_with("100644 "));
    }
}
