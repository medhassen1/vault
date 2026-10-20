//! Walking commit history: `log`, `show` and ancestry checks.

use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::io::Write;

use crate::commit::Commit;
use crate::diffview;
use crate::error::Result;
use crate::id::Id;
use crate::object::Kind;
use crate::refs::Head;
use crate::repo::Repo;
use crate::timefmt;
use crate::tree::{self, FileMap};

/// Commits reachable from `start`, newest first (ties broken by id).
pub fn walk(repo: &Repo, start: &[Id]) -> Result<Vec<(Id, Commit)>> {
    let mut heap = BinaryHeap::new();
    let mut seen = HashSet::new();
    for id in start {
        if seen.insert(*id) {
            heap.push((repo.read_commit(id)?.time, *id));
        }
    }
    let mut out = Vec::new();
    while let Some((_, id)) = heap.pop() {
        let c = repo.read_commit(&id)?;
        for p in &c.parents {
            if seen.insert(*p) {
                heap.push((repo.read_commit(p)?.time, *p));
            }
        }
        out.push((id, c));
    }
    Ok(out)
}

/// `start` and then its first parent, and so on back to a root.
pub fn first_parent_chain(repo: &Repo, start: &Id) -> Result<Vec<(Id, Commit)>> {
    let mut out = Vec::new();
    let mut next = Some(*start);
    while let Some(id) = next {
        let c = repo.read_commit(&id)?;
        next = c.parents.first().copied();
        out.push((id, c));
    }
    Ok(out)
}

/// Is `ancestor` reachable from `descendant` (a commit counts as its own ancestor)?
pub fn is_ancestor(repo: &Repo, ancestor: &Id, descendant: &Id) -> Result<bool> {
    Ok(walk(repo, &[*descendant])?
        .iter()
        .any(|(id, _)| id == ancestor))
}

/// Names attached to commits for display: `HEAD -> main`, `tag: v1`, branches.
pub(crate) fn decorations(repo: &Repo) -> Result<BTreeMap<Id, Vec<String>>> {
    let mut map: BTreeMap<Id, Vec<String>> = BTreeMap::new();
    let head = repo.head()?;
    for (name, id) in repo.branches()? {
        let label = if head == Head::Branch(name.clone()) {
            format!("HEAD -> {name}")
        } else {
            name
        };
        map.entry(id).or_default().push(label);
    }
    if let Head::Detached(id) = head {
        map.entry(id).or_default().insert(0, "HEAD".to_string());
    }
    for (name, id) in repo.tags()? {
        map.entry(id).or_default().push(format!("tag: {name}"));
    }
    for names in map.values_mut() {
        names.sort_by_key(|n| !n.starts_with("HEAD"));
    }
    Ok(map)
}

fn print_full(id: &Id, c: &Commit, deco: &[String], out: &mut dyn Write) -> Result<()> {
    if deco.is_empty() {
        writeln!(out, "commit {id}")?;
    } else {
        writeln!(out, "commit {id} ({})", deco.join(", "))?;
    }
    if c.parents.len() > 1 {
        let parents: Vec<String> = c.parents.iter().map(|p| p.short(8)).collect();
        writeln!(out, "Merge: {}", parents.join(" "))?;
    }
    writeln!(out, "Author: {}", c.author)?;
    writeln!(out, "Date:   {}\n", timefmt::format_utc(c.time))?;
    for line in c.message.trim_end().lines() {
        if line.is_empty() {
            writeln!(out)?;
        } else {
            writeln!(out, "    {line}")?;
        }
    }
    Ok(())
}

/// Which commits `log` lists with respect to merges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeFilter {
    #[default]
    All,
    OnlyMerges,
    NoMerges,
}

pub struct LogOptions {
    pub limit: Option<usize>,
    pub oneline: bool,
    /// Follow each commit with its diff against the first parent.
    pub patch: bool,
    /// Follow only the first parent of each commit (the branch's own line).
    pub first_parent: bool,
    pub merges: MergeFilter,
    /// Draw the commit graph in the margin (always one line per commit).
    pub graph: bool,
    pub start: String,
}

pub fn log(repo: &Repo, opts: &LogOptions, out: &mut dyn Write) -> Result<usize> {
    let start = repo.resolve(&opts.start)?;
    if opts.graph {
        return crate::graph::log_graph(repo, &start, opts.limit, out);
    }
    let deco = decorations(repo)?;
    let mut shown = 0;
    let commits = if opts.first_parent {
        first_parent_chain(repo, &start)?
    } else {
        walk(repo, &[start])?
    };
    for (id, c) in commits {
        if opts.limit.is_some_and(|l| shown >= l) {
            break;
        }
        match opts.merges {
            MergeFilter::All => {}
            MergeFilter::OnlyMerges if c.parents.len() < 2 => continue,
            MergeFilter::NoMerges if c.parents.len() > 1 => continue,
            _ => {}
        }
        let names = deco.get(&id).cloned().unwrap_or_default();
        if opts.oneline {
            let tag = if names.is_empty() {
                String::new()
            } else {
                format!(" ({})", names.join(", "))
            };
            writeln!(out, "{}{} {}", id.short(8), tag, c.summary())?;
        } else {
            if shown > 0 {
                writeln!(out)?;
            }
            print_full(&id, &c, &names, out)?;
        }
        if opts.patch {
            writeln!(out)?;
            print_commit_diff(repo, &c, out)?;
        }
        shown += 1;
    }
    Ok(shown)
}

/// The diff a commit introduced, against its first parent (or nothing for a root).
fn print_commit_diff(repo: &Repo, c: &Commit, out: &mut dyn Write) -> Result<usize> {
    let parent_files = match c.parents.first() {
        Some(p) => tree::flatten(&repo.store, &repo.read_commit(p)?.tree)?,
        None => FileMap::new(),
    };
    let new_files = tree::flatten(&repo.store, &c.tree)?;
    diffview::render(
        repo,
        &diffview::from_files(&parent_files),
        &diffview::from_files(&new_files),
        &[],
        3,
        out,
    )
}

/// `show <rev>`: a commit with its diff, a tree listing, or a blob's bytes.
pub fn show(repo: &Repo, spec: &str, out: &mut dyn Write) -> Result<()> {
    let id = repo.resolve(spec)?;
    let (kind, body) = repo.store.read(&id)?;
    match kind {
        Kind::Blob => out.write_all(&body)?,
        Kind::Tree => {
            writeln!(out, "tree {id}\n")?;
            for e in tree::decode(&body)? {
                let slash = if e.mode == tree::Mode::Dir { "/" } else { "" };
                writeln!(out, "{}{slash}", e.name)?;
            }
        }
        Kind::Commit => {
            let c = Commit::decode(&body)?;
            let deco = decorations(repo)?;
            print_full(
                &id,
                &c,
                deco.get(&id).map(Vec::as_slice).unwrap_or(&[]),
                out,
            )?;
            writeln!(out)?;
            print_commit_diff(repo, &c, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::{self, CommitOptions};
    use crate::testutil::{capture, put, repo};

    fn commit_file(r: &Repo, name: &str, content: &str, msg: &str, time: i64) -> Id {
        put(r, name, content);
        stage::add(r, &r.root, &[name.to_string()]).unwrap();
        let opts = CommitOptions {
            message: msg.into(),
            all: false,
            allow_empty: false,
            time: Some(time),
            amend: false,
        };
        stage::commit(r, &opts, &mut Vec::new()).unwrap()
    }

    #[test]
    fn walk_orders_newest_first() {
        let r = repo("history-walk");
        let a = commit_file(&r, "a", "1", "first", 1_700_000_000);
        let b = commit_file(&r, "b", "2", "second", 1_700_000_100);
        let c = commit_file(&r, "c", "3", "third", 1_700_000_200);
        let ids: Vec<Id> = walk(&r, &[c]).unwrap().into_iter().map(|x| x.0).collect();
        assert_eq!(ids, [c, b, a]);
        assert!(is_ancestor(&r, &a, &c).unwrap());
        assert!(!is_ancestor(&r, &c, &a).unwrap());
        assert!(is_ancestor(&r, &b, &b).unwrap());
    }

    #[test]
    fn log_formats() {
        let r = repo("history-log");
        commit_file(&r, "a", "1", "first commit", 1_700_000_000);
        commit_file(&r, "b", "2", "second\n\nbody text", 1_700_000_100);
        r.write_ref("refs/tags/v1", &r.resolve("HEAD~1").unwrap())
            .unwrap();
        let one = capture(|o| {
            log(
                &r,
                &LogOptions {
                    limit: None,
                    oneline: true,
                    patch: false,
                    graph: false,
                    first_parent: false,
                    merges: MergeFilter::All,
                    start: "HEAD".into(),
                },
                o,
            )
            .map(|_| ())
        });
        let lines: Vec<&str> = one.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("(HEAD -> main) second"), "{one}");
        assert!(lines[1].contains("(tag: v1) first commit"), "{one}");
        let full = capture(|o| {
            log(
                &r,
                &LogOptions {
                    limit: Some(1),
                    oneline: false,
                    patch: false,
                    graph: false,
                    first_parent: false,
                    merges: MergeFilter::All,
                    start: "HEAD".into(),
                },
                o,
            )
            .map(|_| ())
        });
        assert!(
            full.contains("Author: Test User <test@example.com>"),
            "{full}"
        );
        assert!(full.contains("Date:   2023-11-14 22:15:00 +0000"), "{full}");
        assert!(full.contains("    second\n\n    body text\n"), "{full}");
        assert!(!full.contains("first commit"), "{full}");
    }

    #[test]
    fn show_commit_tree_and_blob() {
        let r = repo("history-show");
        commit_file(&r, "f.txt", "hello\n", "add f", 1_700_000_000);
        let c = capture(|o| show(&r, "HEAD", o));
        assert!(
            c.contains("add f") && c.contains("+++ b/f.txt") && c.contains("+hello"),
            "{c}"
        );
        let commit = r.read_commit(&r.resolve("HEAD").unwrap()).unwrap();
        let t = capture(|o| show(&r, &commit.tree.to_hex(), o));
        assert!(t.contains("f.txt"), "{t}");
        let blob = tree::flatten(&r.store, &commit.tree).unwrap()["f.txt"].1;
        assert_eq!(capture(|o| show(&r, &blob.to_hex(), o)), "hello\n");
    }

    #[test]
    fn log_of_unborn_head_is_an_error() {
        let r = repo("history-unborn");
        let mut sink = Vec::new();
        assert!(log(
            &r,
            &LogOptions {
                limit: None,
                oneline: false,
                patch: false,
                graph: false,
                first_parent: false,
                merges: MergeFilter::All,
                start: "HEAD".into()
            },
            &mut sink
        )
        .is_err());
    }
}
