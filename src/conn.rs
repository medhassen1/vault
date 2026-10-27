//! A protocol connection: typed messages and pack transfers over any
//! byte stream.

use std::io::{Read, Write};

use crate::error::{Error, Result};
use crate::frame::{self, MAX_FRAME};
use crate::id::Id;
use crate::proto::{ErrorCode, Message, T_PACK_DATA};
use crate::sha256::Sha256;
use crate::thinpack::Built;

/// Pack bytes per `PackData` frame.
pub const CHUNK: usize = 1 << 20;

/// Largest pack a receiver accepts by default.
pub const MAX_PACK_BYTES: usize = 1 << 30;

pub struct Conn<S: Read + Write> {
    stream: S,
    pub max_frame: usize,
}

impl<S: Read + Write> Conn<S> {
    pub fn new(stream: S) -> Conn<S> {
        Conn {
            stream,
            max_frame: MAX_FRAME,
        }
    }

    pub fn into_inner(self) -> S {
        self.stream
    }

    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    pub fn send(&mut self, msg: &Message) -> Result<()> {
        frame::write_frame(&mut self.stream, msg.type_code(), &msg.encode())
    }

    pub fn send_error(&mut self, code: ErrorCode, message: &str) -> Result<()> {
        self.send(&Message::Error {
            code,
            message: message.to_string(),
        })
    }

    /// The next message, or `None` if the peer closed the connection
    /// cleanly between messages.
    pub fn recv_opt(&mut self) -> Result<Option<Message>> {
        match frame::read_frame(&mut self.stream, self.max_frame)? {
            None => Ok(None),
            Some(f) => Ok(Some(Message::decode(f.kind, &f.payload)?)),
        }
    }

    pub fn recv(&mut self) -> Result<Message> {
        self.recv_opt()?
            .ok_or_else(|| Error::protocol("the connection closed unexpectedly"))
    }

    /// Like `recv`, but a peer-reported error becomes an `Err`.
    pub fn recv_reply(&mut self) -> Result<Message> {
        match self.recv()? {
            Message::Error { code, message } => Err(remote_error(code, &message)),
            other => Ok(other),
        }
    }

    /// Send a built pack as chunked `PackData` frames and a closing `PackEnd`.
    pub fn send_pack(&mut self, built: &Built) -> Result<()> {
        let mut sha = Sha256::new();
        for chunk in built.bytes.chunks(CHUNK) {
            sha.update(chunk);
            frame::write_frame(&mut self.stream, T_PACK_DATA, chunk)?;
        }
        self.send(&Message::PackEnd {
            objects: built.objects,
            sha256: Id(sha.finish()),
        })
    }

    /// Receive `PackData` frames up to `PackEnd`, checking the digest.
    pub fn recv_pack(&mut self, max_total: usize) -> Result<(Vec<u8>, u32)> {
        let mut data: Vec<u8> = Vec::new();
        let mut sha = Sha256::new();
        loop {
            match self.recv_reply()? {
                Message::PackData(chunk) => {
                    if data.len() + chunk.len() > max_total {
                        return Err(Error::protocol(format!(
                            "pack exceeds the {max_total} byte limit"
                        )));
                    }
                    sha.update(&chunk);
                    data.extend_from_slice(&chunk);
                }
                Message::PackEnd { objects, sha256 } => {
                    if Id(sha.finish()) != sha256 {
                        return Err(Error::protocol("pack digest mismatch"));
                    }
                    return Ok((data, objects));
                }
                other => {
                    return Err(Error::protocol(format!(
                        "unexpected message {} inside a pack",
                        other.type_code()
                    )));
                }
            }
        }
    }
}

/// Turn a peer's error report into a local error with a recognisable prefix.
pub fn remote_error(code: ErrorCode, message: &str) -> Error {
    let what = match code {
        ErrorCode::AuthFailed => "authentication failed",
        ErrorCode::ReadOnly => "remote is read-only",
        ErrorCode::NotFound => "not found on remote",
        ErrorCode::Busy => "remote is busy",
        ErrorCode::BadRequest => "remote rejected the request",
        ErrorCode::Internal => "remote failed",
    };
    Error::invalid(format!("{what}: {message}"))
}

#[cfg(test)]
pub(crate) mod testing {
    use std::io::{Cursor, Read, Write};

    /// An in-memory stream: reads come from `input`, writes go to `output`.
    pub struct MemStream {
        pub input: Cursor<Vec<u8>>,
        pub output: Vec<u8>,
    }

    impl MemStream {
        pub fn new(input: Vec<u8>) -> MemStream {
            MemStream {
                input: Cursor::new(input),
                output: Vec::new(),
            }
        }
    }

    impl Read for MemStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for MemStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::MemStream;
    use super::*;

    fn built(n: usize) -> Built {
        Built {
            bytes: (0..n).map(|i| (i % 251) as u8).collect(),
            objects: 3,
            deltas: 0,
        }
    }

    #[test]
    fn messages_round_trip_through_a_stream() {
        let mut out = Conn::new(MemStream::new(vec![]));
        out.send(&Message::ListRefs).unwrap();
        out.send(&Message::Bye).unwrap();
        let wire = out.into_inner().output;
        let mut inp = Conn::new(MemStream::new(wire));
        assert_eq!(inp.recv().unwrap(), Message::ListRefs);
        assert_eq!(inp.recv_opt().unwrap(), Some(Message::Bye));
        assert_eq!(inp.recv_opt().unwrap(), None);
        assert!(inp.recv().is_err());
    }

    #[test]
    fn a_pack_larger_than_one_chunk_round_trips() {
        let b = built(CHUNK * 2 + 1234);
        let mut out = Conn::new(MemStream::new(vec![]));
        out.send_pack(&b).unwrap();
        let wire = out.into_inner().output;
        let (data, objects) = Conn::new(MemStream::new(wire))
            .recv_pack(MAX_PACK_BYTES)
            .unwrap();
        assert_eq!(data, b.bytes);
        assert_eq!(objects, 3);
    }

    #[test]
    fn an_empty_pack_is_fine() {
        let b = built(0);
        let mut out = Conn::new(MemStream::new(vec![]));
        out.send_pack(&b).unwrap();
        let (data, _) = Conn::new(MemStream::new(out.into_inner().output))
            .recv_pack(10)
            .unwrap();
        assert!(data.is_empty());
    }

    #[test]
    fn a_truncated_or_tampered_pack_is_rejected() {
        let b = built(5000);
        let mut out = Conn::new(MemStream::new(vec![]));
        out.send_pack(&b).unwrap();
        let wire = out.into_inner().output;
        for cut in [0, 1, 10, wire.len() / 2, wire.len() - 1] {
            assert!(
                Conn::new(MemStream::new(wire[..cut].to_vec()))
                    .recv_pack(MAX_PACK_BYTES)
                    .is_err(),
                "cut {cut}"
            );
        }
        // Replace the digest frame's content while keeping a valid frame.
        let mut fake = Conn::new(MemStream::new(vec![]));
        let mut forged = built(5000);
        forged.bytes[17] ^= 1;
        fake.send_pack(&forged).unwrap();
        let wire2 = fake.into_inner().output;
        // data frame of the forged pack with the PackEnd of the genuine one
        let end_len = frame::encode(
            8,
            &Message::PackEnd {
                objects: 3,
                sha256: Id([0; 32]),
            }
            .encode(),
        )
        .len();
        let mut mixed = wire2[..wire2.len() - end_len].to_vec();
        mixed.extend_from_slice(&wire[wire.len() - end_len..]);
        let err = Conn::new(MemStream::new(mixed))
            .recv_pack(MAX_PACK_BYTES)
            .unwrap_err();
        assert!(err.to_string().contains("digest"), "{err}");
    }

    #[test]
    fn the_size_cap_applies_and_errors_surface_with_context() {
        let b = built(5000);
        let mut out = Conn::new(MemStream::new(vec![]));
        out.send_pack(&b).unwrap();
        assert!(Conn::new(MemStream::new(out.into_inner().output))
            .recv_pack(100)
            .is_err());
        let mut e = Conn::new(MemStream::new(vec![]));
        e.send_error(ErrorCode::ReadOnly, "go away").unwrap();
        let err = Conn::new(MemStream::new(e.into_inner().output))
            .recv_reply()
            .unwrap_err();
        assert!(
            err.to_string().contains("read-only") && err.to_string().contains("go away"),
            "{err}"
        );
    }
}
