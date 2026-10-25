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

#[test]
fn fsck_reports_a_corrupted_pack_and_exits_nonzero() {
    let d = history("st-fsck-bad", 4);
    vault(&d, &["gc"]).ok();
    let pack_dir = d.join(".vault/objects/pack");
    let pack = std::fs::read_dir(&pack_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "pack"))
        .unwrap();
    let mut bytes = std::fs::read(&pack).unwrap();
    bytes[30] ^= 0xff;
    std::fs::write(&pack, bytes).unwrap();
    let out = vault(&d, &["fsck"]);
    assert_eq!(out.code, 1, "{}{}", out.stdout, out.stderr);
    assert!(
        out.stdout.contains("error:") && out.stdout.contains("problem(s) found"),
        "{}",
        out.stdout
    );
    // `verify` is the same check under another name.
    assert_eq!(vault(&d, &["verify", "-q"]).code, 1);
}

#[test]
fn fsck_reports_a_missing_object() {
    let d = history("st-fsck-missing", 2);
    let objects = d.join(".vault/objects");
    let victim = std::fs::read_dir(&objects)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir() && p.file_name().unwrap().len() == 2)
        .flat_map(|dir| std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()))
        .next()
        .unwrap();
    std::fs::remove_file(victim).unwrap();
    let out = vault(&d, &["fsck"]);
    assert_eq!(out.code, 1);
    assert!(out.stdout.contains("missing object"), "{}", out.stdout);
}

#[test]
fn fsck_lists_dangling_objects_on_request() {
    let d = history("st-dangling", 2);
    write(&d, "orphan.txt", "never committed\n");
    let out = vault(&d, &["hash-object", "-w", "orphan.txt"]).ok();
    let id = out.trim();
    let plain = vault(&d, &["fsck"]).ok();
    assert!(plain.contains("1 dangling"), "{plain}");
    assert!(!plain.contains(id));
    let listed = vault(&d, &["fsck", "--dangling"]).ok();
    assert!(listed.contains(&format!("dangling blob {id}")), "{listed}");
}

#[test]
fn prune_respects_age_and_dry_run() {
    let d = history("st-prune", 2);
    write(&d, "junk.txt", "junk\n");
    let id = vault(&d, &["hash-object", "-w", "junk.txt"])
        .ok()
        .trim()
        .to_string();
    let fresh = vault(&d, &["prune"]).ok();
    assert!(
        fresh.contains("Removed 0") && fresh.contains("kept 1"),
        "{fresh}"
    );
    let dry = vault(&d, &["prune", "--expire", "now", "-n"]).ok();
    assert!(dry.contains(&id) && dry.contains("Would remove 1"), "{dry}");
    assert!(vault(&d, &["cat-file", "-t", &id]).code == 0);
    let real = vault(&d, &["prune", "--expire=now"]).ok();
    assert!(real.contains("Removed 1"), "{real}");
    assert_eq!(vault(&d, &["cat-file", "-t", &id]).code, 1);
    assert!(vault(&d, &["prune", "--expire", "bogus"])
        .fail()
        .contains("not a valid age"));
}

#[test]
fn gc_prune_now_discards_abandoned_history_only_after_reflog_expiry() {
    let d = history("st-gc-prune", 3);
    vault(&d, &["branch", "doomed"]).ok();
    vault(&d, &["checkout", "doomed"]).ok();
    commit_file(&d, "doomed.txt", "short lived\n", "on doomed");
    let log = vault(&d, &["log", "--oneline"]).ok();
    let doomed_id = log
        .lines()
        .next()
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .to_string();
    vault(&d, &["checkout", "main"]).ok();
    vault(&d, &["branch", "-D", "doomed"]).ok();
    // The reflog still remembers the commit, so even `--prune=now` keeps it.
    vault(&d, &["gc", "--prune=now"]).ok();
    assert_eq!(vault(&d, &["cat-file", "-t", &doomed_id]).code, 0);
    // Expire the reflog as well and it is finally gone.
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    assert_eq!(vault(&d, &["cat-file", "-t", &doomed_id]).code, 1);
    vault(&d, &["fsck", "-q"]).ok();
}
