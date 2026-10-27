//! Reachability: which objects do refs, history and saved state still need?

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::opstate;
use crate::repo::Repo;
use crate::store::Store;
use crate::tree;

/// Pull every 64-digit hex token out of free text (state files, rebase notes).
pub fn hex_ids_in(text: &str) -> Vec<Id> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start == 64 {
                if let Ok(id) = Id::from_hex(&text[start..i]) {
                    out.push(id);
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

fn ids_in_dir(dir: &Path, out: &mut Vec<Id>) -> Result<()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for e in rd {
        let e = e?;
        if e.path().is_dir() {
            ids_in_dir(&e.path(), out)?;
        } else if let Ok(text) = fs::read_to_string(e.path()) {
            out.extend(hex_ids_in(&text));
        }
    }
    Ok(())
}

/// Every object id the repository still refers to: branches, tags, HEAD,
/// operation markers, the stash, in-progress rebases, staged content and
/// every id mentioned in a reflog. Duplicates are removed.
pub fn roots(repo: &Repo) -> Result<Vec<Id>> {
    let mut ids: Vec<Id> = Vec::new();
    for (_, id) in repo.branches()? {
        ids.push(id);
    }
    for (_, id) in repo.tags()? {
        ids.push(id);
    }
    for (_, id) in repo.remote_refs()? {
        ids.push(id);
    }
    if let Some(id) = repo.head_commit()? {
        ids.push(id);
    }
    for marker in [
        opstate::MERGE_HEAD,
        opstate::CHERRY_PICK_HEAD,
        opstate::REVERT_HEAD,
        "ORIG_HEAD",
        "stash",
    ] {
        if let Some(text) = repo.read_state(marker)? {
            ids.extend(hex_ids_in(&text));
        }
    }
    ids_in_dir(&repo.dir.join(opstate::REBASE_DIR), &mut ids)?;
    let index = repo.load_index()?;
    for (_, id) in index.files.values() {
        ids.push(*id);
    }
    for c in index.conflicts.values() {
        for side in [&c.base, &c.ours, &c.theirs].into_iter().flatten() {
            ids.push(side.1);
        }
    }
    for name in repo.reflog_names()? {
        for e in repo.reflog_read(&name)? {
            ids.extend(e.old);
            ids.extend(e.new);
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Result of walking the object graph from some roots.
#[derive(Debug, Default)]
pub struct Walk {
    /// Everything reachable that could be read.
    pub reachable: HashSet<Id>,
    /// File name each blob was seen under (first seen wins).
    pub names: HashMap<Id, String>,
    /// `(referrer, wanted)` pairs where `wanted` is not in the store.
    pub missing: Vec<(Option<Id>, Id)>,
    /// Objects that exist but could not be read or parsed.
    pub unreadable: Vec<(Id, String)>,
}

/// Walk everything the repository references and refuse to continue if the
/// graph is damaged. Destructive commands call this first, so they never
/// delete objects on the strength of an incomplete picture.
pub fn walk_checked(repo: &Repo) -> Result<Walk> {
    let roots = roots(repo)?;
    let w = walk(&repo.store, &roots);
    // A root nobody else mentions may legitimately be gone (it was pruned
    // earlier but a reflog still names it); a referenced object may not.
    let broken: Vec<String> = w
        .missing
        .iter()
        .filter(|(from, _)| from.is_some())
        .map(|(from, id)| {
            format!(
                "{} is missing (referenced by {})",
                id.short(12),
                from.map(|f| f.short(12)).unwrap_or_default()
            )
        })
        .chain(
            w.unreadable
                .iter()
                .map(|(id, why)| format!("{} is unreadable: {why}", id.short(12))),
        )
        .collect();
    if broken.is_empty() {
        return Ok(w);
    }
    let shown: Vec<&str> = broken.iter().take(5).map(String::as_str).collect();
    Err(Error::corrupt(format!(
        "refusing to continue: {} problem(s) in the object graph, for example {}; run `vault fsck`",
        broken.len(),
        shown.join("; ")
    )))
}

/// Walk commits, trees and blobs reachable from `roots`. Problems are
/// recorded in the result instead of aborting the walk.
pub fn walk(store: &Store, roots: &[Id]) -> Walk {
    let mut w = Walk::default();
    let mut stack: Vec<(Option<Id>, Id)> = roots.iter().map(|&r| (None, r)).collect();
    while let Some((from, id)) = stack.pop() {
        if w.reachable.contains(&id) {
            continue;
        }
        let (kind, body) = match store.read(&id) {
            Ok(v) => v,
            Err(Error::NotFound(_)) => {
                w.missing.push((from, id));
                continue;
            }
            Err(e) => {
                w.reachable.insert(id);
                w.unreadable.push((id, e.to_string()));
                continue;
            }
        };
        w.reachable.insert(id);
        match kind {
            Kind::Blob => {}
            Kind::Commit => match Commit::decode(&body) {
                Ok(c) => {
                    stack.push((Some(id), c.tree));
                    for p in c.parents {
                        stack.push((Some(id), p));
                    }
                }
                Err(e) => w.unreadable.push((id, e.to_string())),
            },
            Kind::Tree => match tree::decode(&body) {
                Ok(entries) => {
                    for e in entries {
                        if e.mode.kind() == Kind::Blob {
                            w.names.entry(e.id).or_insert_with(|| e.name.clone());
                        }
                        stack.push((Some(id), e.id));
                    }
                }
                Err(e) => w.unreadable.push((id, e.to_string())),
            },
        }
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{commit_file, repo};

    #[test]
    fn finds_hex_ids_only_when_exactly_64_digits_long() {
        let id = Id([0xab; 32]);
        let text = format!(
            "x {id} y\n{}\n{}z\n{id}{id}",
            "ab".repeat(31),
            "ab".repeat(33)
        );
        let found = hex_ids_in(&text);
        assert_eq!(found, vec![id]);
        assert!(hex_ids_in("").is_empty());
    }

    #[test]
    fn walk_reaches_commits_trees_and_blobs_and_records_names() {
        let r = repo("reach-walk");
        commit_file(&r, "a.txt", "alpha\n", "first");
        let c2 = commit_file(&r, "dir/b.txt", "beta\n", "second");
        let w = walk(&r.store, &[c2]);
        assert!(w.missing.is_empty() && w.unreadable.is_empty());
        // 2 commits + 2 root trees + 1 subtree + 2 blobs
        assert_eq!(w.reachable.len(), 7);
        let names: HashSet<&str> = w.names.values().map(String::as_str).collect();
        assert_eq!(names, HashSet::from(["a.txt", "b.txt"]));
    }

    #[test]
    fn unreferenced_objects_are_not_reachable() {
        let r = repo("reach-unref");
        let c = commit_file(&r, "a", "1\n", "c");
        let stray = r.store.write(Kind::Blob, b"nobody wants me").unwrap();
        let w = walk(&r.store, &[c]);
        assert!(w.reachable.contains(&c) && !w.reachable.contains(&stray));
    }

    #[test]
    fn missing_objects_are_reported_with_their_referrer() {
        let r = repo("reach-missing");
        let c = commit_file(&r, "a", "1\n", "c");
        let blob = crate::object::hash(Kind::Blob, b"1\n");
        let hex = blob.to_hex();
        std::fs::remove_file(r.dir.join("objects").join(&hex[..2]).join(&hex[2..])).unwrap();
        let w = walk(&r.store, &[c]);
        assert_eq!(w.missing.len(), 1);
        assert_eq!(w.missing[0].1, blob);
        assert!(w.missing[0].0.is_some());
        // A root that was never stored is also just "missing".
        let ghost = Id([9; 32]);
        let w = walk(&r.store, &[ghost]);
        assert_eq!(w.missing, vec![(None, ghost)]);
    }

    #[test]
    fn corrupt_objects_are_reported_not_fatal() {
        let r = repo("reach-corrupt");
        let c = commit_file(&r, "a", "1\n", "c");
        let hex = c.to_hex();
        let path = r.dir.join("objects").join(&hex[..2]).join(&hex[2..]);
        let mut bytes = std::fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x55;
        std::fs::write(&path, bytes).unwrap();
        let w = walk(&r.store, &[c]);
        assert_eq!(w.unreadable.len(), 1);
        assert_eq!(w.unreadable[0].0, c);
    }

    #[test]
    fn roots_cover_branches_tags_head_stash_index_and_reflog() {
        let r = repo("reach-roots");
        let a = commit_file(&r, "a", "1\n", "one");
        let b = commit_file(&r, "a", "2\n", "two");
        r.write_ref("refs/heads/topic", &a).unwrap();
        r.write_ref("refs/tags/v1", &a).unwrap();
        r.write_state("stash", &format!("{a}\n")).unwrap();
        let staged = r.store.write(Kind::Blob, b"staged only").unwrap();
        let mut idx = r.load_index().unwrap();
        idx.set("new.txt", crate::tree::Mode::File, staged);
        r.save_index(&idx).unwrap();
        let roots = roots(&r).unwrap();
        for want in [a, b, staged] {
            assert!(roots.contains(&want), "{want:?} missing");
        }
        // sorted and unique
        let mut sorted = roots.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(roots, sorted);
    }

    #[test]
    fn a_commit_only_the_reflog_remembers_is_still_a_root() {
        let r = repo("reach-reflog-root");
        let a = commit_file(&r, "a", "1\n", "one");
        let b = commit_file(&r, "a", "2\n", "two");
        // Move main back to `a`; `b` is now only in the reflog.
        r.write_ref("refs/heads/main", &a).unwrap();
        assert!(roots(&r).unwrap().contains(&b));
        r.reflog_expire(crate::expiry::Expiry::Now).unwrap();
        assert!(!roots(&r).unwrap().contains(&b));
    }
}
