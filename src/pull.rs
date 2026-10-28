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
    // Fetching may be slow and needs no lock; integrating changes the working tree.
    let _lock = crate::lockfile::LockFile::acquire(
        &repo.dir,
        crate::lockfile::REPO_LOCK,
        std::time::Duration::from_secs(5),
    )?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clone::{clone, CloneOptions};
    use crate::store::temp_dir;
    use crate::testnet::Net;
    use crate::testutil::{commit_file, read, repo};

    /// A served repo with one commit on main, and a clone of it.
    fn pair(name: &str) -> (Net, Repo, Id) {
        let net = Net::start(name);
        net.origin.set_head_branch("main").unwrap();
        let c1 = commit_file(&net.origin, "base.txt", "base\n", "base");
        let d = temp_dir(&format!("{name}-clone")).join("w");
        let r = clone(&net.url(), &d, &CloneOptions::default(), &mut Vec::new()).unwrap();
        r.config_set("user.name", "Local").unwrap();
        r.config_set("user.email", "local@example.com").unwrap();
        (net, r, c1)
    }

    fn pull_out(r: &Repo, opts: &PullOptions) -> Result<(PullOutcome, String)> {
        let mut out = Vec::new();
        let (_, o) = pull(r, None, None, opts, &mut out)?;
        Ok((o, String::from_utf8(out).unwrap()))
    }

    #[test]
    fn pulling_fast_forwards_and_updates_the_working_tree() {
        let (net, r, _) = pair("pull-ff");
        let (o, text) = pull_out(&r, &PullOptions::default()).unwrap();
        assert!(matches!(o, PullOutcome::UpToDate), "{text}");
        let c2 = commit_file(&net.origin, "new.txt", "hello\n", "add new");
        let (o, _) = pull_out(&r, &PullOptions::default()).unwrap();
        assert!(matches!(o, PullOutcome::FastForward(id) if id == c2));
        assert_eq!(read(&r, "new.txt"), "hello\n");
        assert_eq!(r.head_commit().unwrap(), Some(c2));
    }

    #[test]
    fn diverged_histories_merge_with_a_two_parent_commit() {
        let (net, r, _) = pair("pull-merge");
        commit_file(&net.origin, "theirs.txt", "t\n", "theirs");
        let mine = commit_file(&r, "mine.txt", "m\n", "mine");
        let (o, _) = pull_out(
            &r,
            &PullOptions {
                time: Some(1_800_000_000),
                ..Default::default()
            },
        )
        .unwrap();
        let PullOutcome::Merged(id) = o else {
            panic!("expected a merge, got {o:?}")
        };
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents.len(), 2);
        assert_eq!(c.parents[0], mine);
        assert!(c.message.contains("origin/main"), "{}", c.message);
        assert_eq!(read(&r, "theirs.txt"), "t\n");
        assert_eq!(read(&r, "mine.txt"), "m\n");
    }

    #[test]
    fn ff_only_refuses_a_diverged_pull_and_changes_nothing() {
        let (net, r, _) = pair("pull-ffonly");
        commit_file(&net.origin, "theirs.txt", "t\n", "theirs");
        let mine = commit_file(&r, "mine.txt", "m\n", "mine");
        let err = pull_out(
            &r,
            &PullOptions {
                ff_only: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("fast-forward"),
            "{err}"
        );
        assert_eq!(r.head_commit().unwrap(), Some(mine));
        assert!(!r.root.join("theirs.txt").exists());
    }

    #[test]
    fn rebase_replays_local_commits_on_top() {
        let (net, r, _) = pair("pull-rebase");
        let theirs = commit_file(&net.origin, "theirs.txt", "t\n", "theirs");
        let mine = commit_file(&r, "mine.txt", "m\n", "mine");
        let opts = PullOptions {
            rebase: true,
            time: Some(1_800_000_000),
            ..Default::default()
        };
        let (o, _) = pull_out(&r, &opts).unwrap();
        let PullOutcome::Rebased(id) = o else {
            panic!("expected a rebase, got {o:?}")
        };
        let c = r.read_commit(&id).unwrap();
        assert_eq!(c.parents, vec![theirs]);
        assert_eq!(c.message.trim(), "mine");
        assert_ne!(id, mine);
        assert_eq!(read(&r, "theirs.txt"), "t\n");
    }

    #[test]
    fn conflicting_changes_stop_the_pull() {
        let (net, r, _) = pair("pull-conflict");
        commit_file(&net.origin, "base.txt", "theirs\n", "theirs");
        commit_file(&r, "base.txt", "mine\n", "mine");
        let (o, _) = pull_out(&r, &PullOptions::default()).unwrap();
        let PullOutcome::Conflicted(paths) = o else {
            panic!("expected a conflict, got {o:?}")
        };
        assert_eq!(paths, vec!["base.txt".to_string()]);
        assert!(r.operation_in_progress().is_some());
    }

    #[test]
    fn an_unborn_branch_is_created_from_the_upstream_and_missing_upstreams_are_explained() {
        let net = Net::start("pull-unborn");
        net.origin.set_head_branch("main").unwrap();
        let c1 = commit_file(&net.origin, "a.txt", "1\n", "one");
        let l = repo("pull-unborn-l");
        let err = pull(&l, None, None, &PullOptions::default(), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("no upstream"), "{err}");
        l.remote_add("origin", &net.url()).unwrap();
        let (_, o) = pull(
            &l,
            Some("origin"),
            Some("main"),
            &PullOptions::default(),
            &mut Vec::new(),
        )
        .unwrap();
        assert!(matches!(o, PullOutcome::Created(id) if id == c1));
        assert_eq!(read(&l, "a.txt"), "1\n");
        assert_eq!(l.head_commit().unwrap(), Some(c1));
        let err = pull(
            &l,
            Some("origin"),
            Some("nope"),
            &PullOptions::default(),
            &mut Vec::new(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("nope"), "{err}");
    }
}
