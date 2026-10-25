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

#[test]
fn reflog_records_commits_and_resets_and_resolves_revisions() {
    let d = repo("st-reflog");
    commit_file(&d, "a.txt", "one\n", "first");
    commit_file(&d, "a.txt", "two\n", "second");
    commit_file(&d, "a.txt", "three\n", "third");
    vault(&d, &["reset", "--hard", "HEAD~2"]).ok();
    assert_eq!(read(&d, "a.txt"), "one\n");

    let log = vault(&d, &["reflog"]).ok();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 4, "{log}");
    assert!(lines[0].contains("HEAD@{0}: reset --hard HEAD~2"), "{log}");
    assert!(lines[1].contains("HEAD@{1}: commit -m third"), "{log}");

    // HEAD@{1} is where we were before the reset: the third commit.
    let shown = vault(&d, &["show", "HEAD@{1}"]).ok();
    assert!(shown.contains("third"), "{shown}");
    vault(&d, &["reset", "--hard", "HEAD@{1}"]).ok();
    assert_eq!(read(&d, "a.txt"), "three\n");

    let branch_log = vault(&d, &["reflog", "main", "-n", "2"]).ok();
    assert_eq!(branch_log.lines().count(), 2);
    assert!(branch_log.contains("main@{0}"));
}

#[test]
fn reflog_of_an_unknown_ref_and_bad_indexes_fail_cleanly() {
    let d = repo("st-reflog-bad");
    commit_file(&d, "a.txt", "x\n", "only");
    assert!(vault(&d, &["reflog", "nosuchbranch"])
        .fail()
        .contains("not found"));
    assert!(vault(&d, &["show", "HEAD@{9}"]).fail().contains("only"));
    assert!(vault(&d, &["show", "HEAD@{x}"])
        .fail()
        .contains("bad reflog index"));
}

#[test]
fn reflog_expire_empties_old_logs() {
    let d = repo("st-reflog-expire");
    commit_file(&d, "a.txt", "x\n", "only");
    let kept = vault(&d, &["reflog", "expire", "--expire", "1.day"]).ok();
    assert!(kept.contains("Expired 0"), "{kept}");
    let gone = vault(&d, &["reflog", "expire", "--expire=now"]).ok();
    assert!(gone.contains("Expired 2"), "{gone}");
    assert_eq!(vault(&d, &["reflog"]).code, 1);
}

#[test]
fn usage_errors_for_storage_commands() {
    let d = repo("st-usage");
    assert_eq!(vault(&d, &["gc", "extra"]).code, 2);
    assert_eq!(vault(&d, &["repack", "--bogus"]).code, 2);
    assert_eq!(vault(&d, &["repack", "--window", "x"]).code, 2);
    assert_eq!(vault(&d, &["count-objects", "extra"]).code, 2);
    assert!(vault(&d, &["gc", "--prune=whenever"])
        .fail()
        .contains("not a valid age"));
}

#[test]
fn count_objects_default_output_is_one_line() {
    let d = history("st-count", 2);
    let out = vault(&d, &["count-objects"]).ok();
    assert_eq!(out.lines().count(), 1);
    assert!(out.contains(" objects, ") && out.contains("KiB"), "{out}");
}

#[test]
fn verify_pack_lists_entries_and_delta_chains() {
    let d = history("st-verify-pack", 6);
    vault(&d, &["gc"]).ok();
    let name = std::fs::read_dir(d.join(".vault/objects/pack"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .find(|n| n.ends_with(".idx"))
        .unwrap();
    let name = name.trim_end_matches(".idx").to_string();
    let brief = vault(&d, &["verify-pack", &name]).ok();
    assert_eq!(brief.trim(), format!("{name}: ok"));
    let long = vault(&d, &["verify-pack", "-v", &name]).ok();
    assert!(long.contains("chain length"), "{long}");
    let blobs = long.lines().filter(|l| l.contains(" blob ")).count();
    assert!(blobs >= 7, "{long}");
    // Delta lines carry a depth and a base id as two extra columns.
    let delta_lines = long
        .lines()
        .filter(|l| l.split_whitespace().count() == 7)
        .count();
    assert!(delta_lines >= 4, "{long}");
    assert_eq!(vault(&d, &["verify-pack"]).code, 2);
    assert_eq!(vault(&d, &["verify-pack", "pack-missing"]).code, 1);
}

/// Two branches that edit the same line, so merging or rebasing stops.
fn conflicting(name: &str) -> std::path::PathBuf {
    let d = repo(name);
    commit_file(&d, "f.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "f.txt", "1\nTOPIC\n3\n", "topic edit");
    commit_file(&d, "topic-only.txt", "topic file\n", "topic file");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "1\nMAIN\n3\n", "main edit");
    d
}

#[test]
fn gc_in_the_middle_of_a_conflicted_merge_loses_nothing() {
    let d = conflicting("st-gc-merge");
    assert_eq!(vault(&d, &["merge", "topic"]).code, 1);
    let unmerged = vault(&d, &["ls-files", "-u"]).ok();
    assert!(!unmerged.is_empty());
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    vault(&d, &["fsck", "-q"]).ok();
    assert_eq!(vault(&d, &["ls-files", "-u"]).ok(), unmerged);
    // Resolve and finish the merge after the objects moved into a pack.
    write(&d, "f.txt", "1\nBOTH\n3\n");
    vault(&d, &["add", "f.txt"]).ok();
    vault(&d, &["commit", "-m", "merged"]).ok();
    assert_eq!(read(&d, "topic-only.txt"), "topic file\n");
    vault(&d, &["fsck", "-q"]).ok();
}

#[test]
fn merge_abort_still_works_after_gc() {
    let d = conflicting("st-gc-abort");
    assert_eq!(vault(&d, &["merge", "topic"]).code, 1);
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    vault(&d, &["merge", "--abort"]).ok();
    assert_eq!(read(&d, "f.txt"), "1\nMAIN\n3\n");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn gc_in_the_middle_of_a_rebase_keeps_the_commits_to_replay() {
    let d = conflicting("st-gc-rebase");
    vault(&d, &["checkout", "topic"]).ok();
    assert_eq!(vault(&d, &["rebase", "main"]).code, 1);
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    vault(&d, &["fsck", "-q"]).ok();
    write(&d, "f.txt", "1\nBOTH\n3\n");
    vault(&d, &["add", "f.txt"]).ok();
    let out = vault(&d, &["rebase", "--continue"]).ok();
    assert!(out.contains("Successfully rebased"), "{out}");
    assert_eq!(read(&d, "topic-only.txt"), "topic file\n");
    vault(&d, &["fsck", "-q"]).ok();
}

#[test]
fn stashed_work_survives_an_aggressive_gc() {
    let d = repo("st-gc-stash");
    commit_file(&d, "a.txt", "one\n", "base");
    write(&d, "a.txt", "work in progress\n");
    write(&d, "staged.txt", "staged new file\n");
    vault(&d, &["add", "staged.txt"]).ok();
    vault(&d, &["stash"]).ok();
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    vault(&d, &["fsck", "-q"]).ok();
    vault(&d, &["stash", "pop"]).ok();
    assert_eq!(read(&d, "a.txt"), "work in progress\n");
    assert_eq!(read(&d, "staged.txt"), "staged new file\n");
}

#[test]
fn staged_but_uncommitted_content_survives_an_aggressive_gc() {
    let d = repo("st-gc-staged");
    commit_file(&d, "a.txt", "one\n", "base");
    write(&d, "new.txt", "only in the index\n");
    vault(&d, &["add", "new.txt"]).ok();
    vault(&d, &["gc", "--prune=now", "--reflog-expire=now"]).ok();
    vault(&d, &["fsck", "-q"]).ok();
    vault(&d, &["commit", "-m", "add new"]).ok();
    vault(&d, &["checkout", "HEAD~1"]).ok();
    assert!(!d.join("new.txt").exists());
    vault(&d, &["checkout", "main"]).ok();
    assert_eq!(read(&d, "new.txt"), "only in the index\n");
}

#[test]
fn gc_on_an_empty_repository_is_harmless() {
    let d = repo("st-gc-empty");
    let out = vault(&d, &["gc"]).ok();
    assert!(out.contains("Packed 0 objects"), "{out}");
    vault(&d, &["fsck", "-q"]).ok();
    commit_file(&d, "a.txt", "after\n", "first");
    vault(&d, &["gc"]).ok();
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn gc_auto_does_nothing_until_a_threshold_is_crossed() {
    let d = history("st-auto", 3);
    let quiet = vault(&d, &["gc", "--auto"]).ok();
    assert_eq!(quiet, "", "nothing to do yet");
    assert_eq!(
        field(&vault(&d, &["count-objects", "-v"]).ok(), "packs"),
        "0"
    );

    vault(&d, &["config", "gc.auto", "10"]).ok();
    let out = vault(&d, &["gc", "--auto"]).ok();
    assert!(out.starts_with("Auto-gc: "), "{out}");
    assert!(out.contains("loose objects (limit 10)"), "{out}");
    assert_eq!(
        field(&vault(&d, &["count-objects", "-v"]).ok(), "packs"),
        "1"
    );
    // Now the store is tidy, so --auto is quiet again.
    assert_eq!(vault(&d, &["gc", "--auto"]).ok(), "");
    vault(&d, &["config", "gc.auto", "many"]).ok();
    assert!(vault(&d, &["gc", "--auto"]).fail().contains("whole number"));
}

#[test]
fn large_binary_files_survive_gc_and_checkout() {
    let d = repo("st-binary");
    // 300 KiB of reproducible pseudo-random bytes, then small in-place edits.
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut data: Vec<u8> = (0..300 * 1024)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect();
    let mut versions = Vec::new();
    for v in 0..5usize {
        let at = 1000 + v * 50_000;
        for b in &mut data[at..at + 64] {
            *b = b.wrapping_add(v as u8 + 1);
        }
        std::fs::write(d.join("blob.bin"), &data).unwrap();
        vault(&d, &["add", "blob.bin"]).ok();
        vault(&d, &["commit", "-m", &format!("binary v{v}")]).ok();
        versions.push(data.clone());
    }
    let before = vault(&d, &["count-objects", "-v"]).ok();
    vault(&d, &["gc"]).ok();
    let after = vault(&d, &["count-objects", "-v"]).ok();
    assert!(
        field(&after, "deltas").parse::<usize>().unwrap() >= 3,
        "{after}"
    );
    let kib = |r: &str, k: &str| -> f64 { field(r, k).trim_end_matches(" KiB").parse().unwrap() };
    assert!(
        kib(&after, "size-pack") * 2.0 < kib(&before, "size"),
        "{before}\n{after}"
    );
    vault(&d, &["fsck", "-q"]).ok();
    let log = vault(&d, &["log", "--oneline"]).ok();
    for (i, id) in log
        .lines()
        .map(|l| l.split(' ').next().unwrap())
        .enumerate()
    {
        vault(&d, &["checkout", id]).ok();
        let want = &versions[4 - i];
        assert_eq!(
            &std::fs::read(d.join("blob.bin")).unwrap(),
            want,
            "version {}",
            4 - i
        );
    }
}
