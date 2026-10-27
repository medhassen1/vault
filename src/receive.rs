//! The receiving side of a push: validate updates and apply them.
//!
//! Everything a peer sends is untrusted. Objects are verified before they
//! are stored, ref names are restricted to branches and tags, and updates
//! happen while holding the repository's receive lock so that two pushes
//! cannot both think they were fast-forwards.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::history;
use crate::id::Id;
use crate::lockfile::LockFile;
use crate::object::Kind;
use crate::proto::{Update, UpdateResult};
use crate::refs::{check_ref_name, Head};
use crate::repo::Repo;
use crate::switch;
use crate::thinpack::{self, Unpacked};

pub const LOCK_NAME: &str = "receive.lock";
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// `refs/heads/x` or `refs/tags/x` with a valid `x`; nothing else may be
/// touched remotely.
pub fn check_remote_ref(name: &str) -> Result<()> {
    let rest = name
        .strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/tags/"))
        .ok_or_else(|| Error::invalid(format!("refusing to update {name:?}: only branches and tags can be pushed")))?;
    check_ref_name(rest)
}

/// Verify, store and apply a push. Per-ref problems come back as results;
/// a malformed pack fails the whole push.
pub fn receive_push(repo: &Repo, updates: &[Update], objects: &[Unpacked]) -> Result<Vec<UpdateResult>> {
    thinpack::check_closed(&repo.store, objects)?;
    thinpack::store_all(&repo.store, objects)?;
    let _lock = LockFile::acquire(&repo.dir, LOCK_NAME, LOCK_WAIT)?;
    let mut results = Vec::with_capacity(updates.len());
    for u in updates {
        let error = apply_one(repo, u).err().map(|e| e.to_string());
        results.push(UpdateResult { name: u.name.clone(), error });
    }
    Ok(results)
}

fn current_branch(repo: &Repo) -> Option<String> {
    match repo.head() {
        Ok(Head::Branch(b)) => Some(b),
        _ => None,
    }
}

fn apply_one(repo: &Repo, u: &Update) -> Result<()> {
    check_remote_ref(&u.name)?;
    let current = repo.read_ref(&u.name)?;
    if u.check_old && current != u.old {
        return Err(Error::invalid("stale info: the remote ref changed since it was last fetched"));
    }
    let is_branch = u.name.starts_with("refs/heads/");
    let checked_out = is_branch && current_branch(repo).is_some_and(|b| u.name == format!("refs/heads/{b}"));

    let Some(new) = u.new else {
        if current.is_none() {
            return Err(Error::not_found(format!("ref {}", u.name)));
        }
        if checked_out {
            return Err(Error::invalid("refusing to delete the checked-out branch"));
        }
        repo.delete_ref(&u.name)?;
        return Ok(());
    };

    match repo.store.read(&new) {
        Ok((Kind::Commit, _)) => {}
        Ok(_) => return Err(Error::invalid(format!("{} is not a commit", new.short(12)))),
        Err(_) => return Err(Error::not_found(format!("object {}", new.short(12)))),
    }
    if current == Some(new) {
        return Ok(());
    }
    if let Some(cur) = current {
        if !u.force {
            if !is_branch {
                return Err(Error::invalid(format!("tag {} already exists; use force to move it", u.name)));
            }
            if !history::is_ancestor(repo, &cur, &new)? {
                return Err(Error::invalid("non-fast-forward: fetch and integrate the remote changes first"));
            }
        }
    }
    if checked_out {
        update_checked_out(repo, &u.name, &new)?;
    } else {
        repo.write_ref(&u.name, &new)?;
    }
    Ok(())
}

/// Moving the branch that is checked out here would leave the working tree
/// stale, so it is refused unless the repository opted in.
fn update_checked_out(repo: &Repo, name: &str, new: &Id) -> Result<()> {
    match repo.config_get("receive.denyCurrentBranch").as_deref() {
        Some("updateInstead") => {
            repo.ensure_no_operation()?;
            crate::apply::ensure_clean_tracked(repo)?;
            switch::switch_tree(repo, new)?;
            repo.write_ref(name, new)
        }
        _ => Err(Error::invalid(
            "refusing to update the checked-out branch; push another branch or set \
             `receive.denyCurrentBranch` to `updateInstead` on the remote",
        )),
    }
}
