//! The staging area, stored as text: one `<mode> <id> <path>` line per file.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::tree::{FileMap, Mode};

/// The three versions of a path that a merge could not reconcile, like
/// stages 1 (base), 2 (ours) and 3 (theirs) of a Git index entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conflict {
    pub base: Option<(Mode, Id)>,
    pub ours: Option<(Mode, Id)>,
    pub theirs: Option<(Mode, Id)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    pub files: FileMap,
    /// Unresolved merge conflicts. A conflicted path is absent from `files`.
    pub conflicts: BTreeMap<String, Conflict>,
}

fn mode_code(m: Mode) -> &'static str {
    m.octal()
}

fn side_code(side: &Option<(Mode, Id)>) -> String {
    match side {
        Some((mode, id)) => format!("{}:{}", mode_code(*mode), id),
        None => "-".to_string(),
    }
}

fn parse_side(text: &str) -> Option<Option<(Mode, Id)>> {
    if text == "-" {
        return Some(None);
    }
    let (mode, id) = text.split_once(':')?;
    Some(Some((Mode::parse(mode).ok()?, Id::from_hex(id).ok()?)))
}

fn parse_conflict(rest: &str) -> Option<(String, Conflict)> {
    let mut parts = rest.splitn(4, ' ');
    let base = parse_side(parts.next()?)?;
    let ours = parse_side(parts.next()?)?;
    let theirs = parse_side(parts.next()?)?;
    let path = parts.next().filter(|p| !p.is_empty())?;
    Some((path.to_string(), Conflict { base, ours, theirs }))
}

impl Index {
    pub fn new() -> Index {
        Index::default()
    }

    pub fn from_files(files: FileMap) -> Index {
        Index {
            files,
            conflicts: BTreeMap::new(),
        }
    }

    pub fn has_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }

    /// Record a conflict for `path`, removing any staged entry for it.
    pub fn set_conflict(&mut self, path: &str, conflict: Conflict) {
        self.files.remove(path);
        self.conflicts.insert(path.to_string(), conflict);
    }

    pub fn load(path: &Path) -> Result<Index> {
        match fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes)
                    .map_err(|_| Error::corrupt("the index is not valid text"))?;
                Index::parse(&text)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::new()),
            Err(e) => Err(Error::io_at(path, e)),
        }
    }

    pub fn parse(text: &str) -> Result<Index> {
        let mut files = FileMap::new();
        let mut conflicts = BTreeMap::new();
        for (n, line) in text.lines().enumerate() {
            if let Some(rest) = line.strip_prefix("U ") {
                let (path, conflict) = parse_conflict(rest)
                    .ok_or_else(|| Error::corrupt(format!("index line {} is malformed", n + 1)))?;
                conflicts.insert(path, conflict);
                continue;
            }
            let mut parts = line.splitn(3, ' ');
            let (mode, id, path) = match (parts.next(), parts.next(), parts.next()) {
                (Some(m), Some(i), Some(p)) if !p.is_empty() => (m, i, p),
                _ => return Err(Error::corrupt(format!("index line {} is malformed", n + 1))),
            };
            files.insert(path.to_string(), (Mode::parse(mode)?, Id::from_hex(id)?));
        }
        Ok(Index { files, conflicts })
    }

    pub fn serialize(&self) -> String {
        let mut s = String::new();
        for (path, (mode, id)) in &self.files {
            s.push_str(&format!("{} {} {}\n", mode_code(*mode), id, path));
        }
        for (path, c) in &self.conflicts {
            s.push_str(&format!(
                "U {} {} {} {}\n",
                side_code(&c.base),
                side_code(&c.ours),
                side_code(&c.theirs),
                path
            ));
        }
        s
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("lock");
        fs::write(&tmp, self.serialize()).map_err(|e| Error::io_at(&tmp, e))?;
        fs::rename(&tmp, path).map_err(|e| Error::io_at(path, e))?;
        Ok(())
    }

    /// Stage `path`; this also resolves a conflict recorded for it.
    pub fn set(&mut self, path: &str, mode: Mode, id: Id) {
        self.conflicts.remove(path);
        self.files.insert(path.to_string(), (mode, id));
    }

    /// Drop `path` from the index, staged or conflicted.
    pub fn remove(&mut self, path: &str) -> bool {
        let conflicted = self.conflicts.remove(path).is_some();
        self.files.remove(path).is_some() || conflicted
    }

    /// Remove `path` and everything below it; returns how many entries went.
    pub fn remove_tree(&mut self, path: &str) -> usize {
        let prefix = format!("{path}/");
        let doomed: Vec<String> = self
            .files
            .keys()
            .filter(|k| *k == path || k.starts_with(&prefix))
            .cloned()
            .collect();
        for k in &doomed {
            self.files.remove(k);
        }
        doomed.len()
    }

    pub fn get(&self, path: &str) -> Option<&(Mode, Id)> {
        self.files.get(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    fn sample() -> Index {
        let mut i = Index::new();
        i.set("a.txt", Mode::File, Id([1; 32]));
        i.set("dir/with space.sh", Mode::Exec, Id([2; 32]));
        i.set("dir/b", Mode::File, Id([3; 32]));
        i
    }

    #[test]
    fn serialize_parse_round_trip() {
        let i = sample();
        assert_eq!(Index::parse(&i.serialize()).unwrap(), i);
    }

    #[test]
    fn save_and_load() {
        let dir = temp_dir("index-save");
        let path = dir.join("index");
        assert!(Index::load(&path).unwrap().files.is_empty());
        sample().save(&path).unwrap();
        assert_eq!(Index::load(&path).unwrap(), sample());
        assert!(!dir.join("index.lock").exists());
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(Index::parse("100644 abcd").is_err());
        assert!(Index::parse("999 00 x").is_err());
        assert!(Index::parse(&format!("100644 {} ", "a".repeat(64))).is_err());
    }

    fn conflicted() -> Index {
        let mut i = sample();
        i.set_conflict(
            "clash me.txt",
            Conflict {
                base: Some((Mode::File, Id([7; 32]))),
                ours: Some((Mode::File, Id([8; 32]))),
                theirs: None,
            },
        );
        i
    }

    #[test]
    fn conflicts_round_trip_and_keep_spaces_in_paths() {
        let i = conflicted();
        assert!(i.has_conflicts());
        let text = i.serialize();
        assert!(text.contains(" clash me.txt\n"));
        assert_eq!(Index::parse(&text).unwrap(), i);
    }

    #[test]
    fn staging_or_removing_a_path_resolves_its_conflict() {
        let mut i = conflicted();
        i.set("clash me.txt", Mode::File, Id([9; 32]));
        assert!(!i.has_conflicts());
        assert!(i.get("clash me.txt").is_some());
        let mut j = conflicted();
        assert!(j.remove("clash me.txt"));
        assert!(!j.has_conflicts());
    }

    #[test]
    fn a_conflict_replaces_the_staged_entry() {
        let mut i = sample();
        i.set_conflict("a.txt", Conflict::default());
        assert!(i.get("a.txt").is_none());
        assert!(i.conflicts.contains_key("a.txt"));
    }

    #[test]
    fn rejects_malformed_conflict_lines() {
        assert!(Index::parse("U - - path").is_err());
        assert!(Index::parse("U zz - - path").is_err());
        assert!(Index::parse(&format!("U - - 100644:{} ", "a".repeat(64))).is_err());
    }

    #[test]
    fn remove_tree_only_removes_that_subtree() {
        let mut i = sample();
        i.set("directory/x", Mode::File, Id([4; 32]));
        assert_eq!(i.remove_tree("dir"), 2);
        assert!(i.get("directory/x").is_some());
        assert!(i.get("a.txt").is_some());
        assert!(i.remove("a.txt"));
        assert!(!i.remove("a.txt"));
    }
}
