//! The staging area, stored as text: one `<mode> <id> <path>` line per file.

use std::fs;
use std::path::Path;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::tree::{FileMap, Mode};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Index {
    pub files: FileMap,
}

fn mode_code(m: Mode) -> &'static str {
    m.octal()
}

impl Index {
    pub fn new() -> Index {
        Index::default()
    }

    pub fn from_files(files: FileMap) -> Index {
        Index { files }
    }

    pub fn load(path: &Path) -> Result<Index> {
        match fs::read_to_string(path) {
            Ok(text) => Index::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Index::new()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn parse(text: &str) -> Result<Index> {
        let mut files = FileMap::new();
        for (n, line) in text.lines().enumerate() {
            let mut parts = line.splitn(3, ' ');
            let (mode, id, path) = match (parts.next(), parts.next(), parts.next()) {
                (Some(m), Some(i), Some(p)) if !p.is_empty() => (m, i, p),
                _ => return Err(Error::corrupt(format!("index line {} is malformed", n + 1))),
            };
            files.insert(path.to_string(), (Mode::parse(mode)?, Id::from_hex(id)?));
        }
        Ok(Index { files })
    }

    pub fn serialize(&self) -> String {
        let mut s = String::new();
        for (path, (mode, id)) in &self.files {
            s.push_str(&format!("{} {} {}\n", mode_code(*mode), id, path));
        }
        s
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("lock");
        fs::write(&tmp, self.serialize())?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn set(&mut self, path: &str, mode: Mode, id: Id) {
        self.files.insert(path.to_string(), (mode, id));
    }

    pub fn remove(&mut self, path: &str) -> bool {
        self.files.remove(path).is_some()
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
