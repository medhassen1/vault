//! Command dispatch for the `vault` binary.

use std::io::Write;
use std::path::Path;

use crate::args::{self, Parsed};
use crate::branches;
use crate::cli_ops;
use crate::cli_remote;
use crate::cli_store;
use crate::diffview::{self, Snapshot};
use crate::error::Error;
use crate::fileops;
use crate::help;
use crate::history::{self, LogOptions};
use crate::inspect::{self, CatMode};
use crate::repo::Repo;
use crate::stage::{self, CommitOptions};
use crate::status;
use crate::switch::{self, ResetMode};
use crate::tree;
use crate::worktree;

pub const USAGE: &str = "usage: vault <command> [options]

Everyday commands:
  init [path]                     create an empty repository
  add <path>...                   stage files (use `.` for everything)
  status [-s] [-M]                show staged, unstaged and untracked changes
  rm [-r] [-f] [--cached] <path>...  remove tracked files
  mv <src> <dst>                  rename or move a tracked file
  restore [--staged] <path>...    discard working-tree edits or unstage
  clean (-n|-f) [-d]              delete untracked files
  commit -m <msg> [-a] [--amend]  record the staged snapshot
  log [--oneline] [--graph] [-p] [--first-parent] [--merges|--no-merges] [-n N] [rev]
                                  show history
  diff [--staged] [--stat|--name-only|--name-status] [-M] [rev [rev] | A..B | A...B]
       [-- path...]
                                  show changes as unified diffs
  show [rev]                      show a commit, tree or blob
  branch [name [start]]           list or create branches (-d/-D name deletes)
  branch (--merged|--no-merged) [rev]
                                  list branches by whether rev contains them
  checkout [-b name] <target>     switch branch or commit
  checkout (--ours|--theirs) <path>...
                                  take one side of a merge conflict
  merge-base [--all] <a> <b>      print the best common ancestor
  merge-base --is-ancestor <a> <b>  exit 0 if a is an ancestor of b
  reset [--soft|--mixed|--hard] [rev]
                                  move the current branch
  merge [--no-ff|--ff-only|--squash] [--no-commit] [-m msg] <rev>
                                  join another line of history into this one
  merge (--continue | --abort)    finish or give up a merge that stopped
  rebase [--onto <newbase>] <upstream>
                                  replay this branch (or just upstream..HEAD) on top of another commit
  rebase (--continue|--skip|--abort)
                                  resume or give up a stopped rebase
  blame [-L start[,end|,+n]] <file> [rev]
                                  show which commit last changed each line
  stash [push [-m msg]|list|show [n]|pop [n]|apply [n]|drop [n]|clear]
  stash branch <name> [n]         turn a stash entry into a branch
                                  shelve local changes
  cherry-pick [-n] <rev|A..B>     apply the change a commit (or range) made onto HEAD
  revert [-n] <rev|A..B>          add commit(s) that undo others
  (both accept --continue / --abort after a conflict)
  tag [name [rev]]                list or create tags (-d name deletes)
  config [key [value]]            read or write configuration (--list)
  reflog [ref] [-n N]             show where HEAD or a branch used to point
  reflog expire [--expire AGE]    drop old reflog entries (default 90.days)

Remotes:
  clone [-b branch] [--token T] <url> [dir]
                                  copy a remote repository and check it out
  remote [-v]                     list remotes
  remote add <name> <url>         register a remote (vault://host[:port]/path)
  remote (remove|rename|set-url|get-url|show) <name> [arg]
  fetch [--all] [--prune] [--no-tags] [remote]
                                  download branches and tags into origin/* refs
  pull [--ff-only|--rebase] [remote [branch]]
                                  fetch, then merge or rebase the upstream branch
  push [-f|--force-with-lease] [-u] [--tags] [-n] [-d] [remote [refspec...]]
                                  upload branches and tags (refspec: name, src:dst, :dst)
  ls-remote <remote|url>          list a remote's refs
  serve [--root DIR] [--addr A] [--read-only] [--token T] [--port-file F] [--exit-after N]
                                  serve repositories under DIR over TCP

Storage:
  repack [-a] [-d]                pack loose objects (-a: everything; -d: delete the redundant)
  gc [--prune=AGE]                repack reachable objects, delete old unreachable ones
  prune [--expire AGE] [-n]       delete old unreachable loose objects
  fsck [--dangling]               verify every object, pack and ref
  count-objects [-v]              size and layout of the object store
  verify-pack [-v] <pack>         check one pack; -v lists its entries and delta chains

Plumbing:
  cat-file (-t|-s|-p) <rev>       inspect an object
  hash-object [-w] <file>         compute (and optionally store) a blob id
  ls-tree [-r] [rev]              list a tree
  ls-files [-u]                   list staged paths (-u: unmerged stages)

  help, version";

pub enum Fail {
    Usage(String),
    Error(Error),
    /// The command stopped part way (for example on merge conflicts) and has
    /// already explained itself on stdout; exit with status 1.
    Stopped,
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::Error(e)
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Error(e.into())
    }
}

impl From<args::ArgError> for Fail {
    fn from(e: args::ArgError) -> Self {
        Fail::Usage(e.to_string())
    }
}

pub(crate) type Outcome = std::result::Result<(), Fail>;

pub(crate) fn usage(msg: &str) -> Fail {
    Fail::Usage(msg.to_string())
}

pub(crate) fn parse(
    rest: &[String],
    values: &[&str],
    flags: &[&str],
) -> std::result::Result<Parsed, Fail> {
    Ok(args::parse(rest, values, flags)?)
}

pub(crate) fn open(cwd: &Path) -> std::result::Result<Repo, Fail> {
    Ok(Repo::discover(cwd)?)
}

/// Run one command line. Returns the process exit code: 0 on success, 1 on
/// an operational error and 2 on a usage error.
pub fn run(argv: &[String], cwd: &Path, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match dispatch(argv, cwd, out) {
        Ok(()) => 0,
        Err(Fail::Usage(m)) => {
            let _ = writeln!(err, "vault: {m}");
            let cmd = argv.first().map(String::as_str).unwrap_or("");
            match help::usage_for(cmd) {
                Some(block) => {
                    let _ = writeln!(err, "\nusage:\n{block}");
                }
                None => {
                    if let Some(s) = help::suggest(cmd) {
                        let _ = writeln!(err, "\nDid you mean `vault {s}`?");
                    }
                    let _ = writeln!(err, "\nRun `vault help` for the list of commands.");
                }
            }
            2
        }
        Err(Fail::Error(Error::Io(e))) if e.kind() == std::io::ErrorKind::BrokenPipe => 0,
        Err(Fail::Error(e)) => {
            let _ = writeln!(err, "error: {e}");
            1
        }
        Err(Fail::Stopped) => 1,
    }
}

/// Commands that change the repository on disk and take its lock, so two
/// processes cannot interleave their reads and writes of the index and refs.
/// Network commands are not listed: `fetch` and `push` write only whole files
/// atomically, and `pull` takes the lock itself for the integration step.
const LOCKING_COMMANDS: &[&str] = &[
    "add",
    "commit",
    "rm",
    "mv",
    "restore",
    "clean",
    "checkout",
    "reset",
    "merge",
    "rebase",
    "cherry-pick",
    "revert",
    "stash",
    "branch",
    "tag",
    "config",
    "reflog",
    "remote",
    "gc",
    "repack",
    "prune",
];

fn dispatch(argv: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let _lock = match argv.first() {
        Some(cmd) if LOCKING_COMMANDS.contains(&cmd.as_str()) && !wants_help(&argv[1..]) => {
            match Repo::discover(cwd) {
                Ok(repo) => Some(crate::lockfile::LockFile::acquire(
                    &repo.dir,
                    crate::lockfile::REPO_LOCK,
                    std::time::Duration::from_secs(5),
                )?),
                Err(_) => None,
            }
        }
        _ => None,
    };
    dispatch_locked(argv, cwd, out)
}

fn wants_help(rest: &[String]) -> bool {
    rest.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--help")
}

fn dispatch_locked(argv: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let Some(cmd) = argv.first() else {
        return Err(usage("missing command"));
    };
    let rest = &argv[1..];
    if cmd != "help" && wants_help(rest) {
        if let Some(block) = help::usage_for(cmd) {
            return Ok(writeln!(out, "usage:\n{block}")?);
        }
    }
    let mut note = argv.join(" ");
    note.truncate(note.floor_char_boundary(100));
    crate::reflog::set_note(&note);
    match cmd.as_str() {
        "help" | "--help" | "-h" => match rest.first() {
            None => Ok(writeln!(out, "{USAGE}")?),
            Some(c) => match help::usage_for(c) {
                Some(block) => Ok(writeln!(out, "usage:\n{block}")?),
                None => Err(usage(&format!("no help for unknown command {c:?}"))),
            },
        },
        "version" | "--version" | "-V" => Ok(writeln!(out, "vault {}", env!("CARGO_PKG_VERSION"))?),
        "init" => cmd_init(rest, cwd, out),
        "add" => cmd_add(rest, cwd),
        "status" => {
            let p = parse(rest, &[], &["-s", "--short", "-M", "--renames"])?;
            let repo = open(cwd)?;
            let renames = p.flag("-M") || p.flag("--renames");
            if p.flag("-s") || p.flag("--short") {
                Ok(status::print_short_opts(&repo, renames, out)?)
            } else {
                Ok(status::print_opts(&repo, renames, out)?)
            }
        }
        "rm" => cmd_rm(rest, cwd, out),
        "mv" => {
            let p = parse(rest, &[], &[])?;
            match p.positional.as_slice() {
                [src, dst] => {
                    let to = fileops::mv(&open(cwd)?, cwd, src, dst)?;
                    Ok(writeln!(out, "Renamed {src} -> {to}")?)
                }
                _ => Err(usage("mv needs a source and a destination")),
            }
        }
        "restore" => {
            let p = parse(rest, &[], &["--staged", "-S"])?;
            let staged = p.flag("--staged") || p.flag("-S");
            let mut paths = p.positional;
            paths.extend(p.after_dashes);
            fileops::restore(&open(cwd)?, cwd, &paths, staged)?;
            Ok(())
        }
        "clean" => {
            let p = parse(rest, &[], &["-f", "-n", "-d"])?;
            let opts = fileops::CleanOptions {
                force: p.flag("-f"),
                dry_run: p.flag("-n"),
                directories: p.flag("-d"),
            };
            fileops::clean(&open(cwd)?, opts, out)?;
            Ok(())
        }
        "commit" => cmd_commit(rest, cwd, out),
        "merge" => cli_ops::cmd_merge(rest, cwd, out),
        "stash" => cli_ops::cmd_stash(rest, cwd, out),
        "blame" => cli_ops::cmd_blame(rest, cwd, out),
        "remote" => cli_remote::cmd_remote(rest, cwd, out),
        "fetch" => cli_remote::cmd_fetch(rest, cwd, out),
        "clone" => cli_remote::cmd_clone(rest, cwd, out),
        "push" => cli_remote::cmd_push(rest, cwd, out),
        "pull" => cli_remote::cmd_pull(rest, cwd, out),
        "ls-remote" => cli_remote::cmd_ls_remote(rest, cwd, out),
        "serve" => cli_remote::cmd_serve(rest, cwd, out),
        "rebase" => cli_ops::cmd_rebase(rest, cwd, out),
        "cherry-pick" => cli_ops::cmd_pick(crate::pick::Kind::CherryPick, rest, cwd, out),
        "revert" => cli_ops::cmd_pick(crate::pick::Kind::Revert, rest, cwd, out),
        "log" => cmd_log(rest, cwd, out),
        "diff" => cmd_diff(rest, cwd, out),
        "show" => {
            let p = parse(rest, &[], &[])?;
            let rev = p.positional.first().map(String::as_str).unwrap_or("HEAD");
            Ok(history::show(&open(cwd)?, rev, out)?)
        }
        "cat-file" => cmd_cat_file(rest, cwd, out),
        "reflog" => cli_store::cmd_reflog(rest, cwd, out),
        "repack" => cli_store::cmd_repack(rest, cwd, out),
        "gc" => cli_store::cmd_gc(rest, cwd, out),
        "prune" => cli_store::cmd_prune(rest, cwd, out),
        "fsck" | "verify" => cli_store::cmd_fsck(rest, cwd, out),
        "count-objects" => cli_store::cmd_count_objects(rest, cwd, out),
        "verify-pack" => cli_store::cmd_verify_pack(rest, cwd, out),
        "hash-object" => {
            let p = parse(rest, &[], &["-w"])?;
            let file = p
                .positional
                .first()
                .ok_or_else(|| usage("hash-object needs a file"))?;
            let id = inspect::hash_object(&open(cwd)?, cwd, file, p.flag("-w"))?;
            Ok(writeln!(out, "{id}")?)
        }
        "ls-tree" => {
            let p = parse(rest, &[], &["-r"])?;
            let rev = p.positional.first().map(String::as_str).unwrap_or("HEAD");
            Ok(inspect::ls_tree(&open(cwd)?, rev, p.flag("-r"), out)?)
        }
        "ls-files" => {
            let p = parse(rest, &[], &["-u", "--unmerged"])?;
            if p.flag("-u") || p.flag("--unmerged") {
                crate::resolve::list_unmerged(&open(cwd)?, out)?;
                Ok(())
            } else {
                Ok(inspect::ls_files(&open(cwd)?, out)?)
            }
        }
        "branch" => cmd_branch(rest, cwd, out),
        "tag" => cmd_tag(rest, cwd, out),
        "merge-base" => cli_ops::cmd_merge_base(rest, cwd, out),
        "checkout" => {
            let p = parse(rest, &["-b"], &["--ours", "--theirs"])?;
            if p.flag("--ours") || p.flag("--theirs") {
                let side = if p.flag("--ours") {
                    crate::resolve::Side::Ours
                } else {
                    crate::resolve::Side::Theirs
                };
                let mut paths = p.positional.clone();
                paths.extend(p.after_dashes.clone());
                return cli_ops::cmd_take_side(side, &paths, cwd, out);
            }
            let target = p.positional.first().map(String::as_str);
            let repo = open(cwd)?;
            match (p.value("-b"), target) {
                (Some(name), start) => Ok(switch::checkout(
                    &repo,
                    start.unwrap_or("HEAD"),
                    Some(name),
                    out,
                )?),
                (None, Some(t)) => Ok(switch::checkout(&repo, t, None, out)?),
                (None, None) => Err(usage("checkout needs a branch or revision")),
            }
        }
        "reset" => {
            let p = parse(rest, &[], &["--soft", "--mixed", "--hard"])?;
            let mode = if p.flag("--hard") {
                ResetMode::Hard
            } else if p.flag("--soft") {
                ResetMode::Soft
            } else {
                ResetMode::Mixed
            };
            let rev = p.positional.first().map(String::as_str).unwrap_or("HEAD");
            Ok(switch::reset(&open(cwd)?, mode, rev, out)?)
        }
        "config" => cmd_config(rest, cwd, out),
        other => Err(usage(&format!("unknown command {other:?}"))),
    }
}

fn cmd_init(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &[])?;
    let target = match p.positional.first() {
        Some(d) => cwd.join(d),
        None => cwd.to_path_buf(),
    };
    let repo = Repo::init(&target)?;
    Ok(writeln!(
        out,
        "Initialized empty vault repository in {}",
        repo.dir.display()
    )?)
}

fn cmd_rm(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    // `--cached` is parsed as an alias of `--staged`.
    let p = parse(rest, &[], &["-r", "-f", "--staged"])?;
    let opts = fileops::RmOptions {
        cached: p.flag("--staged"),
        force: p.flag("-f"),
        recursive: p.flag("-r"),
    };
    let mut paths = p.positional;
    paths.extend(p.after_dashes);
    fileops::rm(&open(cwd)?, cwd, &paths, opts, out)?;
    Ok(())
}

fn cmd_add(rest: &[String], cwd: &Path) -> Outcome {
    let p = parse(rest, &[], &[])?;
    let mut paths = p.positional;
    paths.extend(p.after_dashes);
    let report = stage::add_report(&open(cwd)?, cwd, &paths)?;
    for s in &report.skipped {
        eprintln!("warning: skipped {}: {}", s.path, s.reason);
    }
    Ok(())
}

fn cmd_commit(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["-m"], &["-a", "--allow-empty", "--amend"])?;
    let merging = Repo::discover(cwd)
        .map(|r| {
            r.state_exists(crate::opstate::MERGE_HEAD) || r.state_exists(crate::opstate::SQUASH_MSG)
        })
        .unwrap_or(false);
    if p.values("-m").is_empty() && !p.flag("--amend") && !merging {
        return Err(usage("commit needs a message: -m <message>"));
    }
    let opts = CommitOptions {
        message: p.values("-m").join("\n\n"),
        all: p.flag("-a"),
        allow_empty: p.flag("--allow-empty"),
        time: None,
        amend: p.flag("--amend"),
    };
    stage::commit(&open(cwd)?, &opts, out)?;
    Ok(())
}

fn cmd_log(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &["-n"],
        &[
            "--oneline",
            "--graph",
            "--first-parent",
            "--merges",
            "--no-merges",
            "-p",
            "--patch",
        ],
    )?;
    let limit = match p.value("-n") {
        Some(n) => Some(n.parse::<usize>().map_err(|_| usage("-n needs a number"))?),
        None => None,
    };
    let start = p
        .positional
        .first()
        .cloned()
        .unwrap_or_else(|| "HEAD".to_string());
    history::log(
        &open(cwd)?,
        &LogOptions {
            limit,
            oneline: p.flag("--oneline"),
            graph: p.flag("--graph"),
            patch: p.flag("-p") || p.flag("--patch"),
            first_parent: p.flag("--first-parent"),
            merges: if p.flag("--merges") {
                history::MergeFilter::OnlyMerges
            } else if p.flag("--no-merges") {
                history::MergeFilter::NoMerges
            } else {
                history::MergeFilter::All
            },
            start,
        },
        out,
    )?;
    Ok(())
}

fn tree_snapshot(repo: &Repo, spec: &str) -> std::result::Result<Snapshot, Fail> {
    let (_, commit) = repo.resolve_commit(spec)?;
    Ok(diffview::from_files(&tree::flatten(
        &repo.store,
        &commit.tree,
    )?))
}

/// `A..B` compares the two commits; `A...B` compares B with the merge base
/// of A and B (what B changed since the branches diverged).
fn range_ends(repo: &Repo, arg: &str) -> std::result::Result<Option<(String, String)>, Fail> {
    if repo.resolve(arg).is_ok() {
        return Ok(None);
    }
    let (left, right, three) = match arg.split_once("...") {
        Some((l, r)) => (l, r, true),
        None => match arg.split_once("..") {
            Some((l, r)) => (l, r, false),
            None => return Ok(None),
        },
    };
    let (left, right) = (
        if left.is_empty() { "HEAD" } else { left },
        if right.is_empty() { "HEAD" } else { right },
    );
    let a = repo.resolve(left)?;
    let b = repo.resolve(right)?;
    if !three {
        return Ok(Some((a.to_hex(), b.to_hex())));
    }
    let bases = crate::mergebase::merge_bases(repo, &a, &b)?;
    let base = bases
        .first()
        .ok_or_else(|| Fail::Error(Error::invalid("the two revisions share no history")))?;
    Ok(Some((base.to_hex(), b.to_hex())))
}

fn cmd_diff(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &[],
        &[
            "--staged",
            "--cached",
            "--stat",
            "-M",
            "--find-renames",
            "--name-only",
            "--name-status",
        ],
    )?;
    let repo = open(cwd)?;
    let mut revs: Vec<String> = Vec::new();
    let mut paths: Vec<String> = p.after_dashes.clone();
    let has_separator = !p.after_dashes.is_empty();
    for arg in &p.positional {
        if revs.is_empty() {
            if let Some((a, b)) = range_ends(&repo, arg)? {
                revs.push(a);
                revs.push(b);
                continue;
            }
        }
        // With `--`, everything before it must be a revision. Without it, an
        // argument is a revision only if it resolves to one.
        if revs.len() < 2 && (has_separator || repo.resolve(arg).is_ok()) {
            if has_separator {
                repo.resolve(arg)?;
            }
            revs.push(arg.clone());
        } else {
            paths.push(arg.clone());
        }
    }
    let filters = paths
        .iter()
        .map(|a| worktree::repo_relative(&repo, cwd, a))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let index = repo.load_index()?;
    let staged = p.flag("--staged") || p.flag("--cached");
    let (old, new): (Snapshot, Snapshot) = match (revs.len(), staged) {
        (0, false) => (
            diffview::from_files(&index.files),
            diffview::from_worktree(&repo, index.files.keys().cloned()),
        ),
        (0, true) => (
            diffview::from_files(&status::head_files(&repo)?),
            diffview::from_files(&index.files),
        ),
        (1, true) => (
            tree_snapshot(&repo, &revs[0])?,
            diffview::from_files(&index.files),
        ),
        (1, false) => {
            let old = tree_snapshot(&repo, &revs[0])?;
            let names: Vec<String> = old.keys().chain(index.files.keys()).cloned().collect();
            let new = diffview::from_worktree(&repo, names);
            (old, new)
        }
        (_, true) => return Err(usage("--staged cannot be combined with two revisions")),
        (_, false) => (
            tree_snapshot(&repo, &revs[0])?,
            tree_snapshot(&repo, &revs[1])?,
        ),
    };
    if p.flag("--name-only") || p.flag("--name-status") {
        for (letter, path) in diffview::changed_files(&repo, &old, &new, &filters)? {
            if p.flag("--name-status") {
                writeln!(out, "{letter}\t{path}")?;
            } else {
                writeln!(out, "{path}")?;
            }
        }
    } else if p.flag("--stat") {
        diffview::render_stat(&repo, &old, &new, &filters, out)?;
    } else if p.flag("-M") || p.flag("--find-renames") {
        diffview::render_with_renames(&repo, &old, &new, &filters, 3, out)?;
    } else {
        diffview::render(&repo, &old, &new, &filters, 3, out)?;
    }
    Ok(())
}

fn cmd_cat_file(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-t", "-s", "-p"])?;
    let mode = match (p.flag("-t"), p.flag("-s"), p.flag("-p")) {
        (true, false, false) => CatMode::Type,
        (false, true, false) => CatMode::Size,
        (false, false, true) => CatMode::Pretty,
        _ => return Err(usage("cat-file needs exactly one of -t, -s, -p")),
    };
    let rev = p
        .positional
        .first()
        .ok_or_else(|| usage("cat-file needs a revision"))?;
    Ok(inspect::cat_file(&open(cwd)?, mode, rev, out)?)
}

fn cmd_branch(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &["-u", "--set-upstream-to"],
        &[
            "-d",
            "-D",
            "-l",
            "--merged",
            "--no-merged",
            "-v",
            "-vv",
            "-r",
            "--remotes",
            "--unset-upstream",
        ],
    )?;
    let repo = open(cwd)?;
    if let Some(spec) = p.value("-u").or_else(|| p.value("--set-upstream-to")) {
        let branch = match p.positional.first() {
            Some(b) => b.clone(),
            None => match repo.head()? {
                crate::refs::Head::Branch(b) => b,
                _ => return Err(usage("not on a branch; name the branch to configure")),
            },
        };
        let up = crate::upstream::set_upstream(&repo, &branch, spec)?;
        return Ok(writeln!(
            out,
            "branch {branch} set up to track {}.",
            up.name()
        )?);
    }
    if p.flag("--unset-upstream") {
        let branch = match p.positional.first() {
            Some(b) => b.clone(),
            None => match repo.head()? {
                crate::refs::Head::Branch(b) => b,
                _ => return Err(usage("not on a branch; name the branch to configure")),
            },
        };
        return Ok(crate::upstream::unset_upstream(&repo, &branch)?);
    }
    if p.flag("-r") || p.flag("--remotes") {
        return Ok(branches::list_remote_branches(&repo, out)?);
    }
    if (p.flag("-v") || p.flag("-vv")) && p.positional.is_empty() {
        return Ok(branches::list_branches_verbose(&repo, out)?);
    }
    if p.flag("--merged") || p.flag("--no-merged") {
        if p.flag("--merged") && p.flag("--no-merged") {
            return Err(usage("--merged and --no-merged cannot be combined"));
        }
        let target = p.positional.first().map(String::as_str).unwrap_or("HEAD");
        branches::list_branches_by_merge(&repo, target, p.flag("--merged"), out)?;
        return Ok(());
    }
    if p.flag("-d") || p.flag("-D") {
        if p.positional.is_empty() {
            return Err(usage("branch -d needs a branch name"));
        }
        for name in &p.positional {
            let id = branches::delete_branch(&repo, name, p.flag("-D"))?;
            writeln!(out, "Deleted branch {name} (was {}).", id.short(8))?;
        }
        return Ok(());
    }
    match p.positional.as_slice() {
        [] => Ok(branches::list_branches(&repo, out)?),
        [name] => {
            branches::create_branch(&repo, name, "HEAD")?;
            Ok(())
        }
        [name, start] => {
            branches::create_branch(&repo, name, start)?;
            Ok(())
        }
        _ => Err(usage("branch takes at most a name and a start point")),
    }
}

fn cmd_tag(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-d"])?;
    let repo = open(cwd)?;
    if p.flag("-d") {
        let name = p
            .positional
            .first()
            .ok_or_else(|| usage("tag -d needs a tag name"))?;
        let id = branches::delete_tag(&repo, name)?;
        return Ok(writeln!(out, "Deleted tag {name} (was {}).", id.short(8))?);
    }
    match p.positional.as_slice() {
        [] => Ok(branches::list_tags(&repo, out)?),
        [name] => {
            branches::create_tag(&repo, name, "HEAD")?;
            Ok(())
        }
        [name, rev] => {
            branches::create_tag(&repo, name, rev)?;
            Ok(())
        }
        _ => Err(usage("tag takes at most a name and a revision")),
    }
}

fn cmd_config(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["-l"])?;
    let repo = open(cwd)?;
    match p.positional.as_slice() {
        [] if p.flag("-l") => {
            for (k, v) in repo.config_list() {
                writeln!(out, "{k}={v}")?;
            }
            Ok(())
        }
        [key] => match repo.config_get(key) {
            Some(v) => Ok(writeln!(out, "{v}")?),
            None => Err(Fail::Error(Error::not_found(format!("config key {key}")))),
        },
        [key, value] => Ok(repo.config_set(key, value)?),
        _ => Err(usage("config takes `--list`, `<key>` or `<key> <value>`")),
    }
}
