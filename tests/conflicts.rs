//! Conflict scenarios beyond the plain "same line edited twice".

mod common;

use common::*;

fn at(d: &std::path::Path, time: &str, args: &[&str]) -> Out {
    vault_at(d, Some(time), args)
}

fn commit_at(d: &std::path::Path, rel: &str, content: &str, msg: &str, time: &str) {
    write(d, rel, content);
    at(d, time, &["add", "."]).ok();
    at(d, time, &["commit", "-m", msg]).ok();
}

#[test]
fn add_add_conflict_leaves_markers_with_an_empty_base() {
    let d = repo("conflict-addadd");
    commit_at(&d, "seed.txt", "s\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "new.txt", "from topic\n", "topic adds", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "new.txt", "from main\n", "main adds", "1700000200");
    let res = at(&d, "1700000300", &["merge", "topic"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout
            .contains("CONFLICT (add/add): Merge conflict in new.txt"),
        "{}",
        res.stdout
    );
    assert_eq!(
        read(&d, "new.txt"),
        "<<<<<<< main\nfrom main\n=======\nfrom topic\n>>>>>>> topic\n"
    );
    let stages = vault(&d, &["ls-files", "-u"]).ok();
    assert_eq!(
        stages.lines().count(),
        2,
        "no base stage for an add/add:\n{stages}"
    );
    assert!(stages.lines().next().unwrap().contains(" 2\t"));
}

#[test]
fn binary_conflicts_keep_our_bytes_and_never_get_markers() {
    let d = repo("conflict-binary");
    let bytes = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    commit_at(&d, "blob.bin", &bytes(b"\0base"), "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "blob.bin", &bytes(b"\0topic"), "topic", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "blob.bin", &bytes(b"\0main"), "main", "1700000200");
    let res = at(&d, "1700000300", &["merge", "topic"]);
    assert_eq!(res.code, 1);
    assert!(res.stdout.contains("CONFLICT (binary)"), "{}", res.stdout);
    assert_eq!(std::fs::read(d.join("blob.bin")).unwrap(), b"\0main");
    vault(&d, &["checkout", "--theirs", "blob.bin"]).ok();
    assert_eq!(std::fs::read(d.join("blob.bin")).unwrap(), b"\0topic");
    vault(&d, &["add", "blob.bin"]).ok();
    vault(&d, &["commit"]).ok();
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn deleting_the_same_file_on_both_sides_is_clean() {
    let d = repo("conflict-deldel");
    commit_at(&d, "gone.txt", "x\n", "base", "1700000000");
    commit_at(&d, "keep.txt", "k\n", "keep", "1700000001");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    vault(&d, &["rm", "gone.txt"]).ok();
    at(&d, "1700000100", &["commit", "-m", "topic removes"]).ok();
    vault(&d, &["checkout", "main"]).ok();
    vault(&d, &["rm", "gone.txt"]).ok();
    commit_at(
        &d,
        "extra.txt",
        "e\n",
        "main removes and adds",
        "1700000200",
    );
    at(&d, "1700000300", &["merge", "topic"]).ok();
    assert!(!d.join("gone.txt").exists());
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn executable_bit_changes_merge_alongside_content_edits() {
    let d = repo("conflict-mode");
    commit_at(&d, "run.sh", "#!/bin/sh\necho one\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(
        &d,
        "run.sh",
        "#!/bin/sh\necho one\necho two\n",
        "topic edits",
        "1700000100",
    );
    vault(&d, &["checkout", "main"]).ok();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = d.join("run.sh");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
    }
    at(&d, "1700000200", &["add", "run.sh"]).ok();
    at(&d, "1700000200", &["commit", "-m", "make executable"]).ok();
    at(&d, "1700000300", &["merge", "topic"]).ok();
    assert_eq!(read(&d, "run.sh"), "#!/bin/sh\necho one\necho two\n");
    let listing = vault(&d, &["ls-tree", "HEAD"]).ok();
    assert!(
        listing.contains("100755"),
        "mode must survive the merge:\n{listing}"
    );
}

#[test]
fn a_file_on_one_side_and_a_directory_on_the_other_is_refused_cleanly() {
    let d = repo("conflict-dirfile");
    commit_at(&d, "seed.txt", "s\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(
        &d,
        "thing/inner.txt",
        "inside\n",
        "topic makes a directory",
        "1700000100",
    );
    vault(&d, &["checkout", "main"]).ok();
    commit_at(
        &d,
        "thing",
        "i am a file\n",
        "main makes a file",
        "1700000200",
    );
    let err = at(&d, "1700000300", &["merge", "topic"]).fail();
    assert!(err.contains("directory/file conflict"), "{err}");
    // Nothing was half-applied.
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    assert_eq!(read(&d, "thing"), "i am a file\n");
    assert!(!d.join(".vault/MERGE_HEAD").exists());
}

#[test]
fn criss_cross_merges_work_through_the_command_line() {
    let d = repo("conflict-crisscross");
    let doc = |a: &str, b: &str, c: &str| format!("{a}\n-\n-\n{b}\n-\n-\n{c}\n");
    commit_at(&d, "doc.txt", &doc("a", "b", "c"), "base", "1700000000");
    vault(&d, &["branch", "left"]).ok();
    vault(&d, &["branch", "right"]).ok();
    vault(&d, &["checkout", "left"]).ok();
    commit_at(
        &d,
        "doc.txt",
        &doc("A", "b", "c"),
        "left edits a",
        "1700000100",
    );
    vault(&d, &["checkout", "right"]).ok();
    commit_at(
        &d,
        "doc.txt",
        &doc("a", "b", "C"),
        "right edits c",
        "1700000200",
    );
    vault(&d, &["checkout", "left"]).ok();
    at(&d, "1700000300", &["merge", "right"]).ok();
    vault(&d, &["checkout", "right"]).ok();
    at(&d, "1700000400", &["merge", "left~1"]).ok();
    commit_at(
        &d,
        "doc.txt",
        &doc("A", "B", "C"),
        "right edits b",
        "1700000500",
    );
    vault(&d, &["checkout", "left"]).ok();
    commit_at(
        &d,
        "doc.txt",
        &doc("A", "b", "C!"),
        "left tweaks c",
        "1700000600",
    );
    let bases = vault(&d, &["merge-base", "--all", "left", "right"]).ok();
    assert_eq!(bases.lines().count(), 2, "expected a criss-cross:\n{bases}");
    let res = at(&d, "1700000700", &["merge", "right"]);
    assert_eq!(res.code, 0, "{}{}", res.stdout, res.stderr);
    assert_eq!(read(&d, "doc.txt"), doc("A", "B", "C!"));
}
