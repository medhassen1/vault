//! Command-line front ends for the history-rewriting operations: merge,
//! cherry-pick, revert, rebase and stash.

use std::io::Write;
use std::path::Path;

use crate::cli::{open, parse, usage, Fail, Outcome};
use crate::merge::{self, MergeOptions, MergeResult};
use crate::pick::{self, Kind, PickOptions, PickResult};
use crate::stash::{self, Applied};

pub fn cmd_merge(rest: &[String], cwd: &Path, out: &mut dyn Write) -> Outcome {
    let p = parse(rest, &["-m"], &["--no-ff", "--abort", "--continue"])?;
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
    match pick::pick(&repo, kind, rev, &opts, out)? {
        PickResult::Conflicted(_) => Err(Fail::Stopped),
        _ => Ok(()),
    }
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
