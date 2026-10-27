//! Deciding which objects have to cross the wire.
//!
//! The sender knows what the receiver already has (`haves`, commit ids the
//! receiver confirmed it holds along with everything behind them) and what
//! the receiver wants. Only objects reachable from the wants and not from
//! the haves are sent. The files of the commits right at the boundary also
//! give delta bases: a changed file is sent as a small delta against the
//! version the receiver already has.

use std::collections::{HashMap, HashSet};

use crate::commit::Commit;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::store::Store;
use crate::tree::{self, Mode};

/// Everything the sender must transmit for one request.
#[derive(Debug, Default)]
pub struct Selection {
    /// New commits, newest first.
    pub commits: Vec<Id>,
    /// New trees and blobs.
    pub objects: Vec<(Id, Kind)>,
    /// Path each new blob was seen under.
    pub names: HashMap<Id, String>,
    /// Blob ids the receiver is known to have, by path.
    pub base_by_name: HashMap<String, Id>,
}

impl Selection {
    pub fn len(&self) -> usize {
        self.commits.len() + self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Every commit reachable from `tips`, tips included.
pub fn commit_closure(store: &Store, tips: &[Id]) -> Result<HashSet<Id>> {
    let mut seen: HashSet<Id> = HashSet::new();
    let mut stack: Vec<Id> = tips.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let c = Commit::read(store, &id)?;
        stack.extend(c.parents);
    }
    Ok(seen)
}

/// Visit every tree and blob under `tree` (the tree itself included).
fn walk_tree(
    store: &Store,
    tree_id: &Id,
    prefix: &str,
    visit: &mut dyn FnMut(Id, Kind, &str),
) -> Result<()> {
    visit(*tree_id, Kind::Tree, prefix);
    for e in tree::read(store, tree_id)? {
        let path = if prefix.is_empty() {
            e.name.clone()
        } else {
            format!("{prefix}/{}", e.name)
        };
        if e.mode == Mode::Dir {
            walk_tree(store, &e.id, &path, visit)?;
        } else {
            visit(e.id, Kind::Blob, &path);
        }
    }
    Ok(())
}

/// Work out what to send so the receiver ends up with everything behind
/// `wants`, given that it already has everything behind `haves`.
///
/// `haves` the sender does not hold itself are ignored; `wants` it does not
/// hold are an error.
pub fn select(store: &Store, wants: &[Id], haves: &[Id]) -> Result<Selection> {
    let known: Vec<Id> = haves.iter().copied().filter(|h| store.contains(h)).collect();
    let have_closure = commit_closure(store, &known)?;
    for w in wants {
        if !store.contains(w) {
            return Err(Error::not_found(format!("object {} is not in this repository", w.short(12))));
        }
    }

    // New commits: reachable from the wants, not from the haves.
    let mut seen: HashSet<Id> = HashSet::new();
    let mut commits: Vec<(i64, Id)> = Vec::new();
    let mut boundary: HashSet<Id> = HashSet::new();
    let mut stack: Vec<Id> = wants.to_vec();
    while let Some(id) = stack.pop() {
        if have_closure.contains(&id) {
            boundary.insert(id);
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        let c = Commit::read(store, &id)?;
        commits.push((c.time, id));
        stack.extend(c.parents);
    }
    commits.sort_by(|a, b| b.cmp(a));

    // Objects the receiver already holds, via the boundary commits.
    let mut sel = Selection::default();
    let mut excluded: HashSet<Id> = HashSet::new();
    for b in &boundary {
        let c = Commit::read(store, b)?;
        walk_tree(store, &c.tree, "", &mut |id, kind, path| {
            excluded.insert(id);
            if kind == Kind::Blob {
                sel.base_by_name.entry(path.to_string()).or_insert(id);
            }
        })?;
    }

    let mut sent: HashSet<Id> = HashSet::new();
    for (_, id) in &commits {
        let c = Commit::read(store, id)?;
        let mut found: Vec<(Id, Kind, String)> = Vec::new();
        walk_tree(store, &c.tree, "", &mut |oid, kind, path| {
            found.push((oid, kind, path.to_string()));
        })?;
        for (oid, kind, path) in found {
            if excluded.contains(&oid) || !sent.insert(oid) {
                continue;
            }
            if kind == Kind::Blob {
                sel.names.insert(oid, path);
            }
            sel.objects.push((oid, kind));
        }
    }
    sel.commits = commits.into_iter().map(|(_, id)| id).collect();
    Ok(sel)
}
