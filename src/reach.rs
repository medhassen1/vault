//! Reachability: which objects do refs, history and saved state still need?

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::opstate;
use crate::repo::Repo;
use crate::store::Store;
use crate::tree;

/// Pull every 64-digit hex token out of free text (state files, rebase notes).
pub fn hex_ids_in(text: &str) -> Vec<Id> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start == 64 {
                if let Ok(id) = Id::from_hex(&text[start..i]) {
                    out.push(id);
                }
            }
        } else {
            i += 1;
        }
    }
    out
}

fn ids_in_dir(dir: &Path, out: &mut Vec<Id>) -> Result<()> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for e in rd {
        let e = e?;
        if e.path().is_dir() {
            ids_in_dir(&e.path(), out)?;
        } else if let Ok(text) = fs::read_to_string(e.path()) {
            out.extend(hex_ids_in(&text));
        }
    }
    Ok(())
}

/// Every object id the repository still refers to: branches, tags, HEAD,
/// operation markers, the stash, in-progress rebases, staged content and
/// every id mentioned in a reflog. Duplicates are removed.
pub fn roots(repo: &Repo) -> Result<Vec<Id>> {
    let mut ids: Vec<Id> = Vec::new();
    for (_, id) in repo.branches()? {
        ids.push(id);
    }
    for (_, id) in repo.tags()? {
        ids.push(id);
    }
    if let Some(id) = repo.head_commit()? {
        ids.push(id);
    }
    for marker in [
        opstate::MERGE_HEAD,
        opstate::CHERRY_PICK_HEAD,
        opstate::REVERT_HEAD,
        "ORIG_HEAD",
        "stash",
    ] {
        if let Some(text) = repo.read_state(marker)? {
            ids.extend(hex_ids_in(&text));
        }
    }
    ids_in_dir(&repo.dir.join(opstate::REBASE_DIR), &mut ids)?;
    let index = repo.load_index()?;
    for (_, id) in index.files.values() {
        ids.push(*id);
    }
    for c in index.conflicts.values() {
        for side in [&c.base, &c.ours, &c.theirs].into_iter().flatten() {
            ids.push(side.1);
        }
    }
    for name in repo.reflog_names()? {
        for e in repo.reflog_read(&name)? {
            ids.extend(e.old);
            ids.extend(e.new);
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Result of walking the object graph from some roots.
#[derive(Debug, Default)]
pub struct Walk {
    /// Everything reachable that could be read.
    pub reachable: HashSet<Id>,
    /// File name each blob was seen under (first seen wins).
    pub names: HashMap<Id, String>,
    /// `(referrer, wanted)` pairs where `wanted` is not in the store.
    pub missing: Vec<(Option<Id>, Id)>,
    /// Objects that exist but could not be read or parsed.
    pub unreadable: Vec<(Id, String)>,
}

/// Walk commits, trees and blobs reachable from `roots`. Problems are
/// recorded in the result instead of aborting the walk.
pub fn walk(store: &Store, roots: &[Id]) -> Walk {
    let mut w = Walk::default();
    let mut stack: Vec<(Option<Id>, Id)> = roots.iter().map(|&r| (None, r)).collect();
    while let Some((from, id)) = stack.pop() {
        if w.reachable.contains(&id) {
            continue;
        }
        let (kind, body) = match store.read(&id) {
            Ok(v) => v,
            Err(Error::NotFound(_)) => {
                w.missing.push((from, id));
                continue;
            }
            Err(e) => {
                w.reachable.insert(id);
                w.unreadable.push((id, e.to_string()));
                continue;
            }
        };
        w.reachable.insert(id);
        match kind {
            Kind::Blob => {}
            Kind::Commit => match Commit::decode(&body) {
                Ok(c) => {
                    stack.push((Some(id), c.tree));
                    for p in c.parents {
                        stack.push((Some(id), p));
                    }
                }
                Err(e) => w.unreadable.push((id, e.to_string())),
            },
            Kind::Tree => match tree::decode(&body) {
                Ok(entries) => {
                    for e in entries {
                        if e.mode.kind() == Kind::Blob {
                            w.names.entry(e.id).or_insert_with(|| e.name.clone());
                        }
                        stack.push((Some(id), e.id));
                    }
                }
                Err(e) => w.unreadable.push((id, e.to_string())),
            },
        }
    }
    w
}
