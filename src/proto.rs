//! Messages of the Vault network protocol (version 1).
//!
//! A session is a sequence of frames (see `frame`). The client speaks first:
//!
//! ```text
//! client                                server
//!   Hello{version, repo, token} ------>
//!                              <------  HelloOk{version, writable}  | Error
//!   ListRefs ------------------------>
//!                              <------  Refs{head, refs}
//!   Fetch{wants, haves} ------------->
//!                              <------  PackData* PackEnd{count, sha256}
//!   Push{updates} + PackData* PackEnd ->
//!                              <------  PushResult{per-ref status}
//!   Bye ------------------------------>
//! ```
//!
//! Any request may be answered with `Error{code, message}` instead.

use crate::error::{Error, Result};
use crate::id::Id;
use crate::wire::{Reader, Writer};

pub const VERSION: u32 = 1;

// Frame type codes.
pub const T_HELLO: u8 = 1;
pub const T_HELLO_OK: u8 = 2;
pub const T_ERROR: u8 = 3;
pub const T_LIST_REFS: u8 = 4;
pub const T_REFS: u8 = 5;
pub const T_FETCH: u8 = 6;
pub const T_PACK_DATA: u8 = 7;
pub const T_PACK_END: u8 = 8;
pub const T_PUSH: u8 = 9;
pub const T_PUSH_RESULT: u8 = 10;
pub const T_BYE: u8 = 11;

/// Longest list the protocol accepts in one message.
pub const MAX_LIST: usize = 1_000_000;

/// Machine-readable error classes carried by `Error` messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest = 1,
    AuthFailed = 2,
    NotFound = 3,
    ReadOnly = 4,
    Busy = 5,
    Internal = 6,
}

impl ErrorCode {
    pub fn from_u8(v: u8) -> ErrorCode {
        match v {
            1 => ErrorCode::BadRequest,
            2 => ErrorCode::AuthFailed,
            3 => ErrorCode::NotFound,
            4 => ErrorCode::ReadOnly,
            5 => ErrorCode::Busy,
            _ => ErrorCode::Internal,
        }
    }
}

/// One requested ref change in a push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Update {
    pub name: String,
    /// What the client believes the ref currently points at (`None`: absent).
    pub old: Option<Id>,
    /// The new value (`None`: delete the ref).
    pub new: Option<Id>,
    /// Allow a non-fast-forward update. The `old` check still applies when
    /// `check_old` is set (force-with-lease).
    pub force: bool,
    pub check_old: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateResult {
    pub name: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Hello {
        version: u32,
        repo: String,
        token: String,
    },
    HelloOk {
        version: u32,
        writable: bool,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
    ListRefs,
    Refs {
        head: Option<String>,
        refs: Vec<(String, Id)>,
    },
    Fetch {
        wants: Vec<Id>,
        haves: Vec<Id>,
    },
    PackData(Vec<u8>),
    PackEnd {
        objects: u32,
        sha256: Id,
    },
    Push {
        updates: Vec<Update>,
    },
    PushResult {
        results: Vec<UpdateResult>,
    },
    Bye,
}

impl Message {
    pub fn type_code(&self) -> u8 {
        match self {
            Message::Hello { .. } => T_HELLO,
            Message::HelloOk { .. } => T_HELLO_OK,
            Message::Error { .. } => T_ERROR,
            Message::ListRefs => T_LIST_REFS,
            Message::Refs { .. } => T_REFS,
            Message::Fetch { .. } => T_FETCH,
            Message::PackData(_) => T_PACK_DATA,
            Message::PackEnd { .. } => T_PACK_END,
            Message::Push { .. } => T_PUSH,
            Message::PushResult { .. } => T_PUSH_RESULT,
            Message::Bye => T_BYE,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Message::Hello {
                version,
                repo,
                token,
            } => {
                w.u32(*version).str(repo).str(token);
            }
            Message::HelloOk { version, writable } => {
                w.u32(*version).u8(*writable as u8);
            }
            Message::Error { code, message } => {
                w.u8(*code as u8).str(message);
            }
            Message::ListRefs | Message::Bye => {}
            Message::Refs { head, refs } => {
                match head {
                    Some(h) => w.u8(1).str(h),
                    None => w.u8(0),
                };
                w.u32(refs.len() as u32);
                for (name, id) in refs {
                    w.str(name).id(id);
                }
            }
            Message::Fetch { wants, haves } => {
                w.u32(wants.len() as u32);
                for id in wants {
                    w.id(id);
                }
                w.u32(haves.len() as u32);
                for id in haves {
                    w.id(id);
                }
            }
            Message::PackData(chunk) => {
                return chunk.clone();
            }
            Message::PackEnd { objects, sha256 } => {
                w.u32(*objects).id(sha256);
            }
            Message::Push { updates } => {
                w.u32(updates.len() as u32);
                for u in updates {
                    w.str(&u.name).opt_id(u.old.as_ref()).opt_id(u.new.as_ref());
                    w.u8(u.force as u8).u8(u.check_old as u8);
                }
            }
            Message::PushResult { results } => {
                w.u32(results.len() as u32);
                for r in results {
                    w.str(&r.name);
                    match &r.error {
                        Some(e) => w.u8(1).str(e),
                        None => w.u8(0),
                    };
                }
            }
        }
        w.finish()
    }

    pub fn decode(kind: u8, payload: &[u8]) -> Result<Message> {
        if kind == T_PACK_DATA {
            return Ok(Message::PackData(payload.to_vec()));
        }
        let mut r = Reader::new(payload);
        let msg = match kind {
            T_HELLO => Message::Hello {
                version: r.u32()?,
                repo: r.str()?.to_string(),
                token: r.str()?.to_string(),
            },
            T_HELLO_OK => Message::HelloOk {
                version: r.u32()?,
                writable: flag(r.u8()?)?,
            },
            T_ERROR => Message::Error {
                code: ErrorCode::from_u8(r.u8()?),
                message: r.str()?.to_string(),
            },
            T_LIST_REFS => Message::ListRefs,
            T_BYE => Message::Bye,
            T_REFS => {
                let head = match r.u8()? {
                    0 => None,
                    1 => Some(r.str()?.to_string()),
                    other => return Err(Error::protocol(format!("bad head marker {other}"))),
                };
                let n = list_len(&mut r, 4 + 32)?;
                let mut refs = Vec::with_capacity(n);
                for _ in 0..n {
                    refs.push((r.str()?.to_string(), r.id()?));
                }
                Message::Refs { head, refs }
            }
            T_FETCH => {
                let n = list_len(&mut r, 32)?;
                let mut wants = Vec::with_capacity(n);
                for _ in 0..n {
                    wants.push(r.id()?);
                }
                let m = list_len(&mut r, 32)?;
                let mut haves = Vec::with_capacity(m);
                for _ in 0..m {
                    haves.push(r.id()?);
                }
                Message::Fetch { wants, haves }
            }
            T_PACK_END => Message::PackEnd {
                objects: r.u32()?,
                sha256: r.id()?,
            },
            T_PUSH => {
                let n = list_len(&mut r, 4 + 1 + 1 + 2)?;
                let mut updates = Vec::with_capacity(n);
                for _ in 0..n {
                    updates.push(Update {
                        name: r.str()?.to_string(),
                        old: r.opt_id()?,
                        new: r.opt_id()?,
                        force: flag(r.u8()?)?,
                        check_old: flag(r.u8()?)?,
                    });
                }
                Message::Push { updates }
            }
            T_PUSH_RESULT => {
                let n = list_len(&mut r, 4 + 1)?;
                let mut results = Vec::with_capacity(n);
                for _ in 0..n {
                    let name = r.str()?.to_string();
                    let error = match r.u8()? {
                        0 => None,
                        1 => Some(r.str()?.to_string()),
                        other => return Err(Error::protocol(format!("bad result marker {other}"))),
                    };
                    results.push(UpdateResult { name, error });
                }
                Message::PushResult { results }
            }
            other => return Err(Error::protocol(format!("unknown message type {other}"))),
        };
        r.finish()?;
        Ok(msg)
    }
}

fn flag(v: u8) -> Result<bool> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(Error::protocol(format!("bad flag byte {other}"))),
    }
}

fn list_len(r: &mut Reader<'_>, min_item: usize) -> Result<usize> {
    let n = r.count(min_item)?;
    if n > MAX_LIST {
        return Err(Error::protocol(format!("list of {n} items is too long")));
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> Id {
        Id([b; 32])
    }

    fn samples() -> Vec<Message> {
        vec![
            Message::Hello {
                version: VERSION,
                repo: "team/app".into(),
                token: "s3cret".into(),
            },
            Message::HelloOk {
                version: 1,
                writable: true,
            },
            Message::Error {
                code: ErrorCode::ReadOnly,
                message: "no pushing".into(),
            },
            Message::ListRefs,
            Message::Refs {
                head: Some("main".into()),
                refs: vec![
                    ("refs/heads/main".into(), id(1)),
                    ("refs/tags/v1".into(), id(2)),
                ],
            },
            Message::Refs {
                head: None,
                refs: vec![],
            },
            Message::Fetch {
                wants: vec![id(1), id(2)],
                haves: vec![id(3)],
            },
            Message::PackData(vec![1, 2, 3, 4]),
            Message::PackEnd {
                objects: 17,
                sha256: id(9),
            },
            Message::Push {
                updates: vec![
                    Update {
                        name: "refs/heads/main".into(),
                        old: Some(id(1)),
                        new: Some(id(2)),
                        force: false,
                        check_old: true,
                    },
                    Update {
                        name: "refs/heads/gone".into(),
                        old: None,
                        new: None,
                        force: true,
                        check_old: false,
                    },
                ],
            },
            Message::PushResult {
                results: vec![
                    UpdateResult {
                        name: "refs/heads/main".into(),
                        error: None,
                    },
                    UpdateResult {
                        name: "refs/heads/x".into(),
                        error: Some("rejected".into()),
                    },
                ],
            },
            Message::Bye,
        ]
    }

    #[test]
    fn every_message_round_trips() {
        for m in samples() {
            let bytes = m.encode();
            assert_eq!(Message::decode(m.type_code(), &bytes).unwrap(), m);
        }
    }

    #[test]
    fn truncated_messages_never_panic_and_mostly_fail() {
        for m in samples() {
            let bytes = m.encode();
            for cut in 0..bytes.len() {
                let _ = Message::decode(m.type_code(), &bytes[..cut]);
            }
        }
        let bytes = Message::Fetch {
            wants: vec![id(1)],
            haves: vec![],
        }
        .encode();
        assert!(Message::decode(T_FETCH, &bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn trailing_bytes_and_unknown_types_are_rejected() {
        let mut bytes = Message::Bye.encode();
        bytes.push(0);
        assert!(Message::decode(T_BYE, &bytes).is_err());
        assert!(Message::decode(200, &[]).is_err());
        assert!(Message::decode(T_HELLO_OK, &[0, 0, 0, 1, 7]).is_err());
    }

    #[test]
    fn a_list_count_that_cannot_fit_is_rejected_before_allocating() {
        let mut w = Writer::new();
        w.u32(u32::MAX);
        assert!(Message::decode(T_FETCH, &w.finish()).is_err());
    }
}
