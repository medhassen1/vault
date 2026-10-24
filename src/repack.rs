//! `repack`: move loose objects into a pack, optionally merging all packs.

use std::collections::{HashMap, HashSet};

use crate::error::Result;
use crate::fault::{trip, Fault};
use crate::id::Id;
use crate::packwrite::{write_pack, Packable, WriteOptions};
use crate::reach;
use crate::repo::Repo;
use crate::store::Store;

#[derive(Clone, Debug, Default)]
pub struct RepackOptions {
    /// Pack every object, including those already packed, into one new pack.
    pub all: bool,
    /// Delete loose objects that are now packed, and (with `all`) the old packs.
    pub delete: bool,
    pub write: WriteOptions,
    /// Test hook: fail at this point.
    pub fault: Option<Fault>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepackReport {
    pub packed: usize,
    pub deltas: usize,
    pub pack: Option<String>,
    pub pack_bytes: u64,
    pub loose_removed: usize,
    pub packs_removed: usize,
}

/// Load `ids` from the store as pack candidates, labelled with file names.
pub(crate) fn load_packables(
    store: &Store,
    ids: &[Id],
    names: &HashMap<Id, String>,
) -> Result<Vec<Packable>> {
    ids.iter()
        .map(|id| {
            let (kind, body) = store.read(id)?;
            Ok(Packable {
                id: *id,
                kind,
                body,
                hint: names.get(id).cloned().unwrap_or_default(),
            })
        })
        .collect()
}

/// Best-effort file names for blobs, from everything the repository references.
pub(crate) fn name_hints(repo: &Repo) -> HashMap<Id, String> {
    match reach::roots(repo) {
        Ok(roots) => reach::walk(&repo.store, &roots).names,
        Err(_) => HashMap::new(),
    }
}

pub fn repack(repo: &Repo, opts: &RepackOptions) -> Result<RepackReport> {
    let store = &repo.store;
    let loose = store.loose_ids()?;
    let packed: HashSet<Id> = store.packed_ids().into_iter().collect();
    let old_packs: Vec<String> = store.packs().iter().map(|p| p.name().to_string()).collect();

    let mut ids: Vec<Id> = if opts.all {
        let mut v: Vec<Id> = loose.clone();
        v.extend(packed.iter().copied());
        v.sort();
        v.dedup();
        v
    } else {
        loose
            .iter()
            .filter(|i| !packed.contains(i))
            .copied()
            .collect()
    };
    ids.sort();

    let mut report = RepackReport::default();
    let mut new_pack: Option<String> = None;
    if !ids.is_empty() {
        let names = name_hints(repo);
        let objects = load_packables(store, &ids, &names)?;
        if let Some(info) = write_pack(&store.pack_dir(), objects, &opts.write)? {
            report.packed = info.objects;
            report.deltas = info.deltas;
            report.pack_bytes = info.bytes;
            new_pack = Some(info.name.clone());
            report.pack = Some(info.name);
        }
        store.invalidate_packs();
    }
    trip(&opts.fault, Fault::AfterPackWritten)?;

    if opts.delete {
        // Every loose object that a pack now holds is redundant.
        let now_packed: HashSet<Id> = store.packed_ids().into_iter().collect();
        for id in &loose {
            if now_packed.contains(id) && store.remove_loose(id)? {
                report.loose_removed += 1;
                trip(&opts.fault, Fault::AfterLooseDeleted(report.loose_removed))?;
            }
        }
        if opts.all {
            for name in &old_packs {
                if Some(name) != new_pack.as_ref() {
                    store.remove_pack(name)?;
                    report.packs_removed += 1;
                }
            }
            trip(&opts.fault, Fault::AfterOldPacksRemoved)?;
        }
    }
    store.invalidate_packs();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::Kind;
    use crate::testutil::{commit_file, repo};

    fn history(name: &str, n: usize) -> (Repo, Vec<Id>) {
        let r = repo(name);
        let body: String = (0..300)
            .map(|i| format!("line {i} of the shared document\n"))
            .collect();
        let mut ids = Vec::new();
        for v in 0..n {
            let text = body.replacen("line 7 ", &format!("LINE {v} "), 1);
            ids.push(commit_file(&r, "doc.txt", &text, &format!("version {v}")));
        }
        (r, ids)
    }

    fn total_loose_bytes(r: &Repo) -> u64 {
        r.store
            .loose_ids()
            .unwrap()
            .iter()
            .map(|i| r.store.loose_size(i).unwrap())
            .sum()
    }

    #[test]
    fn repack_moves_loose_objects_into_a_pack_and_keeps_them_readable() {
        let (r, ids) = history("repack-basic", 8);
        let before = r.store.all_ids().unwrap();
        let loose_bytes = total_loose_bytes(&r);
        let rep = repack(&r, &RepackOptions::default()).unwrap();
        assert_eq!(rep.packed, before.len());
        assert!(rep.deltas > 0);
        assert!(
            rep.pack_bytes < loose_bytes,
            "{} vs {loose_bytes}",
            rep.pack_bytes
        );
        // Without --delete the loose copies remain.
        assert_eq!(r.store.loose_ids().unwrap().len(), before.len());
        assert_eq!(r.store.all_ids().unwrap(), before);
        for id in &ids {
            assert!(r.read_commit(id).is_ok());
        }
    }

    #[test]
    fn delete_removes_the_now_redundant_loose_objects() {
        let (r, _) = history("repack-delete", 5);
        let before = r.store.all_ids().unwrap();
        let rep = repack(
            &r,
            &RepackOptions {
                delete: true,
                ..RepackOptions::default()
            },
        )
        .unwrap();
        assert_eq!(rep.loose_removed, before.len());
        assert!(r.store.loose_ids().unwrap().is_empty());
        assert_eq!(r.store.all_ids().unwrap(), before);
        // Everything still resolves through the working repository API.
        assert_eq!(r.resolve("HEAD~4").unwrap(), r.resolve("main~4").unwrap());
        let stale = r.store.pack_dir();
        assert_eq!(std::fs::read_dir(stale).unwrap().count(), 2);
    }

    #[test]
    fn a_second_repack_only_packs_new_objects() {
        let (r, _) = history("repack-incremental", 3);
        let opts = RepackOptions {
            delete: true,
            ..RepackOptions::default()
        };
        repack(&r, &opts).unwrap();
        commit_file(&r, "new.txt", "fresh\n", "later");
        let rep = repack(&r, &opts).unwrap();
        assert_eq!(rep.packed, 3); // commit, tree, blob
        assert_eq!(r.store.packs().len(), 2);
        let again = repack(&r, &opts).unwrap();
        assert_eq!(again, RepackReport::default());
    }

    #[test]
    fn repack_all_merges_packs_and_drops_the_old_ones() {
        let (r, _) = history("repack-all", 4);
        let opts = RepackOptions {
            delete: true,
            ..RepackOptions::default()
        };
        repack(&r, &opts).unwrap();
        commit_file(&r, "second.txt", "more\n", "next");
        repack(&r, &opts).unwrap();
        assert_eq!(r.store.packs().len(), 2);
        let before = r.store.all_ids().unwrap();
        let rep = repack(
            &r,
            &RepackOptions {
                all: true,
                delete: true,
                ..RepackOptions::default()
            },
        )
        .unwrap();
        assert_eq!(rep.packed, before.len());
        assert_eq!(rep.packs_removed, 2);
        assert_eq!(r.store.packs().len(), 1);
        assert_eq!(r.store.all_ids().unwrap(), before);
    }

    #[test]
    fn repack_all_twice_is_stable() {
        let (r, _) = history("repack-stable", 3);
        let opts = RepackOptions {
            all: true,
            delete: true,
            ..RepackOptions::default()
        };
        let first = repack(&r, &opts).unwrap();
        let second = repack(&r, &opts).unwrap();
        assert_eq!(first.pack, second.pack);
        assert_eq!(second.packs_removed, 0);
        assert_eq!(r.store.packs().len(), 1);
    }

    #[test]
    fn repacking_an_empty_repository_does_nothing() {
        let r = repo("repack-empty");
        assert_eq!(
            repack(&r, &RepackOptions::default()).unwrap(),
            RepackReport::default()
        );
    }

    #[test]
    fn objects_written_after_a_repack_are_not_lost() {
        let (r, _) = history("repack-after", 2);
        repack(
            &r,
            &RepackOptions {
                delete: true,
                ..RepackOptions::default()
            },
        )
        .unwrap();
        let id = r.store.write(Kind::Blob, b"written after").unwrap();
        assert!(r.store.contains_loose(&id));
        assert_eq!(r.store.read(&id).unwrap().1, b"written after");
    }
}
