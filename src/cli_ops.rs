//! Command-line front ends for the history-rewriting operations: merge,
//! cherry-pick, revert, rebase and stash.

use std::io::Write;
use std::path::Path;

use crate::cli::{open, parse, usage, Fail, Outcome};
use crate::merge::{self, MergeOptions, MergeResult};
use crate::pick::{self, Kind, PickOptions, PickResult};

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
