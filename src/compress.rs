//! A small LZSS compressor used for stored objects and pack entries.
//!
//! Two formats exist. Format 1 (what day 1 wrote) has a 4 KiB window.
//! Format 2 starts with the marker `80 00 02`, which no format 1 stream can
//! begin with (it would be a non-canonical zero length), and has a 64 KiB
//! window and matches up to 258 bytes. `decompress` reads both; `compress`
//! writes format 2.
//!
//! Format 1 layout: `varint(original_len)` followed by groups of one control byte and
//! up to eight items. A set control bit means a literal byte; a clear bit
//! means a two-byte match: 12 bits of `distance - 1` and 4 bits of
//! `length - 3` (so lengths 3 to 18, distances 1 to 4096).

use crate::error::{Error, Result};

const WINDOW: usize = 4096;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 18;
const HASH_BITS: usize = 14;

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn hash3(d: &[u8]) -> usize {
    let v = (d[0] as u32) << 16 | (d[1] as u32) << 8 | d[2] as u32;
    (v.wrapping_mul(2654435761) >> (32 - HASH_BITS as u32)) as usize
}

/// Compress into the original format 1 (kept for compatibility tests).
pub fn compress_v1(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    put_varint(&mut out, data.len() as u64);
    let mut table = vec![usize::MAX; 1 << HASH_BITS];
    let n = data.len();
    let mut i = 0;
    while i < n {
        let ctrl_at = out.len();
        out.push(0);
        let mut ctrl = 0u8;
        for bit in 0..8 {
            if i >= n {
                break;
            }
            let mut best = 0;
            let mut dist = 0;
            if i + MIN_MATCH <= n {
                let h = hash3(&data[i..]);
                let cand = table[h];
                table[h] = i;
                if cand != usize::MAX && i - cand <= WINDOW {
                    let max = MAX_MATCH.min(n - i);
                    let mut l = 0;
                    while l < max && data[cand + l] == data[i + l] {
                        l += 1;
                    }
                    if l >= MIN_MATCH {
                        best = l;
                        dist = i - cand;
                    }
                }
            }
            if best >= MIN_MATCH {
                let d = dist - 1;
                out.push((d >> 4) as u8);
                out.push((((d & 15) << 4) | (best - MIN_MATCH)) as u8);
                for k in 1..best {
                    if i + k + MIN_MATCH <= n {
                        table[hash3(&data[i + k..])] = i + k;
                    }
                }
                i += best;
            } else {
                ctrl |= 1 << bit;
                out.push(data[i]);
                i += 1;
            }
        }
        out[ctrl_at] = ctrl;
    }
    out
}

fn decompress_v1(data: &[u8]) -> Result<Vec<u8>> {
    let mut pos = 0;
    let mut len: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *data
            .get(pos)
            .ok_or_else(|| Error::corrupt("truncated length"))?;
        pos += 1;
        if shift > 56 {
            return Err(Error::corrupt("length too large"));
        }
        len |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let len = usize::try_from(len).map_err(|_| Error::corrupt("length too large"))?;
    if len > 1 << 32 {
        return Err(Error::corrupt("length implausibly large"));
    }
    let mut out: Vec<u8> = Vec::with_capacity(len.min(1 << 24));
    while out.len() < len {
        let ctrl = *data
            .get(pos)
            .ok_or_else(|| Error::corrupt("truncated data"))?;
        pos += 1;
        for bit in 0..8 {
            if out.len() >= len {
                break;
            }
            if ctrl & (1 << bit) != 0 {
                out.push(
                    *data
                        .get(pos)
                        .ok_or_else(|| Error::corrupt("truncated literal"))?,
                );
                pos += 1;
            } else {
                let b0 = *data
                    .get(pos)
                    .ok_or_else(|| Error::corrupt("truncated match"))?
                    as usize;
                let b1 = *data
                    .get(pos + 1)
                    .ok_or_else(|| Error::corrupt("truncated match"))?
                    as usize;
                pos += 2;
                let dist = ((b0 << 4) | (b1 >> 4)) + 1;
                let l = (b1 & 15) + MIN_MATCH;
                if dist > out.len() {
                    return Err(Error::corrupt("match reaches before start"));
                }
                for _ in 0..l {
                    if out.len() >= len {
                        return Err(Error::corrupt("match overruns length"));
                    }
                    out.push(out[out.len() - dist]);
                }
            }
        }
    }
    if pos != data.len() {
        return Err(Error::corrupt("trailing bytes after compressed data"));
    }
    Ok(out)
}

/// Marker that opens a format 2 stream.
const V2_MARKER: [u8; 3] = [0x80, 0x00, 0x02];
pub const V2_WINDOW: usize = 65_536;
pub const V2_MAX_MATCH: usize = 258;

/// Largest output `decompress` will produce, whatever the header claims.
const MAX_OUTPUT: usize = 1 << 32;

fn decompress_v2(data: &[u8]) -> Result<Vec<u8>> {
    let mut pos = V2_MARKER.len();
    let mut len: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *data
            .get(pos)
            .ok_or_else(|| Error::corrupt("truncated length"))?;
        pos += 1;
        if shift > 56 {
            return Err(Error::corrupt("length too large"));
        }
        len |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
    }
    let len = usize::try_from(len).map_err(|_| Error::corrupt("length too large"))?;
    if len > MAX_OUTPUT {
        return Err(Error::corrupt("length implausibly large"));
    }
    let mut out: Vec<u8> = Vec::with_capacity(len.min(1 << 24));
    while out.len() < len {
        let ctrl = *data
            .get(pos)
            .ok_or_else(|| Error::corrupt("truncated data"))?;
        pos += 1;
        for bit in 0..8 {
            if out.len() >= len {
                break;
            }
            if ctrl & (1 << bit) != 0 {
                out.push(
                    *data
                        .get(pos)
                        .ok_or_else(|| Error::corrupt("truncated literal"))?,
                );
                pos += 1;
            } else {
                let m = data
                    .get(pos..pos + 3)
                    .ok_or_else(|| Error::corrupt("truncated match"))?;
                pos += 3;
                let dist = (((m[0] as usize) << 8) | m[1] as usize) + 1;
                let l = m[2] as usize + MIN_MATCH;
                if dist > out.len() {
                    return Err(Error::corrupt("match reaches before start"));
                }
                if out.len() + l > len {
                    return Err(Error::corrupt("match overruns length"));
                }
                let start = out.len() - dist;
                for k in 0..l {
                    out.push(out[start + k]);
                }
            }
        }
    }
    if pos != data.len() {
        return Err(Error::corrupt("trailing bytes after compressed data"));
    }
    Ok(out)
}

/// Compress with the current format (2).
pub fn compress(data: &[u8]) -> Vec<u8> {
    compress_v2(data)
}

/// Decompress a format 1 or format 2 stream.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    if data.starts_with(&V2_MARKER) {
        decompress_v2(data)
    } else {
        decompress_v1(data)
    }
}

const V2_HASH_BITS: usize = 16;
/// Candidates examined per position; trades speed for ratio.
const V2_CHAIN: usize = 48;
const NIL: u32 = u32::MAX;

fn hash3_v2(d: &[u8]) -> usize {
    let v = (d[0] as u32) << 16 | (d[1] as u32) << 8 | d[2] as u32;
    (v.wrapping_mul(2654435761) >> (32 - V2_HASH_BITS as u32)) as usize
}

/// Hash-chain match finder over the whole input.
struct Matcher<'a> {
    data: &'a [u8],
    head: Vec<u32>,
    prev: Vec<u32>,
}

impl<'a> Matcher<'a> {
    fn new(data: &'a [u8]) -> Matcher<'a> {
        Matcher {
            data,
            head: vec![NIL; 1 << V2_HASH_BITS],
            // Only the last `V2_WINDOW` positions can ever be followed, so a
            // ring of that size replaces a table as long as the input.
            prev: vec![NIL; V2_WINDOW],
        }
    }

    /// Record position `i` so later positions can match against it.
    fn insert(&mut self, i: usize) {
        if i + MIN_MATCH <= self.data.len() {
            let h = hash3_v2(&self.data[i..]);
            self.prev[i % V2_WINDOW] = self.head[h];
            self.head[h] = i as u32;
        }
    }

    /// Longest earlier match for position `i` as `(length, distance)`.
    fn find(&self, i: usize) -> (usize, usize) {
        let n = self.data.len();
        if i + MIN_MATCH > n {
            return (0, 0);
        }
        let max = V2_MAX_MATCH.min(n - i);
        let mut best = (0usize, 0usize);
        let mut cand = self.head[hash3_v2(&self.data[i..])];
        let mut steps = 0;
        while cand != NIL && steps < V2_CHAIN {
            let c = cand as usize;
            if i - c > V2_WINDOW {
                break;
            }
            if c < i && self.data[c + best.0.min(max - 1)] == self.data[i + best.0.min(max - 1)] {
                let mut l = 0;
                while l < max && self.data[c + l] == self.data[i + l] {
                    l += 1;
                }
                if l > best.0 {
                    best = (l, i - c);
                    if l == max {
                        break;
                    }
                }
            }
            cand = self.prev[c % V2_WINDOW];
            steps += 1;
        }
        if best.0 >= MIN_MATCH {
            best
        } else {
            (0, 0)
        }
    }
}

/// Compress into format 2 using hash chains and one step of lazy matching.
pub fn compress_v2(data: &[u8]) -> Vec<u8> {
    let n = data.len();
    let mut out = Vec::with_capacity(n / 2 + 16);
    out.extend_from_slice(&V2_MARKER);
    put_varint(&mut out, n as u64);
    let mut m = Matcher::new(data);
    let mut i = 0;
    while i < n {
        let ctrl_at = out.len();
        out.push(0);
        let mut ctrl = 0u8;
        for bit in 0..8 {
            if i >= n {
                break;
            }
            let (mut len, mut dist) = m.find(i);
            if (MIN_MATCH..V2_MAX_MATCH).contains(&len) && i + 1 < n {
                // Lazy matching: prefer a clearly longer match starting one byte later.
                m.insert(i);
                let (next_len, _) = m.find(i + 1);
                if next_len > len + 1 {
                    len = 0;
                }
            } else {
                m.insert(i);
            }
            if len < MIN_MATCH {
                ctrl |= 1 << bit;
                out.push(data[i]);
                i += 1;
                continue;
            }
            if dist == 0 {
                dist = 1;
            }
            let d = dist - 1;
            out.push((d >> 8) as u8);
            out.push((d & 0xff) as u8);
            out.push((len - MIN_MATCH) as u8);
            for k in 1..len {
                m.insert(i + k);
            }
            i += len;
        }
        out[ctrl_at] = ctrl;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(data: &[u8]) {
        let c = compress(data);
        assert_eq!(decompress(&c).unwrap(), data, "len {}", data.len());
    }

    #[test]
    fn round_trips_small_inputs() {
        rt(b"");
        rt(b"a");
        rt(b"ab");
        rt(b"abc");
        rt(b"hello hello hello hello");
        rt(&[0u8; 1000]);
    }

    #[test]
    fn round_trips_pseudo_random_and_mixed_data() {
        let mut x: u64 = 0x1234_5678_9abc_def1;
        let mut noise = Vec::new();
        for _ in 0..20_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            noise.push((x >> 24) as u8);
        }
        rt(&noise);
        let mut mixed = noise[..3000].to_vec();
        mixed.extend(std::iter::repeat_n(b'z', 500));
        mixed.extend_from_slice(&noise[..3000]);
        mixed.extend(b"the quick brown fox ".repeat(100));
        rt(&mixed);
    }

    #[test]
    fn repetitive_data_shrinks() {
        let data = b"line of source code;\n".repeat(500);
        let c = compress(&data);
        assert!(c.len() < data.len() / 4, "{} vs {}", c.len(), data.len());
    }

    #[test]
    fn long_distance_matches_work() {
        let mut data = vec![0u8; 0];
        let block: Vec<u8> = (0..200u32).map(|i| (i * 31 % 251) as u8).collect();
        data.extend(&block);
        data.extend(vec![7u8; 4000]);
        data.extend(&block);
        rt(&data);
    }

    #[test]
    fn corrupt_input_is_rejected_not_panicking() {
        let c = compress(&b"abcabcabcabc hello hello".repeat(10));
        for cut in 0..c.len() {
            let _ = decompress(&c[..cut]);
        }
        let mut bad = c.clone();
        bad.push(0);
        assert!(decompress(&bad).is_err());
        assert!(decompress(&[]).is_err());
        assert!(decompress(&[5, 0, 0xff, 0xff]).is_err());
        for i in 0..c.len() {
            let mut m = c.clone();
            m[i] ^= 0xa5;
            let _ = decompress(&m);
        }
    }

    fn source_like(n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while out.len() < n {
            out.extend_from_slice(
                format!(
                    "fn handler_{i}(req: &Request) -> Response {{\n    let id = req.param(\"id\");\n    respond(id, {})\n}}\n\n",
                    i * 37 % 1000
                )
                .as_bytes(),
            );
            i += 1;
        }
        out.truncate(n);
        out
    }

    #[test]
    fn format_two_is_marked_and_round_trips() {
        let data = source_like(30_000);
        let c = compress(&data);
        assert_eq!(&c[..3], &[0x80, 0x00, 0x02]);
        assert_eq!(decompress(&c).unwrap(), data);
    }

    #[test]
    fn format_one_streams_still_decode() {
        let data = source_like(10_000);
        let old = compress_v1(&data);
        assert_ne!(&old[..3], &[0x80, 0x00, 0x02]);
        assert_eq!(decompress(&old).unwrap(), data);
        assert_eq!(decompress(&compress_v1(b"")).unwrap(), b"");
    }

    #[test]
    fn format_two_beats_format_one_on_long_range_repeats() {
        // Repeats 20 KiB apart: only the 64 KiB window can see them.
        let block = source_like(20_000);
        let mut data = block.clone();
        data.extend(source_like(20_000).iter().map(|b| b.wrapping_add(1)));
        data.extend_from_slice(&block);
        let v1 = compress_v1(&data).len();
        let v2 = compress_v2(&data).len();
        assert!(v2 * 10 < v1 * 7, "v2 {v2} should be well under v1 {v1}");
        assert_eq!(decompress(&compress_v2(&data)).unwrap(), data);
    }

    #[test]
    fn format_two_is_not_worse_on_ordinary_text() {
        let data = source_like(50_000);
        assert!(compress_v2(&data).len() <= compress_v1(&data).len());
    }

    #[test]
    fn format_two_handles_runs_and_the_longest_match() {
        for n in [0usize, 1, 2, 3, 4, 257, 258, 259, 260, 1000, 70_000] {
            let data = vec![b'q'; n];
            assert_eq!(decompress(&compress_v2(&data)).unwrap(), data, "{n}");
        }
    }

    #[test]
    fn format_two_survives_bit_flips_and_truncation() {
        let c = compress_v2(&source_like(3000));
        for cut in 0..c.len() {
            let _ = decompress(&c[..cut]);
        }
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..3000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let mut m = c.clone();
            let at = (state % m.len() as u64) as usize;
            m[at] ^= (state >> 32) as u8 | 1;
            let _ = decompress(&m);
        }
    }

    #[test]
    fn format_two_rejects_bad_streams() {
        // marker, length 5, one match item with no data before it
        assert!(decompress(&[0x80, 0x00, 0x02, 5, 0x00, 0, 0, 0]).is_err());
        // length claims more than the stream provides
        assert!(decompress(&[0x80, 0x00, 0x02, 9, 0xff, b'a']).is_err());
        // marker alone
        assert!(decompress(&[0x80, 0x00, 0x02]).is_err());
        // match longer than the declared length
        let ok = compress_v2(b"abcabcabcabc");
        let mut bad = ok.clone();
        bad[3] = 4;
        assert!(decompress(&bad).is_err());
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn inputs_many_windows_long_round_trip_and_still_compress() {
        // Repeats separated by more than the window, plus matches inside it.
        let mut data = Vec::new();
        for round in 0..40u32 {
            for i in 0..5_000u32 {
                data.extend_from_slice(
                    format!("record {} field {}\n", i % 97, round % 3).as_bytes(),
                );
            }
            data.extend((0..2_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8));
        }
        assert!(data.len() > 8 * V2_WINDOW);
        let packed = compress_v2(&data);
        assert_eq!(decompress(&packed).unwrap(), data);
        assert!(
            packed.len() < data.len() / 3,
            "{} vs {}",
            packed.len(),
            data.len()
        );
    }

    #[test]
    fn a_match_exactly_one_window_back_is_found_or_skipped_safely() {
        let block: Vec<u8> = (0..V2_WINDOW as u32)
            .map(|i| (i.wrapping_mul(40_503) >> 7) as u8)
            .collect();
        let mut data = block.clone();
        data.extend_from_slice(&block);
        data.extend_from_slice(&block[..1000]);
        assert_eq!(decompress(&compress_v2(&data)).unwrap(), data);
    }
}
