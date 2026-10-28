mod common;

use common::*;
use std::fs;

#[test]
fn file_names_with_spaces_and_unicode() {
    let d = repo("names");
    write(&d, "my file.txt", "spaces\n");
    write(&d, "dir with space/naïve café.md", "unicode\n");
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "odd names"]).ok();
    let listing = vault(&d, &["ls-tree", "-r", "HEAD"]).ok();
    assert!(
        listing.contains("\tmy file.txt\n") && listing.contains("\tdir with space/naïve café.md\n"),
        "{listing}"
    );
    fs::remove_dir_all(d.join("dir with space")).unwrap();
    vault(&d, &["reset", "--hard"]).ok();
    assert_eq!(read(&d, "dir with space/naïve café.md"), "unicode\n");
}

#[test]
fn empty_files_are_tracked() {
    let d = repo("empty-file");
    write(&d, "empty", "");
    vault(&d, &["add", "empty"]).ok();
    vault(&d, &["commit", "-m", "empty file"]).ok();
    fs::remove_file(d.join("empty")).unwrap();
    assert_eq!(vault(&d, &["status", "-s"]).ok(), " D empty\n");
    vault(&d, &["restore", "empty"]).ok();
    assert_eq!(fs::read(d.join("empty")).unwrap().len(), 0);
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn nested_branch_names() {
    let d = repo("nested-branches");
    commit_file(&d, "f", "1\n", "c1");
    vault(&d, &["branch", "feature/login"]).ok();
    vault(&d, &["branch", "feature/signup", "HEAD"]).ok();
    assert_eq!(
        vault(&d, &["branch"]).ok(),
        "  feature/login\n  feature/signup\n* main\n"
    );
    vault(&d, &["checkout", "feature/login"]).ok();
    assert!(vault(&d, &["status"])
        .ok()
        .starts_with("On branch feature/login"));
    vault(&d, &["checkout", "main"]).ok();
    vault(&d, &["branch", "-d", "feature/login"]).ok();
    vault(&d, &["branch", "-d", "feature/signup"]).ok();
    assert!(
        !d.join(".vault/refs/heads/feature").exists(),
        "namespace directory removed"
    );
    assert!(vault(&d, &["branch", "bad..name"])
        .fail()
        .contains("invalid name"));
    assert!(vault(&d, &["branch", "-x"]).code == 2);
}

#[test]
fn many_files_and_directories() {
    let d = repo("many");
    for i in 0..300 {
        write(
            &d,
            &format!("dir{}/sub{}/file{i}.txt", i % 7, i % 3),
            &format!("content {i}\n").repeat(5),
        );
    }
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "bulk"]).ok();
    assert_eq!(vault(&d, &["ls-files"]).ok().lines().count(), 300);
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    write(&d, "dir3/sub0/file3.txt", "changed\n");
    assert_eq!(
        vault(&d, &["status", "-s"]).ok(),
        " M dir3/sub0/file3.txt\n"
    );
    vault(&d, &["commit", "-am", "tweak"]).ok();
    let diff = vault(&d, &["diff", "HEAD~1", "HEAD", "--stat"]).ok();
    assert!(diff.contains("1 file changed"), "{diff}");
    fs::remove_dir_all(d.join("dir0")).unwrap();
    vault(&d, &["reset", "--hard"]).ok();
    assert!(d.join("dir0/sub0").exists());
}

#[test]
fn identical_files_share_one_object() {
    let d = repo("dedup");
    for name in ["a", "b", "c", "nested/d"] {
        write(&d, name, "exactly the same bytes\n");
    }
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "copies"]).ok();
    let ids: std::collections::BTreeSet<String> = vault(&d, &["ls-tree", "-r", "HEAD"])
        .ok()
        .lines()
        .map(|l| l.split_whitespace().nth(2).unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 1, "four copies, one blob");
}

#[test]
fn ignored_directory_patterns_apply_at_depth() {
    let d = repo("ignore-depth");
    write(&d, ".vaultignore", "node_modules/\n/dist\n*.tmp\n");
    write(&d, "node_modules/pkg/index.js", "x");
    write(&d, "web/node_modules/pkg/index.js", "x");
    write(&d, "dist/bundle.js", "x");
    write(&d, "web/dist/keep.js", "x");
    write(&d, "web/cache.tmp", "x");
    write(&d, "web/app.js", "x");
    vault(&d, &["add", "."]).ok();
    assert_eq!(
        vault(&d, &["ls-files"]).ok(),
        ".vaultignore\nweb/app.js\nweb/dist/keep.js\n"
    );
}

#[test]
fn file_replaced_by_directory_and_back() {
    let d = repo("file-dir");
    commit_file(&d, "thing", "i am a file\n", "file");
    vault(&d, &["checkout", "-b", "dirs"]).ok();
    vault(&d, &["rm", "thing"]).ok();
    commit_file(&d, "thing/inner.txt", "now a directory\n", "directory");
    vault(&d, &["checkout", "main"]).ok();
    assert_eq!(read(&d, "thing"), "i am a file\n");
    vault(&d, &["checkout", "dirs"]).ok();
    assert_eq!(read(&d, "thing/inner.txt"), "now a directory\n");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn commit_dates_are_recorded_in_utc() {
    let d = repo("dates");
    write(&d, "f", "x\n");
    vault(&d, &["add", "f"]).ok();
    vault_at(&d, Some("1700000000"), &["commit", "-m", "dated"]).ok();
    let log = vault(&d, &["log"]).ok();
    assert!(log.contains("Date:   2023-11-14 22:13:20 +0000"), "{log}");
}

#[test]
fn log_follows_history_after_reset_and_branch_switch() {
    let d = repo("log-history");
    for i in 1..=4 {
        commit_file(&d, "f", &format!("{i}\n"), &format!("commit {i}"));
    }
    vault(&d, &["branch", "tip"]).ok();
    vault(&d, &["reset", "--hard", "HEAD~2"]).ok();
    assert_eq!(vault(&d, &["log", "--oneline"]).ok().lines().count(), 2);
    assert_eq!(
        vault(&d, &["log", "--oneline", "tip"]).ok().lines().count(),
        4
    );
    assert_eq!(
        vault(&d, &["log", "--oneline", "-n", "3", "tip"])
            .ok()
            .lines()
            .count(),
        3
    );
    assert!(vault(&d, &["log", "-n", "many"]).code == 2);
}

#[test]
fn unrepresentable_files_are_skipped_with_a_warning_and_never_break_status() {
    let r = repo("edge-skip");
    write(&r, "ok.txt", "fine\n");
    std::os::unix::fs::symlink("ok.txt", r.join("link")).unwrap();
    write(&r, "bad\nname", "x");
    let added = vault(&r, &["add", "."]);
    assert_eq!(added.code, 0, "{}", added.stderr);
    assert!(
        added
            .stderr
            .contains("skipped link: symbolic links are not supported"),
        "{}",
        added.stderr
    );
    assert!(added.stderr.contains("bad\\nname"), "{}", added.stderr);
    assert_eq!(vault(&r, &["ls-files"]).ok().trim(), "ok.txt");
    vault(&r, &["commit", "-m", "one"]).ok();
    let status = vault(&r, &["status"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    assert!(
        status.stdout.contains("nothing to commit") || status.stdout.contains("working tree clean"),
        "{}",
        status.stdout
    );
    // Naming a symlink or an odd file explicitly is an error, not a silent skip.
    assert!(vault(&r, &["add", "link"]).fail().contains("symbolic link"));
    assert!(vault(&r, &["add", "bad\nname"])
        .fail()
        .contains("unsupported file name"));
}

#[test]
fn unreadable_files_are_named_in_the_error() {
    let r = repo("edge-perm");
    write(&r, "locked.txt", "secret\n");
    let path = r.join("locked.txt");
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o000);
    std::fs::set_permissions(&path, perms.clone()).unwrap();
    let readable_anyway = std::fs::read(&path).is_ok(); // running as root
    let out = vault(&r, &["add", "locked.txt"]);
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o644);
    std::fs::set_permissions(&path, perms).unwrap();
    if !readable_anyway {
        assert!(out.stderr.contains("locked.txt"), "{}", out.stderr);
        assert_eq!(out.code, 1);
    }
}
