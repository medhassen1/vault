//! Things that go wrong on real machines: empty and damaged repositories,
//! odd files, big files. Every case must end in a clear message and a
//! non-panicking exit, and repairing the damage must make things work again.

mod common;

use common::{commit_file, read, repo, vault, write};
use std::fs;
use std::path::Path;

fn no_panic(out: &common::Out, what: &str) {
    assert!(
        !out.stderr.contains("panicked"),
        "{what} panicked: {}",
        out.stderr
    );
    assert!(
        out.code == 0 || out.code == 1 || out.code == 2,
        "{what} exited with {}",
        out.code
    );
}

#[test]
fn every_command_copes_with_an_empty_repository() {
    let r = repo("rb-empty");
    let commands: &[&[&str]] = &[
        &["status"],
        &["log"],
        &["diff"],
        &["diff", "--staged"],
        &["show"],
        &["branch"],
        &["tag"],
        &["ls-tree"],
        &["ls-files"],
        &["merge", "main"],
        &["reset", "--hard"],
        &["stash"],
        &["stash", "list"],
        &["reflog"],
        &["gc"],
        &["fsck"],
        &["repack", "-a"],
        &["prune"],
        &["count-objects", "-v"],
        &["blame", "x"],
        &["checkout", "nope"],
        &["rebase", "main"],
        &["cherry-pick", "x"],
        &["revert", "x"],
        &["push"],
        &["pull"],
        &["fetch"],
        &["clean", "-n"],
        &["rm", "x"],
        &["mv", "a", "b"],
        &["restore", "x"],
        &["remote"],
        &["config", "--list"],
        &["branch", "-vv"],
        &["branch", "-r"],
    ];
    for c in commands {
        let out = vault(&r, c);
        no_panic(&out, &c.join(" "));
    }
    assert!(vault(&r, &["log"]).fail().contains("no commits yet"));
    // The repository is still perfectly usable afterwards.
    commit_file(&r, "a.txt", "hello\n", "first");
    assert!(vault(&r, &["log", "--oneline"]).ok().contains("first"));
    assert!(vault(&r, &["fsck"]).ok().contains("0 dangling"));
}

fn first_loose_object(repo: &Path) -> std::path::PathBuf {
    let mut found = Vec::new();
    for d in fs::read_dir(repo.join(".vault/objects")).unwrap().flatten() {
        if d.path().is_dir() && d.file_name().len() == 2 {
            for f in fs::read_dir(d.path()).unwrap().flatten() {
                found.push(f.path());
            }
        }
    }
    found.sort();
    found.remove(0)
}

#[test]
fn a_damaged_object_is_reported_and_restoring_it_repairs_the_repository() {
    let r = repo("rb-object");
    commit_file(&r, "a.txt", "one\n", "one");
    commit_file(&r, "a.txt", "two\n", "two");
    let obj = first_loose_object(&r);
    let good = fs::read(&obj).unwrap();
    for damage in [
        b"garbage".to_vec(),
        Vec::new(),
        good[..good.len() / 2].to_vec(),
    ] {
        fs::write(&obj, &damage).unwrap();
        for c in [
            &["log"][..],
            &["status"],
            &["show"],
            &["fsck"],
            &["diff", "HEAD~1"],
        ] {
            let out = vault(&r, c);
            no_panic(&out, &c.join(" "));
        }
        let fsck = vault(&r, &["fsck"]);
        assert_eq!(fsck.code, 1, "fsck must flag a damaged object");
        // fsck reports its findings on stdout.
        assert!(
            fsck.stdout.contains("corrupt") && fsck.stdout.contains("problem"),
            "{}",
            fsck.stdout
        );
        assert!(
            !fsck.stdout.contains("corrupt repository: corrupt"),
            "{}",
            fsck.stdout
        );
    }
    fs::write(&obj, &good).unwrap();
    assert_eq!(vault(&r, &["fsck"]).code, 0);
    assert!(vault(&r, &["log", "--oneline"]).ok().contains("two"));
    // Maintenance refuses to run on a repository it cannot read.
    fs::write(&obj, b"garbage").unwrap();
    let gc = vault(&r, &["gc"]);
    no_panic(&gc, "gc");
    fs::write(&obj, &good).unwrap();
    assert_eq!(
        vault(&r, &["fsck"]).code,
        0,
        "a refused gc must not have changed anything"
    );
}

#[test]
fn damaged_head_refs_index_and_config_are_named_not_fatal_to_the_process() {
    let r = repo("rb-meta");
    commit_file(&r, "a.txt", "one\n", "one");
    let head = fs::read(r.join(".vault/HEAD")).unwrap();
    for bad in [
        &b"garbage\n"[..],
        b"ref: refs/heads/../../x\n",
        b"",
        b"\xff\xfe",
    ] {
        fs::write(r.join(".vault/HEAD"), bad).unwrap();
        for c in [
            &["status"][..],
            &["log"],
            &["branch"],
            &["commit", "-m", "x"],
            &["checkout", "main"],
        ] {
            no_panic(&vault(&r, c), "damaged HEAD");
        }
    }
    fs::write(r.join(".vault/HEAD"), &head).unwrap();

    let refpath = r.join(".vault/refs/heads/main");
    let tip = fs::read(&refpath).unwrap();
    fs::write(&refpath, "zzzz\n").unwrap();
    let out = vault(&r, &["log"]);
    no_panic(&out, "damaged ref");
    assert!(
        out.stderr.contains("refs/heads/main"),
        "the message should name the ref: {}",
        out.stderr
    );
    fs::write(&refpath, &tip).unwrap();

    let index = r.join(".vault/index");
    let good = fs::read(&index).unwrap();
    for bad in [
        &b"not an index\n"[..],
        b"\x00\xff\xfe",
        &good[..good.len() / 2],
    ] {
        fs::write(&index, bad).unwrap();
        let out = vault(&r, &["status"]);
        no_panic(&out, "damaged index");
        assert_eq!(
            out.code, 1,
            "status with a damaged index should fail: {}",
            out.stdout
        );
    }
    fs::write(&index, &good).unwrap();

    fs::write(
        r.join(".vault/config"),
        b"\xff\xfe\n=\nno equals\n[section]\n",
    )
    .unwrap();
    no_panic(&vault(&r, &["status"]), "damaged config");
    fs::write(r.join(".vault/config"), "").unwrap();
    assert!(vault(&r, &["status"]).ok().contains("On branch main"));
}

#[test]
fn awkward_file_contents_survive_a_commit_and_checkout() {
    let r = repo("rb-contents");
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("empty", vec![]),
        ("crlf.txt", b"a\r\nb\r\n".to_vec()),
        ("no-newline", b"last line".to_vec()),
        ("binary.bin", (0..=255u8).cycle().take(5000).collect()),
        (
            "nul\u{0}.txt".replace('\u{0}', "x").leak(),
            b"x\0y".to_vec(),
        ),
        ("sp ace/déjà vu/文件.txt", "unicode ✓\n".as_bytes().to_vec()),
        (".hidden", b"dot\n".to_vec()),
    ];
    for (name, content) in &files {
        let p = r.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
    }
    vault(&r, &["add", "."]).ok();
    vault(&r, &["commit", "-m", "contents"]).ok();
    vault(&r, &["checkout", "-b", "other"]).ok();
    for (name, _) in &files {
        fs::remove_file(r.join(name)).unwrap();
    }
    vault(&r, &["restore", "."]).ok();
    for (name, content) in &files {
        assert_eq!(&fs::read(r.join(name)).unwrap(), content, "{name} changed");
    }
    assert!(vault(&r, &["status"]).ok().contains("nothing to commit"));
}

#[test]
fn a_two_megabyte_file_and_thousands_of_files_work() {
    let r = repo("rb-big");
    let big: Vec<u8> = (0..2u64 * 1024 * 1024)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    fs::write(r.join("big.bin"), &big).unwrap();
    vault(&r, &["add", "big.bin"]).ok();
    vault(&r, &["commit", "-m", "big"]).ok();
    fs::remove_file(r.join("big.bin")).unwrap();
    vault(&r, &["restore", "big.bin"]).ok();
    assert!(
        fs::read(r.join("big.bin")).unwrap() == big,
        "big file changed"
    );
    vault(&r, &["gc"]).ok();
    assert!(vault(&r, &["fsck"]).ok().contains("0 dangling"));

    for i in 0..2000 {
        write(
            &r,
            &format!("many/dir{}/f{i}.txt", i % 40),
            &format!("file {i}\n"),
        );
    }
    vault(&r, &["add", "many"]).ok();
    vault(&r, &["commit", "-m", "many"]).ok();
    assert!(vault(&r, &["status"]).ok().contains("nothing to commit"));
    assert_eq!(vault(&r, &["ls-tree", "-r"]).ok().lines().count(), 2001);
}

#[test]
fn very_deep_directories_work() {
    let r = repo("rb-deep");
    let dir = (0..60)
        .map(|i| format!("d{i}"))
        .collect::<Vec<_>>()
        .join("/");
    write(&r, &format!("{dir}/leaf.txt"), "deep\n");
    vault(&r, &["add", "."]).ok();
    vault(&r, &["commit", "-m", "deep"]).ok();
    fs::remove_dir_all(r.join("d0")).unwrap();
    vault(&r, &["restore", "."]).ok();
    assert_eq!(read(&r, &format!("{dir}/leaf.txt")), "deep\n");
}

#[test]
fn a_read_only_repository_directory_fails_with_a_path() {
    let r = repo("rb-readonly");
    commit_file(&r, "a.txt", "1\n", "one");
    let probe = r.join(".vault/probe");
    use std::os::unix::fs::PermissionsExt;
    let set =
        |mode| fs::set_permissions(r.join(".vault"), fs::Permissions::from_mode(mode)).unwrap();
    set(0o555);
    let running_as_root = fs::write(&probe, b"x").is_ok();
    let _ = fs::remove_file(&probe);
    write(&r, "b.txt", "2\n");
    let out = vault(&r, &["add", "b.txt"]);
    set(0o755);
    if !running_as_root {
        assert_eq!(out.code, 1);
        assert!(out.stderr.contains(".vault"), "{}", out.stderr);
    }
}
