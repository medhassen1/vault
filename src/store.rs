//! Loose object storage under `<vault>/objects/ab/cdef...`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::compress;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::{self, Kind};
use crate::packread::Pack;
use crate::sha256;

/// Subdirectory of the object store that holds packs.
pub const PACK_DIR: &str = "pack";

/// The packs currently open, refreshed when the pack directory changes.
#[derive(Debug, Default)]
struct PackCache {
    stamp: Option<(SystemTime, usize)>,
    packs: Vec<Arc<Pack>>,
}

#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    packs: Arc<Mutex<PackCache>>,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store {
            root: root.into(),
            packs: Arc::new(Mutex::new(PackCache::default())),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn pack_dir(&self) -> PathBuf {
        self.root.join(PACK_DIR)
    }

    /// Forget which packs are open; the next lookup rescans the directory.
    /// Call after adding or removing pack files.
    pub fn invalidate_packs(&self) {
        let mut cache = self.packs.lock().expect("pack cache lock");
        cache.stamp = None;
        cache.packs.clear();
    }

    /// The packs in this store, opened on demand. A pack whose index is
    /// unreadable is skipped here; `fsck` reports it.
    pub fn packs(&self) -> Vec<Arc<Pack>> {
        let dir = self.pack_dir();
        let mut idx_files: Vec<PathBuf> = match fs::read_dir(&dir) {
            Ok(rd) => rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| {
                    p.extension().is_some_and(|x| x == "idx")
                        && p.file_name()
                            .is_some_and(|n| n.to_string_lossy().starts_with("pack-"))
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        idx_files.sort();
        let mtime = fs::metadata(&dir)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let stamp = (mtime, idx_files.len());
        let mut cache = self.packs.lock().expect("pack cache lock");
        if cache.stamp != Some(stamp) {
            cache.packs = idx_files
                .iter()
                .filter_map(|p| Pack::open(p).ok().map(Arc::new))
                .collect();
            cache.stamp = Some(stamp);
        }
        cache.packs.clone()
    }

    fn path_for(&self, id: &Id) -> PathBuf {
        let hex = id.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// True if the object exists as a loose file.
    pub fn contains_loose(&self, id: &Id) -> bool {
        self.path_for(id).is_file()
    }

    /// True if the object exists, loose or inside a pack.
    pub fn contains(&self, id: &Id) -> bool {
        self.contains_loose(id) || self.packs().iter().any(|p| p.contains(id))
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

    /// Read an object, verifying that its content hashes to its id. Loose
    /// files are tried first, then packs.
    pub fn read(&self, id: &Id) -> Result<(Kind, Vec<u8>)> {
        let path = self.path_for(id);
        match fs::read(&path) {
            Ok(stored) => {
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
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.read_packed(id),
            Err(e) => Err(Error::from(e)),
        }
    }

    /// Read an object from the packs only, verifying its hash.
    pub fn read_packed(&self, id: &Id) -> Result<(Kind, Vec<u8>)> {
        for pack in self.packs() {
            if let Some((kind, body)) = pack.read(id)? {
                if object::hash(kind, &body) != *id {
                    return Err(Error::corrupt(format!(
                        "object {} in {} fails its hash check",
                        id.short(12),
                        pack.name()
                    )));
                }
                return Ok((kind, body));
            }
        }
        Err(Error::not_found(format!("object {}", id.short(12))))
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

    /// Ids of loose objects, sorted.
    pub fn loose_ids(&self) -> Result<Vec<Id>> {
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

    /// Ids held by packs, sorted and de-duplicated.
    pub fn packed_ids(&self) -> Vec<Id> {
        let mut ids: Vec<Id> = self
            .packs()
            .iter()
            .flat_map(|p| p.index().ids().to_vec())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Every stored object id, loose or packed, sorted.
    pub fn all_ids(&self) -> Result<Vec<Id>> {
        let mut ids = self.loose_ids()?;
        ids.extend(self.packed_ids());
        ids.sort();
        ids.dedup();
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
