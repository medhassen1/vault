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

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(base_len: u64, target_len: u64, ops: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        put_varint(&mut d, base_len);
        put_varint(&mut d, target_len);
        d.extend_from_slice(ops);
        d
    }

    #[test]
    fn applies_copy_and_insert() {
        let base = b"hello world";
        // copy "hello" (0,5), insert ", ", copy "world" (6,5)
        let ops = [COPY, 0, 5, 2, b',', b' ', COPY, 6, 5];
        let d = delta(11, 12, &ops);
        assert_eq!(apply(base, &d).unwrap(), b"hello, world");
    }

    #[test]
    fn empty_delta_makes_empty_target() {
        assert_eq!(apply(b"abc", &delta(3, 0, &[])).unwrap(), b"");
    }

    #[test]
    fn rejects_wrong_base_length() {
        let err = apply(b"abc", &delta(4, 0, &[])).unwrap_err();
        assert!(err.to_string().contains("4-byte base"));
    }

    #[test]
    fn rejects_out_of_range_copy() {
        assert!(apply(b"abc", &delta(3, 5, &[COPY, 1, 5])).is_err());
        assert!(apply(b"abc", &delta(3, 2, &[COPY, 2, 2])).is_err());
        // offset + len overflow
        let mut ops = vec![COPY];
        put_varint(&mut ops, u64::MAX - 1);
        put_varint(&mut ops, 5);
        assert!(apply(b"abc", &delta(3, 5, &ops)).is_err());
    }

    #[test]
    fn rejects_overlong_output_and_short_output() {
        assert!(apply(b"abc", &delta(3, 2, &[COPY, 0, 3])).is_err());
        assert!(apply(b"abc", &delta(3, 5, &[COPY, 0, 3])).is_err());
        assert!(apply(b"abc", &delta(3, 1, &[2, b'x', b'y'])).is_err());
    }

    #[test]
    fn rejects_reserved_and_oversized_instructions() {
        assert!(apply(b"", &delta(0, 1, &[0])).is_err());
        assert!(apply(b"", &delta(0, 200, &[200])).is_err());
        assert!(apply(b"", &delta(0, 3, &[3, b'a'])).is_err());
    }

    #[test]
    fn rejects_hostile_lengths() {
        let mut d = Vec::new();
        put_varint(&mut d, 0);
        put_varint(&mut d, MAX_TARGET + 1);
        assert!(apply(b"", &d).is_err());
        assert!(apply(b"", &[0x80]).is_err());
        assert!(apply(b"", &[]).is_err());
    }

    #[test]
    fn varints_round_trip() {
        for v in [0u64, 1, 127, 128, 300, 1 << 20, u32::MAX as u64, 1 << 40] {
            let mut buf = Vec::new();
            put_varint(&mut buf, v);
            let mut pos = 0;
            assert_eq!(read_varint(&buf, &mut pos).unwrap(), v);
            assert_eq!(pos, buf.len());
        }
        let mut pos = 0;
        assert!(read_varint(&[0xff; 12], &mut pos).is_err());
    }
}
