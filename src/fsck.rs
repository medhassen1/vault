//! `fsck`: verify that the object store and the refs into it are sound.
//!
//! Checks, in order: every pack (checksum, entry CRCs, index agreement),
//! every loose object (decompresses and hashes to its name), every packed
//! object (reconstructs and hashes to its id), the graph reachable from refs
//! (nothing missing or unparsable), and that refs and the index point at
//! objects of the right kind. Unreachable objects are reported as dangling,
//! which is informational, not an error.

use std::collections::HashSet;

use crate::error::Result;
use crate::id::Id;
use crate::object::{self, Kind};
use crate::reach;
use crate::repo::Repo;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FsckReport {
    pub loose_checked: usize,
    pub packed_checked: usize,
    pub packs_checked: usize,
    /// Everything that is wrong; empty when the repository is healthy.
    pub problems: Vec<String>,
    /// Unreachable objects, by kind.
    pub dangling: Vec<(Kind, Id)>,
}

impl FsckReport {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }
}

pub fn fsck(repo: &Repo) -> Result<FsckReport> {
    let store = &repo.store;
    let mut report = FsckReport::default();

    // Packs. Unreadable packs are invisible to `store.packs()`, so list files.
    let mut pack_names: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(store.pack_dir()) {
        for e in rd.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "idx") {
                pack_names.push(path.file_stem().unwrap().to_string_lossy().into_owned());
            } else if path.extension().is_some_and(|x| x == "pack")
                && !path.with_extension("idx").exists()
            {
                report.problems.push(format!(
                    "{}: pack has no index (an interrupted write?)",
                    path.file_name().unwrap().to_string_lossy()
                ));
            }
        }
    }
    pack_names.sort();
    for name in &pack_names {
        let idx = store.pack_dir().join(format!("{name}.idx"));
        match crate::packread::Pack::open(&idx) {
            Err(e) => report.problems.push(format!("{name}: {e}")),
            Ok(pack) => {
                report.packs_checked += 1;
                match pack.verify() {
                    Ok(p) => report.problems.extend(p),
                    Err(e) => report.problems.push(format!("{name}: {e}")),
                }
                for slot in pack.index().slots() {
                    report.packed_checked += 1;
                    match pack.read(&slot.id) {
                        Ok(Some((kind, body))) => {
                            if object::hash(kind, &body) != slot.id {
                                report.problems.push(format!(
                                    "{name}: object {} fails its hash check",
                                    slot.id.short(12)
                                ));
                            }
                        }
                        Ok(None) => report.problems.push(format!(
                            "{name}: {} is indexed but unreadable",
                            slot.id.short(12)
                        )),
                        Err(e) => report
                            .problems
                            .push(format!("{name}: {}: {e}", slot.id.short(12))),
                    }
                }
            }
        }
    }

    // Loose objects.
    for id in store.loose_ids()? {
        report.loose_checked += 1;
        if let Err(e) = store.read(&id) {
            report
                .problems
                .push(format!("loose object {}: {e}", id.short(12)));
        }
    }

    // Reflogs must parse; a damaged one would otherwise hide every root.
    for name in repo.reflog_names()? {
        if let Err(e) = repo.reflog_read(&name) {
            report.problems.push(format!("reflog {name}: {e}"));
        }
    }

    // The graph reachable from refs, state files, the index and reflogs. If
    // collecting roots fails, say so and fall back to the plain refs so the
    // rest of the check still runs.
    let roots = match reach::roots(repo) {
        Ok(r) => r,
        Err(e) => {
            report
                .problems
                .push(format!("cannot collect all roots: {e}"));
            let mut r: Vec<Id> = repo.branches()?.into_iter().map(|(_, id)| id).collect();
            r.extend(repo.tags()?.into_iter().map(|(_, id)| id));
            r.extend(repo.head_commit()?);
            r
        }
    };
    let walk = reach::walk(store, &roots);
    for (from, id) in &walk.missing {
        if let Some(f) = from {
            report.problems.push(format!(
                "missing object {} (referenced by {})",
                id.short(12),
                f.short(12)
            ));
        }
    }
    for (id, why) in &walk.unreadable {
        report
            .problems
            .push(format!("unreadable object {}: {why}", id.short(12)));
    }

    // Refs must point at commits.
    let mut tips: Vec<(String, Id)> = repo
        .branches()?
        .into_iter()
        .map(|(n, id)| (format!("refs/heads/{n}"), id))
        .collect();
    tips.extend(
        repo.tags()?
            .into_iter()
            .map(|(n, id)| (format!("refs/tags/{n}"), id)),
    );
    tips.extend(
        repo.remote_refs()?
            .into_iter()
            .map(|(n, id)| (format!("refs/remotes/{n}"), id)),
    );
    for (name, id) in tips {
        match store.read(&id) {
            Ok((Kind::Commit, _)) => {}
            Ok((kind, _)) => report
                .problems
                .push(format!("{name} points at a {}, not a commit", kind.name())),
            Err(_) => report
                .problems
                .push(format!("{name} points at missing object {}", id.short(12))),
        }
    }
    if let Err(e) = repo.head() {
        report.problems.push(format!("HEAD: {e}"));
    }

    // Dangling objects.
    let reachable: &HashSet<Id> = &walk.reachable;
    for id in store.all_ids()? {
        if !reachable.contains(&id) {
            if let Ok((kind, _)) = store.read(&id) {
                report.dangling.push((kind, id));
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gc::{gc, GcOptions};
    use crate::testutil::{commit_file, repo};
    use std::fs;

    fn loose_path(r: &Repo, id: &Id) -> std::path::PathBuf {
        let h = id.to_hex();
        r.dir.join("objects").join(&h[..2]).join(&h[2..])
    }

    fn healthy(name: &str) -> Repo {
        let r = repo(name);
        commit_file(&r, "a.txt", &"alpha line\n".repeat(60), "one");
        commit_file(
            &r,
            "a.txt",
            &format!("{}changed\n", "alpha line\n".repeat(60)),
            "two",
        );
        commit_file(&r, "dir/b.txt", "bravo\n", "three");
        r
    }

    #[test]
    fn a_healthy_repository_passes_before_and_after_gc() {
        let r = healthy("fsck-ok");
        let rep = fsck(&r).unwrap();
        assert!(rep.is_ok(), "{:?}", rep.problems);
        assert!(rep.loose_checked >= 9);
        assert_eq!(rep.packs_checked, 0);
        gc(&r, &GcOptions::default()).unwrap();
        let rep = fsck(&r).unwrap();
        assert!(rep.is_ok(), "{:?}", rep.problems);
        assert_eq!(rep.loose_checked, 0);
        assert_eq!(rep.packs_checked, 1);
        assert!(rep.packed_checked >= 9);
        assert!(rep.dangling.is_empty());
    }

    #[test]
    fn a_corrupted_loose_object_is_reported() {
        let r = healthy("fsck-loose");
        let head = r.resolve("HEAD").unwrap();
        let path = loose_path(&r, &head);
        let mut b = fs::read(&path).unwrap();
        let n = b.len() - 1;
        b[n] ^= 0x20;
        fs::write(&path, b).unwrap();
        let rep = fsck(&r).unwrap();
        assert!(!rep.is_ok());
        assert!(
            rep.problems.iter().any(|p| p.contains(&head.short(12))),
            "{:?}",
            rep.problems
        );
    }

    #[test]
    fn a_missing_blob_is_reported_with_its_referrer() {
        let r = healthy("fsck-missing");
        let blob = object::hash(Kind::Blob, b"bravo\n");
        fs::remove_file(loose_path(&r, &blob)).unwrap();
        let rep = fsck(&r).unwrap();
        assert!(
            rep.problems
                .iter()
                .any(|p| p.contains("missing object") && p.contains(&blob.short(12))),
            "{:?}",
            rep.problems
        );
    }

    #[test]
    fn a_flipped_byte_inside_a_pack_is_reported() {
        let r = healthy("fsck-pack");
        gc(&r, &GcOptions::default()).unwrap();
        let pack = r.store.packs().remove(0);
        let path = pack.pack_path().to_path_buf();
        drop(pack);
        let mut b = fs::read(&path).unwrap();
        b[40] ^= 0x01;
        fs::write(&path, b).unwrap();
        r.store.invalidate_packs();
        let rep = fsck(&r).unwrap();
        assert!(!rep.is_ok());
    }

    #[test]
    fn an_orphan_pack_without_an_index_is_reported() {
        let r = healthy("fsck-orphan");
        gc(&r, &GcOptions::default()).unwrap();
        let pack = r.store.packs().remove(0);
        let idx = pack.idx_path();
        drop(pack);
        fs::remove_file(idx).unwrap();
        r.store.invalidate_packs();
        let rep = fsck(&r).unwrap();
        assert!(
            rep.problems.iter().any(|p| p.contains("no index")),
            "{:?}",
            rep.problems
        );
    }

    #[test]
    fn dangling_objects_are_listed_but_not_errors() {
        let r = healthy("fsck-dangling");
        let stray = r.store.write(Kind::Blob, b"nobody points here").unwrap();
        let rep = fsck(&r).unwrap();
        assert!(rep.is_ok());
        assert_eq!(rep.dangling, vec![(Kind::Blob, stray)]);
    }

    #[test]
    fn refs_must_point_at_existing_commits() {
        let r = healthy("fsck-refs");
        let blob = r.store.write(Kind::Blob, b"not a commit").unwrap();
        r.write_ref("refs/tags/odd", &blob).unwrap();
        r.write_ref("refs/heads/ghost", &Id([7; 32])).unwrap();
        let rep = fsck(&r).unwrap();
        assert!(rep
            .problems
            .iter()
            .any(|p| p.contains("refs/tags/odd") && p.contains("not a commit")));
        assert!(rep
            .problems
            .iter()
            .any(|p| p.contains("refs/heads/ghost") && p.contains("missing")));
    }

    #[test]
    fn a_fresh_empty_repository_is_fine() {
        let r = repo("fsck-empty");
        let rep = fsck(&r).unwrap();
        assert!(rep.is_ok());
        assert_eq!(rep, FsckReport::default());
    }

    #[test]
    fn a_damaged_reflog_is_reported_and_the_rest_still_checked() {
        let r = healthy("fsck-badlog");
        fs::write(
            r.dir.join("logs").join("HEAD"),
            "this is not a reflog line\n",
        )
        .unwrap();
        let rep = fsck(&r).unwrap();
        assert!(
            rep.problems.iter().any(|p| p.contains("reflog HEAD")),
            "{:?}",
            rep.problems
        );
        assert!(rep
            .problems
            .iter()
            .any(|p| p.contains("cannot collect all roots")));
        // The graph from the plain refs was still walked: no bogus dangling noise.
        assert!(rep.dangling.is_empty(), "{:?}", rep.dangling);
    }

    #[test]
    fn gc_refuses_to_run_with_a_damaged_reflog() {
        let r = healthy("gc-badlog");
        fs::write(r.dir.join("logs").join("HEAD"), "garbage\n").unwrap();
        let before = r.store.all_ids().unwrap();
        assert!(gc(&r, &GcOptions::default()).is_err());
        assert_eq!(r.store.all_ids().unwrap(), before);
        assert!(r.store.packs().is_empty());
    }
}
