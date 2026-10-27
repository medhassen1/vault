//! `clone`: create a repository from a remote.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::error::{Error, Result};
use crate::fetch::{fetch, FetchOptions};
use crate::id::Id;
use crate::remote::Url;
use crate::repo::Repo;
use crate::switch;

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
    Url::parse(url)?;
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
