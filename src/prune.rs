//! `prune`: delete unreachable loose objects that are old enough.

use std::collections::HashSet;
use std::time::SystemTime;

use crate::error::Result;
use crate::expiry::Expiry;
use crate::id::Id;
use crate::reach;
use crate::repo::Repo;
use crate::store::unix_secs;

#[derive(Clone, Debug)]
pub struct PruneOptions {
    /// Only objects at least this old are removed.
    pub expiry: Expiry,
    /// Report what would go without deleting anything.
    pub dry_run: bool,
    /// Pretend the clock reads this many Unix seconds (tests).
    pub now: Option<i64>,
}

impl Default for PruneOptions {
    fn default() -> Self {
        PruneOptions {
            expiry: Expiry::Age(14 * 86_400),
            dry_run: false,
            now: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PruneReport {
    /// Objects removed (or that would be, in a dry run).
    pub removed: Vec<Id>,
    pub bytes: u64,
    /// Unreachable objects kept because they are too new.
    pub kept_recent: usize,
}

pub fn clock(now: Option<i64>) -> i64 {
    now.unwrap_or_else(|| unix_secs(SystemTime::now()))
}

pub fn prune(repo: &Repo, opts: &PruneOptions) -> Result<PruneReport> {
    let walk = reach::walk_checked(repo)?;
    let reachable: &HashSet<Id> = &walk.reachable;
    let now = clock(opts.now);
    let mut report = PruneReport::default();
    for id in repo.store.loose_ids()? {
        if reachable.contains(&id) {
            continue;
        }
        let mtime = repo.store.loose_mtime(&id)?;
        if !opts.expiry.is_expired(mtime, now) {
            report.kept_recent += 1;
            continue;
        }
        report.bytes += repo.store.loose_size(&id)?;
        if !opts.dry_run {
            repo.store.remove_loose(&id)?;
        }
        report.removed.push(id);
    }
    Ok(report)
}
