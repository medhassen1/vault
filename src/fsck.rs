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

    // The graph reachable from refs, state files, the index and reflogs.
    let roots = reach::roots(repo)?;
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
