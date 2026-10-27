//! Byte-level encoding for network messages.
//!
//! Integers are big-endian. Strings and byte blobs are prefixed with a `u32`
//! length. Every decoder checks bounds and returns a protocol error instead
//! of panicking, because the bytes come from an untrusted peer.

use crate::error::{Error, Result};
use crate::id::Id;

/// Longest string or blob a single field may carry.
pub const MAX_FIELD: usize = 16 * 1024 * 1024;

#[derive(Debug, Default, Clone)]
pub struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer::default()
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v);
        self
    }

    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    /// A blob with a 64-bit length, for payloads that may exceed `MAX_FIELD`.
    pub fn blob(&mut self, v: &[u8]) -> &mut Self {
        self.u64(v.len() as u64);
        self.buf.extend_from_slice(v);
        self
    }

    pub fn id(&mut self, v: &Id) -> &mut Self {
        self.buf.extend_from_slice(&v.0);
        self
    }

    pub fn opt_id(&mut self, v: Option<&Id>) -> &mut Self {
        match v {
            Some(id) => self.u8(1).id(id),
            None => self.u8(0),
        }
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

fn short(what: &str) -> Error {
    Error::protocol(format!("message ends early while reading {what}"))
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8]> {
        if self.remaining() < n {
            return Err(short(what));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1, "a byte")?[0])
    }

    pub fn u32(&mut self) -> Result<u32> {
        let b = self.take(4, "a 32-bit integer")?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Result<u64> {
        let b = self.take(8, "a 64-bit integer")?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_be_bytes(a))
    }

    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        if n > MAX_FIELD {
            return Err(Error::protocol(format!("field of {n} bytes is too large")));
        }
        self.take(n, "a byte string")
    }

    /// Read a blob written with `Writer::blob`, refusing more than `max` bytes.
    pub fn blob(&mut self, max: usize) -> Result<&'a [u8]> {
        let n = self.u64()?;
        if n > max as u64 {
            return Err(Error::protocol(format!(
                "blob of {n} bytes exceeds the {max} byte limit"
            )));
        }
        self.take(n as usize, "a blob")
    }

    pub fn str(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.bytes()?)
            .map_err(|_| Error::protocol("a string is not valid UTF-8"))
    }

    pub fn id(&mut self) -> Result<Id> {
        Id::from_slice(self.take(32, "an object id")?)
    }

    pub fn opt_id(&mut self) -> Result<Option<Id>> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.id()?)),
            other => Err(Error::protocol(format!("bad optional marker {other}"))),
        }
    }

    /// A list length that cannot exceed what the rest of the message could
    /// hold, so a lying count cannot trigger a huge allocation.
    pub fn count(&mut self, min_item_len: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if min_item_len > 0 && n > self.remaining() / min_item_len {
            return Err(Error::protocol(format!(
                "list of {n} items does not fit in the message"
            )));
        }
        Ok(n)
    }

    pub fn finish(self) -> Result<()> {
        if self.remaining() != 0 {
            return Err(Error::protocol(format!(
                "{} unexpected trailing bytes",
                self.remaining()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_field_type() {
        let id = Id([7; 32]);
        let mut w = Writer::new();
        w.u8(9)
            .u32(0xdead_beef)
            .u64(u64::MAX - 3)
            .str("héllo")
            .bytes(&[1, 2, 3]);
        w.id(&id).opt_id(Some(&id)).opt_id(None);
        let data = w.finish();
        let mut r = Reader::new(&data);
        assert_eq!(r.u8().unwrap(), 9);
        assert_eq!(r.u32().unwrap(), 0xdead_beef);
        assert_eq!(r.u64().unwrap(), u64::MAX - 3);
        assert_eq!(r.str().unwrap(), "héllo");
        assert_eq!(r.bytes().unwrap(), &[1, 2, 3]);
        assert_eq!(r.id().unwrap(), id);
        assert_eq!(r.opt_id().unwrap(), Some(id));
        assert_eq!(r.opt_id().unwrap(), None);
        r.finish().unwrap();
    }

    #[test]
    fn short_input_is_a_protocol_error_not_a_panic() {
        for cut in 0..12 {
            let mut w = Writer::new();
            w.u32(5).u64(1);
            let data = w.finish();
            let mut r = Reader::new(&data[..cut]);
            let a = r.u32();
            let b = r.u64();
            assert!(a.is_err() || b.is_err() || cut == 12, "cut {cut}");
        }
    }

    #[test]
    fn oversized_and_lying_lengths_are_rejected() {
        let mut w = Writer::new();
        w.u32(u32::MAX);
        let data = w.finish();
        assert!(matches!(
            Reader::new(&data).bytes(),
            Err(Error::Protocol(_))
        ));
        let mut w = Writer::new();
        w.u32(1000);
        let data = w.finish();
        assert!(matches!(
            Reader::new(&data).count(32),
            Err(Error::Protocol(_))
        ));
        let mut w = Writer::new();
        w.u32(10).u8(1);
        let data = w.finish();
        assert!(Reader::new(&data).bytes().is_err());
    }

    #[test]
    fn blobs_use_a_64_bit_length_and_an_explicit_limit() {
        let mut w = Writer::new();
        w.blob(&[5; 100]);
        let data = w.finish();
        assert_eq!(Reader::new(&data).blob(100).unwrap().len(), 100);
        assert!(Reader::new(&data).blob(99).is_err());
        assert!(Reader::new(&data[..50]).blob(1000).is_err());
        let mut w = Writer::new();
        w.u64(u64::MAX);
        assert!(Reader::new(&w.finish()).blob(usize::MAX).is_err());
    }

    #[test]
    fn invalid_utf8_and_markers_and_trailing_bytes() {
        let mut w = Writer::new();
        w.bytes(&[0xff, 0xfe]);
        assert!(Reader::new(&w.finish()).str().is_err());
        assert!(Reader::new(&[2]).opt_id().is_err());
        let r = Reader::new(&[1, 2]);
        assert!(r.finish().is_err());
    }
}
