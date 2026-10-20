//! Object identifiers: a 32-byte SHA-256 digest.

use std::fmt;

use crate::error::{Error, Result};
use crate::hex;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(pub [u8; 32]);

impl Id {
    pub fn from_hex(s: &str) -> Result<Id> {
        let bytes = hex::decode(s).ok_or_else(|| Error::invalid(format!("not a hex id: {s}")))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|_| Error::invalid(format!("an id needs 64 hex digits, got {}", s.len())))?;
        Ok(Id(arr))
    }

    pub fn from_slice(b: &[u8]) -> Result<Id> {
        let arr: [u8; 32] = b
            .try_into()
            .map_err(|_| Error::corrupt("id is not 32 bytes"))?;
        Ok(Id(arr))
    }

    pub fn to_hex(&self) -> String {
        hex::encode(&self.0)
    }

    /// First `n` hex digits, for display.
    pub fn short(&self, n: usize) -> String {
        self.to_hex()[..n.min(64)].to_string()
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Id({})", self.short(12))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        let id = Id([0xab; 32]);
        assert_eq!(Id::from_hex(&id.to_hex()).unwrap(), id);
        assert_eq!(id.short(7), "abababa");
        assert_eq!(format!("{id}").len(), 64);
    }

    #[test]
    fn rejects_bad_ids() {
        assert!(Id::from_hex("abcd").is_err());
        assert!(Id::from_hex(&"zz".repeat(32)).is_err());
        assert!(Id::from_slice(&[1, 2, 3]).is_err());
        assert!(Id::from_slice(&[0; 32]).is_ok());
    }
}
