//! `gc`: pack everything reachable, drop what is unreachable and old.
//!
//! The order of steps is what makes an interrupted run safe: the complete
//! new pack is written and indexed first; unreachable-but-recent objects
//! that live only in old packs are copied out as loose files next; only then
//! are redundant loose files and old packs deleted. At every point each
//! object that was readable before the run is still readable.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::error::Result;
use crate::expiry::Expiry;
use crate::fault::{trip, Fault};
use crate::id::Id;
use crate::packwrite::{write_pack, WriteOptions};
use crate::prune::clock;
use crate::reach;
use crate::repack::load_packables;
use crate::repo::Repo;
use crate::store::unix_secs;

#[derive(Clone, Debug)]
pub struct GcOptions {
    /// Unreachable objects at least this old are deleted.
    pub prune: Expiry,
    /// Reflog entries at least this old are dropped before reachability is computed.
    pub reflog: Expiry,
    pub write: WriteOptions,
    /// Pretend the clock reads this many Unix seconds (tests).
    pub now: Option<i64>,
    /// Test hook: fail at this point.
    pub fault: Option<Fault>,
}

impl Default for GcOptions {
    fn default() -> Self {
        GcOptions {
            prune: Expiry::Age(14 * 86_400),
            reflog: Expiry::Age(90 * 86_400),
            write: WriteOptions::default(),
            now: None,
            fault: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    pub reflog_removed: usize,
    pub packed: usize,
    pub deltas: usize,
    pub pack: Option<String>,
    pub loose_removed: usize,
    pub packs_removed: usize,
    /// Unreachable objects deleted for being old enough.
    pub pruned: usize,
    /// Unreachable objects kept because they are recent.
    pub kept_recent: usize,
    pub tmp_removed: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

/// Total on-disk size of loose objects and packs.
pub fn store_bytes(repo: &Repo) -> Result<u64> {
    let mut total = 0;
    for id in repo.store.loose_ids()? {
        total += repo.store.loose_size(&id)?;
    }
    for pack in repo.store.packs() {
        total += pack.len_bytes() + fs::metadata(pack.idx_path())?.len();
    }
    Ok(total)
}

/// Temporary files younger than this (seconds) are assumed to be in use.
const MIN_TMP_AGE: i64 = 3600;

/// Delete leftover `tmp-*` files from interrupted writes under `dir`
/// (non-recursively). Returns how many were removed.
fn clean_tmp(dir: &Path, expiry: Expiry, now: i64) -> usize {
    let Ok(rd) = fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with("tmp-") || !e.path().is_file() {
            continue;
        }
        let mtime = e
            .metadata()
            .and_then(|m| m.modified())
            .map(unix_secs)
            .unwrap_or(0);
        // Never touch very fresh files: a concurrent writer may own them.
        let old_enough = expiry.is_expired(mtime, now) && now - mtime >= MIN_TMP_AGE;
        if old_enough && fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

pub fn gc(repo: &Repo, opts: &GcOptions) -> Result<GcReport> {
    let store = &repo.store;
    let now = clock(opts.now);
    let mut report = GcReport {
        bytes_before: store_bytes(repo)?,
        ..GcReport::default()
    };

    if opts.reflog != Expiry::Never {
        report.reflog_removed = repo.reflog_expire(opts.reflog)?;
    }
    let walk = reach::walk_checked(repo)?;

    let all = store.all_ids()?;
    let (reachable, unreachable): (Vec<Id>, Vec<Id>) =
        all.into_iter().partition(|id| walk.reachable.contains(id));

    // Decide the fate of each unreachable object.
    let old_packs = store.packs();
    let mut explode: Vec<Id> = Vec::new();
    let mut delete_loose: HashSet<Id> = HashSet::new();
    for id in &unreachable {
        if store.contains_loose(id) {
            if opts.prune.is_expired(store.loose_mtime(id)?, now) {
                delete_loose.insert(*id);
            } else {
                report.kept_recent += 1;
            }
        } else {
            // Only in packs: judge by the newest pack that holds it.
            let newest = old_packs
                .iter()
                .filter(|p| p.contains(id))
                .filter_map(|p| p.mtime().ok())
                .max()
                .unwrap_or(now);
            if opts.prune.is_expired(newest, now) {
                report.pruned += 1;
            } else {
                explode.push(*id);
                report.kept_recent += 1;
            }
        }
    }

    // 1. The new pack, complete and indexed, before anything is deleted.
    let mut new_pack: Option<String> = None;
    if !reachable.is_empty() {
        let objects = load_packables(store, &reachable, &walk.names)?;
        if let Some(info) = write_pack(&store.pack_dir(), objects, &opts.write)? {
            report.packed = info.objects;
            report.deltas = info.deltas;
            new_pack = Some(info.name.clone());
            report.pack = Some(info.name);
        }
        store.invalidate_packs();
    }
    trip(&opts.fault, Fault::AfterPackWritten)?;

    // 2. Keep recent unreachable objects alive across the removal of old packs.
    for id in &explode {
        let (kind, body) = store.read(id)?;
        store.write_loose(kind, &body)?;
    }

    // 3. Remove loose files that are now redundant, and expired junk.
    let in_new: HashSet<Id> = reachable.iter().copied().collect();
    let mut deleted = 0;
    for id in store.loose_ids()? {
        if in_new.contains(&id) {
            if store.remove_loose(&id)? {
                report.loose_removed += 1;
            }
        } else if delete_loose.contains(&id) {
            store.remove_loose(&id)?;
            report.pruned += 1;
        } else {
            continue;
        }
        deleted += 1;
        trip(&opts.fault, Fault::AfterLooseDeleted(deleted))?;
    }

    // 4. Drop the old packs.
    for p in &old_packs {
        if Some(p.name()) != new_pack.as_deref() {
            store.remove_pack(p.name())?;
            report.packs_removed += 1;
        }
    }
    trip(&opts.fault, Fault::AfterOldPacksRemoved)?;

    // 5. Tidy up after interrupted writers.
    report.tmp_removed += clean_tmp(&store.pack_dir(), opts.prune, now);
    if let Ok(rd) = fs::read_dir(store.root()) {
        for e in rd.flatten() {
            if e.path().is_dir() && e.file_name().len() == 2 {
                report.tmp_removed += clean_tmp(&e.path(), opts.prune, now);
            }
        }
    }
    store.invalidate_packs();
    report.bytes_after = store_bytes(repo)?;
    Ok(report)
}
