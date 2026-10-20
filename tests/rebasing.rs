mod common;

use common::*;

fn diverged(name: &str) -> std::path::PathBuf {
    let d = repo(name);
    commit_file(&d, "f.txt", "1\n2\n3\n4\n5\n", "base");
    vault(&d, &["checkout", "-b", "feature"]).ok();
    commit_file(&d, "one.txt", "feature one\n", "feature: one");
    commit_file(&d, "two.txt", "feature two\n", "feature: two");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "ONE\n2\n3\n4\n5\n", "main: edit");
    vault(&d, &["checkout", "feature"]).ok();
    d
}

#[test]
fn rebase_replays_commits_linearly() {
    let d = diverged("rebase-cli");
    let out = vault(&d, &["rebase", "main"]).ok();
    assert!(out.contains("Rebasing (1/2): feature: one"), "{out}");
    assert!(out.contains("Rebasing (2/2): feature: two"), "{out}");
    assert!(
        out.contains("Successfully rebased and updated refs/heads/feature."),
        "{out}"
    );
    let log = vault(&d, &["log", "--oneline"]).ok();
    let subjects: Vec<&str> = log.lines().map(|l| l.split_once(' ').unwrap().1).collect();
    assert_eq!(subjects.len(), 4, "{log}");
    assert!(subjects[0].ends_with("feature: two"), "{log}");
    assert_eq!(read(&d, "f.txt"), "ONE\n2\n3\n4\n5\n");
    assert!(vault(&d, &["log", "--graph"])
        .ok()
        .lines()
        .all(|l| !l.contains('|')));
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    assert!(vault(&d, &["rebase", "main"])
        .ok()
        .contains("Current branch is up to date."));
}

fn conflicting(name: &str) -> std::path::PathBuf {
    let d = repo(name);
    commit_file(&d, "f.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "feature"]).ok();
    commit_file(&d, "f.txt", "1\nFEATURE\n3\n", "feature edit");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "1\nMAIN\n3\n", "main edit");
    vault(&d, &["checkout", "feature"]).ok();
    d
}

#[test]
fn rebase_conflict_then_continue() {
    let d = conflicting("rebase-cli-continue");
    let res = vault(&d, &["rebase", "main"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout
            .contains("CONFLICT (content): Merge conflict in f.txt"),
        "{}",
        res.stdout
    );
    assert!(res.stdout.contains("rebase --continue"), "{}", res.stdout);
    assert!(vault(&d, &["checkout", "main"])
        .fail()
        .contains("rebase is in progress"));
    assert!(vault(&d, &["reset", "--hard"])
        .fail()
        .contains("rebase --abort"));
    assert!(vault(&d, &["rebase", "--continue"])
        .fail()
        .contains("unresolved conflicts"));
    assert!(vault(&d, &["merge", "main"])
        .fail()
        .contains("rebase is in progress"));

    write(&d, "f.txt", "1\nBOTH\n3\n");
    vault(&d, &["add", "f.txt"]).ok();
    let out = vault(&d, &["rebase", "--continue"]).ok();
    assert!(out.contains("Successfully rebased"), "{out}");
    assert_eq!(read(&d, "f.txt"), "1\nBOTH\n3\n");
    assert!(vault(&d, &["rebase", "--continue"])
        .fail()
        .contains("no rebase in progress"));
}

#[test]
fn rebase_abort_and_skip() {
    let d = conflicting("rebase-cli-abort");
    vault(&d, &["rebase", "main"]);
    let out = vault(&d, &["rebase", "--abort"]).ok();
    assert!(out.contains("Rebase aborted"), "{out}");
    assert_eq!(read(&d, "f.txt"), "1\nFEATURE\n3\n");
    assert!(vault(&d, &["branch"]).ok().contains("* feature"));

    vault(&d, &["rebase", "main"]);
    let out = vault(&d, &["rebase", "--skip"]).ok();
    assert!(out.contains("Successfully rebased"), "{out}");
    assert_eq!(read(&d, "f.txt"), "1\nMAIN\n3\n");
}

#[test]
fn rebase_usage_and_errors() {
    let d = diverged("rebase-cli-usage");
    assert_eq!(vault(&d, &["rebase"]).code, 2);
    assert_eq!(vault(&d, &["rebase", "a", "b"]).code, 2);
    assert!(vault(&d, &["rebase", "nope"]).fail().contains("nope"));
    write(&d, "one.txt", "dirty\n");
    assert!(vault(&d, &["rebase", "main"]).fail().contains("one.txt"));
    assert!(vault(&d, &["rebase", "--abort"])
        .fail()
        .contains("no rebase in progress"));
}

#[test]
fn rebase_onto_moves_only_the_commits_after_upstream() {
    let d = repo("rebase-onto-cli");
    commit_file(&d, "a.txt", "1\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "t.txt", "t\n", "topic work");
    vault(&d, &["checkout", "-b", "feature"]).ok();
    commit_file(&d, "f.txt", "f\n", "feature work");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "m.txt", "m\n", "main work");
    vault(&d, &["checkout", "feature"]).ok();
    let out = vault(&d, &["rebase", "--onto", "main", "topic"]).ok();
    assert!(out.contains("Rebasing (1/1): feature work"), "{out}");
    assert!(d.join("f.txt").exists() && d.join("m.txt").exists());
    assert!(!d.join("t.txt").exists());
    assert_eq!(vault(&d, &["rebase", "--onto", "main"]).code, 2);
}
