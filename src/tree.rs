//! Directory snapshots.
//!
//! A tree body is a sequence of `<octal mode> <name>\0<32 raw id bytes>`
//! entries sorted by name (plain byte order).

use std::collections::BTreeMap;

use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::store::Store;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mode {
    File,
    Exec,
    Dir,
}

impl Mode {
    pub fn octal(self) -> &'static str {
        match self {
            Mode::File => "100644",
            Mode::Exec => "100755",
            Mode::Dir => "40000",
        }
    }

    pub fn parse(s: &str) -> Result<Mode> {
        match s {
            "100644" => Ok(Mode::File),
            "100755" => Ok(Mode::Exec),
            "40000" => Ok(Mode::Dir),
            other => Err(Error::corrupt(format!("unsupported mode {other}"))),
        }
    }

    pub fn kind(self) -> Kind {
        if self == Mode::Dir {
            Kind::Tree
        } else {
            Kind::Blob
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub mode: Mode,
    pub name: String,
    pub id: Id,
}

/// A flat map of repository-relative file path to (mode, blob id).
pub type FileMap = BTreeMap<String, (Mode, Id)>;

pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = Vec::new();
    for e in sorted {
        out.extend_from_slice(e.mode.octal().as_bytes());
        out.push(b' ');
        out.extend_from_slice(e.name.as_bytes());
        out.push(0);
        out.extend_from_slice(&e.id.0);
    }
    out
}

pub fn decode(body: &[u8]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let space = body[pos..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| Error::corrupt("tree entry has no mode"))?
            + pos;
        let nul = body[space..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| Error::corrupt("tree entry has no name terminator"))?
            + space;
        if nul + 33 > body.len() {
            return Err(Error::corrupt("tree entry is truncated"));
        }
        let mode = Mode::parse(
            std::str::from_utf8(&body[pos..space]).map_err(|_| Error::corrupt("mode not utf-8"))?,
        )?;
        let name = String::from_utf8(body[space + 1..nul].to_vec())
            .map_err(|_| Error::corrupt("entry name not utf-8"))?;
        if name.is_empty() || name.contains('/') {
            return Err(Error::corrupt(format!("invalid entry name {name:?}")));
        }
        let id = Id::from_slice(&body[nul + 1..nul + 33])?;
        entries.push(Entry { mode, name, id });
        pos = nul + 33;
    }
    Ok(entries)
}

pub fn read(store: &Store, id: &Id) -> Result<Vec<Entry>> {
    decode(&store.read_kind(id, Kind::Tree)?)
}

/// Write nested trees for a flat file map and return the root tree id.
pub fn build(store: &Store, files: &FileMap) -> Result<Id> {
    let mut direct: Vec<Entry> = Vec::new();
    let mut subdirs: BTreeMap<&str, FileMap> = BTreeMap::new();
    for (path, &(mode, id)) in files {
        match path.split_once('/') {
            None => direct.push(Entry {
                mode,
                name: path.clone(),
                id,
            }),
            Some((dir, rest)) => {
                subdirs
                    .entry(dir)
                    .or_default()
                    .insert(rest.to_string(), (mode, id));
            }
        }
    }
    for (dir, sub) in subdirs {
        let id = build(store, &sub)?;
        direct.push(Entry {
            mode: Mode::Dir,
            name: dir.to_string(),
            id,
        });
    }
    store.write(Kind::Tree, &encode(&direct))
}

/// Flatten a tree into a file map (directories are expanded away).
pub fn flatten(store: &Store, id: &Id) -> Result<FileMap> {
    let mut map = FileMap::new();
    flatten_into(store, id, "", &mut map)?;
    Ok(map)
}

fn flatten_into(store: &Store, id: &Id, prefix: &str, map: &mut FileMap) -> Result<()> {
    for e in read(store, id)? {
        let path = format!("{prefix}{}", e.name);
        if e.mode == Mode::Dir {
            flatten_into(store, &e.id, &format!("{path}/"), map)?;
        } else {
            map.insert(path, (e.mode, e.id));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;

    fn entry(mode: Mode, name: &str, n: u8) -> Entry {
        Entry {
            mode,
            name: name.into(),
            id: Id([n; 32]),
        }
    }

    #[test]
    fn encode_sorts_and_round_trips() {
        let entries = vec![
            entry(Mode::File, "b", 2),
            entry(Mode::Dir, "a", 1),
            entry(Mode::Exec, "c", 3),
        ];
        let decoded = decode(&encode(&entries)).unwrap();
        let names: Vec<&str> = decoded.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert_eq!(decoded[0].mode, Mode::Dir);
        assert_eq!(decoded[2].mode, Mode::Exec);
    }

    #[test]
    fn decode_rejects_damage() {
        let good = encode(&[entry(Mode::File, "f", 1)]);
        assert!(decode(&good[..good.len() - 1]).is_err());
        assert!(decode(b"100644 f").is_err());
        assert!(decode(b"777 f\0").is_err());
        let mut slash = encode(&[entry(Mode::File, "a", 1)]);
        slash[7] = b'/';
        assert!(decode(&slash).is_err());
    }

    #[test]
    fn build_and_flatten_nested_paths() {
        let store = Store::new(temp_dir("tree-nested").join("objects"));
        let a = store.write(Kind::Blob, b"a").unwrap();
        let b = store.write(Kind::Blob, b"b").unwrap();
        let c = store.write(Kind::Blob, b"c").unwrap();
        let mut files = FileMap::new();
        files.insert("top.txt".into(), (Mode::File, a));
        files.insert("src/main.rs".into(), (Mode::File, b));
        files.insert("src/deep/x.sh".into(), (Mode::Exec, c));
        let root = build(&store, &files).unwrap();
        assert_eq!(flatten(&store, &root).unwrap(), files);
        let top: Vec<String> = read(&store, &root)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(top, ["src", "top.txt"]);
    }

    #[test]
    fn identical_content_gives_identical_trees() {
        let store = Store::new(temp_dir("tree-same").join("objects"));
        let a = store.write(Kind::Blob, b"a").unwrap();
        let mut f1 = FileMap::new();
        f1.insert("x/y".into(), (Mode::File, a));
        f1.insert("z".into(), (Mode::File, a));
        let mut f2 = FileMap::new();
        f2.insert("z".into(), (Mode::File, a));
        f2.insert("x/y".into(), (Mode::File, a));
        assert_eq!(build(&store, &f1).unwrap(), build(&store, &f2).unwrap());
        assert_eq!(
            flatten(&store, &build(&store, &FileMap::new()).unwrap())
                .unwrap()
                .len(),
            0
        );
    }
}
