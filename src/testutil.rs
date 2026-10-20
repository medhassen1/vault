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
