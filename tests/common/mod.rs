#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn temp_dir(name: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("vault-e2e-{}-{}-{}", std::process::id(), name, n));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.canonicalize().unwrap()
}

pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(self) -> String {
        assert_eq!(self.code, 0, "expected success, stderr: {}", self.stderr);
        self.stdout
    }

    pub fn fail(self) -> String {
        assert_eq!(self.code, 1, "expected failure, stdout: {}", self.stdout);
        self.stderr
    }
}

/// Run `vault` with a fixed identity (and optional fixed time) in `dir`.
pub fn vault_at(dir: &Path, time: Option<&str>, args: &[&str]) -> Out {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_vault"));
    cmd.current_dir(dir)
        .args(args)
        .env("VAULT_AUTHOR_NAME", "Test Author")
        .env("VAULT_AUTHOR_EMAIL", "author@example.com");
    match time {
        Some(t) => cmd.env("VAULT_DATE", t),
        None => cmd.env_remove("VAULT_DATE"),
    };
    let o = cmd.output().expect("run vault");
    Out {
        code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

pub fn vault(dir: &Path, args: &[&str]) -> Out {
    vault_at(dir, None, args)
}

pub fn write(dir: &Path, rel: &str, content: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

pub fn read(dir: &Path, rel: &str) -> String {
    fs::read_to_string(dir.join(rel)).unwrap()
}

/// New initialised repository.
pub fn repo(name: &str) -> PathBuf {
    let d = temp_dir(name);
    vault(&d, &["init"]).ok();
    d
}

/// Write a file, stage everything and commit.
pub fn commit_file(dir: &Path, rel: &str, content: &str, msg: &str) {
    write(dir, rel, content);
    vault(dir, &["add", "."]).ok();
    vault(dir, &["commit", "-m", msg]).ok();
}
