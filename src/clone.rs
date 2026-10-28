//! `clone`: create a repository from a remote.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::fetch::{fetch, FetchOptions};
use crate::id::Id;
use crate::repo::Repo;
use crate::switch;
use crate::transport;

#[derive(Clone, Debug, Default)]
pub struct CloneOptions {
    /// Check out this branch instead of the remote's HEAD.
    pub branch: Option<String>,
    /// Store this token with the remote so later fetches can authenticate.
    pub token: Option<String>,
    /// Name for the remote; defaults to `origin`.
    pub remote: Option<String>,
}

/// Clone `url` into `dest`, which must not exist or must be empty.
pub fn clone(url: &str, dest: &Path, opts: &CloneOptions, out: &mut dyn Write) -> Result<Repo> {
    let url = transport::normalize(url, &std::env::current_dir()?)?;
    let url = url.as_str();
    let existed = dest.exists();
    if existed && (!dest.is_dir() || fs::read_dir(dest)?.next().is_some()) {
        return Err(Error::invalid(format!(
            "destination {} already exists and is not an empty directory",
            dest.display()
        )));
    }
    let result = clone_into(url, dest, opts, out);
    if result.is_err() {
        // Leave nothing half-made behind.
        if existed {
            if let Ok(entries) = fs::read_dir(dest) {
                for e in entries.flatten() {
                    let p = e.path();
                    let _ = if p.is_dir() {
                        fs::remove_dir_all(&p)
                    } else {
                        fs::remove_file(&p)
                    };
                }
            }
        } else {
            let _ = fs::remove_dir_all(dest);
        }
    }
    result
}

fn clone_into(url: &str, dest: &Path, opts: &CloneOptions, out: &mut dyn Write) -> Result<Repo> {
    let name = opts.remote.clone().unwrap_or_else(|| "origin".to_string());
    writeln!(out, "Cloning into {}...", dest.display())?;
    let repo = Repo::init(dest)?;
    repo.remote_add(&name, url)?;
    if let Some(t) = &opts.token {
        repo.config_set(&format!("remote.{name}.token"), t)?;
    }
    let report = fetch(&repo, &name, &FetchOptions::default(), out)?;

    let tracked = repo.tracking_refs(&name)?;
    let branch = match &opts.branch {
        Some(b) => {
            if !tracked.iter().any(|(n, _)| n == b) {
                return Err(Error::not_found(format!("remote branch {b}")));
            }
            Some(b.clone())
        }
        None => report
            .refs
            .head
            .clone()
            .filter(|h| tracked.iter().any(|(n, _)| n == h))
            .or_else(|| {
                tracked
                    .iter()
                    .find(|(n, _)| n == "main")
                    .map(|(n, _)| n.clone())
            })
            .or_else(|| tracked.first().map(|(n, _)| n.clone())),
    };
    let Some(branch) = branch else {
        writeln!(
            out,
            "warning: you appear to have cloned an empty repository."
        )?;
        return Ok(repo);
    };
    let tip: Id = tracked
        .iter()
        .find(|(n, _)| *n == branch)
        .map(|(_, id)| *id)
        .expect("branch was checked above");
    repo.set_head_branch(&branch)?;
    switch::switch_tree(&repo, &tip)?;
    repo.write_ref(&format!("refs/heads/{branch}"), &tip)?;
    repo.config_set(&format!("branch.{branch}.remote"), &name)?;
    repo.config_set(&format!("branch.{branch}.merge"), &branch)?;
    writeln!(out, "Checked out branch {branch} at {}", tip.short(8))?;
    Ok(repo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;
    use crate::testnet::Net;
    use crate::testutil::{commit_file, read};

    fn dest(name: &str) -> std::path::PathBuf {
        temp_dir(name).join("work")
    }

    #[test]
    fn cloning_checks_out_the_remote_head_and_sets_the_upstream() {
        let net = Net::start("clone-basic");
        net.origin.set_head_branch("main").unwrap();
        commit_file(&net.origin, "a.txt", "one\n", "one");
        let tip = commit_file(&net.origin, "dir/b.txt", "two\n", "two");
        let d = dest("clone-basic-d");
        let mut out = Vec::new();
        let r = clone(&net.url(), &d, &CloneOptions::default(), &mut out).unwrap();
        assert_eq!(r.head_commit().unwrap(), Some(tip));
        assert_eq!(read(&r, "a.txt"), "one\n");
        assert_eq!(read(&r, "dir/b.txt"), "two\n");
        assert_eq!(r.read_ref("refs/remotes/origin/main").unwrap(), Some(tip));
        assert_eq!(
            r.config_get("branch.main.remote").as_deref(),
            Some("origin")
        );
        assert_eq!(r.config_get("branch.main.merge").as_deref(), Some("main"));
        assert!(crate::status::compute(&r).unwrap().is_clean());
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("Checked out branch main"));
    }

    #[test]
    fn a_named_branch_can_be_cloned() {
        let net = Net::start("clone-branch");
        let c1 = commit_file(&net.origin, "a.txt", "1\n", "one");
        net.origin.write_ref("refs/heads/dev", &c1).unwrap();
        let d = dest("clone-branch-d");
        let opts = CloneOptions {
            branch: Some("dev".into()),
            ..Default::default()
        };
        let r = clone(&net.url(), &d, &opts, &mut Vec::new()).unwrap();
        assert_eq!(r.head().unwrap(), crate::refs::Head::Branch("dev".into()));
        let missing = CloneOptions {
            branch: Some("nope".into()),
            ..Default::default()
        };
        let d2 = dest("clone-branch-d2");
        assert!(clone(&net.url(), &d2, &missing, &mut Vec::new()).is_err());
        assert!(
            !d2.exists(),
            "a failed clone must not leave a directory behind"
        );
    }

    #[test]
    fn an_empty_remote_clones_with_a_warning() {
        let net = Net::start("clone-empty");
        let d = dest("clone-empty-d");
        let mut out = Vec::new();
        let r = clone(&net.url(), &d, &CloneOptions::default(), &mut out).unwrap();
        assert!(r.head_commit().unwrap().is_none());
        assert!(String::from_utf8(out).unwrap().contains("empty repository"));
        assert_eq!(r.remote_list().len(), 1);
    }

    #[test]
    fn existing_non_empty_destinations_and_bad_urls_are_refused() {
        let net = Net::start("clone-dest");
        let d = temp_dir("clone-dest-d");
        std::fs::write(d.join("keep.txt"), "mine").unwrap();
        let err = clone(&net.url(), &d, &CloneOptions::default(), &mut Vec::new()).unwrap_err();
        assert!(err.to_string().contains("not an empty directory"), "{err}");
        assert_eq!(std::fs::read_to_string(d.join("keep.txt")).unwrap(), "mine");
        assert!(clone(
            "http://x/y",
            &dest("clone-dest-d2"),
            &CloneOptions::default(),
            &mut Vec::new()
        )
        .is_err());
        // An empty existing directory is fine, and is cleaned if the clone fails.
        let empty = temp_dir("clone-dest-empty");
        let bad = Net::start("clone-dest-bad");
        let err = clone(
            &bad.url_for("nothing/here"),
            &empty,
            &CloneOptions::default(),
            &mut Vec::new(),
        );
        assert!(err.is_err());
        assert!(empty.exists() && std::fs::read_dir(&empty).unwrap().next().is_none());
    }

    #[test]
    fn the_token_is_stored_with_the_remote() {
        let net = Net::with("clone-token", |o| o.token = Some("pw".into()));
        commit_file(&net.origin, "a", "1\n", "one");
        net.origin
            .write_ref(
                "refs/heads/main",
                &net.origin.head_commit().unwrap().unwrap(),
            )
            .unwrap();
        let d = dest("clone-token-d");
        assert!(clone(&net.url(), &d, &CloneOptions::default(), &mut Vec::new()).is_err());
        let ok = CloneOptions {
            token: Some("pw".into()),
            ..Default::default()
        };
        let r = clone(&net.url(), &dest("clone-token-d2"), &ok, &mut Vec::new()).unwrap();
        assert_eq!(r.remote_token("origin"), "pw");
    }
}
