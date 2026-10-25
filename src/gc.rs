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

/// Loose objects above this number make `gc --auto` run (config `gc.auto`).
pub const DEFAULT_AUTO_LOOSE: usize = 1000;
/// Packs above this number make `gc --auto` run (config `gc.autopacklimit`).
pub const DEFAULT_AUTO_PACKS: usize = 20;

fn config_number(repo: &Repo, key: &str, default: usize) -> Result<usize> {
    match repo.config_get(key) {
        None => Ok(default),
        Some(v) => v.trim().parse().map_err(|_| {
            crate::error::Error::invalid(format!("{key} must be a whole number, got {v:?}"))
        }),
    }
}

/// Why `gc --auto` should run now, or `None` if the store is tidy enough.
/// A threshold of 0 disables that check.
pub fn auto_reason(repo: &Repo) -> Result<Option<String>> {
    let max_loose = config_number(repo, "gc.auto", DEFAULT_AUTO_LOOSE)?;
    let max_packs = config_number(repo, "gc.autopacklimit", DEFAULT_AUTO_PACKS)?;
    let loose = repo.store.loose_ids()?.len();
    if max_loose > 0 && loose > max_loose {
        return Ok(Some(format!("{loose} loose objects (limit {max_loose})")));
    }
    let packs = repo.store.packs().len();
    if max_packs > 0 && packs > max_packs {
        return Ok(Some(format!("{packs} packs (limit {max_packs})")));
    }
    Ok(None)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Kind;
    use crate::repack::{repack, RepackOptions};
    use crate::testutil::{commit_file, repo};

    fn far_future() -> Option<i64> {
        Some(clock(None) + 400 * 86_400)
    }

    fn doc(v: usize) -> String {
        let body: String = (0..250)
            .map(|i| format!("row {i}: shared document body\n"))
            .collect();
        body.replacen("row 9:", &format!("ROW {v}:"), 1)
    }

    fn history(name: &str, n: usize) -> Repo {
        let r = repo(name);
        for v in 0..n {
            commit_file(&r, "doc.txt", &doc(v), &format!("v{v}"));
            commit_file(
                &r,
                &format!("f{v}.txt"),
                &format!("file {v}\n"),
                &format!("f{v}"),
            );
        }
        r
    }

    fn reachable_ids(r: &Repo) -> HashSet<Id> {
        reach::walk_checked(r).unwrap().reachable
    }

    fn assert_all_readable(r: &Repo, ids: &HashSet<Id>) {
        for id in ids {
            assert!(r.store.read(id).is_ok(), "{id:?} unreadable");
        }
    }

    #[test]
    fn gc_packs_everything_reachable_and_shrinks_the_store() {
        let r = history("gc-basic", 8);
        let want = reachable_ids(&r);
        let rep = gc(&r, &GcOptions::default()).unwrap();
        assert_eq!(rep.packed, want.len());
        assert!(rep.deltas > 0);
        assert_eq!(rep.loose_removed, want.len());
        assert!(rep.bytes_after < rep.bytes_before, "{rep:?}");
        assert!(r.store.loose_ids().unwrap().is_empty());
        assert_eq!(r.store.packs().len(), 1);
        assert_all_readable(&r, &want);
        assert_eq!(reachable_ids(&r), want);
    }

    #[test]
    fn gc_is_idempotent() {
        let r = history("gc-twice", 4);
        let first = gc(&r, &GcOptions::default()).unwrap();
        let second = gc(&r, &GcOptions::default()).unwrap();
        assert_eq!(first.pack, second.pack);
        assert_eq!(second.packs_removed, 0);
        assert_eq!(second.loose_removed, 0);
        assert_eq!(r.store.packs().len(), 1);
    }

    #[test]
    fn gc_merges_many_packs_into_one() {
        let r = repo("gc-merge");
        let opts = RepackOptions {
            delete: true,
            ..RepackOptions::default()
        };
        for v in 0..4 {
            commit_file(&r, "doc.txt", &doc(v), "v");
            repack(&r, &opts).unwrap();
        }
        assert_eq!(r.store.packs().len(), 4);
        let want = reachable_ids(&r);
        gc(&r, &GcOptions::default()).unwrap();
        assert_eq!(r.store.packs().len(), 1);
        assert_all_readable(&r, &want);
    }

    #[test]
    fn recent_unreachable_objects_survive_and_old_ones_go() {
        let r = history("gc-prune", 2);
        let junk = r.store.write(Kind::Blob, b"unreferenced").unwrap();
        // Default expiry (two weeks): kept.
        let rep = gc(&r, &GcOptions::default()).unwrap();
        assert_eq!(rep.kept_recent, 1);
        assert!(r.store.contains(&junk));
        // Far in the future: pruned.
        let opts = GcOptions {
            now: far_future(),
            ..GcOptions::default()
        };
        let rep = gc(&r, &opts).unwrap();
        assert_eq!(rep.pruned, 1);
        assert!(!r.store.contains(&junk));
    }

    #[test]
    fn unreachable_objects_inside_an_old_pack_are_preserved_when_recent() {
        let r = history("gc-explode", 3);
        // Put everything (including soon-to-be-orphaned history) in a pack.
        let first = r.resolve("HEAD~2").unwrap();
        repack(
            &r,
            &RepackOptions {
                delete: true,
                ..RepackOptions::default()
            },
        )
        .unwrap();
        let orphaned = r.resolve("HEAD").unwrap();
        r.write_ref("refs/heads/main", &first).unwrap();
        r.reflog_expire(Expiry::Now).unwrap();
        let rep = gc(&r, &GcOptions::default()).unwrap();
        assert!(rep.kept_recent > 0);
        assert!(r.store.contains(&orphaned), "recent orphan was lost");
        assert!(r.store.contains_loose(&orphaned));
        // Once it is old enough it goes away for good.
        let opts = GcOptions {
            now: far_future(),
            ..GcOptions::default()
        };
        gc(&r, &opts).unwrap();
        assert!(!r.store.contains(&orphaned));
        assert!(r.read_commit(&first).is_ok());
    }

    #[test]
    fn the_reflog_keeps_old_commits_until_it_expires() {
        let r = history("gc-reflog", 3);
        let tip = r.resolve("HEAD").unwrap();
        let back = r.resolve("HEAD~3").unwrap();
        r.write_ref("refs/heads/main", &back).unwrap();
        let opts = GcOptions {
            prune: Expiry::Now,
            reflog: Expiry::Never,
            ..GcOptions::default()
        };
        gc(&r, &opts).unwrap();
        assert!(r.store.contains(&tip), "reflog should protect the old tip");
        let opts = GcOptions {
            prune: Expiry::Now,
            reflog: Expiry::Now,
            ..GcOptions::default()
        };
        let rep = gc(&r, &opts).unwrap();
        assert!(rep.reflog_removed > 0);
        assert!(!r.store.contains(&tip));
    }

    #[test]
    fn a_damaged_graph_stops_gc_before_it_changes_anything() {
        let r = history("gc-damaged", 2);
        let blob = crate::object::hash(Kind::Blob, b"file 0\n").to_hex();
        std::fs::remove_file(r.dir.join("objects").join(&blob[..2]).join(&blob[2..])).unwrap();
        let before = r.store.all_ids().unwrap();
        let err = gc(&r, &GcOptions::default()).unwrap_err();
        assert!(err.to_string().contains("refusing"), "{err}");
        assert_eq!(r.store.all_ids().unwrap(), before);
        assert!(r.store.packs().is_empty());
    }

    #[test]
    fn stale_temporary_files_are_cleaned_up() {
        let r = history("gc-tmp", 1);
        gc(&r, &GcOptions::default()).unwrap();
        let junk = r.store.pack_dir().join("tmp-123-abc.pack");
        std::fs::write(&junk, b"partial").unwrap();
        // Fresh: left alone.
        gc(&r, &GcOptions::default()).unwrap();
        assert!(junk.exists());
        // Old: removed.
        let opts = GcOptions {
            now: far_future(),
            ..GcOptions::default()
        };
        let rep = gc(&r, &opts).unwrap();
        assert_eq!(rep.tmp_removed, 1);
        assert!(!junk.exists());
    }

    #[test]
    fn an_interrupted_gc_never_loses_an_object_and_a_rerun_finishes() {
        let faults = [
            Fault::AfterPackWritten,
            Fault::AfterLooseDeleted(1),
            Fault::AfterLooseDeleted(3),
            Fault::AfterOldPacksRemoved,
        ];
        for (i, fault) in faults.into_iter().enumerate() {
            let r = history(&format!("gc-crash-{i}"), 4);
            // Start with a mix of an old pack and fresh loose objects.
            repack(
                &r,
                &RepackOptions {
                    delete: true,
                    ..RepackOptions::default()
                },
            )
            .unwrap();
            commit_file(&r, "late.txt", "added after the first pack\n", "late");
            let stray = r.store.write(Kind::Blob, b"stray recent object").unwrap();
            let readable_before: HashSet<Id> = r.store.all_ids().unwrap().into_iter().collect();
            let opts = GcOptions {
                fault: Some(fault),
                ..GcOptions::default()
            };
            assert!(gc(&r, &opts).is_err(), "{fault:?} should have tripped");
            r.store.invalidate_packs();
            assert_all_readable(&r, &readable_before);
            assert!(
                reach::walk_checked(&r).is_ok(),
                "{fault:?} left a broken graph"
            );
            // Finishing the job afterwards works and loses nothing reachable.
            let want = reachable_ids(&r);
            gc(&r, &GcOptions::default()).unwrap();
            assert_all_readable(&r, &want);
            assert!(r.store.contains(&stray), "{fault:?}: recent stray lost");
            assert_eq!(r.store.packs().len(), 1);
            assert!(r
                .store
                .loose_ids()
                .unwrap()
                .iter()
                .all(|i| !want.contains(i)));
        }
    }

    /// Tiny deterministic generator so failures reproduce from the seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// Random history surgery plus random maintenance. The invariants:
    /// maintenance never makes a reachable object unreadable; with nothing
    /// allowed to expire it never loses any object at all; and with
    /// everything allowed to expire exactly the reachable set remains.
    fn random_session(seed: u64) {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let r = repo(&format!("gc-random-{seed}"));
        let mut commits: Vec<Id> = Vec::new();
        let mut branch_count = 0;
        for step in 0..32 {
            match rng.below(10) {
                0..=4 => {
                    let name = format!("f{}.txt", rng.below(4));
                    let body: String = (0..40 + rng.below(40))
                        .map(|i| format!("{name} row {i} v{}\n", rng.below(3)))
                        .collect();
                    commits.push(commit_file(&r, &name, &body, &format!("step {step}")));
                }
                5 if !commits.is_empty() => {
                    branch_count += 1;
                    let at = commits[rng.below(commits.len())];
                    r.write_ref(&format!("refs/heads/b{branch_count}"), &at)
                        .unwrap();
                }
                6 => {
                    if let Some((name, _)) = r
                        .branches()
                        .unwrap()
                        .into_iter()
                        .find(|(n, _)| n.starts_with('b'))
                    {
                        r.delete_ref(&format!("refs/heads/{name}")).unwrap();
                    }
                }
                7 if !commits.is_empty() => {
                    let back = commits[rng.below(commits.len())];
                    r.write_ref("refs/heads/main", &back).unwrap();
                }
                8 => {
                    let opts = RepackOptions {
                        all: rng.below(2) == 0,
                        delete: rng.below(3) != 0,
                        ..RepackOptions::default()
                    };
                    repack(&r, &opts).unwrap();
                }
                _ => {
                    let readable: HashSet<Id> = r.store.all_ids().unwrap().into_iter().collect();
                    let opts = GcOptions {
                        prune: Expiry::Never,
                        reflog: Expiry::Never,
                        ..GcOptions::default()
                    };
                    gc(&r, &opts).unwrap();
                    let after: HashSet<Id> = r.store.all_ids().unwrap().into_iter().collect();
                    assert_eq!(
                        after, readable,
                        "seed {seed} step {step}: gc with no expiry lost objects"
                    );
                    assert_all_readable(&r, &after);
                }
            }
        }
        // Expiring the reflog legitimately shrinks the reachable set, so the
        // comparison is against what is reachable afterwards.
        let opts = GcOptions {
            prune: Expiry::Now,
            reflog: Expiry::Now,
            now: far_future(),
            ..GcOptions::default()
        };
        gc(&r, &opts).unwrap();
        let left: HashSet<Id> = r.store.all_ids().unwrap().into_iter().collect();
        assert_eq!(left, reachable_ids(&r), "seed {seed}");
        assert_all_readable(&r, &left);
        assert!(
            crate::fsck::fsck(&r).unwrap().problems.is_empty(),
            "seed {seed}"
        );
    }

    #[test]
    fn random_histories_survive_random_maintenance() {
        for seed in 1..=8 {
            random_session(seed);
        }
    }

    #[test]
    fn auto_reason_follows_the_configured_thresholds() {
        let r = history("gc-auto", 2);
        assert_eq!(auto_reason(&r).unwrap(), None);
        r.config_set("gc.auto", "5").unwrap();
        let why = auto_reason(&r).unwrap().expect("should want a gc");
        assert!(why.contains("loose objects (limit 5)"), "{why}");
        r.config_set("gc.auto", "0").unwrap();
        assert_eq!(auto_reason(&r).unwrap(), None, "0 disables the check");
        r.config_set("gc.auto", "5").unwrap();
        gc(&r, &GcOptions::default()).unwrap();
        assert_eq!(auto_reason(&r).unwrap(), None);
    }

    #[test]
    fn auto_reason_counts_packs() {
        let r = repo("gc-auto-packs");
        let opts = RepackOptions {
            delete: true,
            ..RepackOptions::default()
        };
        for v in 0..3 {
            commit_file(&r, "doc.txt", &doc(v), "v");
            repack(&r, &opts).unwrap();
        }
        assert_eq!(auto_reason(&r).unwrap(), None);
        r.config_set("gc.autopacklimit", "2").unwrap();
        let why = auto_reason(&r).unwrap().expect("three packs exceed two");
        assert!(why.contains("3 packs (limit 2)"), "{why}");
    }

    #[test]
    fn auto_reason_rejects_non_numeric_settings() {
        let r = repo("gc-auto-bad");
        r.config_set("gc.auto", "plenty").unwrap();
        assert!(auto_reason(&r).is_err());
    }
}
