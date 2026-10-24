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

fn emit_insert(out: &mut Vec<u8>, mut data: &[u8]) {
    while !data.is_empty() {
        let n = data.len().min(MAX_INSERT);
        out.push(n as u8);
        out.extend_from_slice(&data[..n]);
        data = &data[n..];
    }
}

fn emit_copy(out: &mut Vec<u8>, off: usize, len: usize) {
    out.push(COPY);
    put_varint(out, off as u64);
    put_varint(out, len as u64);
}

/// Bytes in the window that the match finder hashes.
const BLOCK: usize = 16;
/// Candidate base offsets remembered per hash bucket.
const BUCKET: usize = 4;
/// Bases larger than this are not delta-compressed (index memory).
pub const MAX_BASE: usize = 64 << 20;
const MULT: u64 = 0x100_0000_01b3;

fn block_hash(window: &[u8]) -> u64 {
    window.iter().fold(0u64, |h, &b| {
        h.wrapping_mul(MULT).wrapping_add(b as u64 + 1)
    })
}

/// `MULT^(BLOCK-1)`, the weight of the byte that leaves a rolling window.
fn out_weight() -> u64 {
    (0..BLOCK - 1).fold(1u64, |w, _| w.wrapping_mul(MULT))
}

/// Hash table from block hash to aligned base offsets holding that block.
struct BlockIndex {
    table: std::collections::HashMap<u64, Vec<u32>>,
}

impl BlockIndex {
    fn new(base: &[u8]) -> BlockIndex {
        let mut table: std::collections::HashMap<u64, Vec<u32>> = std::collections::HashMap::new();
        let mut off = 0;
        while off + BLOCK <= base.len() {
            let bucket = table
                .entry(block_hash(&base[off..off + BLOCK]))
                .or_default();
            if bucket.len() < BUCKET {
                bucket.push(off as u32);
            }
            off += BLOCK;
        }
        BlockIndex { table }
    }

    fn candidates(&self, hash: u64) -> &[u32] {
        self.table.get(&hash).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Describe `target` in terms of `base`. The result always applies back to
/// exactly `target`; it is only worthwhile when it is much shorter.
pub fn create(base: &[u8], target: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(target.len() / 8 + 16);
    put_varint(&mut out, base.len() as u64);
    put_varint(&mut out, target.len() as u64);
    if base.len() < BLOCK || target.len() < BLOCK || base.len() > MAX_BASE {
        emit_insert(&mut out, target);
        return out;
    }
    let index = BlockIndex::new(base);
    let weight = out_weight();
    let mut pos = 0usize; // next target byte to examine
    let mut literal_from = 0usize; // start of pending literal bytes
    let mut hash = block_hash(&target[..BLOCK]);
    while pos + BLOCK <= target.len() {
        let mut best: Option<(usize, usize)> = None; // (base offset, length)
        for &cand in index.candidates(hash) {
            let off = cand as usize;
            if base[off..off + BLOCK] != target[pos..pos + BLOCK] {
                continue;
            }
            let mut len = BLOCK;
            while off + len < base.len()
                && pos + len < target.len()
                && base[off + len] == target[pos + len]
            {
                len += 1;
            }
            if best.is_none_or(|(_, l)| len > l) {
                best = Some((off, len));
            }
        }
        if let Some((mut off, mut len)) = best {
            while pos > literal_from && off > 0 && base[off - 1] == target[pos - 1] {
                pos -= 1;
                off -= 1;
                len += 1;
            }
            emit_insert(&mut out, &target[literal_from..pos]);
            emit_copy(&mut out, off, len);
            pos += len;
            literal_from = pos;
            if pos + BLOCK <= target.len() {
                hash = block_hash(&target[pos..pos + BLOCK]);
            }
        } else {
            if pos + BLOCK < target.len() {
                let leaving = target[pos] as u64 + 1;
                let entering = target[pos + BLOCK] as u64 + 1;
                hash = hash
                    .wrapping_sub(leaving.wrapping_mul(weight))
                    .wrapping_mul(MULT)
                    .wrapping_add(entering);
            }
            pos += 1;
        }
    }
    emit_insert(&mut out, &target[literal_from..]);
    out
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

    /// Small deterministic generator so failures reproduce.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| (self.next() >> 24) as u8).collect()
        }
    }

    fn round_trip(base: &[u8], target: &[u8]) -> usize {
        let d = create(base, target);
        assert_eq!(apply(base, &d).unwrap(), target);
        d.len()
    }

    #[test]
    fn identical_inputs_make_a_tiny_delta() {
        let data: Vec<u8> = (0..5000u32).map(|i| (i * 7 % 251) as u8).collect();
        let size = round_trip(&data, &data);
        assert!(size < 20, "{size}");
    }

    #[test]
    fn small_edit_makes_a_small_delta() {
        let mut rng = Rng(7);
        let base = rng.bytes(20_000);
        let mut target = base.clone();
        target.splice(10_000..10_010, b"EDITED-TEXT".iter().copied());
        let size = round_trip(&base, &target);
        assert!(size < 60, "{size}");
    }

    #[test]
    fn insertion_at_the_front_and_deletion_in_the_middle() {
        let mut rng = Rng(11);
        let base = rng.bytes(8000);
        let mut front = b"prefix line\n".to_vec();
        front.extend_from_slice(&base);
        assert!(round_trip(&base, &front) < 60);
        let mut cut = base.clone();
        cut.drain(3000..4000);
        assert!(round_trip(&base, &cut) < 40);
    }

    #[test]
    fn unrelated_data_still_round_trips() {
        let mut rng = Rng(3);
        let a = rng.bytes(3000);
        let b = rng.bytes(2000);
        let size = round_trip(&a, &b);
        assert!(size >= b.len());
    }

    #[test]
    fn tiny_and_empty_inputs_round_trip() {
        round_trip(b"", b"");
        round_trip(b"", b"target");
        round_trip(b"base", b"");
        round_trip(b"short", b"shorter");
        round_trip(&[1u8; 15], &[1u8; 16]);
        round_trip(&[1u8; 16], &[1u8; 15]);
    }

    #[test]
    fn repeated_blocks_do_not_blow_up() {
        let base = vec![0u8; 100_000];
        let mut target = vec![0u8; 100_000];
        target[50_000] = 1;
        let size = round_trip(&base, &target);
        assert!(size < 64, "{size}");
    }

    #[test]
    fn random_edits_always_round_trip() {
        let mut rng = Rng(0xdead_beef);
        for case in 0..200 {
            let base_len = rng.below(3000);
            let base = rng.bytes(base_len);
            let mut target = base.clone();
            for _ in 0..rng.below(6) {
                let at = if target.is_empty() {
                    0
                } else {
                    rng.below(target.len())
                };
                match rng.below(3) {
                    0 => {
                        let n = rng.below(40);
                        let ins = rng.bytes(n);
                        target.splice(at..at, ins);
                    }
                    1 => {
                        let end = (at + rng.below(60)).min(target.len());
                        target.drain(at..end);
                    }
                    _ => {
                        if !target.is_empty() {
                            target[at] ^= 0x55;
                        }
                    }
                }
            }
            let d = create(&base, &target);
            assert_eq!(apply(&base, &d).unwrap(), target, "case {case}");
        }
    }

    #[test]
    fn random_garbage_deltas_never_panic() {
        let mut rng = Rng(99);
        let base = rng.bytes(500);
        for _ in 0..2000 {
            let n = rng.below(80);
            let garbage = rng.bytes(n);
            let _ = apply(&base, &garbage);
            // A valid header followed by garbage instructions.
            let mut d = Vec::new();
            put_varint(&mut d, base.len() as u64);
            put_varint(&mut d, rng.below(600) as u64);
            d.extend_from_slice(&garbage);
            let _ = apply(&base, &d);
        }
    }
}
