//! The client side of the protocol.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::conn::{Conn, MAX_PACK_BYTES};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::negotiate;
use crate::proto::{Message, Update, UpdateResult, VERSION};
use crate::remote::Url;
use crate::store::Store;
use crate::thinpack::{self, Limits, Unpacked};

/// What a server advertises.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRefs {
    /// The branch the server's HEAD points at.
    pub head: Option<String>,
    /// Full ref names (`refs/heads/main`, `refs/tags/v1`) and their targets.
    pub refs: Vec<(String, Id)>,
}

impl RemoteRefs {
    pub fn get(&self, name: &str) -> Option<Id> {
        self.refs.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    pub fn branches(&self) -> impl Iterator<Item = (&str, Id)> {
        self.refs
            .iter()
            .filter_map(|(n, id)| n.strip_prefix("refs/heads/").map(|b| (b, *id)))
    }

    pub fn tags(&self) -> impl Iterator<Item = (&str, Id)> {
        self.refs
            .iter()
            .filter_map(|(n, id)| n.strip_prefix("refs/tags/").map(|t| (t, *id)))
    }
}

pub struct Client<S: Read + Write> {
    conn: Conn<S>,
    /// Whether the server accepts pushes.
    pub writable: bool,
    pub limits: Limits,
    pub max_pack_bytes: usize,
}

impl Client<TcpStream> {
    /// Connect to `url`, authenticate and select the repository.
    pub fn connect(url: &Url, token: &str, timeout: Duration) -> Result<Client<TcpStream>> {
        let addrs: Vec<_> = url
            .address()
            .to_socket_addrs()
            .map_err(|e| Error::invalid(format!("cannot resolve {}: {e}", url.address())))?
            .collect();
        let mut last = None;
        for a in addrs {
            match TcpStream::connect_timeout(&a, timeout) {
                Ok(s) => {
                    s.set_read_timeout(Some(timeout * 6))?;
                    s.set_write_timeout(Some(timeout * 6))?;
                    let _ = s.set_nodelay(true);
                    return Client::handshake(s, &url.path, token);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(e) => Error::invalid(format!("cannot connect to {}: {e}", url.address())),
            None => Error::invalid(format!("{} has no addresses", url.address())),
        })
    }
}

impl<S: Read + Write> Client<S> {
    /// Run the `Hello` exchange over an already connected stream.
    pub fn handshake(stream: S, repo: &str, token: &str) -> Result<Client<S>> {
        let mut conn = Conn::new(stream);
        conn.send(&Message::Hello {
            version: VERSION,
            repo: repo.to_string(),
            token: token.to_string(),
        })?;
        match conn.recv_reply()? {
            Message::HelloOk { version, writable } if version == VERSION => Ok(Client {
                conn,
                writable,
                limits: Limits::default(),
                max_pack_bytes: MAX_PACK_BYTES,
            }),
            Message::HelloOk { version, .. } => Err(Error::protocol(format!(
                "server speaks protocol version {version}, this client speaks {VERSION}"
            ))),
            other => Err(Error::protocol(format!(
                "unexpected reply {} to Hello",
                other.type_code()
            ))),
        }
    }

    pub fn list_refs(&mut self) -> Result<RemoteRefs> {
        self.conn.send(&Message::ListRefs)?;
        match self.conn.recv_reply()? {
            Message::Refs { head, refs } => Ok(RemoteRefs { head, refs }),
            other => Err(Error::protocol(format!(
                "unexpected reply {} to ListRefs",
                other.type_code()
            ))),
        }
    }

    /// Ask for everything behind `wants` that is not behind `haves`. The
    /// objects are verified and checked for completeness but not stored.
    pub fn fetch(&mut self, store: &Store, wants: &[Id], haves: &[Id]) -> Result<Vec<Unpacked>> {
        self.conn.send(&Message::Fetch {
            wants: wants.to_vec(),
            haves: haves.to_vec(),
        })?;
        let (data, count) = self.conn.recv_pack(self.max_pack_bytes)?;
        let objects = thinpack::parse(store, &data, count, &self.limits)?;
        thinpack::check_closed(store, &objects)?;
        Ok(objects)
    }

    /// Send the objects behind the new values of `updates` (minus what the
    /// server already has, given its tips in `remote_tips`) and apply them.
    pub fn push(
        &mut self,
        store: &Store,
        updates: &[Update],
        remote_tips: &[Id],
    ) -> Result<Vec<UpdateResult>> {
        if !self.writable {
            return Err(Error::invalid("remote is read-only"));
        }
        let wants: Vec<Id> = updates.iter().filter_map(|u| u.new).collect();
        let selection = negotiate::select(store, &wants, remote_tips)?;
        let built = thinpack::build(store, &selection)?;
        self.conn.send(&Message::Push {
            updates: updates.to_vec(),
        })?;
        self.conn.send_pack(&built)?;
        match self.conn.recv_reply()? {
            Message::PushResult { results } if results.len() == updates.len() => Ok(results),
            Message::PushResult { .. } => Err(Error::protocol(
                "the server answered for a different number of refs",
            )),
            other => Err(Error::protocol(format!(
                "unexpected reply {} to Push",
                other.type_code()
            ))),
        }
    }

    /// Say goodbye politely; errors are irrelevant at this point.
    pub fn close(mut self) {
        let _ = self.conn.send(&Message::Bye);
    }
}
