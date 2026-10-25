mod common;

use common::*;

/// A repository with `n` edits of one sizeable file plus a couple of others.
fn history(name: &str, n: usize) -> std::path::PathBuf {
    let d = repo(name);
    let body: String = (0..300)
        .map(|i| format!("line {i}: some shared text\n"))
        .collect();
    for v in 0..n {
        let text = body.replacen("line 5:", &format!("LINE {v}:"), 1);
        commit_file(&d, "doc.txt", &text, &format!("edit {v}"));
    }
    commit_file(&d, "src/main.rs", "fn main() {}\n", "add main");
    d
}

fn field(report: &str, key: &str) -> String {
    report
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key}: ")))
        .unwrap_or_else(|| panic!("no {key} in {report}"))
        .to_string()
}

#[test]
fn gc_packs_the_store_and_history_keeps_working() {
    let d = history("st-gc", 10);
    let log_before = vault(&d, &["log", "--oneline"]).ok();
    let before = vault(&d, &["count-objects", "-v"]).ok();
    assert_eq!(field(&before, "packs"), "0");

    let out = vault(&d, &["gc"]).ok();
    assert!(out.starts_with("Packed "), "{out}");

    let after = vault(&d, &["count-objects", "-v"]).ok();
    assert_eq!(field(&after, "packs"), "1");
    assert_eq!(field(&after, "count"), "0");
    assert!(
        field(&after, "deltas").parse::<usize>().unwrap() >= 5,
        "{after}"
    );
    assert_eq!(vault(&d, &["log", "--oneline"]).ok(), log_before);
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    vault(&d, &["fsck", "-q"]).ok();
}

#[test]
fn checking_out_old_commits_reads_deltified_blobs_correctly() {
    let d = history("st-checkout", 8);
    let old = vault(&d, &["log", "--oneline"]).ok();
    let id = old
        .lines()
        .nth(5)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    vault(&d, &["checkout", &id]).ok();
    let expected = read(&d, "doc.txt");
    vault(&d, &["checkout", "main"]).ok();
    vault(&d, &["gc"]).ok();
    vault(&d, &["checkout", &id]).ok();
    assert_eq!(read(&d, "doc.txt"), expected);
    vault(&d, &["checkout", "main"]).ok();
    assert!(read(&d, "doc.txt").contains("LINE 7:"));
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn work_after_gc_mixes_loose_and_packed_objects() {
    let d = history("st-mixed", 4);
    vault(&d, &["gc"]).ok();
    commit_file(&d, "new.txt", "after gc\n", "later");
    let c = vault(&d, &["count-objects", "-v"]).ok();
    assert_eq!(field(&c, "count"), "3");
    vault(&d, &["fsck", "-q"]).ok();
    vault(&d, &["repack", "-d"]).ok();
    let c = vault(&d, &["count-objects", "-v"]).ok();
    assert_eq!(
        (field(&c, "count").as_str(), field(&c, "packs").as_str()),
        ("0", "2")
    );
    vault(&d, &["repack", "-a", "-d"]).ok();
    assert_eq!(
        field(&vault(&d, &["count-objects", "-v"]).ok(), "packs"),
        "1"
    );
}
