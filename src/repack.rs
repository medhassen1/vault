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
