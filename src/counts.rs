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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc::{gc, GcOptions};
    use crate::repack::{repack, RepackOptions};
    use crate::testutil::{commit_file, repo};

    fn make(name: &str) -> Repo {
        let r = repo(name);
        for v in 0..5 {
            let body: String = (0..200).map(|i| format!("line {i} of text\n")).collect();
            commit_file(
                &r,
                "doc.txt",
                &body.replacen("line 3 ", &format!("L{v} "), 1),
                "v",
            );
        }
        r
    }

    #[test]
    fn a_fresh_repository_counts_zero_packs() {
        let r = make("counts-loose");
        let c = count_objects(&r).unwrap();
        assert_eq!(c.loose, 15);
        assert!(c.loose_bytes > 0);
        assert_eq!((c.packs, c.packed, c.deltas), (0, 0, 0));
        assert!(c.garbage.is_empty());
        assert_eq!(
            count_objects(&repo("counts-empty")).unwrap(),
            Counts::default()
        );
    }

    #[test]
    fn packing_moves_the_counts_and_finds_deltas() {
        let r = make("counts-packed");
        gc(&r, &GcOptions::default()).unwrap();
        let c = count_objects(&r).unwrap();
        assert_eq!((c.loose, c.packs, c.packed), (0, 1, 15));
        assert!(c.deltas >= 3, "{c:?}");
        assert!(c.max_delta_depth >= 1);
        assert!(c.pack_bytes > 0);
    }

    #[test]
    fn loose_copies_of_packed_objects_are_counted_as_prunable() {
        let r = make("counts-prunable");
        repack(&r, &RepackOptions::default()).unwrap();
        let c = count_objects(&r).unwrap();
        assert_eq!(c.prune_packable, 15);
        assert_eq!(c.loose, 15);
    }

    #[test]
    fn stray_files_are_reported_as_garbage() {
        let r = make("counts-garbage");
        gc(&r, &GcOptions::default()).unwrap();
        std::fs::write(r.store.pack_dir().join("tmp-1-x.pack"), b"x").unwrap();
        std::fs::write(r.store.pack_dir().join("pack-dead.pack"), b"x").unwrap();
        let id = r.store.write(crate::object::Kind::Blob, b"loose").unwrap();
        let h = id.to_hex();
        std::fs::write(r.dir.join("objects").join(&h[..2]).join("tmp-9-y"), b"x").unwrap();
        let c = count_objects(&r).unwrap();
        assert_eq!(c.garbage.len(), 3, "{:?}", c.garbage);
    }

    #[test]
    fn kib_formatting() {
        assert_eq!(kib(0), "0.0 KiB");
        assert_eq!(kib(1536), "1.5 KiB");
        assert_eq!(kib(10 * 1024), "10.0 KiB");
    }
}
