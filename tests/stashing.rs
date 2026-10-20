mod common;

use common::*;

#[test]
fn stash_push_and_pop_round_trip() {
    let d = repo("stash-cli");
    commit_file(&d, "a.txt", "one\n", "base");
    write(&d, "a.txt", "two\n");
    write(&d, "new.txt", "fresh\n");
    vault(&d, &["add", "new.txt"]).ok();
    let out = vault(&d, &["stash"]).ok();
    assert!(
        out.contains("Saved working directory and index state WIP on main:"),
        "{out}"
    );
    assert_eq!(read(&d, "a.txt"), "one\n");
    assert!(!d.join("new.txt").exists());
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");

    let list = vault(&d, &["stash", "list"]).ok();
    assert!(list.starts_with("stash@{0}: WIP on main: "), "{list}");

    vault(&d, &["stash", "pop"]).ok();
    assert_eq!(read(&d, "a.txt"), "two\n");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), " M a.txt\nA  new.txt\n");
    assert_eq!(vault(&d, &["stash", "list"]).ok(), "");
}

#[test]
fn stash_with_message_apply_drop_and_clear() {
    let d = repo("stash-cli-more");
    commit_file(&d, "a.txt", "one\n", "base");
    write(&d, "a.txt", "wip 1\n");
    vault(&d, &["stash", "push", "-m", "first idea"]).ok();
    write(&d, "a.txt", "wip 2\n");
    vault(&d, &["stash", "-m", "second idea"]).ok();
    let list = vault(&d, &["stash", "list"]).ok();
    assert_eq!(
        list,
        "stash@{0}: On main: second idea\nstash@{1}: On main: first idea\n"
    );

    vault(&d, &["stash", "apply", "stash@{1}"]).ok();
    assert_eq!(read(&d, "a.txt"), "wip 1\n");
    vault(&d, &["restore", "a.txt"]).ok();
    assert!(vault(&d, &["stash", "drop", "1"])
        .ok()
        .contains("Dropped stash@{1}"));
    assert!(vault(&d, &["stash", "clear"])
        .ok()
        .contains("Dropped 1 stash entry"));
    assert!(vault(&d, &["stash", "pop"]).fail().contains("stash@{0}"));
}

#[test]
fn stash_reports_nothing_to_save_and_bad_usage() {
    let d = repo("stash-cli-edge");
    commit_file(&d, "a.txt", "one\n", "base");
    assert!(vault(&d, &["stash"])
        .ok()
        .contains("No local changes to save"));
    assert_eq!(vault(&d, &["stash", "frobnicate"]).code, 2);
    assert!(vault(&d, &["stash", "pop", "latest"])
        .fail()
        .contains("not a stash reference"));
}

#[test]
fn stash_pop_conflict_stops_and_keeps_the_entry() {
    let d = repo("stash-cli-conflict");
    commit_file(&d, "a.txt", "1\n2\n3\n", "base");
    write(&d, "a.txt", "1\n2\nstashed\n");
    vault(&d, &["stash"]).ok();
    commit_file(&d, "a.txt", "1\n2\nupstream\n", "upstream change");
    let res = vault(&d, &["stash", "pop"]);
    assert_eq!(res.code, 1);
    assert!(res.stdout.contains("CONFLICT"), "{}", res.stdout);
    assert!(read(&d, "a.txt").contains("<<<<<<< Updated upstream"));
    assert!(vault(&d, &["stash", "list"]).ok().contains("stash@{0}"));
}

#[test]
fn stash_show_and_branch() {
    let d = repo("stash-cli-show");
    commit_file(&d, "a.txt", "one\n", "base");
    write(&d, "a.txt", "two\n");
    vault(&d, &["stash"]).ok();
    let shown = vault(&d, &["stash", "show"]).ok();
    assert!(shown.contains("-one") && shown.contains("+two"), "{shown}");
    commit_file(&d, "b.txt", "moved on\n", "main moves");

    let out = vault(&d, &["stash", "branch", "rescue"]).ok();
    assert!(out.contains("Switched to branch 'rescue'"), "{out}");
    assert_eq!(read(&d, "a.txt"), "two\n");
    assert!(!d.join("b.txt").exists());
    assert!(vault(&d, &["branch"]).ok().contains("* rescue"));
    assert_eq!(vault(&d, &["stash", "list"]).ok(), "");
    assert_eq!(vault(&d, &["stash", "branch"]).code, 2);
}
