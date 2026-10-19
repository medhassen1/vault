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
