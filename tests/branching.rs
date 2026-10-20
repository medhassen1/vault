mod common;

use common::*;

#[test]
fn branch_checkout_and_return() {
    let d = repo("branching");
    commit_file(&d, "a.txt", "1\n", "one");
    vault(&d, &["checkout", "-b", "feature"]).ok();
    commit_file(&d, "b.txt", "feature only\n", "feature work");
    assert!(d.join("b.txt").exists());
    assert!(vault(&d, &["checkout", "main"])
        .ok()
        .contains("Switched to branch 'main'"));
    assert!(!d.join("b.txt").exists());
    assert_eq!(vault(&d, &["branch"]).ok(), "  feature\n* main\n");
    vault(&d, &["checkout", "feature"]).ok();
    assert_eq!(read(&d, "b.txt"), "feature only\n");
    assert!(vault(&d, &["checkout", "feature"])
        .ok()
        .contains("Already on 'feature'"));
}

#[test]
fn checkout_refuses_to_lose_work() {
    let d = repo("dirty");
    commit_file(&d, "a.txt", "main version\n", "one");
    vault(&d, &["checkout", "-b", "other"]).ok();
    commit_file(&d, "a.txt", "other version\n", "other change");
    vault(&d, &["checkout", "main"]).ok();
    write(&d, "a.txt", "my unsaved edit\n");
    let err = vault(&d, &["checkout", "other"]).fail();
    assert!(err.contains("a.txt (local modifications)"), "{err}");
    assert_eq!(read(&d, "a.txt"), "my unsaved edit\n");
    assert!(vault(&d, &["branch"]).ok().contains("* main"));
    vault(&d, &["reset", "--hard"]).ok();
    vault(&d, &["checkout", "other"]).ok();
    assert_eq!(read(&d, "a.txt"), "other version\n");
}

#[test]
fn detached_head_and_revision_syntax() {
    let d = repo("detached");
    commit_file(&d, "f", "1\n", "c1");
    commit_file(&d, "f", "2\n", "c2");
    commit_file(&d, "f", "3\n", "c3");
    let out = vault(&d, &["checkout", "HEAD~2"]).ok();
    assert!(out.contains("detached HEAD"), "{out}");
    assert_eq!(read(&d, "f"), "1\n");
    assert!(vault(&d, &["status"]).ok().contains("HEAD detached at"));
    assert!(vault(&d, &["branch"])
        .ok()
        .starts_with("* (HEAD detached at "));
    commit_file(&d, "f", "detached edit\n", "orphan");
    assert!(vault(&d, &["log", "--oneline"]).ok().contains("(HEAD)"));
    vault(&d, &["checkout", "main"]).ok();
    assert_eq!(read(&d, "f"), "3\n");
    let first = vault(&d, &["log", "--oneline"]).ok();
    let id = first
        .lines()
        .last()
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    vault(&d, &["checkout", &id]).ok();
    assert_eq!(read(&d, "f"), "1\n");
}

#[test]
fn branch_delete_rules_and_tags() {
    let d = repo("delete-rules");
    commit_file(&d, "f", "1\n", "c1");
    vault(&d, &["branch", "merged"]).ok();
    vault(&d, &["checkout", "-b", "unmerged"]).ok();
    commit_file(&d, "g", "x\n", "only here");
    vault(&d, &["checkout", "main"]).ok();
    assert!(vault(&d, &["branch", "-d", "merged"])
        .ok()
        .contains("Deleted branch merged"));
    assert!(vault(&d, &["branch", "-d", "unmerged"])
        .fail()
        .contains("not fully merged"));
    assert!(vault(&d, &["branch", "-d", "main"])
        .fail()
        .contains("checked-out"));
    vault(&d, &["branch", "-D", "unmerged"]).ok();
    assert_eq!(vault(&d, &["branch"]).ok(), "* main\n");

    vault(&d, &["tag", "v1"]).ok();
    vault(&d, &["tag", "v0", "HEAD"]).ok();
    assert_eq!(vault(&d, &["tag"]).ok(), "v0\nv1\n");
    assert!(vault(&d, &["tag", "v1"]).fail().contains("already exists"));
    vault(&d, &["tag", "-d", "v0"]).ok();
    assert_eq!(vault(&d, &["tag"]).ok(), "v1\n");
    commit_file(&d, "f", "2\n", "c2");
    assert!(vault(&d, &["log", "--oneline"]).ok().contains("(tag: v1)"));
    vault(&d, &["checkout", "v1"]).ok();
    assert_eq!(read(&d, "f"), "1\n");
}

#[test]
fn reset_modes() {
    let d = repo("reset");
    commit_file(&d, "f", "one\n", "c1");
    commit_file(&d, "f", "two\n", "c2");
    vault(&d, &["reset", "--soft", "HEAD~1"]).ok();
    assert_eq!(read(&d, "f"), "two\n");
    assert!(vault(&d, &["status"])
        .ok()
        .contains("Changes to be committed:\n\tmodified:  f"));
    vault(&d, &["reset", "HEAD"]).ok();
    let st = vault(&d, &["status"]).ok();
    assert!(
        st.contains("Changes not staged for commit:\n\tmodified:  f"),
        "{st}"
    );
    write(&d, "scratch", "keep\n");
    let out = vault(&d, &["reset", "--hard", "HEAD"]).ok();
    assert!(out.starts_with("HEAD is now at "), "{out}");
    assert_eq!(read(&d, "f"), "one\n");
    assert_eq!(read(&d, "scratch"), "keep\n");
    assert!(vault(&d, &["reset", "--hard", "nonexistent"])
        .fail()
        .contains("not found"));
}

#[test]
fn abbreviated_ids_resolve() {
    let d = repo("abbrev");
    commit_file(&d, "f", "1\n", "c1");
    commit_file(&d, "f", "2\n", "c2");
    let log = vault(&d, &["log", "--oneline"]).ok();
    let short = log
        .lines()
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(short.len(), 8);
    let shown = vault(&d, &["show", &short]).ok();
    assert!(shown.contains("c1") && shown.contains("+1"), "{shown}");
    assert!(vault(&d, &["show", "abc"]).fail().contains("not found"));
}

#[test]
fn amend_rewrites_the_tip_only() {
    let d = repo("amend");
    commit_file(&d, "f", "1\n", "first");
    commit_file(&d, "f", "2\n", "second");
    write(&d, "g", "extra\n");
    vault(&d, &["add", "g"]).ok();
    let out = vault(&d, &["commit", "--amend", "-m", "second (fixed)"]).ok();
    assert!(out.contains("(amend)"), "{out}");
    let log = vault(&d, &["log", "--oneline"]).ok();
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(
        log.contains("second (fixed)") && !log.contains(") second\n"),
        "{log}"
    );
    assert!(vault(&d, &["ls-files"]).ok().contains("g"));
    let kept = vault(&d, &["commit", "--amend"]).ok();
    assert!(kept.contains("second (fixed)"), "{kept}");
}
