//! Rendering file-level diffs between two snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use crate::diff;
use crate::error::Result;
use crate::id::Id;
use crate::object::Kind;
use crate::repo::Repo;
use crate::tree::{FileMap, Mode};
use crate::worktree;

/// Where a snapshot entry's bytes come from.
#[derive(Clone, Debug)]
pub enum Source {
    Blob(Id),
    Work,
}

pub type Snapshot = BTreeMap<String, (Mode, Source)>;

pub fn from_files(files: &FileMap) -> Snapshot {
    files
        .iter()
        .map(|(p, &(m, id))| (p.clone(), (m, Source::Blob(id))))
        .collect()
}

/// Snapshot the working-tree state of the given tracked paths. Missing
/// files are left out, which reads as a deletion.
pub fn from_worktree(repo: &Repo, paths: impl IntoIterator<Item = String>) -> Snapshot {
    let mut snap = Snapshot::new();
    for p in paths {
        if let Ok(meta) = std::fs::metadata(repo.root.join(&p)) {
            if meta.is_file() {
                snap.insert(p, (worktree::mode_of(&meta), Source::Work));
            }
        }
    }
    snap
}

fn bytes(repo: &Repo, path: &str, src: &Source) -> Result<Vec<u8>> {
    match src {
        Source::Blob(id) => repo.store.read_kind(id, Kind::Blob),
        Source::Work => worktree::read_file(repo, path),
    }
}

fn selected(path: &str, filters: &[String]) -> bool {
    filters.is_empty()
        || filters
            .iter()
            .any(|f| f.is_empty() || path == f || path.starts_with(&format!("{f}/")))
}

/// Write a git-style diff of every differing file. Returns the number of
/// files that differ.
pub fn render(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    filters: &[String],
    context: usize,
    out: &mut dyn Write,
) -> Result<usize> {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut files = 0;
    for path in paths.into_iter().filter(|p| selected(p, filters)) {
        let (o, n) = (old.get(path), new.get(path));
        let ob = o.map(|(_, s)| bytes(repo, path, s)).transpose()?;
        let nb = n.map(|(_, s)| bytes(repo, path, s)).transpose()?;
        let same_mode = o.map(|x| x.0) == n.map(|x| x.0);
        if ob == nb && same_mode {
            continue;
        }
        files += 1;
        writeln!(out, "diff --vault a/{path} b/{path}")?;
        match (o, n) {
            (None, Some((m, _))) => writeln!(out, "new file mode {}", m.octal())?,
            (Some((m, _)), None) => writeln!(out, "deleted file mode {}", m.octal())?,
            (Some((a, _)), Some((b, _))) if a != b => {
                writeln!(out, "old mode {}\nnew mode {}", a.octal(), b.octal())?
            }
            _ => {}
        }
        if ob == nb {
            continue;
        }
        let is_binary = |b: &Option<Vec<u8>>| b.as_ref().is_some_and(|v| v.contains(&0));
        if is_binary(&ob) || is_binary(&nb) {
            writeln!(out, "Binary files a/{path} and b/{path} differ")?;
            continue;
        }
        let text =
            |b: Option<Vec<u8>>| String::from_utf8_lossy(&b.unwrap_or_default()).into_owned();
        let (a_name, b_name) = (
            if o.is_some() {
                format!("a/{path}")
            } else {
                "/dev/null".to_string()
            },
            if n.is_some() {
                format!("b/{path}")
            } else {
                "/dev/null".to_string()
            },
        );
        out.write_all(diff::unified(&a_name, &b_name, &text(ob), &text(nb), context).as_bytes())?;
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage;
    use crate::testutil::{capture, put, repo};

    fn staged_snapshot(r: &Repo) -> Snapshot {
        from_files(&r.load_index().unwrap().files)
    }

    #[test]
    fn modified_added_deleted_files() {
        let r = repo("diffview-basic");
        put(&r, "keep.txt", "1\n2\n3\n");
        put(&r, "gone.txt", "bye\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let old = staged_snapshot(&r);
        put(&r, "keep.txt", "1\ntwo\n3\n");
        std::fs::remove_file(r.root.join("gone.txt")).unwrap();
        put(&r, "new.txt", "hello\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let new = staged_snapshot(&r);
        let mut n = 0;
        let out = capture(|o| {
            n = render(&r, &old, &new, &[], 3, o)?;
            Ok(())
        });
        assert_eq!(n, 3);
        assert!(
            out.contains("diff --vault a/keep.txt b/keep.txt\n--- a/keep.txt\n+++ b/keep.txt\n"),
            "{out}"
        );
        assert!(out.contains("-2\n+two\n"), "{out}");
        assert!(
            out.contains("deleted file mode 100644\n--- a/gone.txt\n+++ /dev/null\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "new file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1,1 @@\n+hello\n"
            ),
            "{out}"
        );
    }

    #[test]
    fn filters_limit_the_output() {
        let r = repo("diffview-filter");
        put(&r, "a/x", "1\n");
        put(&r, "b/y", "1\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let old = staged_snapshot(&r);
        put(&r, "a/x", "2\n");
        put(&r, "b/y", "2\n");
        let new = from_worktree(&r, old.keys().cloned());
        let out = capture(|o| render(&r, &old, &new, &["a".to_string()], 3, o).map(|_| ()));
        assert!(out.contains("a/x") && !out.contains("b/y"), "{out}");
        assert!(selected("a/x", &["a".into()]) && !selected("ab/x", &["a".into()]));
    }

    #[test]
    fn binary_and_mode_only_changes() {
        let r = repo("diffview-binary");
        crate::worktree::write_file(&r, "bin", Mode::File, &[0, 1, 2]).unwrap();
        put(&r, "script", "echo\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let old = staged_snapshot(&r);
        crate::worktree::write_file(&r, "bin", Mode::File, &[0, 9, 9]).unwrap();
        crate::worktree::write_file(&r, "script", Mode::Exec, b"echo\n").unwrap();
        let new = from_worktree(&r, old.keys().cloned());
        let out = capture(|o| render(&r, &old, &new, &[], 3, o).map(|_| ()));
        assert!(out.contains("Binary files a/bin and b/bin differ"), "{out}");
        assert!(out.contains("old mode 100644\nnew mode 100755\n"), "{out}");
        assert!(!out.contains("@@"), "{out}");
    }

    #[test]
    fn identical_snapshots_print_nothing() {
        let r = repo("diffview-same");
        put(&r, "f", "x\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let s = staged_snapshot(&r);
        let out = capture(|o| render(&r, &s, &s, &[], 3, o).map(|_| ()));
        assert_eq!(out, "");
    }
}
