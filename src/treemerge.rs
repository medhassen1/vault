//! Three-way merge of whole trees, path by path.

use std::collections::BTreeSet;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::index::Conflict;
use crate::merge3::{self, Labels};
use crate::object::Kind;
use crate::store::Store;
use crate::tree::{FileMap, Mode};

type Entry = (Mode, Id);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// Both sides edited the same lines differently.
    Content,
    /// Both sides added the path with different contents.
    AddAdd,
    /// One side edited the file, the other deleted it.
    ModifyDelete,
    /// A binary file changed on both sides.
    Binary,
    /// Both sides changed the file mode differently.
    Mode,
}

impl ConflictKind {
    pub fn label(self) -> &'static str {
        match self {
            ConflictKind::Content => "content",
            ConflictKind::AddAdd => "add/add",
            ConflictKind::ModifyDelete => "modify/delete",
            ConflictKind::Binary => "binary",
            ConflictKind::Mode => "mode",
        }
    }
}

/// A path the merge could not settle on its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathConflict {
    pub path: String,
    pub kind: ConflictKind,
    /// The three versions, as they go into the index.
    pub stages: Conflict,
    /// What to leave in the working tree: file mode and bytes (with markers
    /// for text conflicts).
    pub worktree: (Mode, Vec<u8>),
}

#[derive(Debug, Default)]
pub struct Outcome {
    /// Every path that merged cleanly (conflicted paths are absent).
    pub merged: FileMap,
    pub conflicts: Vec<PathConflict>,
}

fn read_blob(store: &Store, entry: Option<&Entry>) -> Result<Vec<u8>> {
    match entry {
        Some((_, id)) => store.read_kind(id, Kind::Blob),
        None => Ok(Vec::new()),
    }
}

/// Mode after merging, or None if the two sides disagree irreconcilably.
fn merge_mode(base: Option<Mode>, ours: Mode, theirs: Mode) -> Option<Mode> {
    if ours == theirs {
        Some(ours)
    } else if base == Some(ours) {
        Some(theirs)
    } else if base == Some(theirs) {
        Some(ours)
    } else {
        None
    }
}

fn both_changed(
    store: &Store,
    path: &str,
    base: Option<&Entry>,
    ours: &Entry,
    theirs: &Entry,
    labels: &Labels<'_>,
) -> Result<std::result::Result<Entry, PathConflict>> {
    let stages = Conflict {
        base: base.copied(),
        ours: Some(*ours),
        theirs: Some(*theirs),
    };
    let base_bytes = read_blob(store, base)?;
    let our_bytes = read_blob(store, Some(ours))?;
    let their_bytes = read_blob(store, Some(theirs))?;
    let add_add = base.is_none();

    if merge3::is_binary(&our_bytes)
        || merge3::is_binary(&their_bytes)
        || merge3::is_binary(&base_bytes)
    {
        return Ok(Err(PathConflict {
            path: path.to_string(),
            kind: ConflictKind::Binary,
            stages,
            worktree: (ours.0, our_bytes),
        }));
    }
    let as_text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let merged = merge3::merge(
        &as_text(&base_bytes),
        &as_text(&our_bytes),
        &as_text(&their_bytes),
        labels,
    );
    let mode = merge_mode(base.map(|b| b.0), ours.0, theirs.0);
    if merged.conflicts > 0 {
        let kind = if add_add {
            ConflictKind::AddAdd
        } else {
            ConflictKind::Content
        };
        return Ok(Err(PathConflict {
            path: path.to_string(),
            kind,
            stages,
            worktree: (mode.unwrap_or(ours.0), merged.text.into_bytes()),
        }));
    }
    match mode {
        Some(mode) => {
            let id = store.write(Kind::Blob, merged.text.as_bytes())?;
            Ok(Ok((mode, id)))
        }
        None => Ok(Err(PathConflict {
            path: path.to_string(),
            kind: ConflictKind::Mode,
            stages,
            worktree: (ours.0, merged.text.into_bytes()),
        })),
    }
}

/// Merge `ours` and `theirs`, both derived from `base`.
pub fn merge_trees(
    store: &Store,
    base: &FileMap,
    ours: &FileMap,
    theirs: &FileMap,
    labels: &Labels<'_>,
) -> Result<Outcome> {
    let paths: BTreeSet<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    let mut out = Outcome::default();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        let settled = if o == t || t == b {
            Some(o)
        } else if o == b {
            Some(t)
        } else {
            None
        };
        if let Some(entry) = settled {
            if let Some(e) = entry {
                out.merged.insert(path.clone(), *e);
            }
            continue;
        }
        match (o, t) {
            (Some(o), Some(t)) => match both_changed(store, path, b, o, t, labels)? {
                Ok(entry) => {
                    out.merged.insert(path.clone(), entry);
                }
                Err(conflict) => out.conflicts.push(conflict),
            },
            (kept, None) | (None, kept) => {
                // Changed on one side, deleted on the other.
                let kept = kept.expect("both sides cannot be absent here");
                out.conflicts.push(PathConflict {
                    path: path.clone(),
                    kind: ConflictKind::ModifyDelete,
                    stages: Conflict {
                        base: b.copied(),
                        ours: o.copied(),
                        theirs: t.copied(),
                    },
                    worktree: (kept.0, read_blob(store, Some(kept))?),
                });
            }
        }
    }
    check_directory_clashes(&out)?;
    Ok(out)
}

/// A path cannot be both a file and a directory in the merged result.
fn check_directory_clashes(out: &Outcome) -> Result<()> {
    let all: Vec<&str> = out
        .merged
        .keys()
        .map(String::as_str)
        .chain(out.conflicts.iter().map(|c| c.path.as_str()))
        .collect();
    let set: BTreeSet<&str> = all.iter().copied().collect();
    for path in &all {
        let mut dir = *path;
        while let Some((parent, _)) = dir.rsplit_once('/') {
            if set.contains(parent) {
                return Err(Error::invalid(format!(
                    "directory/file conflict: {parent:?} is a file on one side and a directory on the other"
                )));
            }
            dir = parent;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::repo;

    const L: Labels<'static> = Labels {
        ours: "HEAD",
        theirs: "topic",
    };

    fn blob(store: &Store, text: &str) -> Entry {
        (
            Mode::File,
            store.write(Kind::Blob, text.as_bytes()).unwrap(),
        )
    }

    fn map(store: &Store, files: &[(&str, &str)]) -> FileMap {
        files
            .iter()
            .map(|(p, t)| (p.to_string(), blob(store, t)))
            .collect()
    }

    fn text(store: &Store, entry: &Entry) -> String {
        String::from_utf8(store.read_kind(&entry.1, Kind::Blob).unwrap()).unwrap()
    }

    #[test]
    fn independent_changes_combine() {
        let r = repo("tm-clean");
        let s = &r.store;
        let base = map(s, &[("a", "1\n"), ("b", "1\n"), ("gone", "x\n")]);
        let ours = map(
            s,
            &[("a", "2\n"), ("b", "1\n"), ("gone", "x\n"), ("mine", "m\n")],
        );
        let theirs = map(s, &[("a", "1\n"), ("b", "3\n"), ("new", "n\n")]);
        let out = merge_trees(s, &base, &ours, &theirs, &L).unwrap();
        assert!(out.conflicts.is_empty());
        let names: Vec<&str> = out.merged.keys().map(String::as_str).collect();
        assert_eq!(names, ["a", "b", "mine", "new"]);
        assert_eq!(text(s, &out.merged["a"]), "2\n");
        assert_eq!(text(s, &out.merged["b"]), "3\n");
    }

    #[test]
    fn both_sides_deleting_or_adding_the_same_thing_agree() {
        let r = repo("tm-same");
        let s = &r.store;
        let base = map(s, &[("gone", "x\n")]);
        let ours = map(s, &[("added", "same\n")]);
        let theirs = map(s, &[("added", "same\n")]);
        let out = merge_trees(s, &base, &ours, &theirs, &L).unwrap();
        assert!(out.conflicts.is_empty());
        assert_eq!(out.merged.len(), 1);
    }

    #[test]
    fn content_conflict_carries_markers_and_stages() {
        let r = repo("tm-content");
        let s = &r.store;
        let base = map(s, &[("f", "a\nb\nc\n")]);
        let ours = map(s, &[("f", "a\nO\nc\n")]);
        let theirs = map(s, &[("f", "a\nT\nc\n")]);
        let out = merge_trees(s, &base, &ours, &theirs, &L).unwrap();
        assert!(out.merged.is_empty());
        let c = &out.conflicts[0];
        assert_eq!((c.path.as_str(), c.kind), ("f", ConflictKind::Content));
        assert_eq!(c.stages.base, base.get("f").copied());
        assert_eq!(c.stages.ours, ours.get("f").copied());
        assert_eq!(c.stages.theirs, theirs.get("f").copied());
        let body = String::from_utf8(c.worktree.1.clone()).unwrap();
        assert_eq!(body, "a\n<<<<<<< HEAD\nO\n=======\nT\n>>>>>>> topic\nc\n");
    }

    #[test]
    fn add_add_conflicts_use_an_empty_base() {
        let r = repo("tm-addadd");
        let s = &r.store;
        let out = merge_trees(
            s,
            &FileMap::new(),
            &map(s, &[("f", "one\n")]),
            &map(s, &[("f", "two\n")]),
            &L,
        )
        .unwrap();
        assert_eq!(out.conflicts[0].kind, ConflictKind::AddAdd);
        assert_eq!(out.conflicts[0].stages.base, None);
    }

    #[test]
    fn modify_delete_keeps_the_modified_file() {
        let r = repo("tm-moddel");
        let s = &r.store;
        let base = map(s, &[("f", "a\n")]);
        let ours = map(s, &[("f", "edited\n")]);
        let out = merge_trees(s, &base, &ours, &FileMap::new(), &L).unwrap();
        let c = &out.conflicts[0];
        assert_eq!(c.kind, ConflictKind::ModifyDelete);
        assert_eq!(c.worktree.1, b"edited\n");
        assert_eq!(c.stages.theirs, None);
        // And the mirror image: they edited, we deleted.
        let theirs = map(s, &[("f", "edited\n")]);
        let out = merge_trees(s, &base, &FileMap::new(), &theirs, &L).unwrap();
        assert_eq!(out.conflicts[0].stages.ours, None);
        assert_eq!(out.conflicts[0].worktree.1, b"edited\n");
    }

    #[test]
    fn deleting_an_unchanged_file_is_clean() {
        let r = repo("tm-delclean");
        let s = &r.store;
        let base = map(s, &[("f", "a\n")]);
        let out = merge_trees(s, &base, &base, &FileMap::new(), &L).unwrap();
        assert!(out.merged.is_empty() && out.conflicts.is_empty());
    }

    #[test]
    fn binary_files_conflict_without_markers() {
        let r = repo("tm-binary");
        let s = &r.store;
        let bin = |bytes: &[u8]| (Mode::File, s.write(Kind::Blob, bytes).unwrap());
        let mk = |e: Entry| FileMap::from([("img".to_string(), e)]);
        let out = merge_trees(s, &mk(bin(b"\0a")), &mk(bin(b"\0b")), &mk(bin(b"\0c")), &L).unwrap();
        assert_eq!(out.conflicts[0].kind, ConflictKind::Binary);
        assert_eq!(out.conflicts[0].worktree.1, b"\0b");
    }

    #[test]
    fn mode_changes_merge_when_only_one_side_changes_them() {
        let r = repo("tm-mode");
        let s = &r.store;
        let content = blob(s, "#!/bin/sh\n");
        let exec = (Mode::Exec, content.1);
        let edited = blob(s, "#!/bin/sh\necho hi\n");
        let base = FileMap::from([("run".to_string(), content)]);
        let ours = FileMap::from([("run".to_string(), exec)]);
        let theirs = FileMap::from([("run".to_string(), edited)]);
        let out = merge_trees(s, &base, &ours, &theirs, &L).unwrap();
        assert!(out.conflicts.is_empty());
        let merged = out.merged["run"];
        assert_eq!(merged.0, Mode::Exec);
        assert_eq!(text(s, &merged), "#!/bin/sh\necho hi\n");
    }

    #[test]
    fn directory_file_clash_is_an_error() {
        let r = repo("tm-dirfile");
        let s = &r.store;
        let base = FileMap::new();
        let ours = map(s, &[("x", "file\n")]);
        let theirs = map(s, &[("x/inner", "dir\n")]);
        let err = merge_trees(s, &base, &ours, &theirs, &L).unwrap_err();
        assert!(err.to_string().contains("directory/file conflict"));
    }
}
