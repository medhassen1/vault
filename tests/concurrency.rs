//! Several `vault` processes working in one repository at once.

mod common;

use common::{commit_file, repo, vault, write};
use std::process::{Command, Stdio};

/// Start `vault <args>` in `dir` without waiting for it.
fn spawn(dir: &std::path::Path, args: &[&str]) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_vault"))
        .current_dir(dir)
        .args(args)
        .env("VAULT_AUTHOR_NAME", "Test Author")
        .env("VAULT_AUTHOR_EMAIL", "author@example.com")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn finish(children: Vec<std::process::Child>) -> Vec<(bool, String)> {
    children
        .into_iter()
        .map(|c| {
            let o = c.wait_with_output().unwrap();
            (
                o.status.success(),
                String::from_utf8_lossy(&o.stderr).into_owned(),
            )
        })
        .collect()
}

#[test]
fn concurrent_adds_lose_no_staged_file() {
    let r = repo("conc-add");
    commit_file(&r, "base.txt", "base\n", "base");
    for i in 0..12 {
        write(&r, &format!("f{i}.txt"), &format!("{i}\n"));
    }
    let children: Vec<_> = (0..12)
        .map(|i| spawn(&r, &["add", &format!("f{i}.txt")]))
        .collect();
    for (ok, err) in finish(children) {
        assert!(ok, "add failed: {err}");
    }
    let staged = vault(&r, &["ls-files"]).ok();
    assert_eq!(staged.lines().count(), 13, "an add was lost:\n{staged}");
}

#[test]
fn concurrent_commits_all_land_in_a_linear_history() {
    let r = repo("conc-commit");
    commit_file(&r, "base.txt", "base\n", "base");
    let children: Vec<_> = (0..10)
        .map(|i| {
            spawn(
                &r,
                &["commit", "--allow-empty", "-m", &format!("empty {i}")],
            )
        })
        .collect();
    for (ok, err) in finish(children) {
        assert!(ok, "commit failed: {err}");
    }
    let log = vault(&r, &["log", "--oneline"]).ok();
    assert_eq!(log.lines().count(), 11, "a commit was lost:\n{log}");
    // Linear: no commit is a merge and each has one parent.
    assert_eq!(
        vault(&r, &["log", "--oneline", "--merges"])
            .ok()
            .lines()
            .count(),
        0
    );
    assert_eq!(vault(&r, &["fsck"]).code, 0);
}

#[test]
fn a_mix_of_commands_leaves_a_consistent_repository() {
    let r = repo("conc-mix");
    commit_file(&r, "base.txt", "base\n", "base");
    let mut children = Vec::new();
    for i in 0..6 {
        write(&r, &format!("n{i}.txt"), "x\n");
        children.push(spawn(&r, &["add", &format!("n{i}.txt")]));
        children.push(spawn(&r, &["branch", &format!("b{i}")]));
        children.push(spawn(&r, &["tag", &format!("t{i}")]));
    }
    children.push(spawn(&r, &["gc"]));
    children.push(spawn(&r, &["config", "user.name", "Someone"]));
    for (ok, err) in finish(children) {
        assert!(ok, "{err}");
    }
    assert_eq!(vault(&r, &["branch"]).ok().lines().count(), 7);
    assert_eq!(vault(&r, &["tag"]).ok().lines().count(), 6);
    assert_eq!(vault(&r, &["ls-files"]).ok().lines().count(), 7);
    assert_eq!(vault(&r, &["fsck"]).code, 0);
    assert!(
        !r.join(".vault/vault.lock").exists(),
        "no lock may be left behind"
    );
}

#[test]
fn a_held_lock_makes_other_commands_wait_then_fail_with_a_clear_message() {
    let r = repo("conc-held");
    commit_file(&r, "a.txt", "1\n", "one");
    std::fs::write(r.join(".vault/vault.lock"), "99999\n").unwrap();
    let started = std::time::Instant::now();
    let out = vault(&r, &["commit", "--allow-empty", "-m", "blocked"]);
    assert_eq!(out.code, 1);
    assert!(
        out.stderr.contains("locked by another operation"),
        "{}",
        out.stderr
    );
    assert!(
        started.elapsed() >= std::time::Duration::from_secs(4),
        "it should have waited for the lock"
    );
    // Read-only commands do not care.
    assert!(vault(&r, &["log", "--oneline"]).ok().contains("one"));
    assert!(vault(&r, &["status"]).code == 0);
    std::fs::remove_file(r.join(".vault/vault.lock")).unwrap();
    vault(&r, &["commit", "--allow-empty", "-m", "unblocked"]).ok();
}
