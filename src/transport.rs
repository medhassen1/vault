//! Where a remote lives: on a server reached over TCP, or in another
//! repository on this machine. Both speak the same operations, so `fetch`,
//! `push`, `pull` and `clone` do not care which they are using.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::client::{Client, RemoteRefs};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::negotiate;
use crate::proto::{Update, UpdateResult};
use crate::receive;
use crate::refs::Head;
use crate::remote::Url;
use crate::repo::Repo;
use crate::store::Store;
use crate::thinpack::{self, Limits, Unpacked};

/// The operations every kind of remote supports.
pub trait Transport {
    fn writable(&self) -> bool;
    fn list_refs(&mut self) -> Result<RemoteRefs>;
    /// Objects behind `wants` that are not behind `haves`, verified but not stored.
    fn fetch(&mut self, store: &Store, wants: &[Id], haves: &[Id]) -> Result<Vec<Unpacked>>;
    /// Send the objects behind the updates' new values and apply the updates.
    fn push(
        &mut self,
        store: &Store,
        updates: &[Update],
        remote_tips: &[Id],
    ) -> Result<Vec<UpdateResult>>;
    fn close(self: Box<Self>) {}
}

impl<S: Read + Write> Transport for Client<S> {
    fn writable(&self) -> bool {
        self.writable
    }
    fn list_refs(&mut self) -> Result<RemoteRefs> {
        Client::list_refs(self)
    }
    fn fetch(&mut self, store: &Store, wants: &[Id], haves: &[Id]) -> Result<Vec<Unpacked>> {
        Client::fetch(self, store, wants, haves)
    }
    fn push(
        &mut self,
        store: &Store,
        updates: &[Update],
        remote_tips: &[Id],
    ) -> Result<Vec<UpdateResult>> {
        Client::push(self, store, updates, remote_tips)
    }
    fn close(self: Box<Self>) {
        Client::close(*self)
    }
}

/// A repository on the local file system. Objects still go through the
/// pack builder and verifier, so behaviour matches a network remote.
pub struct LocalTransport {
    remote: Repo,
}

impl LocalTransport {
    pub fn open(path: &Path) -> Result<LocalTransport> {
        let remote = Repo::open(path)
            .map_err(|_| Error::not_found(format!("repository at {}", path.display())))?;
        Ok(LocalTransport { remote })
    }
}

impl Transport for LocalTransport {
    fn writable(&self) -> bool {
        true
    }

    fn list_refs(&mut self) -> Result<RemoteRefs> {
        let mut refs: Vec<(String, Id)> = Vec::new();
        for (n, id) in self.remote.branches()? {
            refs.push((format!("refs/heads/{n}"), id));
        }
        for (n, id) in self.remote.tags()? {
            refs.push((format!("refs/tags/{n}"), id));
        }
        let head = match self.remote.head() {
            Ok(Head::Branch(b)) => Some(b),
            _ => None,
        };
        Ok(RemoteRefs { head, refs })
    }

    fn fetch(&mut self, store: &Store, wants: &[Id], haves: &[Id]) -> Result<Vec<Unpacked>> {
        let sel = negotiate::select(&self.remote.store, wants, haves)?;
        let built = thinpack::build(&self.remote.store, &sel)?;
        let objects = thinpack::parse(store, &built.bytes, built.objects, &Limits::default())?;
        thinpack::check_closed(store, &objects)?;
        Ok(objects)
    }

    fn push(
        &mut self,
        store: &Store,
        updates: &[Update],
        remote_tips: &[Id],
    ) -> Result<Vec<UpdateResult>> {
        let wants: Vec<Id> = updates.iter().filter_map(|u| u.new).collect();
        let sel = negotiate::select(store, &wants, remote_tips)?;
        let built = thinpack::build(store, &sel)?;
        let objects = thinpack::parse(
            &self.remote.store,
            &built.bytes,
            built.objects,
            &Limits::default(),
        )?;
        receive::receive_push(&self.remote, updates, &objects)
    }
}

/// Where a remote URL points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Net(Url),
    Local(PathBuf),
}

impl Target {
    /// `vault://host:port/path`, `file:///abs/path`, or a plain path.
    pub fn parse(text: &str) -> Result<Target> {
        if text.starts_with("vault://") {
            return Ok(Target::Net(Url::parse(text)?));
        }
        if let Some(rest) = text.strip_prefix("file://") {
            if !rest.starts_with('/') {
                return Err(Error::invalid(format!(
                    "file url {text:?} must use an absolute path"
                )));
            }
            return Ok(Target::Local(PathBuf::from(rest)));
        }
        if text.contains("://") || text.is_empty() {
            return Err(Error::invalid(format!(
                "unsupported remote url {text:?}; expected vault://host[:port]/path or a directory"
            )));
        }
        Ok(Target::Local(PathBuf::from(text)))
    }
}

/// The form of `url` to store in configuration: network URLs unchanged,
/// local paths made absolute relative to `cwd`.
pub fn normalize(url: &str, cwd: &Path) -> Result<String> {
    match Target::parse(url)? {
        Target::Net(_) => Ok(url.to_string()),
        Target::Local(p) => {
            let full = if p.is_absolute() { p } else { cwd.join(p) };
            let full = full
                .canonicalize()
                .map_err(|_| Error::not_found(format!("directory {}", full.display())))?;
            Ok(full.to_string_lossy().into_owned())
        }
    }
}

/// Open a connection to `url`. Relative local paths are taken relative to
/// `base` (the directory of the repository using the remote).
pub fn connect(
    url: &str,
    token: &str,
    base: &Path,
    timeout: Duration,
) -> Result<Box<dyn Transport>> {
    match Target::parse(url)? {
        Target::Net(u) => Ok(Box::new(Client::connect(&u, token, timeout)?)),
        Target::Local(p) => {
            let full = if p.is_absolute() { p } else { base.join(p) };
            Ok(Box::new(LocalTransport::open(&full)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::temp_dir;
    use crate::testutil::{commit_file, repo};

    #[test]
    fn targets_parse() {
        assert!(matches!(
            Target::parse("vault://h:1/x").unwrap(),
            Target::Net(_)
        ));
        assert_eq!(
            Target::parse("/srv/repo").unwrap(),
            Target::Local("/srv/repo".into())
        );
        assert_eq!(
            Target::parse("../repo").unwrap(),
            Target::Local("../repo".into())
        );
        assert_eq!(
            Target::parse("file:///srv/repo").unwrap(),
            Target::Local("/srv/repo".into())
        );
        for bad in ["", "file://relative", "http://x/y", "ssh://h/x"] {
            assert!(Target::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn normalisation_makes_local_paths_absolute_and_leaves_network_urls_alone() {
        let base = temp_dir("transport-norm");
        std::fs::create_dir_all(base.join("a/b")).unwrap();
        assert_eq!(normalize("vault://h:1/x", &base).unwrap(), "vault://h:1/x");
        let got = normalize("a/../a/b", &base).unwrap();
        assert_eq!(got, base.join("a/b").to_string_lossy());
        assert!(normalize("missing", &base).is_err());
    }

    #[test]
    fn a_local_transport_lists_fetches_and_pushes() {
        let remote = repo("transport-remote");
        remote.set_head_branch("parking").unwrap();
        let c1 = commit_file(&remote, "a.txt", "1\n", "one");
        remote.write_ref("refs/heads/main", &c1).unwrap();
        let mut t = LocalTransport::open(&remote.root).unwrap();
        assert!(t.writable());
        let refs = t.list_refs().unwrap();
        assert_eq!(refs.head.as_deref(), Some("parking"));
        assert_eq!(refs.get("refs/heads/main"), Some(c1));

        let local = repo("transport-local");
        let got = t.fetch(&local.store, &[c1], &[]).unwrap();
        thinpack::store_all(&local.store, &got).unwrap();
        assert!(local.store.contains(&c1));

        let c2 = commit_file(&local, "a.txt", "2\n", "two");
        local.write_ref("refs/heads/work", &c2).unwrap();
        let up = Update {
            name: "refs/heads/work".into(),
            old: None,
            new: Some(c2),
            force: false,
            check_old: true,
        };
        let res = t.push(&local.store, &[up], &[c1]).unwrap();
        assert_eq!(res[0].error, None);
        assert_eq!(remote.read_ref("refs/heads/work").unwrap(), Some(c2));
        assert!(remote.store.contains(&c2));
        assert!(LocalTransport::open(&temp_dir("transport-nothing")).is_err());
    }
}
