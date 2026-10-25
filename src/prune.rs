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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Kind;
    use crate::testutil::{commit_file, repo};

    fn far_future() -> Option<i64> {
        Some(clock(None) + 100 * 86_400)
    }

    #[test]
    fn removes_only_unreachable_old_objects() {
        let r = repo("prune-basic");
        let c = commit_file(&r, "a", "keep\n", "c");
        let junk = r.store.write(Kind::Blob, b"unreferenced junk").unwrap();
        let opts = PruneOptions {
            now: far_future(),
            ..PruneOptions::default()
        };
        let rep = prune(&r, &opts).unwrap();
        assert_eq!(rep.removed, vec![junk]);
        assert!(rep.bytes > 0);
        assert!(!r.store.contains(&junk));
        assert!(r.read_commit(&c).is_ok());
    }

    #[test]
    fn recent_objects_are_kept() {
        let r = repo("prune-recent");
        commit_file(&r, "a", "x\n", "c");
        let junk = r.store.write(Kind::Blob, b"fresh junk").unwrap();
        let rep = prune(&r, &PruneOptions::default()).unwrap();
        assert!(rep.removed.is_empty());
        assert_eq!(rep.kept_recent, 1);
        assert!(r.store.contains(&junk));
    }

    #[test]
    fn expiry_now_removes_fresh_junk() {
        let r = repo("prune-now");
        commit_file(&r, "a", "x\n", "c");
        let junk = r.store.write(Kind::Blob, b"junk to go").unwrap();
        let opts = PruneOptions {
            expiry: Expiry::Now,
            ..PruneOptions::default()
        };
        assert_eq!(prune(&r, &opts).unwrap().removed, vec![junk]);
    }

    #[test]
    fn dry_run_deletes_nothing() {
        let r = repo("prune-dry");
        commit_file(&r, "a", "x\n", "c");
        let junk = r.store.write(Kind::Blob, b"dry junk").unwrap();
        let opts = PruneOptions {
            expiry: Expiry::Now,
            dry_run: true,
            ..PruneOptions::default()
        };
        let rep = prune(&r, &opts).unwrap();
        assert_eq!(rep.removed, vec![junk]);
        assert!(r.store.contains(&junk));
    }

    #[test]
    fn staged_stashed_and_reflogged_objects_are_protected() {
        let r = repo("prune-protected");
        let a = commit_file(&r, "f", "one\n", "one");
        commit_file(&r, "f", "two\n", "two");
        r.write_ref("refs/heads/main", &a).unwrap(); // second commit only in the reflog
        let staged = r.store.write(Kind::Blob, b"only staged").unwrap();
        let mut idx = r.load_index().unwrap();
        idx.set("s.txt", crate::tree::Mode::File, staged);
        r.save_index(&idx).unwrap();
        let opts = PruneOptions {
            expiry: Expiry::Now,
            ..PruneOptions::default()
        };
        assert!(prune(&r, &opts).unwrap().removed.is_empty());
        assert!(r.store.contains(&staged));
    }

    #[test]
    fn refuses_when_the_graph_is_damaged() {
        let r = repo("prune-damaged");
        commit_file(&r, "a", "x\n", "c");
        let blob = crate::object::hash(Kind::Blob, b"x\n").to_hex();
        std::fs::remove_file(r.dir.join("objects").join(&blob[..2]).join(&blob[2..])).unwrap();
        let junk = r.store.write(Kind::Blob, b"bystander").unwrap();
        let opts = PruneOptions {
            expiry: Expiry::Now,
            ..PruneOptions::default()
        };
        let err = prune(&r, &opts).unwrap_err();
        assert!(err.to_string().contains("refusing"), "{err}");
        assert!(r.store.contains(&junk));
    }

    #[test]
    fn packed_objects_are_never_touched_by_prune() {
        use crate::repack::{repack, RepackOptions};
        let r = repo("prune-packed");
        commit_file(&r, "a", "x\n", "c");
        let junk = r
            .store
            .write(Kind::Blob, b"unreachable but packed")
            .unwrap();
        repack(
            &r,
            &RepackOptions {
                delete: true,
                ..RepackOptions::default()
            },
        )
        .unwrap();
        assert!(!r.store.contains_loose(&junk));
        let opts = PruneOptions {
            expiry: Expiry::Now,
            now: far_future(),
            ..PruneOptions::default()
        };
        let rep = prune(&r, &opts).unwrap();
        assert!(rep.removed.is_empty());
        assert!(r.store.contains(&junk), "only gc may drop packed objects");
    }

    #[test]
    fn repeated_prunes_converge() {
        let r = repo("prune-twice");
        commit_file(&r, "a", "x\n", "c");
        for i in 0..4 {
            r.store
                .write(Kind::Blob, format!("junk {i}").as_bytes())
                .unwrap();
        }
        let opts = PruneOptions {
            expiry: Expiry::Now,
            ..PruneOptions::default()
        };
        assert_eq!(prune(&r, &opts).unwrap().removed.len(), 4);
        assert_eq!(prune(&r, &opts).unwrap(), PruneReport::default());
    }
}
