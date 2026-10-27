//! Upstream tracking: which remote branch a local branch follows and how
//! far the two have drifted.

use crate::error::{Error, Result};
use crate::id::Id;
use crate::negotiate::commit_closure;
use crate::refs::check_ref_name;
use crate::repo::Repo;

/// The configured upstream of a local branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    pub remote: String,
    pub branch: String,
    /// Where the tracking ref points, or `None` if it no longer exists.
    pub tip: Option<Id>,
}

impl Upstream {
    /// `origin/main`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }
}

/// How a branch relates to its upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relation {
    UpToDate,
    Ahead(usize),
    Behind(usize),
    Diverged {
        ahead: usize,
        behind: usize,
    },
    /// The upstream is configured but its tracking ref is gone.
    Gone,
}

pub fn upstream_of(repo: &Repo, branch: &str) -> Result<Option<Upstream>> {
    let (Some(remote), Some(merge)) = (
        repo.config_get(&format!("branch.{branch}.remote")),
        repo.config_get(&format!("branch.{branch}.merge")),
    ) else {
        return Ok(None);
    };
    let tip = repo.read_ref(&format!("refs/remotes/{remote}/{merge}"))?;
    Ok(Some(Upstream {
        remote,
        branch: merge,
        tip,
    }))
}

/// Commits only in `a`, and commits only in `b`.
pub fn ahead_behind(repo: &Repo, a: &Id, b: &Id) -> Result<(usize, usize)> {
    let ca = commit_closure(&repo.store, &[*a])?;
    let cb = commit_closure(&repo.store, &[*b])?;
    Ok((ca.difference(&cb).count(), cb.difference(&ca).count()))
}

pub fn relation(repo: &Repo, branch: &str) -> Result<Option<(Upstream, Relation)>> {
    let Some(up) = upstream_of(repo, branch)? else {
        return Ok(None);
    };
    let Some(theirs) = up.tip else {
        return Ok(Some((up, Relation::Gone)));
    };
    let Some(mine) = repo.read_ref(&format!("refs/heads/{branch}"))? else {
        return Ok(Some((
            up,
            Relation::Behind(commit_closure(&repo.store, &[theirs])?.len()),
        )));
    };
    let rel = match ahead_behind(repo, &mine, &theirs)? {
        (0, 0) => Relation::UpToDate,
        (n, 0) => Relation::Ahead(n),
        (0, n) => Relation::Behind(n),
        (ahead, behind) => Relation::Diverged { ahead, behind },
    };
    Ok(Some((up, rel)))
}

fn plural(n: usize) -> String {
    if n == 1 {
        "1 commit".to_string()
    } else {
        format!("{n} commits")
    }
}

/// The sentence `status` prints under the branch name.
pub fn describe(up: &Upstream, rel: &Relation) -> String {
    let name = up.name();
    match rel {
        Relation::UpToDate => format!("Your branch is up to date with '{name}'."),
        Relation::Ahead(n) => format!("Your branch is ahead of '{name}' by {}.\n  (use `vault push` to publish your local commits)", plural(*n)),
        Relation::Behind(n) => format!("Your branch is behind '{name}' by {}, and can be fast-forwarded.\n  (use `vault pull` to update your local branch)", plural(*n)),
        Relation::Diverged { ahead, behind } => format!(
            "Your branch and '{name}' have diverged,\nand have {ahead} and {behind} different commits each, respectively.\n  (use `vault pull` to integrate the remote branch)"
        ),
        Relation::Gone => format!("Your branch is based on '{name}', but the upstream is gone."),
    }
}

/// Point `branch` at `remote/remote_branch`. The tracking ref must exist.
pub fn set_upstream(repo: &Repo, branch: &str, spec: &str) -> Result<Upstream> {
    let (remote, rb) = spec
        .split_once('/')
        .ok_or_else(|| Error::invalid(format!("{spec:?} is not of the form <remote>/<branch>")))?;
    repo.remote_get(remote)?;
    check_ref_name(rb)?;
    if repo.read_ref(&format!("refs/heads/{branch}"))?.is_none() {
        return Err(Error::not_found(format!("branch {branch}")));
    }
    let tip = repo.read_ref(&format!("refs/remotes/{remote}/{rb}"))?;
    if tip.is_none() {
        return Err(Error::not_found(format!(
            "remote-tracking branch {spec}; fetch first"
        )));
    }
    repo.config_set(&format!("branch.{branch}.remote"), remote)?;
    repo.config_set(&format!("branch.{branch}.merge"), rb)?;
    Ok(Upstream {
        remote: remote.to_string(),
        branch: rb.to_string(),
        tip,
    })
}

pub fn unset_upstream(repo: &Repo, branch: &str) -> Result<()> {
    if upstream_of(repo, branch)?.is_none() {
        return Err(Error::invalid(format!(
            "branch {branch} has no upstream configured"
        )));
    }
    repo.config_unset(&format!("branch.{branch}.remote"), None)?;
    repo.config_unset(&format!("branch.{branch}.merge"), None)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{commit_file, repo};

    fn setup(name: &str) -> (Repo, Id) {
        let r = repo(name);
        r.remote_add("origin", "vault://h:1/x").unwrap();
        let c1 = commit_file(&r, "f", "1\n", "1");
        r.write_ref("refs/heads/main", &c1).unwrap();
        r.write_ref("refs/remotes/origin/main", &c1).unwrap();
        (r, c1)
    }

    #[test]
    fn no_upstream_means_no_relation() {
        let (r, _) = setup("up-none");
        assert!(upstream_of(&r, "main").unwrap().is_none());
        assert!(relation(&r, "main").unwrap().is_none());
    }

    #[test]
    fn counts_and_sentences_for_every_relation() {
        let (r, c1) = setup("up-rel");
        let up = set_upstream(&r, "main", "origin/main").unwrap();
        assert_eq!(up.name(), "origin/main");
        let (u, rel) = relation(&r, "main").unwrap().unwrap();
        assert_eq!(rel, Relation::UpToDate);
        assert!(describe(&u, &rel).contains("up to date with 'origin/main'"));

        let c2 = commit_file(&r, "f", "2\n", "2");
        let c3 = commit_file(&r, "f", "3\n", "3");
        r.write_ref("refs/heads/main", &c3).unwrap();
        let (u, rel) = relation(&r, "main").unwrap().unwrap();
        assert_eq!(rel, Relation::Ahead(2));
        assert!(describe(&u, &rel).contains("ahead of 'origin/main' by 2 commits"));

        r.write_ref("refs/remotes/origin/main", &c3).unwrap();
        r.write_ref("refs/heads/main", &c1).unwrap();
        let (u, rel) = relation(&r, "main").unwrap().unwrap();
        assert_eq!(rel, Relation::Behind(2));
        assert!(describe(&u, &rel)
            .contains("behind 'origin/main' by 2 commits, and can be fast-forwarded"));

        r.write_ref("refs/remotes/origin/main", &c2).unwrap();
        r.write_ref("refs/heads/main", &c3).unwrap();
        let other = crate::testutil::raw_commit(&r, &[c1], 1_700_100_000, "side");
        r.write_ref("refs/remotes/origin/main", &other).unwrap();
        let (u, rel) = relation(&r, "main").unwrap().unwrap();
        assert_eq!(
            rel,
            Relation::Diverged {
                ahead: 2,
                behind: 1
            }
        );
        assert!(describe(&u, &rel).contains("2 and 1 different commits"));

        r.delete_ref("refs/remotes/origin/main").unwrap();
        let (u, rel) = relation(&r, "main").unwrap().unwrap();
        assert_eq!(rel, Relation::Gone);
        assert!(describe(&u, &rel).contains("upstream is gone"));
    }

    #[test]
    fn setting_and_unsetting_validates_its_input() {
        let (r, _) = setup("up-set");
        assert!(set_upstream(&r, "main", "origin").is_err());
        assert!(set_upstream(&r, "main", "nope/main").is_err());
        assert!(set_upstream(&r, "main", "origin/missing").is_err());
        assert!(set_upstream(&r, "ghost", "origin/main").is_err());
        assert!(unset_upstream(&r, "main").is_err());
        set_upstream(&r, "main", "origin/main").unwrap();
        unset_upstream(&r, "main").unwrap();
        assert!(upstream_of(&r, "main").unwrap().is_none());
    }

    #[test]
    fn one_commit_is_singular() {
        let up = Upstream {
            remote: "o".into(),
            branch: "b".into(),
            tip: None,
        };
        assert!(describe(&up, &Relation::Ahead(1)).contains("by 1 commit."));
    }
}
