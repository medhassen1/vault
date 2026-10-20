//! Object framing: `<kind> <len>\0<body>`, hashed with SHA-256.

use crate::error::{Error, Result};
use crate::id::Id;
use crate::sha256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Blob,
    Tree,
    Commit,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Blob => "blob",
            Kind::Tree => "tree",
            Kind::Commit => "commit",
        }
    }

    pub fn parse(s: &str) -> Result<Kind> {
        match s {
            "blob" => Ok(Kind::Blob),
            "tree" => Ok(Kind::Tree),
            "commit" => Ok(Kind::Commit),
            other => Err(Error::corrupt(format!("unknown object kind {other:?}"))),
        }
    }
}

/// The exact bytes that are hashed and stored (before compression).
pub fn frame(kind: Kind, body: &[u8]) -> Vec<u8> {
    let mut out = format!("{} {}\0", kind.name(), body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

pub fn hash(kind: Kind, body: &[u8]) -> Id {
    Id(sha256::digest(&frame(kind, body)))
}

pub fn unframe(data: &[u8]) -> Result<(Kind, Vec<u8>)> {
    let nul = data
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| Error::corrupt("object header has no terminator"))?;
    let header = std::str::from_utf8(&data[..nul])
        .map_err(|_| Error::corrupt("object header is not utf-8"))?;
    let (kind, len) = header
        .split_once(' ')
        .ok_or_else(|| Error::corrupt("malformed object header"))?;
    let len: usize = len
        .parse()
        .map_err(|_| Error::corrupt("bad object length"))?;
    let body = &data[nul + 1..];
    if body.len() != len {
        return Err(Error::corrupt(format!(
            "object length mismatch: header says {len}, found {}",
            body.len()
        )));
    }
    Ok((Kind::parse(kind)?, body.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_and_unframe_round_trip() {
        for kind in [Kind::Blob, Kind::Tree, Kind::Commit] {
            let framed = frame(kind, b"payload\0with nul");
            let (k, body) = unframe(&framed).unwrap();
            assert_eq!(k, kind);
            assert_eq!(body, b"payload\0with nul");
        }
    }

    #[test]
    fn hash_depends_on_kind_and_content() {
        assert_ne!(hash(Kind::Blob, b"x"), hash(Kind::Tree, b"x"));
        assert_ne!(hash(Kind::Blob, b"x"), hash(Kind::Blob, b"y"));
        assert_eq!(hash(Kind::Blob, b"x"), hash(Kind::Blob, b"x"));
    }

    #[test]
    fn rejects_malformed_frames() {
        assert!(unframe(b"blob 3").is_err());
        assert!(unframe(b"blob\0abc").is_err());
        assert!(unframe(b"blob x\0abc").is_err());
        assert!(unframe(b"blob 4\0abc").is_err());
        assert!(unframe(b"widget 3\0abc").is_err());
    }
}
