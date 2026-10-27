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

struct Shared {
    root: PathBuf,
    opts: ServeOptions,
    active: AtomicUsize,
    served: AtomicUsize,
    stop: AtomicBool,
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
        });
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let accept = {
            let shared = Arc::clone(&shared);
            let workers = Arc::clone(&workers);
            thread::spawn(move || accept_loop(listener, shared, workers))
        };
        Ok(Server { addr, shared, accept: Some(accept), workers })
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
        let deadline = Instant::now() + grace;
        let handles: Vec<JoinHandle<()>> = std::mem::take(&mut *self.workers.lock().unwrap());
        for h in handles {
            while !h.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            }
        }
    }

    fn wake_addr(&self) -> SocketAddr {
        let mut a = self.addr;
        if a.ip().is_unspecified() {
            a.set_ip(if a.is_ipv4() { std::net::Ipv4Addr::LOCALHOST.into() } else { std::net::Ipv6Addr::LOCALHOST.into() });
        }
        a
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>, workers: Arc<Mutex<Vec<JoinHandle<()>>>>) {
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
        let s = Arc::clone(&shared);
        let handle = thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| connection(&stream, &s)));
            if outcome.is_err() {
                s.log("a connection handler panicked");
            }
            let _ = stream.shutdown(Shutdown::Both);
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
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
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

fn connection(stream: &TcpStream, shared: &Shared) {
    let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
    let _ = stream.set_read_timeout(Some(shared.opts.io_timeout));
    let _ = stream.set_write_timeout(Some(shared.opts.io_timeout));
    let _ = stream.set_nodelay(true);
    let mut conn = Conn::new(stream);
    if let Err(e) = session(&mut conn, shared) {
        shared.log(&format!("{peer}: {e}"));
        let _ = conn.send_error(code_for(&e), &public_message(&e));
    }
}

fn session(conn: &mut Conn<&TcpStream>, shared: &Shared) -> Result<()> {
    let hello = match conn.recv_opt()? {
        None => return Ok(()),
        Some(m) => m,
    };
    let Message::Hello { version, repo, token } = hello else {
        return Err(Error::protocol("the first message must be Hello"));
    };
    if version != VERSION {
        return Err(Error::invalid(format!("unsupported protocol version {version}; this server speaks {VERSION}")));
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
    conn.send(&Message::HelloOk { version: VERSION, writable: !shared.opts.read_only })?;
    loop {
        match conn.recv_opt()? {
            None | Some(Message::Bye) => return Ok(()),
            Some(Message::ListRefs) => conn.send(&list_refs(&repo)?)?,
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
                let results = receive::receive_push(&repo, &updates, &objects)?;
                for r in &results {
                    match &r.error {
                        None => shared.log(&format!("updated {}", r.name)),
                        Some(e) => shared.log(&format!("rejected {}: {e}", r.name)),
                    }
                }
                conn.send(&Message::PushResult { results })?;
            }
            Some(other) => {
                return Err(Error::protocol(format!("unexpected message type {}", other.type_code())));
            }
        }
    }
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
