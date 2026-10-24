//! `count-objects`: how big is the object store, and how is it laid out?

use std::fs;

use crate::error::Result;
use crate::id::Id;
use crate::repo::Repo;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub loose: usize,
    pub loose_bytes: u64,
    pub packs: usize,
    pub packed: usize,
    /// Bytes of `.pack` plus `.idx` files.
    pub pack_bytes: u64,
    pub deltas: usize,
    pub max_delta_depth: usize,
    /// Loose objects that a pack already holds.
    pub prune_packable: usize,
    /// Stray files in the store: temporary files and packs without indexes.
    pub garbage: Vec<String>,
}

pub fn count_objects(repo: &Repo) -> Result<Counts> {
    let store = &repo.store;
    let mut c = Counts::default();
    let loose = store.loose_ids()?;
    c.loose = loose.len();
    let packed: std::collections::HashSet<Id> = store.packed_ids().into_iter().collect();
    for id in &loose {
        c.loose_bytes += store.loose_size(id)?;
        if packed.contains(id) {
            c.prune_packable += 1;
        }
    }
    for pack in store.packs() {
        c.packs += 1;
        c.packed += pack.index().len();
        c.pack_bytes += pack.len_bytes() + fs::metadata(pack.idx_path())?.len();
        let st = pack.stats()?;
        c.deltas += st.deltas;
        c.max_delta_depth = c.max_delta_depth.max(st.max_depth);
    }
    if let Ok(rd) = fs::read_dir(store.pack_dir()) {
        for e in rd.flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let orphan_pack = name.ends_with(".pack") && !path.with_extension("idx").exists();
            if name.starts_with("tmp-") || orphan_pack {
                c.garbage.push(name);
            }
        }
    }
    if let Ok(rd) = fs::read_dir(store.root()) {
        for dir in rd.flatten() {
            if dir.file_name().len() != 2 || !dir.path().is_dir() {
                continue;
            }
            if let Ok(files) = fs::read_dir(dir.path()) {
                for f in files.flatten() {
                    let name = f.file_name().to_string_lossy().into_owned();
                    if name.starts_with("tmp-") {
                        c.garbage
                            .push(format!("{}/{name}", dir.file_name().to_string_lossy()));
                    }
                }
            }
        }
    }
    c.garbage.sort();
    Ok(c)
}

/// Format a byte count as KiB with one decimal, the way the command prints it.
pub fn kib(bytes: u64) -> String {
    format!("{:.1} KiB", bytes as f64 / 1024.0)
}
