//! Helpers shared by unit tests.

use crate::repo::Repo;
use crate::store::temp_dir;
use crate::tree::Mode;
use crate::worktree;

/// A fresh repository with an author identity configured.
pub fn repo(name: &str) -> Repo {
    let r = Repo::init(&temp_dir(name)).unwrap();
    r.config_set("user.name", "Test User").unwrap();
    r.config_set("user.email", "test@example.com").unwrap();
    r
}

pub fn put(r: &Repo, rel: &str, content: &str) {
    worktree::write_file(r, rel, Mode::File, content.as_bytes()).unwrap();
}

/// Write a file, stage it and commit, returning the new commit's id. Commit
/// times increase by a minute per call so history order is unambiguous.
pub fn commit_file(r: &Repo, name: &str, content: &str, msg: &str) -> crate::id::Id {
    use std::sync::atomic::{AtomicI64, Ordering};
    static CLOCK: AtomicI64 = AtomicI64::new(1_700_000_000);
    put(r, name, content);
    crate::stage::add(r, &r.root, &[name.to_string()]).unwrap();
    let opts = crate::stage::CommitOptions {
        message: msg.into(),
        all: false,
        allow_empty: false,
        time: Some(CLOCK.fetch_add(60, Ordering::SeqCst)),
        amend: false,
    };
    crate::stage::commit(r, &opts, &mut Vec::new()).unwrap()
}

pub fn read(r: &Repo, rel: &str) -> String {
    String::from_utf8(worktree::read_file(r, rel).unwrap()).unwrap()
}

/// Run a function that writes to a buffer and return what it wrote.
pub fn capture<F: FnOnce(&mut dyn std::io::Write) -> crate::Result<()>>(f: F) -> String {
    let mut buf = Vec::new();
    f(&mut buf).unwrap();
    String::from_utf8(buf).unwrap()
}

/// Write a commit with the given parents over an empty tree, without touching
/// HEAD. Handy for building arbitrary history graphs.
pub fn raw_commit(r: &Repo, parents: &[crate::id::Id], time: i64, msg: &str) -> crate::id::Id {
    let tree = crate::tree::build(&r.store, &crate::tree::FileMap::new()).unwrap();
    crate::commit::Commit {
        tree,
        parents: parents.to_vec(),
        author: "Test User <test@example.com>".into(),
        time,
        message: format!("{msg}\n"),
    }
    .write(&r.store)
    .unwrap()
}

/// A random history graph: commit `i` has 0..=2 parents chosen among earlier
/// commits and a strictly increasing time. Returns the ids in creation order
/// and, for each, the indexes of its parents.
pub fn random_dag(r: &Repo, seed: u64, size: usize) -> (Vec<crate::id::Id>, Vec<Vec<usize>>) {
    let mut state = seed | 1;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let mut ids: Vec<crate::id::Id> = Vec::new();
    let mut parents: Vec<Vec<usize>> = Vec::new();
    for i in 0..size {
        let mut ps: Vec<usize> = Vec::new();
        if i > 0 {
            let count = match next(10) {
                0 => 0,
                1..=6 => 1,
                _ => 2,
            };
            for _ in 0..count {
                let p = if next(2) == 0 {
                    i - 1
                } else {
                    next(i as u64) as usize
                };
                if !ps.contains(&p) {
                    ps.push(p);
                }
            }
        }
        let parent_ids: Vec<crate::id::Id> = ps.iter().map(|&p| ids[p]).collect();
        ids.push(raw_commit(
            r,
            &parent_ids,
            1000 + i as i64,
            &format!("c{i}"),
        ));
        parents.push(ps);
    }
    (ids, parents)
}
