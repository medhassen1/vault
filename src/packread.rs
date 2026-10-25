//! Reading objects back out of a pack.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

use crate::compress;
use crate::delta;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;
use crate::pack::{self, EntryHeader, EntryType, HEADER_LEN, MAX_HEADER_LEN, TRAILER_LEN};
use crate::packidx::PackIndex;

/// Longest delta chain a reader will follow before assuming corruption.
pub const MAX_READ_DEPTH: usize = 200;

/// Shape of a pack, from `Pack::stats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PackStats {
    pub full: usize,
    pub deltas: usize,
    pub max_depth: usize,
}

/// One line of `verify-pack -v` output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackLine {
    pub id: Id,
    pub kind: Kind,
    /// Size of the reconstructed object body.
    pub size: u64,
    /// Bytes this entry occupies in the pack, header included.
    pub stored: u64,
    pub offset: u64,
    pub depth: usize,
    pub base: Option<Id>,
}

/// An open pack: its index in memory and its data file on disk.
#[derive(Debug)]
pub struct Pack {
    name: String,
    pack_path: PathBuf,
    file: File,
    len: u64,
    index: PackIndex,
}

impl Pack {
    /// Open the pack whose index is at `idx_path` (the `.pack` file sits next to it).
    pub fn open(idx_path: &Path) -> Result<Pack> {
        let index = PackIndex::decode(&std::fs::read(idx_path)?)?;
        let pack_path = idx_path.with_extension("pack");
        let file = File::open(&pack_path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::corrupt(format!(
                "pack index {} has no pack file",
                idx_path.display()
            )),
            _ => Error::from(e),
        })?;
        let len = file.metadata()?.len();
        if len < (HEADER_LEN + TRAILER_LEN) as u64 {
            return Err(Error::corrupt(format!(
                "{} is too short to be a pack",
                pack_path.display()
            )));
        }
        let mut header = [0u8; HEADER_LEN];
        file.read_exact_at(&mut header, 0)?;
        if &header[..4] != pack::MAGIC {
            return Err(Error::corrupt(format!(
                "{} has the wrong magic",
                pack_path.display()
            )));
        }
        let version = u32::from_be_bytes(header[4..8].try_into().unwrap());
        if version != pack::VERSION {
            return Err(Error::corrupt(format!(
                "unsupported pack version {version}"
            )));
        }
        let count = u32::from_be_bytes(header[8..12].try_into().unwrap()) as usize;
        if count != index.len() {
            return Err(Error::corrupt(format!(
                "{} holds {count} objects but its index lists {}",
                pack_path.display(),
                index.len()
            )));
        }
        let mut trailer = [0u8; TRAILER_LEN];
        file.read_exact_at(&mut trailer, len - TRAILER_LEN as u64)?;
        if &trailer != index.pack_checksum() {
            return Err(Error::corrupt(format!(
                "{} does not match its index",
                pack_path.display()
            )));
        }
        let name = idx_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Pack {
            name,
            pack_path,
            file,
            len,
            index,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn pack_path(&self) -> &Path {
        &self.pack_path
    }

    pub fn idx_path(&self) -> PathBuf {
        self.pack_path.with_extension("idx")
    }

    pub fn index(&self) -> &PackIndex {
        &self.index
    }

    /// Modification time of the pack file, in Unix seconds.
    pub fn mtime(&self) -> Result<i64> {
        Ok(crate::store::unix_secs(
            std::fs::metadata(&self.pack_path)?.modified()?,
        ))
    }

    pub fn len_bytes(&self) -> u64 {
        self.len
    }

    pub fn contains(&self, id: &Id) -> bool {
        self.index.contains(id)
    }

    /// Read the header of the entry starting at `offset`.
    fn header_at(&self, offset: u64) -> Result<EntryHeader> {
        let data_end = self.len - TRAILER_LEN as u64;
        if offset < HEADER_LEN as u64 || offset >= data_end {
            return Err(Error::corrupt(format!(
                "pack entry offset {offset} is outside the data area"
            )));
        }
        let want = MAX_HEADER_LEN.min((data_end - offset) as usize);
        let mut buf = vec![0u8; want];
        self.file.read_exact_at(&mut buf, offset)?;
        let h = pack::parse_entry_header(&buf)?;
        if offset + h.entry_len() > data_end {
            return Err(Error::corrupt("pack entry runs past the end of the data"));
        }
        Ok(h)
    }

    /// The raw bytes of the entry at `offset`, header included.
    pub fn entry_bytes(&self, offset: u64) -> Result<Vec<u8>> {
        let h = self.header_at(offset)?;
        let mut buf = vec![0u8; h.entry_len() as usize];
        self.file.read_exact_at(&mut buf, offset)?;
        Ok(buf)
    }

    /// Decompress the payload of the entry at `offset`.
    fn payload_at(&self, offset: u64) -> Result<(EntryHeader, Vec<u8>)> {
        let h = self.header_at(offset)?;
        let mut comp = vec![0u8; h.comp_len as usize];
        self.file
            .read_exact_at(&mut comp, offset + h.header_len as u64)?;
        let raw = compress::decompress(&comp)?;
        if raw.len() as u64 != h.raw_len {
            return Err(Error::corrupt(format!(
                "pack entry at {offset} inflates to {} bytes, header says {}",
                raw.len(),
                h.raw_len
            )));
        }
        Ok((h, raw))
    }

    /// Describe every entry, in offset order.
    pub fn describe(&self) -> Result<Vec<PackLine>> {
        let mut lines = Vec::with_capacity(self.index.len());
        for slot in self.index.slots() {
            let h = self.header_at(slot.offset)?;
            let (kind, body) = self
                .read(&slot.id)?
                .ok_or_else(|| Error::corrupt("indexed object vanished"))?;
            lines.push(PackLine {
                id: slot.id,
                kind,
                size: body.len() as u64,
                stored: h.entry_len(),
                offset: slot.offset,
                depth: self.depth(&slot.id)?.unwrap_or(0),
                base: h.base,
            });
        }
        lines.sort_by_key(|l| l.offset);
        Ok(lines)
    }

    /// Counts of full and delta entries, and the longest delta chain, found
    /// by reading entry headers only (nothing is inflated).
    pub fn stats(&self) -> Result<PackStats> {
        let mut stats = PackStats::default();
        for slot in self.index.slots() {
            match self.depth(&slot.id)? {
                Some(0) => stats.full += 1,
                Some(d) => {
                    stats.deltas += 1;
                    stats.max_depth = stats.max_depth.max(d);
                }
                None => {}
            }
        }
        Ok(stats)
    }

    /// Check the whole pack against its index: the trailing checksum, each
    /// entry's CRC, and that every entry parses and inflates. Returns the
    /// problems found (empty when the pack is sound).
    pub fn verify(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        let mut all = vec![0u8; (self.len - TRAILER_LEN as u64) as usize];
        self.file.read_exact_at(&mut all, 0)?;
        if crate::sha256::digest(&all) != *self.index.pack_checksum() {
            problems.push(format!("{}: pack checksum mismatch", self.name));
        }
        for slot in self.index.slots() {
            match self.entry_bytes(slot.offset) {
                Err(e) => problems.push(format!("{}: {}: {e}", self.name, slot.id.short(12))),
                Ok(bytes) => {
                    if crate::crc32::crc32(&bytes) != slot.crc {
                        problems.push(format!(
                            "{}: {}: entry CRC mismatch",
                            self.name,
                            slot.id.short(12)
                        ));
                    } else if let Err(e) = self.payload_at(slot.offset) {
                        problems.push(format!("{}: {}: {e}", self.name, slot.id.short(12)));
                    }
                }
            }
        }
        Ok(problems)
    }

    /// Number of deltas between `id` and a full object (0 for a full object).
    pub fn depth(&self, id: &Id) -> Result<Option<usize>> {
        let Some(mut at) = self.index.find(id) else {
            return Ok(None);
        };
        let mut depth = 0;
        loop {
            let h = self.header_at(self.index.slot(at).offset)?;
            match h.base {
                None => return Ok(Some(depth)),
                Some(base) => {
                    depth += 1;
                    if depth > MAX_READ_DEPTH {
                        return Err(Error::corrupt("delta chain is too deep"));
                    }
                    at = self.index.find(&base).ok_or_else(|| {
                        Error::corrupt(format!("delta base {} is missing", base.short(12)))
                    })?;
                }
            }
        }
    }

    /// Reconstruct the object `id`, following any delta chain. Returns
    /// `Ok(None)` if the pack does not hold it.
    pub fn read(&self, id: &Id) -> Result<Option<(Kind, Vec<u8>)>> {
        let Some(at) = self.index.find(id) else {
            return Ok(None);
        };
        // Walk down to a full object, remembering the deltas on the way.
        let mut deltas: Vec<Vec<u8>> = Vec::new();
        let mut offset = self.index.slot(at).offset;
        let (kind, mut body) = loop {
            let (h, payload) = self.payload_at(offset)?;
            match h.ty.kind() {
                Some(kind) => break (kind, payload),
                None => {
                    if deltas.len() >= MAX_READ_DEPTH {
                        return Err(Error::corrupt(format!(
                            "delta chain for {} is deeper than {MAX_READ_DEPTH}",
                            id.short(12)
                        )));
                    }
                    deltas.push(payload);
                    let base = h.base.expect("delta entries carry a base");
                    let slot = self.index.find(&base).ok_or_else(|| {
                        Error::corrupt(format!(
                            "delta base {} is missing from {}",
                            base.short(12),
                            self.name
                        ))
                    })?;
                    offset = self.index.slot(slot).offset;
                }
            }
        };
        for d in deltas.iter().rev() {
            body = delta::apply(&body, d)?;
        }
        debug_assert!(matches!(
            EntryType::of_kind(kind),
            EntryType::Blob | EntryType::Tree | EntryType::Commit
        ));
        Ok(Some((kind, body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object;
    use crate::packwrite::{write_pack, Packable, WriteOptions};
    use crate::store::temp_dir;
    use std::fs;

    fn make(name: &str, n: usize) -> (PathBuf, Vec<Packable>) {
        let dir = temp_dir(name);
        let objs: Vec<Packable> = (0..n)
            .map(|i| {
                let body = format!("object {i}\n{}", "payload line\n".repeat(30 + i)).into_bytes();
                Packable {
                    id: object::hash(Kind::Blob, &body),
                    kind: Kind::Blob,
                    body,
                    hint: "f".into(),
                }
            })
            .collect();
        let info = write_pack(&dir, objs.clone(), &WriteOptions::default())
            .unwrap()
            .unwrap();
        (info.idx_path, objs)
    }

    #[test]
    fn a_fresh_pack_verifies_clean() {
        let (idx, _) = make("pr-clean", 20);
        let pack = Pack::open(&idx).unwrap();
        assert!(pack.verify().unwrap().is_empty());
        assert_eq!(pack.index().len(), 20);
        assert!(pack.len_bytes() > 100);
        assert_eq!(pack.idx_path(), idx);
    }

    #[test]
    fn flipping_any_data_byte_is_noticed() {
        let (idx, objs) = make("pr-flip", 6);
        let pack_path = idx.with_extension("pack");
        let original = fs::read(&pack_path).unwrap();
        for at in (0..original.len() - TRAILER_LEN).step_by(17) {
            let mut bytes = original.clone();
            bytes[at] ^= 0x40;
            fs::write(&pack_path, &bytes).unwrap();
            let outcome = Pack::open(&idx).and_then(|p| {
                let mut problems = p.verify()?;
                for o in &objs {
                    match p.read(&o.id) {
                        Ok(Some((_, body))) if body == o.body => {}
                        _ => problems.push("read failed".into()),
                    }
                }
                Ok(problems)
            });
            match outcome {
                Err(_) => {}
                Ok(problems) => assert!(!problems.is_empty(), "flip at {at} unnoticed"),
            }
        }
    }

    #[test]
    fn truncated_and_mismatched_packs_do_not_open() {
        let (idx, _) = make("pr-trunc", 4);
        let pack_path = idx.with_extension("pack");
        let original = fs::read(&pack_path).unwrap();
        for cut in [0, 5, 11, 40, original.len() - 1] {
            fs::write(&pack_path, &original[..cut]).unwrap();
            assert!(Pack::open(&idx).is_err(), "cut {cut}");
        }
        fs::remove_file(&pack_path).unwrap();
        let err = Pack::open(&idx).unwrap_err();
        assert!(err.to_string().contains("no pack file"));
    }

    #[test]
    fn index_of_a_different_pack_is_rejected() {
        let (idx_a, _) = make("pr-mix-a", 3);
        let (idx_b, _) = make("pr-mix-b", 5);
        fs::copy(idx_b.with_extension("pack"), idx_a.with_extension("pack")).unwrap();
        assert!(Pack::open(&idx_a).is_err());
    }

    /// Hand-assemble a pack from raw entries so tests can build malformed ones.
    fn assemble(name: &str, entries: Vec<(Id, Vec<u8>)>) -> PathBuf {
        use crate::packidx::{PackIndex, Slot};
        let dir = temp_dir(name);
        let mut file = Vec::new();
        file.extend_from_slice(pack::MAGIC);
        file.extend_from_slice(&pack::VERSION.to_be_bytes());
        file.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        let mut slots = Vec::new();
        for (id, bytes) in &entries {
            slots.push(Slot {
                id: *id,
                crc: crate::crc32::crc32(bytes),
                offset: file.len() as u64,
            });
            file.extend_from_slice(bytes);
        }
        let sum = crate::sha256::digest(&file);
        file.extend_from_slice(&sum);
        let idx = dir.join("pack-test.idx");
        fs::write(dir.join("pack-test.pack"), &file).unwrap();
        fs::write(&idx, PackIndex::build(slots, sum).unwrap().encode()).unwrap();
        idx
    }

    #[test]
    fn a_delta_whose_base_is_missing_fails_cleanly() {
        let d = crate::delta::create(b"some base text that is long enough", b"target");
        let comp = compress::compress(&d);
        let entry = pack::encode_entry(EntryType::Delta, d.len() as u64, Some(&Id([9; 32])), &comp);
        let id = Id([1; 32]);
        let idx = assemble("pr-nobase", vec![(id, entry)]);
        let pack = Pack::open(&idx).unwrap();
        let err = pack.read(&id).unwrap_err();
        assert!(err.to_string().contains("missing"), "{err}");
        assert!(pack.depth(&id).is_err());
    }

    #[test]
    fn a_delta_cycle_is_cut_off_by_the_depth_limit() {
        let (a, b) = (Id([1; 32]), Id([2; 32]));
        let d = crate::delta::create(b"x", b"x");
        let comp = compress::compress(&d);
        let ea = pack::encode_entry(EntryType::Delta, d.len() as u64, Some(&b), &comp);
        let eb = pack::encode_entry(EntryType::Delta, d.len() as u64, Some(&a), &comp);
        let idx = assemble("pr-cycle", vec![(a, ea), (b, eb)]);
        let pack = Pack::open(&idx).unwrap();
        assert!(pack.read(&a).unwrap_err().to_string().contains("deeper"));
        assert!(pack.depth(&b).unwrap_err().to_string().contains("too deep"));
    }

    #[test]
    fn lying_length_headers_are_rejected() {
        let comp = compress::compress(b"hello");
        let id = Id([3; 32]);
        let liar = pack::encode_entry(EntryType::Blob, 99, None, &comp);
        let idx = assemble("pr-liar", vec![(id, liar)]);
        let pack = Pack::open(&idx).unwrap();
        assert!(pack.read(&id).is_err());
        assert!(!pack.verify().unwrap().is_empty());
    }
}
