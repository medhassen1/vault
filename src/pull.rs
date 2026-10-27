//! `pull`: fetch, then integrate the upstream branch.

use std::io::Write;

use crate::error::{Error, Result};
use crate::fetch::{fetch, FetchOptions, FetchReport};
use crate::id::Id;
use crate::merge::{self, MergeOptions, MergeResult};
use crate::rebase::{self, RebaseOptions, RebaseResult};
use crate::refs::Head;
use crate::repo::Repo;
use crate::switch;

#[derive(Clone, Debug, Default)]
pub struct PullOptions {
    /// Refuse anything but a fast-forward.
    pub ff_only: bool,
    /// Replay local commits on top of the upstream instead of merging.
    pub rebase: bool,
    pub fetch: FetchOptions,
    /// Override the commit time (tests).
    pub time: Option<i64>,
}

#[derive(Debug)]
pub enum PullOutcome {
    UpToDate,
    /// The branch was created from the upstream (it had no commits).
    Created(Id),
    FastForward(Id),
    Merged(Id),
    Rebased(Id),
    /// Stopped on conflicts in these paths; resolve and continue.
    Conflicted(Vec<String>),
}

/// Which remote and remote branch `pull` should use for the current branch.
pub fn upstream_of(
    repo: &Repo,
    branch: &str,
    remote: Option<&str>,
    remote_branch: Option<&str>,
) -> Result<(String, String)> {
    let cfg_remote = repo.config_get(&format!("branch.{branch}.remote"));
    let cfg_merge = repo.config_get(&format!("branch.{branch}.merge"));
    let remote = match (remote, cfg_remote) {
        (Some(r), _) => r.to_string(),
        (None, Some(r)) => r,
        (None, None) => {
            if repo.remote_get("origin").is_ok() {
                "origin".to_string()
            } else {
                return Err(Error::invalid(format!(
                    "branch {branch} has no upstream; name a remote and branch, or run `vault branch -u <remote>/<branch>`"
                )));
            }
        }
    };
    let rb = match (remote_branch, cfg_merge) {
        (Some(b), _) => b.to_string(),
        (None, Some(m)) if cfg_matches(repo, branch, &remote) => m,
        _ => branch.to_string(),
    };
    Ok((remote, rb))
}

fn cfg_matches(repo: &Repo, branch: &str, remote: &str) -> bool {
    repo.config_get(&format!("branch.{branch}.remote"))
        .is_none_or(|r| r == remote)
}

pub fn pull(
    repo: &Repo,
    remote: Option<&str>,
    remote_branch: Option<&str>,
    opts: &PullOptions,
    out: &mut dyn Write,
) -> Result<(FetchReport, PullOutcome)> {
    let Head::Branch(branch) = repo.head()? else {
        return Err(Error::invalid(
            "you are not on a branch; check one out before pulling",
        ));
    };
    repo.ensure_no_operation()?;
    let (remote, rb) = upstream_of(repo, &branch, remote, remote_branch)?;
    let report = fetch(repo, &remote, &opts.fetch, out)?;
    let tracking = format!("refs/remotes/{remote}/{rb}");
    let Some(theirs) = repo.read_ref(&tracking)? else {
        return Err(Error::not_found(format!("branch {rb} on remote {remote}")));
    };
    let spec = format!("{remote}/{rb}");

    let Some(head) = repo.head_commit()? else {
        crate::apply::ensure_clean_tracked(repo)?;
        switch::switch_tree(repo, &theirs)?;
        repo.write_ref(&format!("refs/heads/{branch}"), &theirs)?;
        writeln!(out, "Created branch {branch} from {spec}.")?;
        return Ok((report, PullOutcome::Created(theirs)));
    };
    if head == theirs || crate::history::is_ancestor(repo, &theirs, &head)? {
        writeln!(out, "Already up to date.")?;
        return Ok((report, PullOutcome::UpToDate));
    }

    if opts.rebase {
        let res = rebase::rebase(repo, &spec, &RebaseOptions { time: opts.time }, out)?;
        let outcome = match res {
            RebaseResult::UpToDate => PullOutcome::UpToDate,
            RebaseResult::FastForward(id) => PullOutcome::FastForward(id),
            RebaseResult::Done(id) => PullOutcome::Rebased(id),
            RebaseResult::Conflicted(_, paths) => PullOutcome::Conflicted(paths),
        };
        return Ok((report, outcome));
    }

    let m = MergeOptions {
        ff_only: opts.ff_only,
        message: Some(format!("Merge remote-tracking branch '{spec}'")),
        time: opts.time,
        ..Default::default()
    };
    let outcome = match merge::merge(repo, &spec, &m, out)? {
        MergeResult::UpToDate => PullOutcome::UpToDate,
        MergeResult::FastForward(id) => PullOutcome::FastForward(id),
        MergeResult::Merged(id) => PullOutcome::Merged(id),
        MergeResult::Conflicted(paths) => PullOutcome::Conflicted(paths),
        MergeResult::Staged | MergeResult::Squashed => PullOutcome::UpToDate,
    };
    Ok((report, outcome))
}
