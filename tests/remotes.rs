mod common;

use common::{commit_file, read, repo, temp_dir, vault, write, Server};

/// A directory holding one served repository `proj`. Pushes to its checked
/// out branch are accepted and update its working tree.
fn served(name: &str, extra: &[&str]) -> (std::path::PathBuf, Server) {
    let root = temp_dir(name);
    let proj = root.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    vault(&proj, &["init"]).ok();
    vault(
        &proj,
        &["config", "receive.denyCurrentBranch", "updateInstead"],
    )
    .ok();
    let server = Server::start(&root, extra);
    (proj, server)
}

fn origin_commit(origin: &std::path::Path) {
    commit_file(origin, "readme.txt", "hello\n", "first");
}

#[test]
fn clone_commit_push_and_pull_between_two_working_copies() {
    let (origin, server) = served("rem-flow", &[]);
    origin_commit(&origin);

    let work = temp_dir("rem-flow-a");
    vault(&work, &["clone", &server.url("proj"), "a"]).ok();
    let a = work.join("a");
    assert_eq!(read(&a, "readme.txt"), "hello\n");
    assert!(vault(&a, &["remote", "-v"])
        .ok()
        .contains("origin\tvault://"));

    // A second clone pulls what the first one pushes.
    vault(&work, &["clone", &server.url("proj"), "b"]).ok();
    let b = work.join("b");

    commit_file(&a, "feature.txt", "from a\n", "add feature");
    let pushed = vault(&a, &["push", "origin", "main"]).ok();
    assert!(pushed.contains("main -> main"), "{pushed}");
    let status = vault(&a, &["status"]).ok();
    assert!(
        status.contains("up to date") || !status.contains("ahead"),
        "{status}"
    );

    let pulled = vault(&b, &["pull"]).ok();
    assert!(
        pulled.contains("origin/main")
            || pulled.contains("Fast-forward")
            || pulled.contains("feature"),
        "{pulled}"
    );
    assert_eq!(read(&b, "feature.txt"), "from a\n");
    assert!(vault(&b, &["log", "--oneline", "-n", "1"])
        .ok()
        .trim()
        .ends_with("add feature"));

    // b diverges; a plain push is refused, pull then push works.
    commit_file(&b, "b.txt", "b\n", "b work");
    commit_file(&a, "a2.txt", "a2\n", "a work");
    vault(&a, &["push"]).ok();
    let err = vault(&b, &["push"]).fail();
    assert!(err.contains("failed to push"), "{err}");
    vault(&b, &["pull"]).ok();
    vault(&b, &["push"]).ok();
    vault(&a, &["pull"]).ok();
    assert_eq!(read(&a, "b.txt"), "b\n");
    // The served repository followed along: its branch and files match.
    assert_eq!(
        vault(&origin, &["log", "--oneline"]).ok().lines().count(),
        vault(&b, &["log", "--oneline"]).ok().lines().count()
    );
    assert_eq!(read(&origin, "b.txt"), "b\n");
}

#[test]
fn tokens_and_read_only_servers_are_enforced_end_to_end() {
    let (origin, server) = served("rem-auth", &["--token", "letmein"]);
    origin_commit(&origin);
    let work = temp_dir("rem-auth-w");
    let err = vault(&work, &["clone", &server.url("proj"), "x"]).fail();
    assert!(err.contains("authentication"), "{err}");
    assert!(
        !work.join("x").exists(),
        "a failed clone leaves nothing behind"
    );
    vault(
        &work,
        &["clone", "--token", "letmein", &server.url("proj"), "x"],
    )
    .ok();
    assert_eq!(read(&work.join("x"), "readme.txt"), "hello\n");
    assert!(vault(&work.join("x"), &["fetch"]).ok().is_empty());

    let (origin2, ro) = served("rem-ro", &["--read-only"]);
    origin_commit(&origin2);
    let w2 = temp_dir("rem-ro-w");
    vault(&w2, &["clone", &ro.url("proj"), "y"]).ok();
    commit_file(&w2.join("y"), "z.txt", "z\n", "z");
    let err = vault(&w2.join("y"), &["push"]).fail();
    assert!(err.contains("read-only"), "{err}");
}

#[test]
fn ls_remote_fetch_prune_and_tags() {
    let (origin, server) = served("rem-ls", &[]);
    origin_commit(&origin);
    vault(&origin, &["branch", "topic"]).ok();
    vault(&origin, &["tag", "v1"]).ok();
    let listing = vault(&origin, &["ls-remote", &server.url("proj")]).ok();
    assert!(
        listing.contains("refs/heads/main")
            && listing.contains("refs/heads/topic")
            && listing.contains("refs/tags/v1"),
        "{listing}"
    );
    assert!(listing.contains("\tHEAD"), "{listing}");

    let work = temp_dir("rem-ls-w");
    vault(&work, &["clone", &server.url("proj"), "c"]).ok();
    let c = work.join("c");
    assert!(vault(&c, &["tag"]).ok().contains("v1"));
    vault(&origin, &["branch", "-D", "topic"]).ok();
    assert!(vault(&c, &["fetch"]).ok().is_empty());
    let pruned = vault(&c, &["fetch", "--prune"]).ok();
    assert!(pruned.contains("[deleted]"), "{pruned}");
}

#[test]
fn bad_input_gives_clear_errors() {
    let r = repo("rem-bad");
    assert!(vault(&r, &["fetch"]).fail().contains("no remote"));
    assert!(vault(&r, &["remote", "add", "o", "ftp://x"])
        .fail()
        .contains("unsupported remote url"));
    vault(&r, &["remote", "add", "o", "vault://127.0.0.1:1/x"]).ok();
    assert!(vault(&r, &["fetch", "o"]).fail().contains("cannot connect"));
    assert!(vault(&r, &["remote", "add", "o", "vault://h/x"])
        .fail()
        .contains("already exists"));
    vault(&r, &["remote", "remove", "o"]).ok();
    assert!(vault(&r, &["remote"]).ok().is_empty());
    assert_eq!(vault(&r, &["push", "-d"]).code, 2);
    write(&r, "f", "x");
}

#[test]
fn upstream_tracking_shows_in_status_and_branch_listings() {
    let (origin, server) = served("rem-upstream", &[]);
    origin_commit(&origin);
    let work = temp_dir("rem-upstream-w");
    vault(&work, &["clone", &server.url("proj"), "w"]).ok();
    let w = work.join("w");
    assert!(vault(&w, &["status"])
        .ok()
        .contains("Your branch is up to date with 'origin/main'"));
    commit_file(&w, "new.txt", "n\n", "local work");
    let status = vault(&w, &["status"]).ok();
    assert!(
        status.contains("ahead of 'origin/main' by 1 commit."),
        "{status}"
    );
    let verbose = vault(&w, &["branch", "-vv"]).ok();
    assert!(
        verbose.contains("[origin/main: ahead 1]") && verbose.contains("local work"),
        "{verbose}"
    );
    assert!(vault(&w, &["branch", "-r"]).ok().contains("origin/main"));

    vault(&w, &["push"]).ok();
    assert!(vault(&w, &["status"])
        .ok()
        .contains("up to date with 'origin/main'"));
    commit_file(&origin, "remote.txt", "r\n", "remote work");
    vault(&w, &["fetch"]).ok();
    assert!(vault(&w, &["status"])
        .ok()
        .contains("behind 'origin/main' by 1 commit, and can be fast-forwarded"));
    commit_file(&w, "second.txt", "s\n", "more local");
    assert!(vault(&w, &["status"]).ok().contains("have diverged"));

    vault(&w, &["branch", "--unset-upstream"]).ok();
    assert!(!vault(&w, &["status"]).ok().contains("origin/main"));
    assert!(vault(&w, &["branch", "--unset-upstream"])
        .fail()
        .contains("no upstream"));
    vault(&w, &["branch", "-u", "origin/main"]).ok();
    assert!(vault(&w, &["status"]).ok().contains("diverged"));
    assert!(vault(&w, &["branch", "-u", "origin/nope"])
        .fail()
        .contains("fetch first"));
}

#[test]
fn rename_show_set_url_and_fetch_all() {
    let (origin, server) = served("rem-misc", &[]);
    origin_commit(&origin);
    let work = temp_dir("rem-misc-w");
    vault(&work, &["clone", &server.url("proj")]).ok();
    let w = work.join("proj");
    assert_eq!(
        read(&w, "readme.txt"),
        "hello\n",
        "the directory name comes from the url"
    );

    let shown = vault(&w, &["remote", "show", "origin"]).ok();
    assert!(
        shown.contains("HEAD branch: main") && shown.contains("tracked"),
        "{shown}"
    );
    vault(&origin, &["branch", "extra"]).ok();
    assert!(vault(&w, &["remote", "show", "origin"])
        .ok()
        .contains("new (next fetch will store it)"));

    vault(&w, &["remote", "rename", "origin", "upstream"]).ok();
    assert_eq!(vault(&w, &["remote"]).ok().trim(), "upstream");
    assert!(vault(&w, &["status"]).ok().contains("'upstream/main'"));
    vault(&w, &["remote", "add", "second", &server.url("proj")]).ok();
    let out = vault(&w, &["fetch", "--all"]).ok();
    assert!(
        out.contains("upstream/extra") && out.contains("second/main"),
        "{out}"
    );
    assert_eq!(
        vault(&w, &["remote", "get-url", "second"]).ok().trim(),
        server.url("proj")
    );
    vault(
        &w,
        &["remote", "set-url", "second", "vault://127.0.0.1:1/gone"],
    )
    .ok();
    assert!(vault(&w, &["fetch", "second"])
        .fail()
        .contains("cannot connect"));
    assert!(vault(&w, &["fetch", "--all", "upstream"]).code == 2);
}

#[test]
fn local_directories_work_as_remotes() {
    let root = temp_dir("rem-local");
    let origin = root.join("origin");
    std::fs::create_dir_all(&origin).unwrap();
    vault(&origin, &["init"]).ok();
    vault(
        &origin,
        &["config", "receive.denyCurrentBranch", "updateInstead"],
    )
    .ok();
    origin_commit(&origin);

    // A relative path is stored as an absolute one.
    vault(&root, &["clone", "origin", "copy"]).ok();
    let copy = root.join("copy");
    assert_eq!(read(&copy, "readme.txt"), "hello\n");
    let url = vault(&copy, &["remote", "get-url", "origin"]).ok();
    assert_eq!(url.trim(), origin.to_str().unwrap());

    commit_file(&copy, "more.txt", "more\n", "more");
    assert!(vault(&copy, &["push"]).ok().contains("main -> main"));
    assert_eq!(read(&origin, "more.txt"), "more\n");

    commit_file(&origin, "origin-only.txt", "o\n", "origin work");
    vault(&copy, &["pull"]).ok();
    assert_eq!(read(&copy, "origin-only.txt"), "o\n");
    let listing = vault(&copy, &["ls-remote", "origin"]).ok();
    assert!(listing.contains("refs/heads/main"), "{listing}");
    assert!(vault(&root, &["ls-remote", origin.to_str().unwrap()])
        .ok()
        .contains("\tHEAD"));
    assert!(vault(&copy, &["remote", "add", "bad", "does/not/exist"])
        .fail()
        .contains("not found"));
    assert!(vault(&copy, &["fetch", "origin"]).ok().is_empty());
    vault(
        &copy,
        &[
            "remote",
            "add",
            "file",
            &format!("file://{}", origin.display()),
        ],
    )
    .ok();
    assert!(vault(&copy, &["remote", "show", "file"])
        .ok()
        .contains("HEAD branch: main"));
}
