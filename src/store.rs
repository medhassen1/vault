//! Loose object storage under `<vault>/objects/ab/cdef...`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::compress;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::{self, Kind};
use crate::sha256;

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, id: &Id) -> PathBuf {
        let hex = id.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    pub fn contains(&self, id: &Id) -> bool {
        self.path_for(id).is_file()
    }

    /// Store an object and return its id. Writing an existing object is a no-op.
    pub fn write(&self, kind: Kind, body: &[u8]) -> Result<Id> {
        let framed = object::frame(kind, body);
        let id = Id(sha256::digest(&framed));
        let path = self.path_for(&id);
        if path.is_file() {
            return Ok(id);
        }
        let dir = path.parent().expect("object path has a parent");
        fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            "tmp-{}-{}",
            std::process::id(),
            &id.to_hex()[2..10]
        ));
        let mut f = fs::File::create(&tmp)?;
        f.write_all(&compress::compress(&framed))?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)?;
        Ok(id)
    }

    /// Read an object, verifying that its content hashes to its id.
    pub fn read(&self, id: &Id) -> Result<(Kind, Vec<u8>)> {
        let path = self.path_for(id);
        let stored = fs::read(&path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::not_found(format!("object {}", id.short(12))),
            _ => Error::from(e),
        })?;
        let framed = compress::decompress(&stored)
            .map_err(|e| Error::corrupt(format!("object {}: {e}", id.short(12))))?;
        if sha256::digest(&framed) != id.0 {
            return Err(Error::corrupt(format!(
                "object {} fails its hash check",
                id.short(12)
            )));
        }
        object::unframe(&framed)
    }

    pub fn read_kind(&self, id: &Id, want: Kind) -> Result<Vec<u8>> {
        let (kind, body) = self.read(id)?;
        if kind != want {
            return Err(Error::invalid(format!(
                "object {} is a {}, expected a {}",
                id.short(12),
                kind.name(),
                want.name()
            )));
        }
        Ok(body)
    }

    /// Every stored object id, sorted.
    pub fn all_ids(&self) -> Result<Vec<Id>> {
        let mut ids = Vec::new();
        if !self.root.is_dir() {
            return Ok(ids);
        }
        for dir in fs::read_dir(&self.root)? {
            let dir = dir?;
            let prefix = dir.file_name().to_string_lossy().into_owned();
            if prefix.len() != 2 || !dir.path().is_dir() {
                continue;
            }
            for f in fs::read_dir(dir.path())? {
                let name = f?.file_name().to_string_lossy().into_owned();
                if let Ok(id) = Id::from_hex(&format!("{prefix}{name}")) {
                    ids.push(id);
                }
            }
        }
        ids.sort();
        Ok(ids)
    }

    /// Resolve an abbreviated hex id (at least 4 digits) to a full id.
    pub fn resolve_prefix(&self, prefix: &str) -> Result<Id> {
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::invalid(format!("not a valid id prefix: {prefix}")));
        }
        let prefix = prefix.to_ascii_lowercase();
        let matches: Vec<Id> = self
            .all_ids()?
            .into_iter()
            .filter(|i| i.to_hex().starts_with(&prefix))
            .collect();
        match matches.len() {
            0 => Err(Error::not_found(format!("object {prefix}"))),
            1 => Ok(matches[0]),
            n => Err(Error::invalid(format!(
                "prefix {prefix} is ambiguous ({n} objects)"
            ))),
        }
    }
}

#[cfg(test)]
pub(crate) fn temp_dir(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("vault-ut-{}-{}-{}", std::process::id(), name, n));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_then_read() {
        let s = Store::new(temp_dir("store-rw").join("objects"));
        let id = s.write(Kind::Blob, b"hello world").unwrap();
        assert!(s.contains(&id));
        assert_eq!(s.read(&id).unwrap(), (Kind::Blob, b"hello world".to_vec()));
        assert_eq!(s.write(Kind::Blob, b"hello world").unwrap(), id);
        assert_eq!(s.all_ids().unwrap(), vec![id]);
    }

    #[test]
    fn missing_and_wrong_kind() {
        let s = Store::new(temp_dir("store-missing").join("objects"));
        assert!(matches!(s.read(&Id([1; 32])), Err(Error::NotFound(_))));
        let id = s.write(Kind::Blob, b"x").unwrap();
        assert!(s.read_kind(&id, Kind::Tree).is_err());
        assert!(s.read_kind(&id, Kind::Blob).is_ok());
    }

    #[test]
    fn detects_tampering() {
        let s = Store::new(temp_dir("store-tamper").join("objects"));
        let id = s
            .write(Kind::Blob, b"important data, repeated repeated repeated")
            .unwrap();
        let path = s.path_for(&id);
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0x01;
        fs::write(&path, bytes).unwrap();
        assert!(s.read(&id).unwrap_err().to_string().contains("corrupt"));
    }

    #[test]
    fn prefix_resolution() {
        let s = Store::new(temp_dir("store-prefix").join("objects"));
        let id = s.write(Kind::Blob, b"unique").unwrap();
        assert_eq!(s.resolve_prefix(&id.to_hex()[..8]).unwrap(), id);
        assert!(s.resolve_prefix("abc").is_err());
        assert!(s.resolve_prefix("zzzz").is_err());
        assert!(matches!(s.resolve_prefix("ffff"), Err(Error::NotFound(_))));
    }
}
