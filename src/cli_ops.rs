//! Command-line front ends for the history-rewriting operations: merge,
//! cherry-pick, revert, rebase and stash.

use std::io::Write;
use std::path::Path;

use crate::cli::{open, parse, usage, Fail, Outcome};
use crate::merge::{self, MergeOptions, MergeResult};
use crate::pick::{self, Kind, PickOptions, PickResult};
use crate::rebase::{self, RebaseOptions, RebaseResult};
use crate::stash::{self, Applied};

pub fn cmd_merge(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(
        rest,
        &["-m"],
        &[
            "--no-ff",
            "--ff-only",
            "--no-commit",
            "--squash",
            "--abort",
            "--continue",
        ],
    )?;
    let repo = open(cwd)?;
    if p.flag("--abort") {
        merge::abort(&repo, out)?;
        writeln!(out, "Merge aborted.")?;
        return Ok(());
    }
    if p.flag("--continue") {
        merge::continue_merge(&repo, None, out)?;
        return Ok(());
    }
    let [rev] = p.positional.as_slice() else {
        return Err(usage("merge needs exactly one revision"));
    };
    let opts = MergeOptions {
        no_ff: p.flag("--no-ff"),
        ff_only: p.flag("--ff-only"),
        no_commit: p.flag("--no-commit"),
        squash: p.flag("--squash"),
        message: p.value("-m").map(str::to_string),
        time: None,
    };
    match merge::merge(&repo, rev, &opts, out)? {
        MergeResult::Conflicted(_) => Err(Fail::Stopped),
        _ => Ok(()),
    }
}

/// `cherry-pick` and `revert` share their whole command line.
pub fn cmd_pick(kind: Kind, rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &[], &["--continue", "--abort", "--no-commit", "-n"])?;
    let repo = open(cwd)?;
    if p.flag("--abort") {
        pick::abort_pick(&repo, out)?;
        writeln!(out, "{} aborted.", kind.name())?;
        return Ok(());
    }
    if p.flag("--continue") {
        pick::continue_pick(&repo, None, out)?;
        return Ok(());
    }
    let [rev] = p.positional.as_slice() else {
        return Err(usage(&format!(
            "{} needs exactly one revision",
            kind.name()
        )));
    };
    let opts = PickOptions {
        no_commit: p.flag("--no-commit") || p.flag("-n"),
        time: None,
    };
    let Some(mut ids) = pick::expand_range(&repo, rev)? else {
        return match pick::pick(&repo, kind, rev, &opts, out)? {
            PickResult::Conflicted(_) => Err(Fail::Stopped),
            _ => Ok(()),
        };
    };
    if opts.no_commit {
        return Err(usage("--no-commit cannot be combined with a range"));
    }
    if kind == Kind::Revert {
        ids.reverse(); // undo the newest change first
    }
    if ids.is_empty() {
        writeln!(out, "Nothing to {} in {rev}.", kind.name())?;
    }
    for (n, id) in ids.iter().enumerate() {
        if let PickResult::Conflicted(_) = pick::pick(&repo, kind, &id.to_hex(), &opts, out)? {
            let left = ids.len() - n - 1;
            if left > 0 {
                writeln!(
                    out,
                    "{left} more commit{} of {rev} were not applied.",
                    if left == 1 { "" } else { "s" }
                )?;
            }
            return Err(Fail::Stopped);
        }
    }
    Ok(())
}

pub fn cmd_stash(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let (sub, args) = match rest.first().map(String::as_str) {
        None | Some("push") | Some("save") | Some("-m") => {
            let skip = usize::from(matches!(
                rest.first().map(String::as_str),
                Some("push" | "save")
            ));
            ("push", &rest[skip..])
        }
        Some(sub) => (sub, &rest[1..]),
    };
    let repo = open(cwd)?;
    let target = |args: &[String]| -> Result<usize, Fail> {
        match args.first() {
            Some(text) => Ok(stash::parse_ref(text)?),
            None => Ok(0),
        }
    };
    match sub {
        "push" => {
            let p = parse(args, &["-m"], &[])?;
            stash::push(&repo, p.value("-m"), None, out)?;
            Ok(())
        }
        "list" => {
            stash::list(&repo, out)?;
            Ok(())
        }
        "pop" | "apply" => {
            let n = target(args)?;
            let result = if sub == "pop" {
                stash::pop(&repo, n, out)?
            } else {
                stash::apply(&repo, n, out)?
            };
            match result {
                Applied::Clean => Ok(()),
                Applied::Conflicted(_) => Err(Fail::Stopped),
            }
        }
        "show" => {
            stash::show(&repo, target(args)?, out)?;
            Ok(())
        }
        "branch" => {
            let Some(name) = args.first() else {
                return Err(usage("stash branch needs a branch name"));
            };
            match stash::branch(&repo, name, target(&args[1..])?, out)? {
                Applied::Clean => Ok(()),
                Applied::Conflicted(_) => Err(Fail::Stopped),
            }
        }
        "drop" => {
            stash::drop_entry(&repo, target(args)?, out)?;
            Ok(())
        }
        "clear" => {
            let n = stash::clear(&repo)?;
            writeln!(
                out,
                "Dropped {n} stash entr{}",
                if n == 1 { "y" } else { "ies" }
            )?;
            Ok(())
        }
        other => Err(usage(&format!("unknown stash command {other:?}"))),
    }
}

pub fn cmd_rebase(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["--onto"], &["--continue", "--abort", "--skip"])?;
    let repo = open(cwd)?;
    let opts = RebaseOptions { time: None };
    let result = if p.flag("--abort") {
        rebase::abort_rebase(&repo, out)?;
        return Ok(());
    } else if p.flag("--continue") {
        rebase::continue_rebase(&repo, &opts, out)?
    } else if p.flag("--skip") {
        rebase::skip_rebase(&repo, &opts, out)?
    } else if let Some(newbase) = p.value("--onto") {
        let [upstream] = p.positional.as_slice() else {
            return Err(usage(
                "rebase --onto <newbase> needs exactly one upstream revision",
            ));
        };
        rebase::rebase_onto(&repo, newbase, upstream, &opts, out)?
    } else {
        let [upstream] = p.positional.as_slice() else {
            return Err(usage("rebase needs exactly one upstream revision"));
        };
        rebase::rebase(&repo, upstream, &opts, out)?
    };
    match result {
        RebaseResult::Conflicted(id, paths) => {
            writeln!(
                out,
                "CONFLICT while replaying {}: {}",
                id.short(8),
                paths.join(", ")
            )?;
            writeln!(
                out,
                "Resolve, `vault add`, then `vault rebase --continue` (or --skip / --abort)."
            )?;
            Err(Fail::Stopped)
        }
        _ => Ok(()),
    }
}

pub fn cmd_blame(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["-L"], &[])?;
    let repo = open(cwd)?;
    let (file, rev) = match p.positional.as_slice() {
        [file] => (file, "HEAD"),
        [file, rev] => (file, rev.as_str()),
        _ => return Err(usage("blame needs a file and optionally a revision")),
    };
    let path = crate::worktree::repo_relative(&repo, cwd, file)?;
    crate::blame::print(&repo, &path, rev, p.value("-L"), out)?;
    Ok(())
}

pub fn cmd_merge_base(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    // `--all` is canonicalised to `-a` by the argument parser.
    let p = parse(rest, &[], &["-a", "--is-ancestor"])?;
    let repo = open(cwd)?;
    let [a, b] = p.positional.as_slice() else {
        return Err(usage("merge-base needs two revisions"));
    };
    let (a, b) = (repo.resolve(a)?, repo.resolve(b)?);
    if p.flag("--is-ancestor") {
        return if crate::history::is_ancestor(&repo, &a, &b)? {
            Ok(())
        } else {
            Err(Fail::Stopped)
        };
    }
    let bases = crate::mergebase::merge_bases(&repo, &a, &b)?;
    if bases.is_empty() {
        return Err(Fail::Stopped);
    }
    let shown = if p.flag("-a") {
        &bases[..]
    } else {
        &bases[..1]
    };
    for id in shown {
        writeln!(out, "{id}")?;
    }
    Ok(())
}

/// `checkout --ours|--theirs <path>...`: take one side of a conflict.
pub fn cmd_take_side(
    side: crate::resolve::Side,
    paths: &[String],
    cwd: &Path,
    out: &mut dyn Write,
) -> Outcome {
    crate::resolve::take_side(&open(cwd)?, cwd, side, paths, out)?;
    Ok(())
}
