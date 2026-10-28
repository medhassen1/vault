//! Staging files and creating commits.

use std::io::Write;
use std::path::Path;

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::index::Index;
use crate::object::Kind;
use crate::opstate;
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
    Ok(add_report(repo, cwd, paths)?.touched)
}

/// What `add` did.
#[derive(Debug, Default)]
pub struct AddReport {
    pub touched: usize,
    /// Files found while walking directories that were left out, with the reason.
    pub skipped: Vec<worktree::Skipped>,
}

/// As [`add`], also reporting what was skipped.
pub fn add_report(repo: &Repo, cwd: &Path, paths: &[String]) -> Result<AddReport> {
    if paths.is_empty() {
        return Err(Error::invalid(
            "nothing specified; use `vault add <path>` or `vault add .`",
        ));
    }
    let ignore = worktree::load_ignore(repo);
    let mut index = repo.load_index()?;
    let mut touched = 0;
    let mut skipped = Vec::new();
    for arg in paths {
        let rel = worktree::repo_relative(repo, cwd, arg)?;
        let full = if rel.is_empty() {
            repo.root.clone()
        } else {
            repo.root.join(&rel)
        };
        let is_link = std::fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
        if is_link && index.get(&rel).is_none() {
            return Err(Error::invalid(format!(
                "{rel} is a symbolic link; symbolic links are not supported"
            )));
        }
        if full.is_dir() && !is_link {
            let (files, skips) = worktree::walk_report(repo, &ignore, &rel)?;
            skipped.extend(skips);
            let prefix = if rel.is_empty() {
                String::new()
            } else {
                format!("{rel}/")
            };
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
    skipped.dedup();
    Ok(AddReport { touched, skipped })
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
    /// Override the commit time (unix seconds); defaults to the clock.
    pub time: Option<i64>,
    /// Replace the current HEAD commit instead of adding a new one.
    pub amend: bool,
}

pub fn commit(repo: &Repo, opts: &CommitOptions, out: &mut dyn Write) -> Result<Id> {
    let author = repo.author()?;
    let previous = match (opts.amend, repo.head_commit()?) {
        (true, Some(id)) => Some(repo.read_commit(&id)?),
        (true, None) => return Err(Error::invalid("nothing to amend: no commits yet")),
        (false, _) => None,
    };
    let merge_head = repo.read_state_id(opstate::MERGE_HEAD)?;
    if merge_head.is_some() && previous.is_some() {
        return Err(Error::invalid("cannot amend while a merge is in progress"));
    }
    let message = match &previous {
        Some(old) if opts.message.trim().is_empty() => old.message.trim_end().to_string(),
        None if merge_head.is_some() && opts.message.trim().is_empty() => repo
            .read_state(opstate::MERGE_MSG)?
            .unwrap_or_default()
            .trim_end()
            .to_string(),
        None if opts.message.trim().is_empty() => repo
            .read_state(opstate::SQUASH_MSG)?
            .unwrap_or_default()
            .trim_end()
            .to_string(),
        _ => opts.message.trim_end().to_string(),
    };
    if message.trim().is_empty() {
        return Err(Error::invalid(
            "aborting commit due to empty commit message",
        ));
    }
    let mut index = repo.load_index()?;
    if opts.all {
        refresh_tracked(repo, &mut index)?;
        repo.save_index(&index)?;
    }
    if index.has_conflicts() {
        let paths: Vec<&str> = index.conflicts.keys().map(String::as_str).collect();
        return Err(Error::invalid(format!(
            "cannot commit with unresolved conflicts in:\n\t{}\n\
             fix them and `vault add` each path, or give up with `vault merge --abort`",
            paths.join("\n\t")
        )));
    }
    let tree_id = tree::build(&repo.store, &index.files)?;
    let head = repo.head_commit()?;
    let parents: Vec<Id> = match &previous {
        Some(old) => old.parents.clone(),
        None => head.into_iter().chain(merge_head).collect(),
    };
    let unchanged = match (head, &previous) {
        _ if merge_head.is_some() => false,
        (_, Some(_)) => false,
        (Some(p), None) => repo.read_commit(&p)?.tree == tree_id,
        (None, None) => index.files.is_empty(),
    };
    if unchanged && !opts.allow_empty {
        return Err(Error::invalid("nothing to commit, working tree clean"));
    }
    let old_files = head_files(repo)?;
    let commit = Commit {
        tree: tree_id,
        parents: parents.clone(),
        author,
        time: opts.time.unwrap_or_else(|| repo.now()),
        message: format!("{message}\n"),
    };
    let id = commit.write(&repo.store)?;
    repo.advance_head(&id)?;
    if merge_head.is_some() {
        repo.clear_state(opstate::MERGE_HEAD)?;
        repo.clear_state(opstate::MERGE_MSG)?;
    }
    repo.clear_state(opstate::SQUASH_MSG)?;
    // A manual commit also finishes a stopped cherry-pick or revert.
    repo.clear_state(opstate::CHERRY_PICK_HEAD)?;
    repo.clear_state(opstate::REVERT_HEAD)?;
    let label = match repo.head()? {
        crate::refs::Head::Branch(b) => b,
        crate::refs::Head::Detached(_) => "detached HEAD".to_string(),
    };
    let root = if parents.is_empty() {
        " (root-commit)"
    } else {
        ""
    };
    let amended = if previous.is_some() { " (amend)" } else { "" };
    writeln!(
        out,
        "[{label}{root}{amended} {}] {}",
        id.short(8),
        commit.summary()
    )?;
    let changes = crate::status::compare(&old_files, &index.files).len();
    writeln!(
        out,
        " {changes} file{} changed",
        if changes == 1 { "" } else { "s" }
    )?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{self, Change};
    use crate::testutil::{capture, put, repo};

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn commit_all(r: &Repo, msg: &str) -> Id {
        let opts = CommitOptions {
            message: msg.into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        let mut sink = Vec::new();
        commit(r, &opts, &mut sink).unwrap()
    }

    #[test]
    fn add_directory_and_single_file() {
        let r = repo("stage-add");
        put(&r, "a.txt", "a");
        put(&r, "src/b.txt", "b");
        put(&r, "src/c.txt", "c");
        assert_eq!(add(&r, &r.root, &args(&["a.txt"])).unwrap(), 1);
        assert_eq!(add(&r, &r.root, &args(&["src"])).unwrap(), 2);
        let idx = r.load_index().unwrap();
        assert_eq!(
            idx.files.keys().collect::<Vec<_>>(),
            ["a.txt", "src/b.txt", "src/c.txt"]
        );
        assert!(add(&r, &r.root, &args(&["missing"])).is_err());
        assert!(add(&r, &r.root, &[]).is_err());
    }

    #[test]
    fn add_dot_honours_ignore_and_removes_deleted() {
        let r = repo("stage-ignore");
        put(&r, ".vaultignore", "*.tmp\n");
        put(&r, "keep.txt", "k");
        put(&r, "scratch.tmp", "t");
        put(&r, "gone.txt", "g");
        add(&r, &r.root, &args(&["."])).unwrap();
        let keys: Vec<String> = r.load_index().unwrap().files.keys().cloned().collect();
        assert_eq!(keys, [".vaultignore", "gone.txt", "keep.txt"]);
        std::fs::remove_file(r.root.join("gone.txt")).unwrap();
        add(&r, &r.root, &args(&["."])).unwrap();
        assert!(r.load_index().unwrap().get("gone.txt").is_none());
        assert!(add(&r, &r.root, &args(&["scratch.tmp"])).is_err());
    }

    #[test]
    fn first_commit_and_second_commit() {
        let r = repo("stage-commit");
        put(&r, "f.txt", "one");
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        let out = capture(|o| {
            commit(
                &r,
                &CommitOptions {
                    message: "first".into(),
                    all: false,
                    allow_empty: false,
                    time: None,
                    amend: false,
                },
                o,
            )
            .map(|_| ())
        });
        assert!(out.starts_with("[main (root-commit) "), "{out}");
        let c1 = r.head_commit().unwrap().unwrap();
        assert!(r.read_commit(&c1).unwrap().parents.is_empty());
        put(&r, "f.txt", "two");
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        let c2 = commit_all(&r, "second");
        assert_eq!(r.read_commit(&c2).unwrap().parents, vec![c1]);
        assert_eq!(r.read_commit(&c2).unwrap().message, "second\n");
    }

    #[test]
    fn refuses_empty_commits_and_empty_messages() {
        let r = repo("stage-empty");
        let mut sink = Vec::new();
        let opts = |m: &str| CommitOptions {
            message: m.into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        assert!(commit(&r, &opts("nothing staged"), &mut sink).is_err());
        put(&r, "f", "x");
        add(&r, &r.root, &args(&["f"])).unwrap();
        assert!(commit(&r, &opts("   \n"), &mut sink).is_err());
        commit_all(&r, "ok");
        assert!(commit(&r, &opts("again"), &mut sink).is_err());
        let allow = CommitOptions {
            message: "empty on purpose".into(),
            all: false,
            allow_empty: true,
            time: None,
            amend: false,
        };
        assert!(commit(&r, &allow, &mut sink).is_ok());
    }

    #[test]
    fn commit_needs_identity() {
        let r = crate::repo::Repo::init(&crate::store::temp_dir("stage-noid")).unwrap();
        if std::env::var("VAULT_AUTHOR_NAME").is_ok() {
            return;
        }
        put(&r, "f", "x");
        add(&r, &r.root, &args(&["f"])).unwrap();
        let mut sink = Vec::new();
        let opts = CommitOptions {
            message: "m".into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        let err = commit(&r, &opts, &mut sink).unwrap_err().to_string();
        assert!(err.contains("author identity unknown"), "{err}");
    }

    #[test]
    fn amend_replaces_the_head_commit() {
        let r = repo("stage-amend");
        put(&r, "f", "one");
        add(&r, &r.root, &args(&["f"])).unwrap();
        let first = commit_all(&r, "first");
        put(&r, "f", "two");
        add(&r, &r.root, &args(&["f"])).unwrap();
        let second = commit_all(&r, "second");
        put(&r, "g", "extra");
        add(&r, &r.root, &args(&["g"])).unwrap();
        let mut out = Vec::new();
        let opts = CommitOptions {
            message: "second, improved".into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: true,
        };
        let amended = commit(&r, &opts, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("(amend)"));
        assert_ne!(amended, second);
        assert_eq!(r.head_commit().unwrap(), Some(amended));
        let c = r.read_commit(&amended).unwrap();
        assert_eq!(c.parents, vec![first], "parent is the original parent");
        assert_eq!(c.message, "second, improved\n");
        assert!(status::head_files(&r).unwrap().contains_key("g"));
    }

    #[test]
    fn amend_without_message_keeps_the_old_one() {
        let r = repo("stage-amend-keep");
        assert!(commit(
            &r,
            &CommitOptions {
                message: String::new(),
                all: false,
                allow_empty: false,
                time: None,
                amend: true
            },
            &mut Vec::new()
        )
        .is_err());
        put(&r, "f", "x");
        add(&r, &r.root, &args(&["f"])).unwrap();
        commit_all(&r, "keep this message");
        let opts = CommitOptions {
            message: String::new(),
            all: false,
            allow_empty: false,
            time: Some(5),
            amend: true,
        };
        let id = commit(&r, &opts, &mut Vec::new()).unwrap();
        assert_eq!(r.read_commit(&id).unwrap().message, "keep this message\n");
        assert_eq!(r.read_commit(&id).unwrap().time, 5);
    }

    #[test]
    fn commit_all_stages_tracked_changes_only() {
        let r = repo("stage-all");
        put(&r, "tracked.txt", "v1");
        put(&r, "other.txt", "o");
        add(&r, &r.root, &args(&["tracked.txt", "other.txt"])).unwrap();
        commit_all(&r, "init");
        put(&r, "tracked.txt", "v2");
        std::fs::remove_file(r.root.join("other.txt")).unwrap();
        put(&r, "untracked.txt", "u");
        let mut sink = Vec::new();
        let opts = CommitOptions {
            message: "auto".into(),
            all: true,
            allow_empty: false,
            time: None,
            amend: false,
        };
        commit(&r, &opts, &mut sink).unwrap();
        let st = status::compute(&r).unwrap();
        assert!(st.staged.is_empty() && st.unstaged.is_empty());
        assert_eq!(st.untracked, ["untracked.txt"]);
        let head = status::head_files(&r).unwrap();
        assert!(head.contains_key("tracked.txt") && !head.contains_key("other.txt"));
        let _ = Change::Added;
    }

    #[test]
    fn commit_refuses_unresolved_conflicts() {
        use crate::index::Conflict;
        let r = repo("stage-conflict-refusal");
        put(&r, "f.txt", "base\n");
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        commit_all(&r, "base");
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
        let opts = CommitOptions {
            message: "try".into(),
            all: true,
            allow_empty: true,
            time: None,
            amend: false,
        };
        let err = commit(&r, &opts, &mut Vec::new()).unwrap_err().to_string();
        assert!(err.contains("unresolved conflicts in:\n\tf.txt"), "{err}");
        // Staging the path resolves it and the commit goes through.
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        commit(&r, &opts, &mut Vec::new()).unwrap();
    }

    #[test]
    fn commit_during_a_merge_records_both_parents_and_clears_state() {
        let r = repo("stage-merge-commit");
        put(&r, "f.txt", "one\n");
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        let first = commit_all(&r, "first");
        let other = crate::testutil::raw_commit(&r, &[first], 5, "other side");
        r.write_state(opstate::MERGE_HEAD, &format!("{other}\n"))
            .unwrap();
        r.write_state(opstate::MERGE_MSG, "Merge branch 'other'\n")
            .unwrap();
        let opts = CommitOptions {
            message: String::new(),
            all: false,
            allow_empty: false,
            time: None,
            amend: false,
        };
        let id = commit(&r, &opts, &mut Vec::new()).unwrap();
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents, [first, other]);
        assert_eq!(c.summary(), "Merge branch 'other'");
        assert!(!r.state_exists(opstate::MERGE_HEAD));
        assert!(!r.state_exists(opstate::MERGE_MSG));
    }

    #[test]
    fn amending_during_a_merge_is_refused() {
        let r = repo("stage-merge-amend");
        put(&r, "f.txt", "one\n");
        add(&r, &r.root, &args(&["f.txt"])).unwrap();
        let first = commit_all(&r, "first");
        r.write_state(opstate::MERGE_HEAD, &format!("{first}\n"))
            .unwrap();
        let opts = CommitOptions {
            message: "x".into(),
            all: false,
            allow_empty: false,
            time: None,
            amend: true,
        };
        assert!(commit(&r, &opts, &mut Vec::new()).is_err());
    }
}
