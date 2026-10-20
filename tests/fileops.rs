mod common;

use common::*;

#[test]
fn rm_and_mv_workflow() {
    let d = repo("rm-mv");
    write(&d, "a.txt", "a\n");
    write(&d, "dir/b.txt", "b\n");
    write(&d, "dir/c.txt", "c\n");
    vault(&d, &["add", "."]).ok();
    vault(&d, &["commit", "-m", "init"]).ok();

    assert_eq!(
        vault(&d, &["mv", "a.txt", "dir"]).ok(),
        "Renamed a.txt -> dir/a.txt\n"
    );
    assert!(d.join("dir/a.txt").exists() && !d.join("a.txt").exists());
    let st = vault(&d, &["status", "-s"]).ok();
    assert_eq!(st, "D  a.txt\nA  dir/a.txt\n");

    assert!(vault(&d, &["rm", "dir"]).fail().contains("use -r"));
    assert!(vault(&d, &["rm", "-r", "dir/c.txt"])
        .ok()
        .contains("rm 'dir/c.txt'"));
    assert!(!d.join("dir/c.txt").exists());
    write(&d, "dir/b.txt", "edited\n");
    assert!(vault(&d, &["rm", "dir/b.txt"])
        .fail()
        .contains("local modifications"));
    vault(&d, &["rm", "--cached", "dir/b.txt"]).ok();
    assert!(d.join("dir/b.txt").exists());
    assert_eq!(
        vault(&d, &["status", "-s"]).ok(),
        "D  a.txt\nA  dir/a.txt\nD  dir/b.txt\nD  dir/c.txt\n?? dir/b.txt\n"
    );
    vault(&d, &["commit", "-m", "reshuffle"]).ok();
    assert!(vault(&d, &["mv", "ghost", "x"])
        .fail()
        .contains("not found"));
}

#[test]
fn restore_and_clean() {
    let d = repo("restore-clean");
    commit_file(&d, "a.txt", "original\n", "init");
    write(&d, "a.txt", "scribbles\n");
    write(&d, "junk.txt", "junk\n");
    write(&d, "pile/x", "x\n");
    vault(&d, &["restore", "a.txt"]).ok();
    assert_eq!(read(&d, "a.txt"), "original\n");

    write(&d, "a.txt", "staged edit\n");
    vault(&d, &["add", "a.txt"]).ok();
    vault(&d, &["restore", "--staged", "a.txt"]).ok();
    assert_eq!(
        vault(&d, &["status", "-s"]).ok(),
        " M a.txt\n?? junk.txt\n?? pile/\n"
    );
    vault(&d, &["restore", "a.txt"]).ok();

    assert!(vault(&d, &["clean"]).fail().contains("refusing"));
    let dry = vault(&d, &["clean", "-n", "-d"]).ok();
    assert_eq!(dry, "Would remove junk.txt\nWould remove pile/x\n");
    assert!(d.join("junk.txt").exists());
    vault(&d, &["clean", "-f"]).ok();
    assert!(!d.join("junk.txt").exists() && d.join("pile/x").exists());
    vault(&d, &["clean", "-f", "-d"]).ok();
    assert!(!d.join("pile").exists());
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn diff_stat_output() {
    let d = repo("stat");
    commit_file(&d, "a.txt", "1\n2\n3\n", "c1");
    commit_file(&d, "b.txt", "new\n", "c2");
    write(&d, "a.txt", "1\ntwo\n3\n4\n");
    vault(&d, &["add", "a.txt"]).ok();
    let s = vault(&d, &["diff", "--staged", "--stat"]).ok();
    assert!(s.contains("a.txt |   3 ++-"), "{s}");
    assert!(
        s.ends_with("1 file changed, 2 insertions(+), 1 deletion(-)\n"),
        "{s}"
    );
    let range = vault(&d, &["diff", "--stat", "HEAD~1", "HEAD"]).ok();
    assert!(
        range.contains("b.txt") && range.contains("1 file changed"),
        "{range}"
    );
}
