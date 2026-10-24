//! Binary deltas: a compact description of how to rebuild a target from a base.
//!
//! Layout: `varint(base_len) varint(target_len)` followed by instructions.
//!
//! * `0x01..=0x7f` — insert: the next `n` bytes are literal data.
//! * `0x80`        — copy: followed by `varint(offset) varint(len)` taken
//!   from the base.
//!
//! Instruction byte `0x00` is reserved and rejected. Applying a delta
//! validates every range, so a corrupt delta fails instead of panicking.

use crate::error::{Error, Result};

/// Largest target a delta may describe; guards against hostile lengths.
pub const MAX_TARGET: u64 = 1 << 30;

const COPY: u8 = 0x80;
const MAX_INSERT: usize = 127;

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64> {
    let mut v: u64 = 0;
    let mut shift = 0u32;
    loop {
        let b = *data
            .get(*pos)
            .ok_or_else(|| Error::corrupt("truncated varint"))?;
        *pos += 1;
        if shift > 56 {
            return Err(Error::corrupt("varint too long"));
        }
        v |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
    }
}

/// Rebuild the target by applying `delta` to `base`.
pub fn apply(base: &[u8], delta: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0;
    let base_len = read_varint(delta, &mut pos)?;
    let target_len = read_varint(delta, &mut pos)?;
    if base_len != base.len() as u64 {
        return Err(Error::corrupt(format!(
            "delta expects a {base_len}-byte base, got {}",
            base.len()
        )));
    }
    if target_len > MAX_TARGET {
        return Err(Error::corrupt("delta target is implausibly large"));
    }
    let target_len = target_len as usize;
    let mut out = Vec::with_capacity(target_len.min(1 << 24));
    while pos < delta.len() {
        let op = delta[pos];
        pos += 1;
        if op == COPY {
            let off = read_varint(delta, &mut pos)?;
            let len = read_varint(delta, &mut pos)?;
            let end = off
                .checked_add(len)
                .filter(|&e| e <= base.len() as u64)
                .ok_or_else(|| Error::corrupt("delta copy reaches outside the base"))?;
            if out.len() as u64 + len > target_len as u64 {
                return Err(Error::corrupt("delta produces more than its target length"));
            }
            out.extend_from_slice(&base[off as usize..end as usize]);
        } else if op == 0 || op > MAX_INSERT as u8 {
            return Err(Error::corrupt(format!("bad delta instruction {op:#04x}")));
        } else {
            let n = op as usize;
            let lit = delta
                .get(pos..pos + n)
                .ok_or_else(|| Error::corrupt("truncated delta insert"))?;
            if out.len() + n > target_len {
                return Err(Error::corrupt("delta produces more than its target length"));
            }
            out.extend_from_slice(lit);
            pos += n;
        }
    }
    if out.len() != target_len {
        return Err(Error::corrupt(format!(
            "delta produced {} bytes, expected {target_len}",
            out.len()
        )));
    }
    Ok(out)
}
