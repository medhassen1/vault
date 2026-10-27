//! The Vault server: serves repositories under a root directory over TCP.
//!
//! One thread handles each connection. A connection starts with a `Hello`
//! naming a repository path relative to the root and presenting the shared
//! token (if the server has one); after that the client may list refs,
//! fetch and, unless the server is read-only, push.
//!
//! The protocol is not encrypted. Run it on a trusted network or behind a
//! tunnel, and treat the token as a coarse access control, not a secret
//! channel.

use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::conn::{Conn, MAX_PACK_BYTES};
use crate::error::{Error, Result};
use crate::negotiate;
use crate::proto::{ErrorCode, Message, VERSION};
use crate::receive;
use crate::refs::Head;
use crate::repo::{Repo, VAULT_DIR};
use crate::sha256;
use crate::thinpack::{self, Limits};

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct ServeOptions {
    /// Directory under which repositories are served.
    pub root: PathBuf,
    /// Address to listen on, e.g. `127.0.0.1:4177` (port 0 picks a free one).
    pub addr: String,
    /// Refuse all pushes.
    pub read_only: bool,
    /// Shared secret clients must present. `None` means open access.
    pub token: Option<String>,
    pub max_connections: usize,
    /// Per-read and per-write network timeout.
    pub io_timeout: Duration,
    pub max_pack_bytes: usize,
    pub limits: Limits,
    pub log: Option<LogFn>,
}

impl ServeOptions {
    pub fn new(root: impl Into<PathBuf>) -> ServeOptions {
        ServeOptions {
            root: root.into(),
            addr: "127.0.0.1:4177".to_string(),
            read_only: false,
            token: None,
            max_connections: 32,
            io_timeout: Duration::from_secs(30),
            max_pack_bytes: MAX_PACK_BYTES,
            limits: Limits::default(),
            log: None,
        }
    }
}

/// A live connection, kept so shutdown can close idle ones.
struct ConnEntry {
    id: usize,
    stream: TcpStream,
    /// True while a request is being handled.
    busy: Arc<AtomicBool>,
}

struct Shared {
    root: PathBuf,
    opts: ServeOptions,
    active: AtomicUsize,
    served: AtomicUsize,
    stop: AtomicBool,
    next_id: AtomicUsize,
    conns: Mutex<Vec<ConnEntry>>,
}

impl Shared {
    fn log(&self, msg: &str) {
        if let Some(f) = &self.opts.log {
            f(msg);
        }
    }
}

/// A running server. Dropping it without `shutdown` leaves the threads
/// running until the process exits.
pub struct Server {
    addr: SocketAddr,
    shared: Arc<Shared>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl Server {
    pub fn start(opts: ServeOptions) -> Result<Server> {
        let root = opts
            .root
            .canonicalize()
            .map_err(|e| Error::invalid(format!("cannot serve {}: {e}", opts.root.display())))?;
        let listener = TcpListener::bind(&opts.addr)
            .map_err(|e| Error::invalid(format!("cannot listen on {}: {e}", opts.addr)))?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            root,
            opts,
            active: AtomicUsize::new(0),
            served: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            next_id: AtomicUsize::new(0),
            conns: Mutex::new(Vec::new()),
        });
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let accept = {
            let shared = Arc::clone(&shared);
            let workers = Arc::clone(&workers);
            thread::spawn(move || accept_loop(listener, shared, workers))
        };
        Ok(Server {
            addr,
            shared,
            accept: Some(accept),
            workers,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Connections that have been fully handled so far.
    pub fn served(&self) -> usize {
        self.shared.served.load(Ordering::SeqCst)
    }

    pub fn active(&self) -> usize {
        self.shared.active.load(Ordering::SeqCst)
    }

    /// Block until at least `n` connections have been handled.
    pub fn wait_served(&self, n: usize) {
        while self.served() < n && !self.shared.stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stop accepting, let running connections finish (up to `grace`) and
    /// join every thread.
    pub fn shutdown(mut self, grace: Duration) {
        self.shared.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept so it notices the flag.
        let _ = TcpStream::connect_timeout(&self.wake_addr(), Duration::from_secs(1));
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
        // Idle connections are closed at once; ones in the middle of a
        // request get until the deadline to finish, then are cut off.
        let deadline = Instant::now() + grace;
        loop {
            let remaining = {
                let conns = self.shared.conns.lock().unwrap();
                let past = Instant::now() >= deadline;
                for c in conns.iter() {
                    if past || !c.busy.load(Ordering::SeqCst) {
                        let _ = c.stream.shutdown(Shutdown::Both);
                    }
                }
                conns.len()
            };
            if remaining == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            if Instant::now() > deadline + Duration::from_secs(2) {
                break;
            }
        }
        let handles: Vec<JoinHandle<()>> = std::mem::take(&mut *self.workers.lock().unwrap());
        for h in handles {
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }

    fn wake_addr(&self) -> SocketAddr {
        let mut a = self.addr;
        if a.ip().is_unspecified() {
            a.set_ip(if a.is_ipv4() {
                std::net::Ipv4Addr::LOCALHOST.into()
            } else {
                std::net::Ipv6Addr::LOCALHOST.into()
            });
        }
        a
    }
}

fn accept_loop(
    listener: TcpListener,
    shared: Arc<Shared>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
) {
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { continue };
        if shared.active.load(Ordering::SeqCst) >= shared.opts.max_connections {
            let mut c = Conn::new(&stream);
            let _ = c.send_error(ErrorCode::Busy, "too many connections");
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        shared.active.fetch_add(1, Ordering::SeqCst);
        let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
        let busy = Arc::new(AtomicBool::new(false));
        if let Ok(clone) = stream.try_clone() {
            shared.conns.lock().unwrap().push(ConnEntry {
                id,
                stream: clone,
                busy: Arc::clone(&busy),
            });
        }
        let s = Arc::clone(&shared);
        let handle = thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| connection(&stream, &s, &busy)));
            if outcome.is_err() {
                s.log("a connection handler panicked");
            }
            let _ = stream.shutdown(Shutdown::Both);
            s.conns.lock().unwrap().retain(|c| c.id != id);
            s.active.fetch_sub(1, Ordering::SeqCst);
            s.served.fetch_add(1, Ordering::SeqCst);
        });
        let mut w = workers.lock().unwrap();
        w.retain(|h| !h.is_finished());
        w.push(handle);
    }
}

/// Compare secrets without leaking where they differ or how long they are.
pub fn tokens_match(expected: &str, given: &str) -> bool {
    let a = sha256::digest(expected.as_bytes());
    let b = sha256::digest(given.as_bytes());
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

/// Map a client-supplied repository path onto a repository under `root`.
pub fn resolve_repo(root: &Path, rel: &str) -> Result<Repo> {
    let bad = || Error::not_found("repository");
    if rel.contains(['\0', '\\']) || rel.len() > 1024 {
        return Err(bad());
    }
    let mut path = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        let comp = Path::new(part).components().next();
        if part == VAULT_DIR || !matches!(comp, Some(Component::Normal(_))) {
            return Err(bad());
        }
        path.push(part);
    }
    let real = path.canonicalize().map_err(|_| bad())?;
    if !real.starts_with(root) {
        return Err(bad());
    }
    Repo::open(&real).map_err(|_| bad())
}

fn code_for(e: &Error) -> ErrorCode {
    match e {
        Error::NotFound(_) => ErrorCode::NotFound,
        Error::Invalid(_) | Error::Protocol(_) => ErrorCode::BadRequest,
        _ => ErrorCode::Internal,
    }
}

/// What a client may be told about a failure. Internal details (paths, I/O
/// errors) stay in the server log.
fn public_message(e: &Error) -> String {
    match e {
        Error::NotFound(m) => format!("not found: {m}"),
        Error::Invalid(m) => m.clone(),
        Error::Protocol(m) => format!("protocol error: {m}"),
        _ => "internal error".to_string(),
    }
}

fn connection(stream: &TcpStream, shared: &Shared, busy: &AtomicBool) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let _ = stream.set_read_timeout(Some(shared.opts.io_timeout));
    let _ = stream.set_write_timeout(Some(shared.opts.io_timeout));
    let _ = stream.set_nodelay(true);
    let mut conn = Conn::new(stream);
    if let Err(e) = session(&mut conn, shared, busy) {
        shared.log(&format!("{peer}: {e}"));
        let _ = conn.send_error(code_for(&e), &public_message(&e));
    }
}

fn session(conn: &mut Conn<&TcpStream>, shared: &Shared, busy: &AtomicBool) -> Result<()> {
    let hello = match conn.recv_opt()? {
        None => return Ok(()),
        Some(m) => m,
    };
    let Message::Hello {
        version,
        repo,
        token,
    } = hello
    else {
        return Err(Error::protocol("the first message must be Hello"));
    };
    if version != VERSION {
        return Err(Error::invalid(format!(
            "unsupported protocol version {version}; this server speaks {VERSION}"
        )));
    }
    if let Some(expected) = &shared.opts.token {
        if !tokens_match(expected, &token) {
            thread::sleep(Duration::from_millis(250));
            conn.send_error(ErrorCode::AuthFailed, "invalid token")?;
            shared.log("rejected a connection with a bad token");
            return Ok(());
        }
    }
    let repo = resolve_repo(&shared.root, &repo)?;
    conn.send(&Message::HelloOk {
        version: VERSION,
        writable: !shared.opts.read_only,
    })?;
    loop {
        let msg = conn.recv_opt()?;
        busy.store(true, Ordering::SeqCst);
        let done = handle(conn, shared, &repo, msg);
        busy.store(false, Ordering::SeqCst);
        if done? {
            return Ok(());
        }
    }
}

/// Handle one request. `Ok(true)` ends the session.
fn handle(
    conn: &mut Conn<&TcpStream>,
    shared: &Shared,
    repo: &Repo,
    msg: Option<Message>,
) -> Result<bool> {
    {
        match msg {
            None | Some(Message::Bye) => return Ok(true),
            Some(Message::ListRefs) => conn.send(&list_refs(repo)?)?,
            Some(Message::Fetch { wants, haves }) => {
                let sel = negotiate::select(&repo.store, &wants, &haves)?;
                let built = thinpack::build(&repo.store, &sel)?;
                conn.send_pack(&built)?;
            }
            Some(Message::Push { updates }) => {
                if shared.opts.read_only {
                    return Err(Error::invalid("this server is read-only"));
                }
                let (data, count) = conn.recv_pack(shared.opts.max_pack_bytes)?;
                let objects = thinpack::parse(&repo.store, &data, count, &shared.opts.limits)?;
                let results = receive::receive_push(repo, &updates, &objects)?;
                for r in &results {
                    match &r.error {
                        None => shared.log(&format!("updated {}", r.name)),
                        Some(e) => shared.log(&format!("rejected {}: {e}", r.name)),
                    }
                }
                conn.send(&Message::PushResult { results })?;
            }
            Some(other) => {
                return Err(Error::protocol(format!(
                    "unexpected message type {}",
                    other.type_code()
                )));
            }
        }
    }
    Ok(false)
}

fn list_refs(repo: &Repo) -> Result<Message> {
    let mut refs: Vec<(String, crate::id::Id)> = Vec::new();
    for (n, id) in repo.branches()? {
        refs.push((format!("refs/heads/{n}"), id));
    }
    for (n, id) in repo.tags()? {
        refs.push((format!("refs/tags/{n}"), id));
    }
    let head = match repo.head() {
        Ok(Head::Branch(b)) => Some(b),
        _ => None,
    };
    Ok(Message::Refs { head, refs })
}

/// Write a line to stderr; handy as a `ServeOptions::log` callback.
pub fn log_to_stderr() -> LogFn {
    Arc::new(|m: &str| {
        let _ = writeln!(std::io::stderr(), "vault serve: {m}");
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::Client;
    use crate::proto::Update;
    use crate::remote::Url;
    use crate::store::temp_dir;
    use crate::testutil::{commit_file, repo};

    /// A server over a root directory holding one repository named `proj`.
    struct Fixture {
        root: PathBuf,
        server: Option<Server>,
        origin: Repo,
    }

    fn fixture(name: &str, tweak: impl FnOnce(&mut ServeOptions)) -> Fixture {
        let root = temp_dir(name);
        let origin = Repo::init(&root.join("proj")).unwrap();
        origin.config_set("user.name", "T").unwrap();
        origin.config_set("user.email", "t@t").unwrap();
        origin.set_head_branch("parking").unwrap();
        let mut o = ServeOptions::new(&root);
        o.addr = "127.0.0.1:0".into();
        tweak(&mut o);
        let server = Server::start(o).unwrap();
        Fixture {
            root,
            server: Some(server),
            origin,
        }
    }

    impl Fixture {
        fn url(&self, path: &str) -> Url {
            Url {
                host: "127.0.0.1".into(),
                port: self.server.as_ref().unwrap().local_addr().port(),
                path: path.into(),
            }
        }

        fn client(&self, path: &str, token: &str) -> Result<Client<TcpStream>> {
            Client::connect(&self.url(path), token, Duration::from_secs(5))
        }

        fn stop(mut self) {
            self.server.take().unwrap().shutdown(Duration::from_secs(5));
        }
    }

    #[test]
    fn lists_refs_and_head() {
        let f = fixture("srv-refs", |_| {});
        let c1 = commit_file(&f.origin, "a.txt", "1\n", "one");
        f.origin.write_ref("refs/heads/main", &c1).unwrap();
        f.origin.write_ref("refs/tags/v1", &c1).unwrap();
        let mut c = f.client("proj", "").unwrap();
        assert!(c.writable);
        let refs = c.list_refs().unwrap();
        assert_eq!(refs.head.as_deref(), Some("parking"));
        assert_eq!(refs.get("refs/heads/main"), Some(c1));
        assert_eq!(refs.tags().count(), 1);
        c.close();
        f.stop();
    }

    #[test]
    fn fetch_transfers_only_what_is_missing() {
        let f = fixture("srv-fetch", |_| {});
        let c1 = commit_file(&f.origin, "a.txt", &"x\n".repeat(500), "one");
        let c2 = commit_file(
            &f.origin,
            "a.txt",
            &format!("{}y\n", "x\n".repeat(500)),
            "two",
        );
        f.origin.write_ref("refs/heads/main", &c2).unwrap();
        let local = repo("srv-fetch-local");
        let mut c = f.client("proj", "").unwrap();
        let all = c.fetch(&local.store, &[c2], &[]).unwrap();
        thinpack::store_all(&local.store, &all).unwrap();
        let again = c.fetch(&local.store, &[c2], &[c2]).unwrap();
        assert!(again.is_empty());
        // Ask for the older state first on a fresh store, then the newer one.
        let other = repo("srv-fetch-other");
        let first = c.fetch(&other.store, &[c1], &[]).unwrap();
        thinpack::store_all(&other.store, &first).unwrap();
        let delta = c.fetch(&other.store, &[c2], &[c1]).unwrap();
        assert_eq!(
            delta
                .iter()
                .filter(|u| u.kind == crate::object::Kind::Commit)
                .count(),
            1
        );
        assert!(other.store.contains(&c1) && !other.store.contains(&c2));
        thinpack::store_all(&other.store, &delta).unwrap();
        assert!(other.store.contains(&c2));
        f.stop();
    }

    #[test]
    fn push_creates_and_fast_forwards_and_rejects_the_rest() {
        let f = fixture("srv-push", |_| {});
        let local = repo("srv-push-local");
        let c1 = commit_file(&local, "a.txt", "1\n", "one");
        let c2 = commit_file(&local, "a.txt", "2\n", "two");
        let up = |old, new| Update {
            name: "refs/heads/main".into(),
            old,
            new,
            force: false,
            check_old: false,
        };
        let mut c = f.client("proj", "").unwrap();
        let r = c.push(&local.store, &[up(None, Some(c1))], &[]).unwrap();
        assert_eq!(r[0].error, None);
        assert_eq!(f.origin.read_ref("refs/heads/main").unwrap(), Some(c1));
        let r = c
            .push(&local.store, &[up(Some(c1), Some(c2))], &[c1])
            .unwrap();
        assert_eq!(r[0].error, None);
        assert_eq!(f.origin.read_ref("refs/heads/main").unwrap(), Some(c2));
        let r = c
            .push(&local.store, &[up(Some(c2), Some(c1))], &[c2])
            .unwrap();
        assert!(r[0].error.as_deref().unwrap().contains("non-fast-forward"));
        assert_eq!(f.origin.read_ref("refs/heads/main").unwrap(), Some(c2));
        f.stop();
    }

    #[test]
    fn a_read_only_server_refuses_pushes() {
        let f = fixture("srv-ro", |o| o.read_only = true);
        let local = repo("srv-ro-local");
        let c1 = commit_file(&local, "a", "1\n", "one");
        let mut c = f.client("proj", "").unwrap();
        assert!(!c.writable);
        let u = Update {
            name: "refs/heads/main".into(),
            old: None,
            new: Some(c1),
            force: false,
            check_old: false,
        };
        assert!(c.push(&local.store, &[u], &[]).is_err());
        assert!(f.origin.read_ref("refs/heads/main").unwrap().is_none());
        f.stop();
    }

    #[test]
    fn tokens_are_enforced() {
        let f = fixture("srv-token", |o| o.token = Some("sesame".into()));
        let err = f
            .client("proj", "wrong")
            .err()
            .expect("bad token must fail");
        assert!(err.to_string().contains("authentication"), "{err}");
        assert!(f.client("proj", "").is_err());
        assert!(f.client("proj", "sesame").is_ok());
        assert!(tokens_match("a", "a") && !tokens_match("a", "b") && !tokens_match("a", ""));
        f.stop();
    }

    #[test]
    fn paths_cannot_escape_the_root_or_name_unknown_repos() {
        let f = fixture("srv-paths", |_| {});
        let outside = temp_dir("srv-paths-outside");
        Repo::init(&outside.join("secret")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret"), f.root.join("link")).unwrap();
        for bad in [
            "..",
            "../proj",
            "proj/../../x",
            "/etc",
            "missing",
            "proj/.vault",
            ".vault",
            "link",
            "proj\\x",
            "proj/\0",
        ] {
            assert!(f.client(bad, "").is_err(), "{bad:?} was accepted");
        }
        assert!(f.client("proj/", "").is_ok());
        assert!(f.client("./proj", "").is_err());
        f.stop();
    }

    #[test]
    fn many_clients_at_once_and_clean_shutdown() {
        let f = fixture("srv-many", |_| {});
        let c1 = commit_file(&f.origin, "a", "1\n", "one");
        f.origin.write_ref("refs/heads/main", &c1).unwrap();
        let url = f.url("proj");
        let threads: Vec<_> = (0..12)
            .map(|_| {
                let url = url.clone();
                thread::spawn(move || {
                    let mut c = Client::connect(&url, "", Duration::from_secs(5)).unwrap();
                    for _ in 0..5 {
                        assert_eq!(c.list_refs().unwrap().refs.len(), 2); // parking + main
                    }
                    c.close();
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let server = f.server.as_ref().unwrap();
        server.wait_served(12);
        assert_eq!(server.active(), 0);
        f.stop();
    }

    #[test]
    fn too_many_connections_get_a_busy_error() {
        let f = fixture("srv-busy", |o| o.max_connections = 1);
        let held = f.client("proj", "").unwrap();
        let second = f.client("proj", "");
        assert!(
            second.is_err(),
            "the second connection should be refused while the first is open"
        );
        drop(held);
        f.stop();
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    use crate::client::Client;
    use crate::remote::Url;
    use crate::store::temp_dir;

    #[test]
    fn shutdown_closes_idle_connections_promptly() {
        let root = temp_dir("srv-shutdown");
        Repo::init(&root.join("proj")).unwrap();
        let mut o = ServeOptions::new(&root);
        o.addr = "127.0.0.1:0".into();
        let server = Server::start(o).unwrap();
        let url = Url {
            host: "127.0.0.1".into(),
            port: server.local_addr().port(),
            path: "proj".into(),
        };
        let mut idle = Client::connect(&url, "", Duration::from_secs(5)).unwrap();
        idle.list_refs().unwrap();
        let started = Instant::now();
        server.shutdown(Duration::from_secs(10));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "shutdown took {:?}",
            started.elapsed()
        );
        assert!(
            idle.list_refs().is_err(),
            "the idle connection should have been closed"
        );
        assert!(
            Client::connect(&url, "", Duration::from_millis(500)).is_err(),
            "the port should be closed"
        );
    }
}
