//! Pack index: maps object ids to offsets inside a pack.
//!
//! ```text
//! "VIDX"  version:u32  fanout[256]:u32
//! ids[n]:32  crc32[n]:u32  offset[n]:u64
//! pack_checksum:32  index_checksum:32
//! ```
//!
//! All integers are big-endian. `fanout[b]` is the number of ids whose first
//! byte is at most `b`, so a lookup binary-searches only the ids sharing a
//! first byte. `index_checksum` is the SHA-256 of everything before it.

use crate::error::{Error, Result};
use crate::id::Id;
use crate::sha256;

pub const MAGIC: &[u8; 4] = b"VIDX";
pub const VERSION: u32 = 1;

/// One object's slot in a pack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub id: Id,
    pub crc: u32,
    pub offset: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackIndex {
    fanout: [u32; 256],
    ids: Vec<Id>,
    crcs: Vec<u32>,
    offsets: Vec<u64>,
    pack_checksum: [u8; 32],
}

impl PackIndex {
    /// Build an index from slots, which may arrive in any order.
    pub fn build(mut slots: Vec<Slot>, pack_checksum: [u8; 32]) -> Result<PackIndex> {
        slots.sort_by(|a, b| a.id.cmp(&b.id));
        if slots.windows(2).any(|w| w[0].id == w[1].id) {
            return Err(Error::invalid("a pack cannot hold the same object twice"));
        }
        let mut fanout = [0u32; 256];
        for s in &slots {
            fanout[s.id.0[0] as usize] += 1;
        }
        for i in 1..256 {
            fanout[i] += fanout[i - 1];
        }
        Ok(PackIndex {
            fanout,
            ids: slots.iter().map(|s| s.id).collect(),
            crcs: slots.iter().map(|s| s.crc).collect(),
            offsets: slots.iter().map(|s| s.offset).collect(),
            pack_checksum,
        })
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn pack_checksum(&self) -> &[u8; 32] {
        &self.pack_checksum
    }

    /// Position of `id` in sorted order, found with the fanout table and a
    /// binary search over the ids that share its first byte.
    pub fn find(&self, id: &Id) -> Option<usize> {
        let first = id.0[0] as usize;
        let lo = if first == 0 {
            0
        } else {
            self.fanout[first - 1] as usize
        };
        let hi = self.fanout[first] as usize;
        self.ids[lo..hi].binary_search(id).ok().map(|i| lo + i)
    }

    pub fn contains(&self, id: &Id) -> bool {
        self.find(id).is_some()
    }

    pub fn slot(&self, i: usize) -> Slot {
        Slot {
            id: self.ids[i],
            crc: self.crcs[i],
            offset: self.offsets[i],
        }
    }

    /// Slots in id order.
    pub fn slots(&self) -> impl Iterator<Item = Slot> + '_ {
        (0..self.len()).map(|i| self.slot(i))
    }

    pub fn ids(&self) -> &[Id] {
        &self.ids
    }
}
