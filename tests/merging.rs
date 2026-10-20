mod common;

use common::*;

/// main and topic both edit `story.txt` differently on the same line.
fn conflicted(name: &str) -> std::path::PathBuf {
    let d = repo(name);
    commit_file(&d, "story.txt", "intro\nmiddle\nend\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "story.txt", "intro\nTOPIC middle\nend\n", "topic edit");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "story.txt", "intro\nMAIN middle\nend\n", "main edit");
    d
}

#[test]
fn clean_merge_creates_a_two_parent_commit() {
    let d = repo("merge-clean");
    commit_file(&d, "a.txt", "a\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "topic.txt", "t\n", "topic work");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "main.txt", "m\n", "main work");
    let out = vault(&d, &["merge", "topic"]).ok();
    assert!(out.contains("Merge branch 'topic'"), "{out}");
    assert!(d.join("topic.txt").exists() && d.join("main.txt").exists());
    let log = vault(&d, &["log", "--oneline"]).ok();
    assert!(
        log.lines()
            .next()
            .unwrap()
            .ends_with("Merge branch 'topic'"),
        "{log}"
    );
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    let shown = vault(&d, &["cat-file", "-p", "HEAD"]).ok();
    assert_eq!(
        shown.matches("\nparent ").count() + shown.starts_with("parent ") as usize,
        2,
        "{shown}"
    );
}

#[test]
fn fast_forward_and_up_to_date() {
    let d = repo("merge-ff");
    commit_file(&d, "a.txt", "a\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "b.txt", "b\n", "ahead");
    vault(&d, &["checkout", "main"]).ok();
    assert!(vault(&d, &["merge", "topic"]).ok().contains("Fast-forward"));
    assert!(d.join("b.txt").exists());
    assert!(vault(&d, &["merge", "topic"])
        .ok()
        .contains("Already up to date."));
    vault(&d, &["checkout", "-b", "again"]).ok();
    vault(&d, &["checkout", "main"]).ok();
    let out = vault(&d, &["merge", "--no-ff", "-m", "explicit join", "again"]).ok();
    assert!(out.contains("Already up to date."), "{out}");
}

#[test]
fn conflict_resolve_and_commit_without_a_message() {
    let d = conflicted("merge-conflict-flow");
    let res = vault(&d, &["merge", "topic"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout
            .contains("CONFLICT (content): Merge conflict in story.txt"),
        "{}",
        res.stdout
    );
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "UU story.txt\n");
    assert_eq!(
        read(&d, "story.txt"),
        "intro\n<<<<<<< main\nMAIN middle\n=======\nTOPIC middle\n>>>>>>> topic\nend\n"
    );
    let err = vault(&d, &["commit", "-m", "too early"]).fail();
    assert!(
        err.contains("unresolved conflicts in:\n\tstory.txt"),
        "{err}"
    );
    let err = vault(&d, &["checkout", "topic"]).fail();
    assert!(err.contains("merge is in progress"), "{err}");

    write(&d, "story.txt", "intro\nBOTH middles\nend\n");
    vault(&d, &["add", "story.txt"]).ok();
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "M  story.txt\n");
    let out = vault(&d, &["commit"]).ok();
    assert!(out.contains("Merge branch 'topic'"), "{out}");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    assert!(!d.join(".vault/MERGE_HEAD").exists());
}

#[test]
fn merge_continue_completes_a_resolved_merge() {
    let d = conflicted("merge-continue");
    vault(&d, &["merge", "topic"]);
    assert!(vault(&d, &["merge", "--continue"])
        .fail()
        .contains("unresolved conflicts"));
    write(&d, "story.txt", "resolved\n");
    vault(&d, &["add", "story.txt"]).ok();
    assert!(vault(&d, &["merge", "--continue"])
        .ok()
        .contains("Merge branch 'topic'"));
    assert!(vault(&d, &["merge", "--continue"])
        .fail()
        .contains("no merge in progress"));
}

#[test]
fn merge_abort_restores_the_branch() {
    let d = conflicted("merge-abort");
    vault(&d, &["merge", "topic"]);
    assert!(vault(&d, &["merge", "--abort"])
        .ok()
        .contains("Merge aborted."));
    assert_eq!(read(&d, "story.txt"), "intro\nMAIN middle\nend\n");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
    assert!(vault(&d, &["merge", "--abort"])
        .fail()
        .contains("no merge to abort"));
}

#[test]
fn merge_usage_errors() {
    let d = repo("merge-usage");
    commit_file(&d, "a.txt", "a\n", "base");
    assert_eq!(vault(&d, &["merge"]).code, 2);
    assert_eq!(vault(&d, &["merge", "a", "b"]).code, 2);
    assert!(vault(&d, &["merge", "nonexistent"])
        .fail()
        .contains("nonexistent"));
}

#[test]
fn deleting_a_conflicted_path_with_rm_resolves_it() {
    let d = repo("merge-rm");
    commit_file(&d, "gone.txt", "base\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    vault(&d, &["rm", "gone.txt"]).ok();
    commit_file(&d, "other.txt", "o\n", "topic deletes gone");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "gone.txt", "edited on main\n", "main edits gone");
    let res = vault(&d, &["merge", "topic"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout.contains("CONFLICT (modify/delete)"),
        "{}",
        res.stdout
    );
    assert_eq!(read(&d, "gone.txt"), "edited on main\n");
    vault(&d, &["rm", "-f", "gone.txt"]).ok();
    vault(&d, &["commit"]).ok();
    assert!(!d.join("gone.txt").exists());
}

/// topic has one extra commit that touches `b.txt`; main moved `a.txt`.
fn picking(name: &str) -> std::path::PathBuf {
    let d = repo(name);
    commit_file(&d, "a.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "b.txt", "from topic\n", "topic: add b");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "a.txt", "ONE\n2\n3\n", "main: edit a");
    d
}

#[test]
fn cherry_pick_copies_one_commit() {
    let d = picking("pick-cli");
    let out = vault(&d, &["cherry-pick", "topic"]).ok();
    assert!(out.contains("topic: add b"), "{out}");
    assert_eq!(read(&d, "b.txt"), "from topic\n");
    let log = vault(&d, &["log", "--oneline", "-n", "2"]).ok();
    assert!(
        log.contains("topic: add b") && log.contains("main: edit a"),
        "{log}"
    );
    assert!(vault(&d, &["cherry-pick", "topic"])
        .ok()
        .contains("already present"));
}

#[test]
fn revert_adds_an_undo_commit() {
    let d = picking("revert-cli");
    let out = vault(&d, &["revert", "HEAD"]).ok();
    assert!(out.contains("Revert \"main: edit a\""), "{out}");
    assert_eq!(read(&d, "a.txt"), "1\n2\n3\n");
    let msg = vault(&d, &["cat-file", "-p", "HEAD"]).ok();
    assert!(msg.contains("This reverts commit "), "{msg}");
}

#[test]
fn cherry_pick_no_commit_leaves_changes_staged() {
    let d = picking("pick-nocommit-cli");
    vault(&d, &["cherry-pick", "-n", "topic"]).ok();
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "A  b.txt\n");
}

#[test]
fn cherry_pick_conflict_continue_and_abort() {
    let d = repo("pick-conflict-cli");
    commit_file(&d, "f.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "f.txt", "1\nTOPIC\n3\n", "topic edit");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "1\nMAIN\n3\n", "main edit");

    let res = vault(&d, &["cherry-pick", "topic"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout.contains("cherry-pick --continue"),
        "{}",
        res.stdout
    );
    assert!(vault(&d, &["merge", "topic"])
        .fail()
        .contains("cherry-pick is in progress"));
    assert!(vault(&d, &["cherry-pick", "--continue"])
        .fail()
        .contains("unresolved conflicts"));
    assert!(vault(&d, &["cherry-pick", "--abort"])
        .ok()
        .contains("aborted"));
    assert_eq!(read(&d, "f.txt"), "1\nMAIN\n3\n");

    vault(&d, &["cherry-pick", "topic"]);
    write(&d, "f.txt", "1\nRESOLVED\n3\n");
    vault(&d, &["add", "f.txt"]).ok();
    assert!(vault(&d, &["cherry-pick", "--continue"])
        .ok()
        .contains("topic edit"));
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn pick_usage_errors() {
    let d = picking("pick-usage");
    assert_eq!(vault(&d, &["cherry-pick"]).code, 2);
    assert_eq!(vault(&d, &["revert", "a", "b"]).code, 2);
    assert!(vault(&d, &["revert", "--continue"])
        .fail()
        .contains("no cherry-pick or revert"));
}

/// Commit at a fixed time so history ordering does not depend on the clock.
fn commit_at(d: &std::path::Path, rel: &str, content: &str, msg: &str, time: &str) {
    write(d, rel, content);
    vault_at(d, Some(time), &["add", "."]).ok();
    vault_at(d, Some(time), &["commit", "-m", msg]).ok();
}

#[test]
fn log_graph_draws_a_merge() {
    let d = repo("graph-cli");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "t\n", "topic work", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main work", "1700000200");
    vault_at(&d, Some("1700000300"), &["merge", "topic"]).ok();
    let out = vault(&d, &["log", "--graph"]).ok();
    let rows: Vec<&str> = out.lines().collect();
    assert_eq!(rows.len(), 6, "{out}");
    assert!(
        rows[0].starts_with("* ")
            && rows[0].contains("(HEAD -> main)")
            && rows[0].contains("Merge branch 'topic'"),
        "{out}"
    );
    assert_eq!(rows[1], "|\\");
    assert!(
        rows[2].starts_with("* | ") && rows[2].contains("main work"),
        "{out}"
    );
    assert!(
        rows[3].starts_with("| * ") && rows[3].contains("topic work"),
        "{out}"
    );
    assert_eq!(rows[4], "|/");
    assert!(
        rows[5].starts_with("* ") && rows[5].ends_with("base"),
        "{out}"
    );
    let limited = vault(&d, &["log", "--graph", "-n", "2"]).ok();
    assert_eq!(limited.lines().count(), 3, "{limited}");
}

#[test]
fn diff_accepts_ranges_and_cached() {
    let d = repo("diff-ranges");
    commit_at(&d, "f.txt", "base\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "topic file\n", "topic", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "main file\n", "main", "1700000200");

    let two = vault(&d, &["diff", "main..topic"]).ok();
    assert!(
        two.contains("+topic file") && two.contains("-main file"),
        "{two}"
    );
    let three = vault(&d, &["diff", "main...topic"]).ok();
    assert!(three.contains("+topic file"), "{three}");
    assert!(
        !three.contains("main file"),
        "the merge-base form ignores main's own work:\n{three}"
    );
    let stat = vault(&d, &["diff", "--stat", "main...topic"]).ok();
    assert!(stat.contains("t.txt"), "{stat}");
    assert_eq!(vault(&d, &["diff", "topic", "topic"]).ok(), "");
    assert!(vault(&d, &["diff", "main..nope"]).fail().contains("nope"));

    write(&d, "m.txt", "main file\nstaged line\n");
    vault(&d, &["add", "m.txt"]).ok();
    let cached = vault(&d, &["diff", "--cached"]).ok();
    assert!(cached.contains("+staged line"), "{cached}");
    assert_eq!(cached, vault(&d, &["diff", "--staged"]).ok());
}

#[test]
fn blame_shows_the_commit_behind_every_line() {
    let d = repo("blame-cli");
    commit_at(&d, "poem.txt", "roses\nviolets\n", "first", "1700000000");
    commit_at(
        &d,
        "poem.txt",
        "roses\nVIOLETS\nsugar\n",
        "second",
        "1700086400",
    );
    let out = vault(&d, &["blame", "poem.txt"]).ok();
    let rows: Vec<&str> = out.lines().collect();
    assert_eq!(rows.len(), 3, "{out}");
    assert!(
        rows[0].contains("(Test Author 2023-11-14 1) roses"),
        "{out}"
    );
    assert!(
        rows[1].contains("(Test Author 2023-11-15 2) VIOLETS"),
        "{out}"
    );
    assert!(rows[2].ends_with(") sugar"), "{out}");
    assert_ne!(rows[0][..8], rows[1][..8]);
    assert_eq!(rows[1][..8], rows[2][..8]);
    let older = vault(&d, &["blame", "poem.txt", "HEAD~1"]).ok();
    assert_eq!(older.lines().count(), 2, "{older}");
    assert_eq!(older.lines().next().unwrap()[..8], rows[0][..8]);
    assert_eq!(vault(&d, &["blame"]).code, 2);
    assert!(vault(&d, &["blame", "missing.txt"])
        .fail()
        .contains("missing.txt"));
}

#[test]
fn merge_carries_edits_across_a_rename() {
    let d = repo("merge-rename");
    let body = "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta\n";
    commit_at(&d, "greek.txt", body, "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(
        &d,
        "greek.txt",
        &body.replace("zeta", "ZETA"),
        "topic edits zeta",
        "1700000100",
    );
    vault(&d, &["checkout", "main"]).ok();
    vault_at(&d, Some("1700000200"), &["mv", "greek.txt", "letters.txt"]).ok();
    vault_at(
        &d,
        Some("1700000200"),
        &["commit", "-m", "rename greek to letters"],
    )
    .ok();
    let out = vault_at(&d, Some("1700000300"), &["merge", "topic"]).ok();
    assert!(
        out.contains("Carried edits across the rename greek.txt -> letters.txt"),
        "{out}"
    );
    assert!(!d.join("greek.txt").exists());
    assert_eq!(read(&d, "letters.txt"), body.replace("zeta", "ZETA"));
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "");
}

#[test]
fn diff_detects_renames_only_when_asked() {
    let d = repo("diff-renames");
    let body = "one\ntwo\nthree\nfour\nfive\nsix\n";
    commit_at(&d, "old.txt", body, "base", "1700000000");
    vault_at(&d, Some("1700000100"), &["mv", "old.txt", "new.txt"]).ok();
    write(&d, "new.txt", &body.replace("six", "SIX"));
    vault(&d, &["add", "new.txt"]).ok();

    let plain = vault(&d, &["diff", "--staged"]).ok();
    assert!(
        plain.contains("deleted file mode") && plain.contains("new file mode"),
        "{plain}"
    );

    let renamed = vault(&d, &["diff", "--staged", "-M"]).ok();
    assert!(renamed.contains("similarity index 83%"), "{renamed}");
    assert!(
        renamed.contains("rename from old.txt\nrename to new.txt"),
        "{renamed}"
    );
    assert!(
        renamed.contains("-six") && renamed.contains("+SIX"),
        "{renamed}"
    );
    assert!(!renamed.contains("new file mode"), "{renamed}");

    let pure = repo("diff-renames-pure");
    commit_at(&pure, "a.txt", body, "base", "1700000000");
    vault_at(&pure, Some("1700000100"), &["mv", "a.txt", "b.txt"]).ok();
    let out = vault(&pure, &["diff", "--staged", "--find-renames"]).ok();
    assert!(
        out.contains("similarity index 100%") && !out.contains("@@"),
        "{out}"
    );
}

#[test]
fn status_can_collapse_moves_into_renames() {
    let d = repo("status-renames");
    let body = "one\ntwo\nthree\nfour\n";
    commit_at(&d, "old.txt", body, "base", "1700000000");
    commit_at(&d, "keep.txt", "k\n", "keep", "1700000001");
    vault(&d, &["mv", "old.txt", "dir.txt"]).ok();
    assert_eq!(
        vault(&d, &["status", "-s"]).ok(),
        "A  dir.txt\nD  old.txt\n"
    );
    assert_eq!(
        vault(&d, &["status", "-s", "-M"]).ok(),
        "R  old.txt -> dir.txt\n"
    );
    let long = vault(&d, &["status", "--renames"]).ok();
    assert!(long.contains("renamed:   old.txt -> dir.txt"), "{long}");
    assert!(!long.contains("nothing to commit"), "{long}");
}

#[test]
fn merge_base_prints_the_fork_point_and_checks_ancestry() {
    let d = repo("merge-base-cli");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    let fork = vault(&d, &["merge-base", "HEAD", "HEAD"]).ok();
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "t\n", "topic", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main", "1700000200");
    assert_eq!(vault(&d, &["merge-base", "main", "topic"]).ok(), fork);
    assert_eq!(
        vault(&d, &["merge-base", "--all", "main", "topic"]).ok(),
        fork
    );
    assert_eq!(
        vault(&d, &["merge-base", "--is-ancestor", "main~1", "main"]).code,
        0
    );
    assert_eq!(
        vault(&d, &["merge-base", "--is-ancestor", "topic", "main"]).code,
        1
    );
    assert_eq!(vault(&d, &["merge-base", "main"]).code, 2);
}

#[test]
fn checkout_ours_and_theirs_resolve_whole_files() {
    let d = conflicted("take-sides");
    vault(&d, &["merge", "topic"]);
    let unmerged = vault(&d, &["ls-files", "-u"]).ok();
    let stages: Vec<&str> = unmerged
        .lines()
        .map(|l| l.split('\t').next().unwrap())
        .collect();
    assert_eq!(stages.len(), 3, "{unmerged}");
    assert!(stages[0].ends_with(" 1") && stages[1].ends_with(" 2") && stages[2].ends_with(" 3"));
    assert!(
        unmerged.lines().all(|l| l.ends_with("\tstory.txt")),
        "{unmerged}"
    );

    assert!(vault(&d, &["checkout", "--theirs", "story.txt"])
        .ok()
        .contains("Took theirs"));
    assert_eq!(read(&d, "story.txt"), "intro\nTOPIC middle\nend\n");
    vault(&d, &["checkout", "--ours", "--", "story.txt"]).ok();
    assert_eq!(read(&d, "story.txt"), "intro\nMAIN middle\nend\n");
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "UU story.txt\n");
    vault(&d, &["add", "story.txt"]).ok();
    assert_eq!(vault(&d, &["ls-files", "-u"]).ok(), "");
    assert!(vault(&d, &["commit"]).ok().contains("Merge branch 'topic'"));

    assert!(vault(&d, &["checkout", "--ours", "story.txt"])
        .fail()
        .contains("no merge conflict"));
    assert!(vault(&d, &["checkout", "--ours"])
        .fail()
        .contains("at least one conflicted path"));
}

#[test]
fn log_filters_follow_the_shape_of_merges() {
    let d = repo("log-filters");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "t\n", "topic work", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main work", "1700000200");
    vault_at(&d, Some("1700000300"), &["merge", "topic"]).ok();

    let subjects = |args: &[&str]| -> Vec<String> {
        vault(&d, args)
            .ok()
            .lines()
            .map(|l| l.split_once(' ').unwrap().1.replace("(HEAD -> main) ", ""))
            .collect()
    };
    assert_eq!(subjects(&["log", "--oneline"]).len(), 4);
    assert_eq!(
        subjects(&["log", "--oneline", "--first-parent"]),
        ["Merge branch 'topic'", "main work", "base"]
    );
    assert_eq!(
        subjects(&["log", "--oneline", "--merges"]),
        ["Merge branch 'topic'"]
    );
    assert_eq!(
        subjects(&["log", "--oneline", "--no-merges"]),
        ["main work", "(topic) topic work", "base"]
    );

    let full = vault(&d, &["log", "-n", "1"]).ok();
    let merge_line = full
        .lines()
        .find(|l| l.starts_with("Merge: "))
        .expect("a Merge: line");
    assert_eq!(merge_line.split_whitespace().count(), 3, "{full}");
    assert!(!vault(&d, &["log", "-n", "1", "HEAD~1"])
        .ok()
        .contains("Merge:"));
    assert!(vault(&d, &["show"]).ok().contains("Merge: "));
}

#[test]
fn status_explains_operations_that_stopped() {
    let d = conflicted("status-hints");
    vault(&d, &["merge", "topic"]);
    let during = vault(&d, &["status"]).ok();
    assert!(
        during.contains("You are in the middle of a merge."),
        "{during}"
    );
    assert!(during.contains("both modified: story.txt"), "{during}");
    write(&d, "story.txt", "fixed\n");
    vault(&d, &["add", "story.txt"]).ok();
    let fixed = vault(&d, &["status"]).ok();
    assert!(
        fixed.contains("All conflicts fixed but you are still merging."),
        "{fixed}"
    );
    vault(&d, &["commit"]).ok();
    assert!(!vault(&d, &["status"]).ok().contains("merging"));

    let c = repo("status-hints-pick");
    commit_file(&c, "f.txt", "1\n2\n3\n", "base");
    vault(&c, &["checkout", "-b", "topic"]).ok();
    commit_file(&c, "f.txt", "1\nT\n3\n", "topic edit");
    vault(&c, &["checkout", "main"]).ok();
    commit_file(&c, "f.txt", "1\nM\n3\n", "main edit");
    vault(&c, &["cherry-pick", "topic"]);
    let pick = vault(&c, &["status"]).ok();
    assert!(
        pick.contains("You are currently cherry-picking commit "),
        "{pick}"
    );
    assert!(pick.contains("vault cherry-pick --continue"), "{pick}");
    vault(&c, &["cherry-pick", "--abort"]).ok();
    vault(&c, &["revert", "HEAD~1"]);
    assert!(vault(&c, &["status"])
        .ok()
        .contains("You are currently reverting commit "));
}

#[test]
fn status_shows_rebase_progress() {
    let d = repo("status-hints-rebase");
    commit_file(&d, "f.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "feature"]).ok();
    commit_file(&d, "f.txt", "1\nF\n3\n", "feature edit");
    commit_file(&d, "g.txt", "g\n", "feature adds g");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "1\nM\n3\n", "main edit");
    vault(&d, &["checkout", "feature"]).ok();
    vault(&d, &["rebase", "main"]);
    let st = vault(&d, &["status"]).ok();
    assert!(st.contains("You are rebasing onto "), "{st}");
    assert!(st.contains("step 1 of 2"), "{st}");
}

#[test]
fn merge_ff_only_and_no_commit_flags() {
    let d = repo("merge-flags");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "t\n", "topic", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main", "1700000200");
    let err = vault(&d, &["merge", "--ff-only", "topic"]).fail();
    assert!(err.contains("not possible to fast-forward"), "{err}");
    let out = vault(&d, &["merge", "--no-commit", "topic"]).ok();
    assert!(
        out.contains("stopped before committing as requested"),
        "{out}"
    );
    assert_eq!(vault(&d, &["status", "-s"]).ok(), "A  t.txt\n");
    assert!(vault(&d, &["commit"]).ok().contains("Merge branch 'topic'"));
}

#[test]
fn cherry_pick_and_revert_accept_ranges() {
    let d = repo("pick-ranges");
    commit_file(&d, "base.txt", "base\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "one.txt", "1\n", "topic one");
    commit_file(&d, "two.txt", "2\n", "topic two");
    commit_file(&d, "three.txt", "3\n", "topic three");
    vault(&d, &["checkout", "main"]).ok();

    let out = vault(&d, &["cherry-pick", "topic~3..topic"]).ok();
    for name in ["topic one", "topic two", "topic three"] {
        assert!(out.contains(name), "{out}");
    }
    assert!(d.join("one.txt").exists() && d.join("three.txt").exists());
    assert!(out.find("topic one").unwrap() < out.find("topic three").unwrap());

    let undo = vault(&d, &["revert", "HEAD~2..HEAD"]).ok();
    assert!(
        undo.find("Revert \"topic three\"").unwrap() < undo.find("Revert \"topic two\"").unwrap(),
        "{undo}"
    );
    assert!(!d.join("two.txt").exists() && !d.join("three.txt").exists());
    assert!(d.join("one.txt").exists());

    assert!(vault(&d, &["cherry-pick", "HEAD..HEAD"])
        .ok()
        .contains("Nothing to cherry-pick"));
    assert_eq!(vault(&d, &["cherry-pick", "-n", "topic~3..topic"]).code, 2);
}

#[test]
fn a_conflict_inside_a_range_stops_and_reports_the_rest() {
    let d = repo("pick-range-conflict");
    commit_file(&d, "f.txt", "1\n2\n3\n", "base");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_file(&d, "f.txt", "1\nTOPIC\n3\n", "topic edit");
    commit_file(&d, "later.txt", "later\n", "topic later");
    vault(&d, &["checkout", "main"]).ok();
    commit_file(&d, "f.txt", "1\nMAIN\n3\n", "main edit");
    let res = vault(&d, &["cherry-pick", "topic~2..topic"]);
    assert_eq!(res.code, 1);
    assert!(
        res.stdout
            .contains("1 more commit of topic~2..topic were not applied."),
        "{}",
        res.stdout
    );
    write(&d, "f.txt", "1\nBOTH\n3\n");
    vault(&d, &["add", "f.txt"]).ok();
    vault(&d, &["cherry-pick", "--continue"]).ok();
    vault(&d, &["cherry-pick", "topic"]).ok();
    assert!(d.join("later.txt").exists());
}

#[test]
fn branch_lists_by_merge_state() {
    let d = repo("branch-merged");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "done"]).ok();
    commit_at(&d, "d.txt", "d\n", "finished work", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    vault(&d, &["checkout", "-b", "wip"]).ok();
    commit_at(&d, "w.txt", "w\n", "unfinished", "1700000200");
    vault(&d, &["checkout", "main"]).ok();
    vault_at(&d, Some("1700000300"), &["merge", "done"]).ok();

    assert_eq!(vault(&d, &["branch", "--merged"]).ok(), "  done\n* main\n");
    assert_eq!(vault(&d, &["branch", "--no-merged"]).ok(), "  wip\n");
    assert_eq!(
        vault(&d, &["branch", "--no-merged", "wip"]).ok(),
        "  done\n* main\n"
    );
    assert_eq!(vault(&d, &["branch", "--merged", "wip"]).ok(), "  wip\n");
    assert_eq!(vault(&d, &["branch", "--merged", "--no-merged"]).code, 2);
    assert!(vault(&d, &["branch", "--merged", "nope"])
        .fail()
        .contains("nope"));
}

#[test]
fn merge_squash_turns_a_branch_into_one_commit() {
    let d = repo("merge-squash-cli");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "one.txt", "1\n", "topic one", "1700000100");
    commit_at(&d, "two.txt", "2\n", "topic two", "1700000200");
    vault(&d, &["checkout", "main"]).ok();
    let out = vault(&d, &["merge", "--squash", "topic"]).ok();
    assert!(out.contains("Squash commit -- not updating HEAD"), "{out}");
    assert_eq!(
        vault(&d, &["status", "-s"]).ok(),
        "A  one.txt\nA  two.txt\n"
    );
    let msg = at_commit(&d);
    assert!(msg.contains("Squashed commit of the following:"), "{msg}");
    let log = vault(&d, &["log", "--oneline", "--graph"]).ok();
    assert_eq!(
        log.lines().count(),
        2,
        "one new commit on top of base:\n{log}"
    );
    assert!(!log.contains('|'), "no merge was recorded:\n{log}");
}

/// Commit with the prepared message and return that commit's raw text.
fn at_commit(d: &std::path::Path) -> String {
    vault_at(d, Some("1700000300"), &["commit"]).ok();
    vault(d, &["cat-file", "-p", "HEAD"]).ok()
}

#[test]
fn blame_can_be_limited_to_a_line_range() {
    let d = repo("blame-range-cli");
    commit_at(
        &d,
        "poem.txt",
        "one\ntwo\nthree\nfour\nfive\n",
        "poem",
        "1700000000",
    );
    let out = vault(&d, &["blame", "-L", "2,3", "poem.txt"]).ok();
    let rows: Vec<&str> = out.lines().collect();
    assert_eq!(rows.len(), 2, "{out}");
    assert!(
        rows[0].ends_with(" 2) two") && rows[1].ends_with(" 3) three"),
        "{out}"
    );
    assert_eq!(
        vault(&d, &["blame", "-L", "4,+1", "poem.txt"])
            .ok()
            .lines()
            .count(),
        1
    );
    assert!(vault(&d, &["blame", "-L", "9", "poem.txt"])
        .fail()
        .contains("only 5 lines"));
    assert!(vault(&d, &["blame", "-L", "x", "poem.txt"])
        .fail()
        .contains("not a line range"));
}

#[test]
fn diff_can_list_only_names_or_statuses() {
    let d = repo("diff-names");
    commit_at(&d, "keep.txt", "k\n", "base", "1700000000");
    commit_at(&d, "edit.txt", "one\n", "second file", "1700000001");
    commit_at(&d, "drop.txt", "d\n", "third file", "1700000002");
    vault(&d, &["rm", "drop.txt"]).ok();
    write(&d, "edit.txt", "two\n");
    write(&d, "sub/new.txt", "n\n");
    vault(&d, &["add", "."]).ok();
    assert_eq!(
        vault(&d, &["diff", "--staged", "--name-only"]).ok(),
        "drop.txt\nedit.txt\nsub/new.txt\n"
    );
    assert_eq!(
        vault(&d, &["diff", "--cached", "--name-status"]).ok(),
        "D\tdrop.txt\nM\tedit.txt\nA\tsub/new.txt\n"
    );
    assert_eq!(
        vault(&d, &["diff", "--staged", "--name-only", "--", "sub"]).ok(),
        "sub/new.txt\n"
    );
    assert_eq!(vault(&d, &["diff", "HEAD", "HEAD", "--name-only"]).ok(), "");
}

#[test]
fn log_patch_follows_each_commit_with_its_diff() {
    let d = repo("log-patch");
    commit_at(&d, "a.txt", "one\n", "first", "1700000000");
    commit_at(&d, "a.txt", "one\ntwo\n", "second", "1700000100");
    let out = vault(&d, &["log", "-p"]).ok();
    let second = out.find("second").unwrap();
    let first = out.find("first").unwrap();
    assert!(second < first, "{out}");
    assert!(out.contains("+two"), "{out}");
    assert!(
        out.contains("new file mode") && out.contains("+one"),
        "the root commit shows its files:\n{out}"
    );
    let one = vault(&d, &["log", "--oneline", "--patch", "-n", "1"]).ok();
    assert!(one.lines().next().unwrap().ends_with("second"), "{one}");
    assert!(one.contains("--- a/a.txt") && one.contains("+two"), "{one}");
    assert!(!one.contains("first"), "{one}");
}

#[test]
fn merge_accepts_a_custom_message_and_tags() {
    let d = repo("merge-message-cli");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "topic"]).ok();
    commit_at(&d, "t.txt", "t\n", "topic", "1700000100");
    vault(&d, &["tag", "release"]).ok();
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main", "1700000200");
    let out = vault_at(
        &d,
        Some("1700000300"),
        &["merge", "-m", "Ship the release", "release"],
    )
    .ok();
    assert!(out.contains("Ship the release"), "{out}");
    let log = vault(&d, &["log", "--oneline", "-n", "1"]).ok();
    assert!(log.contains("Ship the release"), "{log}");
}

#[test]
fn rebase_works_on_a_detached_head() {
    let d = repo("rebase-detached");
    commit_at(&d, "a.txt", "a\n", "base", "1700000000");
    vault(&d, &["checkout", "-b", "side"]).ok();
    commit_at(&d, "s.txt", "s\n", "side work", "1700000100");
    vault(&d, &["checkout", "main"]).ok();
    commit_at(&d, "m.txt", "m\n", "main work", "1700000200");
    vault(&d, &["checkout", "side"]).ok();
    let tip = vault(&d, &["log", "--oneline", "-n", "1"]).ok();
    let id = tip.split_whitespace().next().unwrap().to_string();
    vault(&d, &["checkout", &id]).ok();
    let out = vault_at(&d, Some("1700000300"), &["rebase", "main"]).ok();
    assert!(
        out.contains("Successfully rebased; HEAD is now at"),
        "{out}"
    );
    assert!(d.join("m.txt").exists() && d.join("s.txt").exists());
    assert!(vault(&d, &["branch"]).ok().contains("(HEAD detached at"));
}
