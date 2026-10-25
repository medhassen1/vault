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

pub(crate) fn unix_secs(t: SystemTime) -> i64 {
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(_) => 0,
    }
}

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
        let id = object::hash(kind, body);
        if self.path_for(&id).is_file() || self.packs().iter().any(|p| p.contains(&id)) {
            return Ok(id);
        }
        self.write_loose(kind, body)
    }

    /// Store an object as a loose file even if a pack already holds it.
    /// Maintenance uses this to keep objects alive while packs are removed.
    pub fn write_loose(&self, kind: Kind, body: &[u8]) -> Result<Id> {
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

    /// Delete a loose object file (and its fan-out directory if that empties
    /// it). Returns whether a file was removed.
    pub fn remove_loose(&self, id: &Id) -> Result<bool> {
        let path = self.path_for(id);
        match fs::remove_file(&path) {
            Ok(()) => {
                if let Some(dir) = path.parent() {
                    let _ = fs::remove_dir(dir); // fails harmlessly if not empty
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Delete a pack: its index first (so readers stop seeing it), then the
    /// data file. A missing file is not an error.
    pub fn remove_pack(&self, name: &str) -> Result<()> {
        let dir = self.pack_dir();
        for ext in ["idx", "pack"] {
            match fs::remove_file(dir.join(format!("{name}.{ext}"))) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.invalidate_packs();
        Ok(())
    }

    /// Modification time of a loose object, in Unix seconds.
    pub fn loose_mtime(&self, id: &Id) -> Result<i64> {
        let meta = fs::metadata(self.path_for(id)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::not_found(format!("object {}", id.short(12))),
            _ => Error::from(e),
        })?;
        Ok(unix_secs(meta.modified()?))
    }

    /// On-disk size of a loose object file in bytes.
    pub fn loose_size(&self, id: &Id) -> Result<u64> {
        Ok(fs::metadata(self.path_for(id))?.len())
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

    fn pack_objects(store: &Store, items: &[(Kind, &[u8])]) -> Vec<Id> {
        use crate::packwrite::{write_pack, Packable, WriteOptions};
        let objs: Vec<Packable> = items
            .iter()
            .map(|(k, b)| Packable {
                id: object::hash(*k, b),
                kind: *k,
                body: b.to_vec(),
                hint: String::new(),
            })
            .collect();
        let ids = objs.iter().map(|o| o.id).collect();
        write_pack(&store.pack_dir(), objs, &WriteOptions::default()).unwrap();
        store.invalidate_packs();
        ids
    }

    #[test]
    fn packed_objects_are_readable_and_listed() {
        let s = Store::new(temp_dir("store-packed").join("objects"));
        let loose = s.write(Kind::Blob, b"loose one").unwrap();
        let ids = pack_objects(
            &s,
            &[(Kind::Blob, b"packed one"), (Kind::Tree, b"packed tree")],
        );
        assert!(s.contains(&ids[0]) && !s.contains_loose(&ids[0]));
        assert_eq!(
            s.read(&ids[0]).unwrap(),
            (Kind::Blob, b"packed one".to_vec())
        );
        assert_eq!(s.read(&ids[1]).unwrap().0, Kind::Tree);
        let mut want = vec![loose, ids[0], ids[1]];
        want.sort();
        assert_eq!(s.all_ids().unwrap(), want);
        assert_eq!(s.loose_ids().unwrap(), vec![loose]);
        assert_eq!(s.packed_ids().len(), 2);
    }

    #[test]
    fn writing_an_object_that_is_already_packed_creates_no_loose_file() {
        let s = Store::new(temp_dir("store-nodup").join("objects"));
        let ids = pack_objects(&s, &[(Kind::Blob, b"already packed")]);
        let again = s.write(Kind::Blob, b"already packed").unwrap();
        assert_eq!(again, ids[0]);
        assert!(s.loose_ids().unwrap().is_empty());
    }

    #[test]
    fn prefix_resolution_sees_packed_objects() {
        let s = Store::new(temp_dir("store-packprefix").join("objects"));
        let ids = pack_objects(&s, &[(Kind::Blob, b"find me by prefix")]);
        assert_eq!(s.resolve_prefix(&ids[0].to_hex()[..10]).unwrap(), ids[0]);
    }

    #[test]
    fn loose_copy_wins_when_both_exist() {
        let s = Store::new(temp_dir("store-both").join("objects"));
        let ids = pack_objects(&s, &[(Kind::Blob, b"in both places")]);
        // Force a loose duplicate by writing past the pack check.
        let framed = object::frame(Kind::Blob, b"in both places");
        let path = s.path_for(&ids[0]);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, compress::compress(&framed)).unwrap();
        assert_eq!(s.all_ids().unwrap(), vec![ids[0]]);
        assert_eq!(s.read(&ids[0]).unwrap().1, b"in both places");
    }

    #[test]
    fn a_tampered_packed_object_is_reported_corrupt() {
        let s = Store::new(temp_dir("store-packtamper").join("objects"));
        let ids = pack_objects(&s, &[(Kind::Blob, b"x".repeat(500).as_slice())]);
        let pack = s.packs().remove(0);
        let path = pack.pack_path().to_path_buf();
        drop(pack);
        let mut bytes = fs::read(&path).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        fs::write(&path, bytes).unwrap();
        s.invalidate_packs();
        // Either the pack no longer opens (not found) or the read reports corruption.
        assert!(s.read(&ids[0]).is_err());
    }

    #[test]
    fn packs_added_later_are_noticed_without_an_explicit_refresh() {
        let s = Store::new(temp_dir("store-late-pack").join("objects"));
        assert!(s.packs().is_empty());
        let ids = pack_objects(&s, &[(Kind::Blob, b"first pack")]);
        s.invalidate_packs();
        assert_eq!(s.packs().len(), 1);
        // A second pack appears behind the cache's back (another process).
        use crate::packwrite::{write_pack, Packable, WriteOptions};
        let body = b"second pack, written without telling the store".to_vec();
        let second = Packable {
            id: object::hash(Kind::Blob, &body),
            kind: Kind::Blob,
            body,
            hint: String::new(),
        };
        let second_id = second.id;
        write_pack(&s.pack_dir(), vec![second], &WriteOptions::default()).unwrap();
        assert_eq!(s.packs().len(), 2);
        assert!(s.contains(&second_id) && s.contains(&ids[0]));
        // And a pack removed behind its back disappears again.
        let name = s.packs()[0].name().to_string();
        for ext in ["idx", "pack"] {
            fs::remove_file(s.pack_dir().join(format!("{name}.{ext}"))).unwrap();
        }
        assert_eq!(s.packs().len(), 1);
    }

    #[test]
    fn an_index_without_a_readable_pack_is_skipped_not_fatal() {
        let s = Store::new(temp_dir("store-bad-pack").join("objects"));
        let ids = pack_objects(&s, &[(Kind::Blob, b"good pack content")]);
        fs::write(s.pack_dir().join("pack-garbage.idx"), b"not an index").unwrap();
        s.invalidate_packs();
        assert_eq!(s.packs().len(), 1);
        assert!(s.contains(&ids[0]));
    }

    #[test]
    fn loose_objects_written_in_the_old_format_still_read() {
        let s = Store::new(temp_dir("store-v1").join("objects"));
        let body = b"written by an older vault, compressed with format 1\n".repeat(20);
        let framed = object::frame(Kind::Blob, &body);
        let id = Id(sha256::digest(&framed));
        let path = s.path_for(&id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let old = compress::compress_v1(&framed);
        assert_ne!(&old[..3], &[0x80, 0x00, 0x02]);
        fs::write(&path, old).unwrap();
        assert_eq!(s.read(&id).unwrap(), (Kind::Blob, body.clone()));
        // Packing it re-encodes the object without changing its id.
        let packed = pack_objects(&s, &[(Kind::Blob, body.as_slice())]);
        assert_eq!(packed[0], id);
        s.remove_loose(&id).unwrap();
        assert_eq!(s.read(&id).unwrap().1, body);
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
