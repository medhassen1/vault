//! Rename detection: pairing deleted files with added files that look like
//! the same file under a new name.
//!
//! Identical contents always pair up. Otherwise two text files pair when at
//! least half of their lines survive a line diff. The pairing is greedy,
//! best match first, and each path is used at most once.

use std::collections::HashSet;

use crate::diff::{diff_lines, Op};
use crate::error::Result;
use crate::merge3::{is_binary, lines};
use crate::object::Kind;
use crate::store::Store;
use crate::tree::FileMap;

/// Minimum similarity (percent) for a pair that is not byte-identical.
pub const THRESHOLD: u32 = 50;
/// Give up on content matching beyond this many candidate pairs.
const MAX_PAIRS: usize = 40_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub from: String,
    pub to: String,
    /// 100 for identical contents.
    pub similarity: u32,
}

/// Percentage of lines two texts share, `2 * common / (a + b)`.
pub fn similarity(a: &str, b: &str) -> u32 {
    let (la, lb) = (lines(a), lines(b));
    if la.is_empty() && lb.is_empty() {
        return 100;
    }
    if la.is_empty() || lb.is_empty() {
        return 0;
    }
    let common = diff_lines(&la, &lb)
        .iter()
        .filter(|e| e.op == Op::Equal)
        .count();
    (200 * common / (la.len() + lb.len())) as u32
}

/// Renames between two snapshots, sorted by destination path.
pub fn detect(store: &Store, old: &FileMap, new: &FileMap) -> Result<Vec<Rename>> {
    let removed: Vec<&String> = old.keys().filter(|p| !new.contains_key(*p)).collect();
    let added: Vec<&String> = new.keys().filter(|p| !old.contains_key(*p)).collect();
    let mut taken_from: HashSet<&String> = HashSet::new();
    let mut taken_to: HashSet<&String> = HashSet::new();
    let mut found = Vec::new();

    for &to in &added {
        let hit = removed
            .iter()
            .find(|&&from| !taken_from.contains(from) && old[from].1 == new[to].1);
        if let Some(&from) = hit {
            taken_from.insert(from);
            taken_to.insert(to);
            found.push(Rename {
                from: from.clone(),
                to: to.clone(),
                similarity: 100,
            });
        }
    }

    let open: Vec<(&String, &String)> = removed
        .iter()
        .filter(|f| !taken_from.contains(**f))
        .flat_map(|&f| {
            added
                .iter()
                .filter(|t| !taken_to.contains(**t))
                .map(move |&t| (f, t))
        })
        .collect();
    if !open.is_empty() && open.len() <= MAX_PAIRS {
        let mut scored: Vec<(u32, &String, &String)> = Vec::new();
        for (from, to) in open {
            let a = store.read_kind(&old[from].1, Kind::Blob)?;
            let b = store.read_kind(&new[to].1, Kind::Blob)?;
            if is_binary(&a) || is_binary(&b) {
                continue;
            }
            let s = similarity(&String::from_utf8_lossy(&a), &String::from_utf8_lossy(&b));
            if s >= THRESHOLD {
                scored.push((s, from, to));
            }
        }
        // Best first; ties broken by path so the result is deterministic.
        scored.sort_by(|x, y| y.0.cmp(&x.0).then(x.1.cmp(y.1)).then(x.2.cmp(y.2)));
        for (s, from, to) in scored {
            if taken_from.contains(from) || taken_to.contains(to) {
                continue;
            }
            taken_from.insert(from);
            taken_to.insert(to);
            found.push(Rename {
                from: from.clone(),
                to: to.clone(),
                similarity: s,
            });
        }
    }
    found.sort_by(|a, b| a.to.cmp(&b.to));
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::repo;
    use crate::tree::Mode;

    fn files(store: &Store, items: &[(&str, &str)]) -> FileMap {
        items
            .iter()
            .map(|(p, t)| {
                (
                    p.to_string(),
                    (Mode::File, store.write(Kind::Blob, t.as_bytes()).unwrap()),
                )
            })
            .collect()
    }

    #[test]
    fn similarity_counts_shared_lines() {
        assert_eq!(similarity("a\nb\n", "a\nb\n"), 100);
        assert_eq!(similarity("a\nb\n", "a\nc\n"), 50);
        assert_eq!(similarity("a\n", "b\n"), 0);
        assert_eq!(similarity("", ""), 100);
        assert_eq!(similarity("", "a\n"), 0);
        assert_eq!(similarity("1\n2\n3\n4\n", "1\n2\n3\n4\n5\n6\n7\n8\n"), 66);
    }

    #[test]
    fn identical_files_pair_regardless_of_name() {
        let r = repo("rename-exact");
        let old = files(&r.store, &[("a.txt", "same\n"), ("keep.txt", "k\n")]);
        let new = files(&r.store, &[("sub/b.txt", "same\n"), ("keep.txt", "k\n")]);
        let found = detect(&r.store, &old, &new).unwrap();
        assert_eq!(
            found,
            [Rename {
                from: "a.txt".into(),
                to: "sub/b.txt".into(),
                similarity: 100
            }]
        );
    }

    #[test]
    fn edited_renames_pair_when_similar_enough() {
        let r = repo("rename-edited");
        let body = "1\n2\n3\n4\n5\n6\n7\n8\n";
        let old = files(&r.store, &[("old.txt", body)]);
        let new = files(&r.store, &[("new.txt", "1\n2\n3\n4\n5\n6\nseven\neight\n")]);
        let found = detect(&r.store, &old, &new).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].from.as_str(), found[0].similarity),
            ("old.txt", 75)
        );
        let unrelated = files(&r.store, &[("new.txt", "x\ny\nz\n")]);
        assert!(detect(&r.store, &old, &unrelated).unwrap().is_empty());
    }

    #[test]
    fn each_path_is_used_once_and_best_match_wins() {
        let r = repo("rename-greedy");
        let old = files(&r.store, &[("a", "1\n2\n3\n4\n"), ("b", "1\n2\n9\n9\n")]);
        let new = files(
            &r.store,
            &[("x", "1\n2\n3\n4\n5\n"), ("y", "1\n2\n9\n9\n8\n")],
        );
        let found = detect(&r.store, &old, &new).unwrap();
        let pairs: Vec<(&str, &str)> = found
            .iter()
            .map(|r| (r.from.as_str(), r.to.as_str()))
            .collect();
        assert_eq!(pairs, [("a", "x"), ("b", "y")]);
    }

    #[test]
    fn binary_files_only_match_exactly_and_untouched_paths_never_do() {
        let r = repo("rename-binary");
        let bin = |b: &[u8]| (Mode::File, r.store.write(Kind::Blob, b).unwrap());
        let old: FileMap = [("img.bin".to_string(), bin(b"\0\x01\x02a"))].into();
        let tweaked: FileMap = [("pic.bin".to_string(), bin(b"\0\x01\x02b"))].into();
        assert!(detect(&r.store, &old, &tweaked).unwrap().is_empty());
        let same: FileMap = [("pic.bin".to_string(), bin(b"\0\x01\x02a"))].into();
        assert_eq!(detect(&r.store, &old, &same).unwrap().len(), 1);
        assert!(detect(&r.store, &old, &old).unwrap().is_empty());
    }
}
