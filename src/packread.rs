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
