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
        slots.sort_by_key(|s| s.id);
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

    /// Serialise, ending with the self-checksum.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 1024 + self.len() * 44 + 64);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_be_bytes());
        for f in &self.fanout {
            out.extend_from_slice(&f.to_be_bytes());
        }
        for id in &self.ids {
            out.extend_from_slice(&id.0);
        }
        for c in &self.crcs {
            out.extend_from_slice(&c.to_be_bytes());
        }
        for o in &self.offsets {
            out.extend_from_slice(&o.to_be_bytes());
        }
        out.extend_from_slice(&self.pack_checksum);
        let sum = sha256::digest(&out);
        out.extend_from_slice(&sum);
        out
    }

    /// Parse and fully validate an index file.
    pub fn decode(data: &[u8]) -> Result<PackIndex> {
        const FIXED: usize = 8 + 256 * 4 + 32 + 32;
        if data.len() < FIXED {
            return Err(Error::corrupt("pack index is too short"));
        }
        if &data[..4] != MAGIC {
            return Err(Error::corrupt("pack index has the wrong magic"));
        }
        let version = u32::from_be_bytes(data[4..8].try_into().unwrap());
        if version != VERSION {
            return Err(Error::corrupt(format!(
                "unsupported pack index version {version}"
            )));
        }
        let (body, sum) = data.split_at(data.len() - 32);
        if sha256::digest(body) != sum {
            return Err(Error::corrupt("pack index fails its checksum"));
        }
        let mut fanout = [0u32; 256];
        for (i, f) in fanout.iter_mut().enumerate() {
            let at = 8 + i * 4;
            *f = u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        }
        if fanout.windows(2).any(|w| w[0] > w[1]) {
            return Err(Error::corrupt("pack index fanout is not monotonic"));
        }
        let n = fanout[255] as usize;
        let expect = FIXED + n * (32 + 4 + 8);
        if data.len() != expect {
            return Err(Error::corrupt(format!(
                "pack index is {} bytes, expected {expect} for {n} objects",
                data.len()
            )));
        }
        let ids_at = 8 + 1024;
        let crc_at = ids_at + n * 32;
        let off_at = crc_at + n * 4;
        let sum_at = off_at + n * 8;
        let ids: Vec<Id> = (0..n)
            .map(|i| Id::from_slice(&data[ids_at + i * 32..ids_at + i * 32 + 32]))
            .collect::<Result<_>>()?;
        if ids.windows(2).any(|w| w[0] >= w[1]) {
            return Err(Error::corrupt("pack index ids are not strictly sorted"));
        }
        let mut counted = [0u32; 256];
        for id in &ids {
            counted[id.0[0] as usize] += 1;
        }
        for i in 1..256 {
            counted[i] += counted[i - 1];
        }
        if counted != fanout {
            return Err(Error::corrupt("pack index fanout disagrees with its ids"));
        }
        let crcs = (0..n)
            .map(|i| {
                u32::from_be_bytes(data[crc_at + i * 4..crc_at + i * 4 + 4].try_into().unwrap())
            })
            .collect();
        let offsets = (0..n)
            .map(|i| {
                u64::from_be_bytes(data[off_at + i * 8..off_at + i * 8 + 8].try_into().unwrap())
            })
            .collect();
        let mut pack_checksum = [0u8; 32];
        pack_checksum.copy_from_slice(&data[sum_at..sum_at + 32]);
        Ok(PackIndex {
            fanout,
            ids,
            crcs,
            offsets,
            pack_checksum,
        })
    }
}
