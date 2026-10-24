//! Packfiles: many objects in one file, optionally stored as deltas.
//!
//! ```text
//! "VPAK"  version:u32  count:u32          (big-endian)
//! entry * count
//! checksum:32                              (SHA-256 of everything before)
//!
//! entry := type:u8  raw_len:varint  [base_id:32 if type == delta]
//!          comp_len:varint  compressed[comp_len]
//! ```
//!
//! Entry types are 1 blob, 2 tree, 3 commit and 4 delta. For a full object
//! `raw_len` is the body length; for a delta it is the length of the delta
//! program, which `delta::apply` runs against the base object's body. The
//! base is always another object in the same pack. A companion `.idx` file
//! (see `packidx`) records where each entry starts.

use crate::delta::{put_varint, read_varint};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::object::Kind;

pub const MAGIC: &[u8; 4] = b"VPAK";
pub const VERSION: u32 = 1;
/// Magic, version and object count.
pub const HEADER_LEN: usize = 12;
/// Trailing SHA-256.
pub const TRAILER_LEN: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryType {
    Blob,
    Tree,
    Commit,
    Delta,
}

impl EntryType {
    pub fn code(self) -> u8 {
        match self {
            EntryType::Blob => 1,
            EntryType::Tree => 2,
            EntryType::Commit => 3,
            EntryType::Delta => 4,
        }
    }

    pub fn from_code(code: u8) -> Result<EntryType> {
        match code {
            1 => Ok(EntryType::Blob),
            2 => Ok(EntryType::Tree),
            3 => Ok(EntryType::Commit),
            4 => Ok(EntryType::Delta),
            other => Err(Error::corrupt(format!("unknown pack entry type {other}"))),
        }
    }

    pub fn of_kind(kind: Kind) -> EntryType {
        match kind {
            Kind::Blob => EntryType::Blob,
            Kind::Tree => EntryType::Tree,
            Kind::Commit => EntryType::Commit,
        }
    }

    /// The object kind of a full entry; deltas inherit their base's kind.
    pub fn kind(self) -> Option<Kind> {
        match self {
            EntryType::Blob => Some(Kind::Blob),
            EntryType::Tree => Some(Kind::Tree),
            EntryType::Commit => Some(Kind::Commit),
            EntryType::Delta => None,
        }
    }
}

/// Parsed start of an entry (everything before the compressed bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryHeader {
    pub ty: EntryType,
    pub raw_len: u64,
    pub base: Option<Id>,
    pub comp_len: u64,
    /// Bytes the header itself occupies.
    pub header_len: usize,
}

impl EntryHeader {
    /// Total bytes of the entry including its compressed payload.
    pub fn entry_len(&self) -> u64 {
        self.header_len as u64 + self.comp_len
    }
}

/// Longest possible entry header: type, two varints, and a base id.
pub const MAX_HEADER_LEN: usize = 1 + 10 + 32 + 10;

/// Serialise one entry around already-compressed bytes.
pub fn encode_entry(ty: EntryType, raw_len: u64, base: Option<&Id>, compressed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(compressed.len() + MAX_HEADER_LEN);
    out.push(ty.code());
    put_varint(&mut out, raw_len);
    if let Some(b) = base {
        out.extend_from_slice(&b.0);
    }
    put_varint(&mut out, compressed.len() as u64);
    out.extend_from_slice(compressed);
    out
}

/// Parse an entry header from the front of `data`.
pub fn parse_entry_header(data: &[u8]) -> Result<EntryHeader> {
    let code = *data
        .first()
        .ok_or_else(|| Error::corrupt("empty pack entry"))?;
    let ty = EntryType::from_code(code)?;
    let mut pos = 1;
    let raw_len = read_varint(data, &mut pos)?;
    let base = if ty == EntryType::Delta {
        let b = data
            .get(pos..pos + 32)
            .ok_or_else(|| Error::corrupt("truncated delta base id"))?;
        pos += 32;
        Some(Id::from_slice(b)?)
    } else {
        None
    };
    let comp_len = read_varint(data, &mut pos)?;
    Ok(EntryHeader {
        ty,
        raw_len,
        base,
        comp_len,
        header_len: pos,
    })
}
