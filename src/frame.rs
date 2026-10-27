//! Message framing for the network protocol.
//!
//! ```text
//! +-----------+----------+-----------------+------------+
//! | len: u32  | type: u8 | payload (len-1) | crc32: u32 |
//! +-----------+----------+-----------------+------------+
//! ```
//!
//! `len` counts the type byte plus the payload; the CRC-32 covers the type
//! byte and the payload. A frame larger than the reader's limit is refused
//! before any of its payload is read.

use std::io::{Read, Write};

use crate::crc32::Crc32;
use crate::error::{Error, Result};

/// Default cap on a single frame's size.
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: u8,
    pub payload: Vec<u8>,
}

fn crc_of(kind: u8, payload: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(&[kind]);
    c.update(payload);
    c.finish()
}

/// Serialise one frame.
pub fn encode(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 9);
    out.extend_from_slice(&((payload.len() + 1) as u32).to_be_bytes());
    out.push(kind);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc_of(kind, payload).to_be_bytes());
    out
}

pub fn write_frame(w: &mut dyn Write, kind: u8, payload: &[u8]) -> Result<()> {
    if payload.len() + 1 > MAX_FRAME * 2 {
        return Err(Error::protocol("refusing to send an oversized frame"));
    }
    w.write_all(&encode(kind, payload))?;
    w.flush()?;
    Ok(())
}

fn read_exact_or_protocol(r: &mut dyn Read, buf: &mut [u8], what: &str) -> Result<()> {
    r.read_exact(buf).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => {
            Error::protocol(format!("connection closed while reading {what}"))
        }
        _ => Error::Io(e),
    })
}

/// Read one frame. `Ok(None)` means the peer closed the connection cleanly
/// before sending anything.
pub fn read_frame(r: &mut dyn Read, max: usize) -> Result<Option<Frame>> {
    let mut len = [0u8; 4];
    let mut got = 0;
    while got < 4 {
        match r.read(&mut len[got..]) {
            Ok(0) if got == 0 => return Ok(None),
            Ok(0) => return Err(Error::protocol("connection closed inside a frame header")),
            Ok(n) => got += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::Io(e)),
        }
    }
    let n = u32::from_be_bytes(len) as usize;
    if n == 0 {
        return Err(Error::protocol("empty frame"));
    }
    if n > max {
        return Err(Error::protocol(format!(
            "frame of {n} bytes exceeds the {max} byte limit"
        )));
    }
    let mut body = vec![0u8; n];
    read_exact_or_protocol(r, &mut body, "a frame body")?;
    let mut crc = [0u8; 4];
    read_exact_or_protocol(r, &mut crc, "a frame checksum")?;
    let kind = body[0];
    let payload = body[1..].to_vec();
    if u32::from_be_bytes(crc) != crc_of(kind, &payload) {
        return Err(Error::protocol("frame checksum mismatch"));
    }
    Ok(Some(Frame { kind, payload }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trip_several_frames() {
        let mut buf = Vec::new();
        write_frame(&mut buf, 1, b"hello").unwrap();
        write_frame(&mut buf, 2, b"").unwrap();
        write_frame(&mut buf, 255, &[0u8; 1000]).unwrap();
        let mut r = Cursor::new(buf);
        assert_eq!(
            read_frame(&mut r, MAX_FRAME).unwrap().unwrap(),
            Frame {
                kind: 1,
                payload: b"hello".to_vec()
            }
        );
        assert_eq!(
            read_frame(&mut r, MAX_FRAME)
                .unwrap()
                .unwrap()
                .payload
                .len(),
            0
        );
        assert_eq!(read_frame(&mut r, MAX_FRAME).unwrap().unwrap().kind, 255);
        assert_eq!(read_frame(&mut r, MAX_FRAME).unwrap(), None);
    }

    #[test]
    fn corruption_and_truncation_are_detected() {
        let good = encode(3, b"payload bytes");
        for i in 0..good.len() {
            let mut bad = good.clone();
            bad[i] ^= 0x40;
            let got = read_frame(&mut Cursor::new(bad), 64);
            assert!(got.is_err(), "flip at byte {i} was not detected");
        }
        for cut in 1..good.len() {
            let got = read_frame(&mut Cursor::new(good[..cut].to_vec()), MAX_FRAME);
            assert!(got.is_err(), "truncation at {cut} was not detected");
        }
    }

    #[test]
    fn oversized_and_empty_frames_are_refused_without_reading_the_body() {
        let mut huge = Vec::new();
        huge.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(read_frame(&mut Cursor::new(huge), MAX_FRAME).is_err());
        assert!(read_frame(&mut Cursor::new(0u32.to_be_bytes().to_vec()), MAX_FRAME).is_err());
        let big = encode(1, &[0u8; 100]);
        assert!(read_frame(&mut Cursor::new(big), 50).is_err());
    }
}
