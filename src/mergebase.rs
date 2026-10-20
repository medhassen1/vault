//! Finding the best common ancestors of two commits.

use std::collections::HashSet;

use crate::error::Result;
use crate::history;
use crate::id::Id;
use crate::repo::Repo;

/// Every commit reachable from `start`, including `start` itself.
fn ancestors(repo: &Repo, start: &Id) -> Result<HashSet<Id>> {
    Ok(history::walk(repo, &[*start])?
        .into_iter()
        .map(|(id, _)| id)
        .collect())
}

/// The lowest common ancestors of `a` and `b`: common ancestors that are not
/// themselves ancestors of another common ancestor. Usually there is exactly
/// one; criss-cross merges can produce several. Sorted by id for stability.
pub fn merge_bases(repo: &Repo, a: &Id, b: &Id) -> Result<Vec<Id>> {
    let from_a = ancestors(repo, a)?;
    let from_b = ancestors(repo, b)?;
    let common: Vec<Id> = from_a.intersection(&from_b).copied().collect();
    let mut best = Vec::new();
    for c in &common {
        let mut dominated = false;
        for other in &common {
            if other != c && ancestors(repo, other)?.contains(c) {
                dominated = true;
                break;
            }
        }
        if !dominated {
            best.push(*c);
        }
    }
    best.sort();
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{raw_commit, repo};

    #[test]
    fn linear_history_uses_the_older_commit() {
        let r = repo("mb-linear");
        let a = raw_commit(&r, &[], 1, "a");
        let b = raw_commit(&r, &[a], 2, "b");
        let c = raw_commit(&r, &[b], 3, "c");
        assert_eq!(merge_bases(&r, &a, &c).unwrap(), [a]);
        assert_eq!(merge_bases(&r, &c, &b).unwrap(), [b]);
        assert_eq!(merge_bases(&r, &c, &c).unwrap(), [c]);
    }

    #[test]
    fn diverged_branches_meet_at_the_fork() {
        let r = repo("mb-fork");
        let root = raw_commit(&r, &[], 1, "root");
        let fork = raw_commit(&r, &[root], 2, "fork");
        let left = raw_commit(&r, &[fork], 3, "left");
        let right = raw_commit(&r, &[fork], 4, "right");
        assert_eq!(merge_bases(&r, &left, &right).unwrap(), [fork]);
    }

    #[test]
    fn unrelated_histories_have_no_base() {
        let r = repo("mb-unrelated");
        let a = raw_commit(&r, &[], 1, "a");
        let b = raw_commit(&r, &[], 2, "b");
        assert!(merge_bases(&r, &a, &b).unwrap().is_empty());
    }

    #[test]
    fn criss_cross_merges_have_two_bases() {
        let r = repo("mb-criss");
        let root = raw_commit(&r, &[], 1, "root");
        let x = raw_commit(&r, &[root], 2, "x");
        let y = raw_commit(&r, &[root], 3, "y");
        // Each side merges the other's tip: the classic criss-cross.
        let m1 = raw_commit(&r, &[x, y], 4, "m1");
        let m2 = raw_commit(&r, &[y, x], 5, "m2");
        let mut want = vec![x, y];
        want.sort();
        assert_eq!(merge_bases(&r, &m1, &m2).unwrap(), want);
    }

    #[test]
    fn merged_branch_moves_the_base_forward() {
        let r = repo("mb-merged");
        let root = raw_commit(&r, &[], 1, "root");
        let side = raw_commit(&r, &[root], 2, "side");
        let main = raw_commit(&r, &[root], 3, "main");
        let merge = raw_commit(&r, &[main, side], 4, "merge");
        let more = raw_commit(&r, &[side], 5, "more");
        assert_eq!(merge_bases(&r, &merge, &more).unwrap(), [side]);
    }

    /// Ancestors of `n` (including itself) computed from the plain adjacency lists.
    fn ancestors_of(parents: &[Vec<usize>], n: usize) -> std::collections::BTreeSet<usize> {
        let mut seen = std::collections::BTreeSet::new();
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            if seen.insert(x) {
                stack.extend(parents[x].iter().copied());
            }
        }
        seen
    }

    #[test]
    fn matches_a_brute_force_definition_on_random_graphs() {
        for seed in 1..=5u64 {
            let r = repo(&format!("mb-random-{seed}"));
            let (ids, parents) = crate::testutil::random_dag(&r, seed * 7919, 16);
            for a in 0..ids.len() {
                for b in a..ids.len() {
                    let (aa, ab) = (ancestors_of(&parents, a), ancestors_of(&parents, b));
                    let common: Vec<usize> = aa.intersection(&ab).copied().collect();
                    let mut want: Vec<Id> = common
                        .iter()
                        .filter(|&&c| {
                            !common
                                .iter()
                                .any(|&o| o != c && ancestors_of(&parents, o).contains(&c))
                        })
                        .map(|&c| ids[c])
                        .collect();
                    want.sort();
                    assert_eq!(
                        merge_bases(&r, &ids[a], &ids[b]).unwrap(),
                        want,
                        "seed {seed}, commits {a} and {b}"
                    );
                }
            }
        }
    }
}
