mod common;

use common::*;
use std::fs;

#[test]
fn init_add_commit_log_cycle() {
    let d = temp_dir("cycle");
    let out = vault(&d, &["init"]).ok();
    assert!(
        out.starts_with("Initialized empty vault repository in "),
        "{out}"
    );
    assert!(d.join(".vault/HEAD").is_file());

    write(&d, "hello.txt", "hello\n");
    let status = vault(&d, &["status"]).ok();
    assert!(
        status.contains("No commits yet") && status.contains("Untracked files:\n\thello.txt"),
        "{status}"
    );

    vault(&d, &["add", "hello.txt"]).ok();
    let status = vault(&d, &["status"]).ok();
    assert!(
        status.contains("Changes to be committed:\n\tnew file:  hello.txt"),
        "{status}"
    );

    let c = vault(&d, &["commit", "-m", "first"]).ok();
    assert!(c.starts_with("[main (root-commit) "), "{c}");
    assert!(vault(&d, &["status"])
        .ok()
        .contains("nothing to commit, working tree clean"));

    commit_file(&d, "hello.txt", "hello world\n", "second");
    let log = vault(&d, &["log", "--oneline"]).ok();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0].ends_with("(HEAD -> main) second") && lines[1].ends_with("first"),
        "{log}"
    );
    let full = vault(&d, &["log", "-n", "1"]).ok();
    assert!(
        full.contains("Author: Test Author <author@example.com>") && full.contains("    second"),
        "{full}"
    );
}

#[test]
fn commit_ids_are_deterministic_for_identical_history() {
    let make = |name: &str| {
        let d = temp_dir(name);
        vault(&d, &["init"]).ok();
        write(&d, "a.txt", "content\n");
        write(&d, "dir/b.txt", "more\n");
        vault(&d, &["add", "."]).ok();
        vault_at(&d, Some("1700000000"), &["commit", "-m", "snapshot"]).ok();
        vault(&d, &["log", "--oneline"]).ok()
    };
    assert_eq!(make("det-a"), make("det-b"));
}

#[test]
fn missing_identity_is_reported() {
    let d = temp_dir("noid");
    std::process::Command::new(env!("CARGO_BIN_EXE_vault"))
        .current_dir(&d)
        .arg("init")
        .output()
        .unwrap();
    write(&d, "f", "x");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_vault"))
            .current_dir(&d)
            .args(args)
            .env_remove("VAULT_AUTHOR_NAME")
            .env_remove("VAULT_AUTHOR_EMAIL")
            .output()
            .unwrap()
    };
    assert!(run(&["add", "f"]).status.success());
    let o = run(&["commit", "-m", "m"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stderr).contains("author identity unknown"));
    vault(&d, &["config", "user.name", "Configured"]).ok();
    vault(&d, &["config", "user.email", "c@example.com"]).ok();
    let o = run(&["commit", "-m", "m"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(vault(&d, &["log"])
        .ok()
        .contains("Author: Configured <c@example.com>"));
}

#[test]
fn works_from_subdirectories() {
    let d = repo("subdir");
    write(&d, "src/lib.rs", "pub fn f() {}\n");
    write(&d, "README.md", "readme\n");
    let src = d.join("src");
    vault(&src, &["add", "lib.rs"]).ok();
    vault(&src, &["add", "../README.md"]).ok();
    assert_eq!(vault(&src, &["ls-files"]).ok(), "README.md\nsrc/lib.rs\n");
    vault(&src, &["commit", "-m", "from subdir"]).ok();
    assert!(vault(&src, &["add", "../../outside"])
        .fail()
        .contains("outside the repository"));
}

#[test]
fn vaultignore_hides_files_everywhere() {
    let d = repo("ignore");
    write(&d, ".vaultignore", "*.log\nbuild/\n!keep.log\n");
    write(&d, "a.log", "x");
    write(&d, "keep.log", "x");
    write(&d, "build/out", "x");
    write(&d, "sub/deep/b.log", "x");
    write(&d, "src/main.rs", "x");
    let status = vault(&d, &["status"]).ok();
    assert!(
        !status.contains("a.log") && !status.contains("build") && !status.contains("b.log"),
        "{status}"
    );
    assert!(
        status.contains("keep.log") && status.contains("src/"),
        "{status}"
    );
    vault(&d, &["add", "."]).ok();
    assert_eq!(
        vault(&d, &["ls-files"]).ok(),
        ".vaultignore\nkeep.log\nsrc/main.rs\n"
    );
    assert!(vault(&d, &["add", "a.log"]).fail().contains("ignored"));
}

#[test]
fn deleting_and_renaming_files_is_tracked_by_add() {
    let d = repo("delete");
    commit_file(&d, "old.txt", "content\n", "add old");
    fs::rename(d.join("old.txt"), d.join("new.txt")).unwrap();
    vault(&d, &["add", "."]).ok();
    let status = vault(&d, &["status"]).ok();
    assert!(
        status.contains("deleted:   old.txt") && status.contains("new file:  new.txt"),
        "{status}"
    );
    vault(&d, &["commit", "-m", "rename"]).ok();
    assert_eq!(
        vault(&d, &["ls-tree", "-r", "HEAD"]).ok().lines().count(),
        1
    );
}

#[test]
fn executable_bit_survives_commit_and_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let d = repo("exec");
    write(&d, "run.sh", "#!/bin/sh\necho hi\n");
    fs::set_permissions(d.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "script"]).ok();
    vault(&d, &["checkout", "-b", "other"]).ok();
    commit_file(&d, "other.txt", "o\n", "other");
    vault(&d, &["checkout", "main"]).ok();
    let mode = fs::metadata(d.join("run.sh")).unwrap().permissions().mode();
    assert_eq!(mode & 0o111, 0o111);
    assert!(vault(&d, &["ls-tree", "HEAD"]).ok().contains("100755 blob"));
}

#[test]
fn large_and_binary_files_round_trip() {
    let d = repo("blobs");
    let big: String = (0..5000)
        .map(|i| format!("line {i} of a fairly repetitive text file\n"))
        .collect();
    write(&d, "big.txt", &big);
    let bytes: Vec<u8> = (0..=255u8).cycle().take(10_000).collect();
    fs::write(d.join("data.bin"), &bytes).unwrap();
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "blobs"]).ok();
    fs::remove_file(d.join("big.txt")).unwrap();
    fs::remove_file(d.join("data.bin")).unwrap();
    vault(&d, &["reset", "--hard"]).ok();
    assert_eq!(read(&d, "big.txt"), big);
    assert_eq!(fs::read(d.join("data.bin")).unwrap(), bytes);
    let stored: u64 = walk_size(&d.join(".vault/objects"));
    assert!(
        stored < (big.len() as u64 + 10_000) / 2,
        "compression should help: {stored}"
    );
}

fn walk_size(dir: &std::path::Path) -> u64 {
    let mut total = 0;
    for e in fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        let m = e.metadata().unwrap();
        total += if m.is_dir() {
            walk_size(&e.path())
        } else {
            m.len()
        };
    }
    total
}
