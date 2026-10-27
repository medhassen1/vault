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

    pub fn str(&mut self) -> Result<&'a str> {
        std::str::from_utf8(self.bytes()?).map_err(|_| Error::protocol("a string is not valid UTF-8"))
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
            return Err(Error::protocol(format!("list of {n} items does not fit in the message")));
        }
        Ok(n)
    }

    pub fn finish(self) -> Result<()> {
        if self.remaining() != 0 {
            return Err(Error::protocol(format!("{} unexpected trailing bytes", self.remaining())));
        }
        Ok(())
    }
}
