mod common;

use common::*;
use std::fs;

#[test]
fn diff_variants() {
    let d = repo("diffs");
    commit_file(&d, "a.txt", "1\n2\n3\n", "c1");
    commit_file(&d, "b.txt", "bee\n", "c2");
    write(&d, "a.txt", "1\ntwo\n3\n");
    let wt = vault(&d, &["diff"]).ok();
    assert!(wt.contains("-2\n+two") && !wt.contains("b.txt"), "{wt}");
    assert_eq!(vault(&d, &["diff", "--staged"]).ok(), "");
    vault(&d, &["add", "a.txt"]).ok();
    assert_eq!(vault(&d, &["diff"]).ok(), "");
    assert!(vault(&d, &["diff", "--staged"]).ok().contains("+two"));
    assert!(vault(&d, &["diff", "--cached", "--", "b.txt"])
        .ok()
        .is_empty());
    vault(&d, &["commit", "-m", "c3"]).ok();
    let between = vault(&d, &["diff", "HEAD~2", "HEAD"]).ok();
    assert!(
        between.contains("a/a.txt")
            && between.contains("b/b.txt")
            && between.contains("new file mode"),
        "{between}"
    );
    let only_b = vault(&d, &["diff", "HEAD~2", "HEAD", "--", "b.txt"]).ok();
    assert!(
        only_b.contains("b.txt") && !only_b.contains("a.txt"),
        "{only_b}"
    );
    write(&d, "a.txt", "changed again\n");
    assert!(vault(&d, &["diff", "HEAD~1"])
        .ok()
        .contains("+changed again"));
}

#[test]
fn plumbing_commands() {
    let d = repo("plumbing");
    commit_file(&d, "dir/file.txt", "payload\n", "c1");
    assert_eq!(vault(&d, &["cat-file", "-t", "HEAD"]).ok(), "commit\n");
    let listing = vault(&d, &["ls-tree", "HEAD"]).ok();
    assert!(
        listing.contains("40000 tree") && listing.ends_with("\tdir\n"),
        "{listing}"
    );
    let deep = vault(&d, &["ls-tree", "-r", "HEAD"]).ok();
    let blob = deep.split_whitespace().nth(2).unwrap().to_string();
    assert_eq!(vault(&d, &["cat-file", "-t", &blob]).ok(), "blob\n");
    assert_eq!(vault(&d, &["cat-file", "-s", &blob]).ok(), "8\n");
    assert_eq!(vault(&d, &["cat-file", "-p", &blob]).ok(), "payload\n");
    assert_eq!(vault(&d, &["show", &blob]).ok(), "payload\n");

    write(&d, "loose.txt", "loose\n");
    let id = vault(&d, &["hash-object", "loose.txt"]).ok();
    assert!(vault(&d, &["cat-file", "-t", id.trim()])
        .fail()
        .contains("not found"));
    assert_eq!(vault(&d, &["hash-object", "-w", "loose.txt"]).ok(), id);
    assert_eq!(vault(&d, &["cat-file", "-p", id.trim()]).ok(), "loose\n");
    assert!(vault(&d, &["cat-file", "HEAD"]).code == 2);
    assert!(vault(&d, &["cat-file", "-t", "-s", "HEAD"]).code == 2);
}

#[test]
fn corrupted_objects_are_detected() {
    let d = repo("corrupt");
    commit_file(&d, "f.txt", &"important data\n".repeat(20), "c1");
    let deep = vault(&d, &["ls-tree", "-r", "HEAD"]).ok();
    let blob = deep.split_whitespace().nth(2).unwrap().to_string();
    let path = d.join(".vault/objects").join(&blob[..2]).join(&blob[2..]);
    let mut bytes = fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x40;
    fs::write(&path, bytes).unwrap();
    let err = vault(&d, &["cat-file", "-p", &blob]).fail();
    assert!(err.contains("corrupt"), "{err}");
}

#[test]
fn config_commands() {
    let d = repo("config");
    assert!(vault(&d, &["config", "user.name"])
        .fail()
        .contains("not found"));
    vault(&d, &["config", "user.name", "Ada"]).ok();
    vault(&d, &["config", "core.editor", "vi"]).ok();
    assert_eq!(vault(&d, &["config", "user.name"]).ok(), "Ada\n");
    assert_eq!(
        vault(&d, &["config", "--list"]).ok(),
        "user.name=Ada\ncore.editor=vi\n"
    );
}

#[test]
fn usage_and_help() {
    let d = temp_dir("usage");
    let h = vault(&d, &["help"]).ok();
    assert!(
        h.contains("usage: vault <command>") && h.contains("checkout"),
        "{h}"
    );
    assert!(vault(&d, &["--version"]).ok().starts_with("vault 0."));
    let none = vault(&d, &[]);
    assert_eq!(none.code, 2);
    assert!(none.stderr.contains("missing command"));
    let bad = vault(&d, &["frobnicate"]);
    assert_eq!(bad.code, 2);
    assert!(bad.stderr.contains("unknown command"));
    assert_eq!(vault(&d, &["status"]).code, 1);
    assert!(vault(&d, &["status"])
        .stderr
        .contains("not a vault repository"));
    assert_eq!(vault(&d, &["commit"]).code, 2);
    assert_eq!(vault(&d, &["log", "--bogus"]).code, 2);
    vault(&d, &["init", "nested"]).ok();
    assert!(d.join("nested/.vault").is_dir());
    assert!(vault(&d.join("nested"), &["init"])
        .fail()
        .contains("already contains"));
}

#[test]
fn empty_commit_flag_and_messages() {
    let d = repo("empty-commit");
    assert!(vault(&d, &["commit", "-m", "nothing"])
        .fail()
        .contains("nothing to commit"));
    commit_file(&d, "f", "1\n", "c1");
    assert!(vault(&d, &["commit", "-m", "again"])
        .fail()
        .contains("nothing to commit"));
    vault(&d, &["commit", "--allow-empty", "-m", "marker"]).ok();
    vault(
        &d,
        &[
            "commit",
            "--allow-empty",
            "-m",
            "subject",
            "-m",
            "paragraph two",
        ],
    )
    .ok();
    let log = vault(&d, &["log", "-n", "1"]).ok();
    assert!(log.contains("    subject\n\n    paragraph two"), "{log}");
    assert!(vault(&d, &["commit", "--allow-empty", "-m", "  "])
        .fail()
        .contains("empty commit message"));
}
