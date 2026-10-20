//! Rendering file-level diffs between two snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;

use crate::diff;
use crate::error::Result;
use crate::id::Id;
use crate::object::Kind;
use crate::rename::{self, Rename};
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

/// One letter per differing file: `A`dded, `D`eleted or `M`odified (content
/// or mode), sorted by path.
pub fn changed_files(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    filters: &[String],
) -> Result<Vec<(char, String)>> {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut out = Vec::new();
    for path in paths.into_iter().filter(|p| selected(p, filters)) {
        let (o, n) = (old.get(path), new.get(path));
        let letter = match (o, n) {
            (None, Some(_)) => 'A',
            (Some(_), None) => 'D',
            (Some((om, os)), Some((nm, ns))) => {
                if om == nm && bytes(repo, path, os)? == bytes(repo, path, ns)? {
                    continue;
                }
                'M'
            }
            (None, None) => continue,
        };
        out.push((letter, path.clone()));
    }
    Ok(out)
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

/// Blob ids of every snapshot entry (hashing working-tree files as needed).
fn file_map(repo: &Repo, snap: &Snapshot) -> Result<FileMap> {
    let mut files = FileMap::new();
    for (path, (mode, src)) in snap {
        let id = match src {
            Source::Blob(id) => *id,
            Source::Work => worktree::hash_file(repo, path)?.1,
        };
        files.insert(path.clone(), (*mode, id));
    }
    Ok(files)
}

fn render_rename(
    repo: &Repo,
    r: &Rename,
    old: &Snapshot,
    new: &Snapshot,
    context: usize,
    out: &mut dyn Write,
) -> Result<()> {
    writeln!(out, "diff --vault a/{} b/{}", r.from, r.to)?;
    writeln!(out, "similarity index {}%", r.similarity)?;
    writeln!(out, "rename from {}\nrename to {}", r.from, r.to)?;
    let (o, n) = (&old[&r.from], &new[&r.to]);
    let (ob, nb) = (bytes(repo, &r.from, &o.1)?, bytes(repo, &r.to, &n.1)?);
    if ob == nb || ob.contains(&0) || nb.contains(&0) {
        return Ok(());
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let (a_name, b_name) = (format!("a/{}", r.from), format!("b/{}", r.to));
    out.write_all(diff::unified(&a_name, &b_name, &text(&ob), &text(&nb), context).as_bytes())?;
    Ok(())
}

/// Like [`render`], but a deleted file and an added file that look alike
/// are shown as one rename (with the edits, if any). Returns the number of
/// files that differ.
pub fn render_with_renames(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    filters: &[String],
    context: usize,
    out: &mut dyn Write,
) -> Result<usize> {
    let renames: Vec<Rename> =
        rename::detect(&repo.store, &file_map(repo, old)?, &file_map(repo, new)?)?
            .into_iter()
            .filter(|r| selected(&r.from, filters) || selected(&r.to, filters))
            .collect();
    let mut old_rest = old.clone();
    let mut new_rest = new.clone();
    for r in &renames {
        old_rest.remove(&r.from);
        new_rest.remove(&r.to);
    }
    let mut files = render(repo, &old_rest, &new_rest, filters, context, out)?;
    for r in &renames {
        render_rename(repo, r, old, new, context, out)?;
        files += 1;
    }
    Ok(files)
}

/// A `--stat` style summary: per-file change counts and a total line.
pub fn render_stat(
    repo: &Repo,
    old: &Snapshot,
    new: &Snapshot,
    filters: &[String],
    out: &mut dyn Write,
) -> Result<usize> {
    let paths: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut rows: Vec<(String, String, usize, usize)> = Vec::new();
    for path in paths.into_iter().filter(|p| selected(p, filters)) {
        let ob = old
            .get(path)
            .map(|(_, s)| bytes(repo, path, s))
            .transpose()?;
        let nb = new
            .get(path)
            .map(|(_, s)| bytes(repo, path, s))
            .transpose()?;
        let same_mode = old.get(path).map(|x| x.0) == new.get(path).map(|x| x.0);
        if ob == nb && same_mode {
            continue;
        }
        let binary = |b: &Option<Vec<u8>>| b.as_ref().is_some_and(|v| v.contains(&0));
        if binary(&ob) || binary(&nb) {
            rows.push((path.clone(), "Bin".to_string(), 0, 0));
            continue;
        }
        let text =
            |b: Option<Vec<u8>>| String::from_utf8_lossy(&b.unwrap_or_default()).into_owned();
        let (a, b) = (text(ob), text(nb));
        let edits = diff::diff_lines(&diff::split_lines(&a), &diff::split_lines(&b));
        let (ins, del) = diff::stat(&edits);
        rows.push((path.clone(), (ins + del).to_string(), ins, del));
    }
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0);
    let (mut ti, mut td) = (0, 0);
    for (path, count, ins, del) in &rows {
        writeln!(
            out,
            " {path:<width$} | {count:>3} {}{}",
            "+".repeat(*ins),
            "-".repeat(*del)
        )?;
        ti += ins;
        td += del;
    }
    if !rows.is_empty() {
        let n = rows.len();
        writeln!(
            out,
            " {n} file{} changed, {ti} insertion{}(+), {td} deletion{}(-)",
            if n == 1 { "" } else { "s" },
            if ti == 1 { "" } else { "s" },
            if td == 1 { "" } else { "s" },
        )?;
    }
    Ok(rows.len())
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
    fn changed_files_classifies_each_path() {
        let r = repo("diffview-changed");
        let blob = |t: &str| r.store.write(Kind::Blob, t.as_bytes()).unwrap();
        let old: FileMap = [
            ("kept".to_string(), (Mode::File, blob("same"))),
            ("edited".to_string(), (Mode::File, blob("one"))),
            ("gone".to_string(), (Mode::File, blob("x"))),
            ("chmod".to_string(), (Mode::File, blob("run"))),
        ]
        .into();
        let new: FileMap = [
            ("kept".to_string(), (Mode::File, blob("same"))),
            ("edited".to_string(), (Mode::File, blob("two"))),
            ("added/deep.txt".to_string(), (Mode::File, blob("n"))),
            ("chmod".to_string(), (Mode::Exec, blob("run"))),
        ]
        .into();
        let (o, n) = (from_files(&old), from_files(&new));
        let all = changed_files(&r, &o, &n, &[]).unwrap();
        assert_eq!(
            all,
            [
                ('A', "added/deep.txt".to_string()),
                ('M', "chmod".to_string()),
                ('M', "edited".to_string()),
                ('D', "gone".to_string())
            ]
        );
        let only = changed_files(&r, &o, &n, &["added".to_string()]).unwrap();
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn stat_summary() {
        let r = repo("diffview-stat");
        put(&r, "a.txt", "1\n2\n3\n");
        put(&r, "long-name.txt", "x\n");
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let old = staged_snapshot(&r);
        put(&r, "a.txt", "1\ntwo\n3\nfour\n");
        std::fs::remove_file(r.root.join("long-name.txt")).unwrap();
        stage::add(&r, &r.root, &[".".to_string()]).unwrap();
        let new = staged_snapshot(&r);
        let out = capture(|o| render_stat(&r, &old, &new, &[], o).map(|_| ()));
        assert_eq!(
            out,
            " a.txt         |   3 ++-\n long-name.txt |   1 -\n 2 files changed, 2 insertions(+), 2 deletions(-)\n"
        );
        let none = capture(|o| render_stat(&r, &old, &old, &[], o).map(|_| ()));
        assert_eq!(none, "");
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
