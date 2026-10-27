//! Hostile and broken peers: the server must stay up, change nothing and
//! never panic; clients must not store anything from a failed transfer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use vault::client::Client;
use vault::conn::Conn;
use vault::frame;
use vault::id::Id;
use vault::proto::{self, ErrorCode, Message, Update};
use vault::remote::Url;
use vault::repo::Repo;
use vault::serve::{ServeOptions, Server};
use vault::stage::{self, CommitOptions};

fn temp(name: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vault-proto-{}-{}-{}",
        std::process::id(),
        name,
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

fn commit(r: &Repo, file: &str, content: &str, msg: &str, time: i64) -> Id {
    std::fs::write(r.root.join(file), content).unwrap();
    stage::add(r, &r.root, &[file.to_string()]).unwrap();
    let opts = CommitOptions {
        message: msg.into(),
        all: false,
        allow_empty: false,
        time: Some(time),
        amend: false,
    };
    stage::commit(r, &opts, &mut Vec::new()).unwrap()
}

fn new_repo(dir: &Path) -> Repo {
    let r = Repo::init(dir).unwrap();
    r.config_set("user.name", "T").unwrap();
    r.config_set("user.email", "t@example.com").unwrap();
    r
}

struct Fixture {
    root: PathBuf,
    origin: Repo,
    server: Option<Server>,
    port: u16,
}

impl Fixture {
    fn new(name: &str) -> Fixture {
        Fixture::with(name, |_| {})
    }

    fn with(name: &str, tweak: impl FnOnce(&mut ServeOptions)) -> Fixture {
        let root = temp(name);
        let origin = new_repo(&root.join("proj"));
        origin.set_head_branch("parking").unwrap();
        let mut o = ServeOptions::new(&root);
        o.addr = "127.0.0.1:0".into();
        tweak(&mut o);
        let server = Server::start(o).unwrap();
        let port = server.local_addr().port();
        Fixture {
            root,
            origin,
            server: Some(server),
            port,
        }
    }

    fn url(&self) -> Url {
        Url {
            host: "127.0.0.1".into(),
            port: self.port,
            path: "proj".into(),
        }
    }

    fn client(&self) -> Client<TcpStream> {
        Client::connect(&self.url(), "", Duration::from_secs(5)).unwrap()
    }

    fn raw(&self) -> TcpStream {
        let s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        s
    }

    /// The server still answers a well-formed request.
    fn assert_alive(&self) {
        let mut c = self.client();
        c.list_refs()
            .expect("server must still answer after bad input");
        c.close();
    }

    fn refs(&self) -> Vec<(String, Id)> {
        let mut v: Vec<_> = self
            .origin
            .branches()
            .unwrap()
            .into_iter()
            .map(|(n, i)| (format!("heads/{n}"), i))
            .collect();
        v.extend(
            self.origin
                .tags()
                .unwrap()
                .into_iter()
                .map(|(n, i)| (format!("tags/{n}"), i)),
        );
        v
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown(Duration::from_secs(5));
        }
    }
}

fn hello() -> Vec<u8> {
    let m = Message::Hello {
        version: proto::VERSION,
        repo: "proj".into(),
        token: String::new(),
    };
    frame::encode(m.type_code(), &m.encode())
}

/// Drain whatever the server sends until it closes or times out.
fn drain(mut s: TcpStream) -> Vec<u8> {
    let mut all = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 {
            break;
        }
        all.extend_from_slice(&buf[..n]);
    }
    all
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

#[test]
fn random_garbage_and_mutated_sessions_never_hurt_the_server() {
    let f = Fixture::new("fuzz");
    let c1 = commit(&f.origin, "a.txt", "one\n", "one", 1_700_000_000);
    f.origin.write_ref("refs/heads/main", &c1).unwrap();
    let before = f.refs();

    let mut valid = hello();
    valid.extend(frame::encode(proto::T_LIST_REFS, &[]));
    valid.extend(frame::encode(
        proto::T_FETCH,
        &Message::Fetch {
            wants: vec![c1],
            haves: vec![],
        }
        .encode(),
    ));
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    for round in 0..300 {
        let mut bytes = if round % 3 == 0 {
            (0..(rng.next() % 600))
                .map(|_| rng.next() as u8)
                .collect::<Vec<u8>>()
        } else {
            valid.clone()
        };
        if round % 3 != 0 && !bytes.is_empty() {
            for _ in 0..(1 + rng.next() % 4) {
                let i = (rng.next() as usize) % bytes.len();
                bytes[i] ^= 1 << (rng.next() % 8);
            }
            if rng.next().is_multiple_of(4) {
                bytes.truncate((rng.next() as usize) % bytes.len());
            }
        }
        let mut s = f.raw();
        let _ = s.write_all(&bytes);
        let _ = s.shutdown(std::net::Shutdown::Write);
        let _ = drain(s);
        if round % 50 == 49 {
            f.assert_alive();
        }
    }
    f.assert_alive();
    assert_eq!(f.refs(), before, "no garbage may change the repository");
}

#[test]
fn oversized_frames_bad_checksums_and_wrong_first_messages_are_refused() {
    let f = Fixture::new("framing");
    // Declares a gigabyte; the server must not try to read or allocate it.
    let mut s = f.raw();
    s.write_all(&(1u32 << 30).to_be_bytes()).unwrap();
    let reply = drain(s);
    assert!(!reply.is_empty(), "the server should say why it hung up");

    // A frame with a wrong checksum.
    let mut bad = hello();
    let n = bad.len();
    bad[n - 1] ^= 0xff;
    let mut s = f.raw();
    s.write_all(&bad).unwrap();
    let reply = drain(s);
    let msg = frame::read_frame(&mut &reply[..], frame::MAX_FRAME)
        .unwrap()
        .unwrap();
    assert_eq!(msg.kind, proto::T_ERROR);

    // Anything but Hello first.
    let mut s = f.raw();
    s.write_all(&frame::encode(proto::T_LIST_REFS, &[]))
        .unwrap();
    let reply = drain(s);
    let first = frame::read_frame(&mut &reply[..], frame::MAX_FRAME)
        .unwrap()
        .unwrap();
    assert_eq!(first.kind, proto::T_ERROR);

    // An unknown protocol version.
    let m = Message::Hello {
        version: 99,
        repo: "proj".into(),
        token: String::new(),
    };
    let mut s = f.raw();
    s.write_all(&frame::encode(m.type_code(), &m.encode()))
        .unwrap();
    let reply = drain(s);
    let first = frame::read_frame(&mut &reply[..], frame::MAX_FRAME)
        .unwrap()
        .unwrap();
    match Message::decode(first.kind, &first.payload).unwrap() {
        Message::Error { code, message } => {
            assert_eq!(code, ErrorCode::BadRequest);
            assert!(message.contains("version"), "{message}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
    f.assert_alive();
}

#[test]
fn a_silent_client_is_dropped_after_the_timeout() {
    let f = Fixture::with("slow", |o| o.io_timeout = Duration::from_millis(300));
    let s = f.raw();
    thread::sleep(Duration::from_millis(900));
    let reply = drain(s);
    // Closed by the server (possibly with an error frame); not hanging.
    let _ = reply;
    f.assert_alive();
    let server = f.server.as_ref().unwrap();
    assert!(server.active() <= 1);
}

#[test]
fn a_push_cut_off_half_way_leaves_the_repository_untouched() {
    let f = Fixture::new("cutoff");
    let local = new_repo(&temp("cutoff-local"));
    let c1 = commit(
        &local,
        "big.txt",
        &"line\n".repeat(50_000),
        "big",
        1_700_000_000,
    );
    let sel = vault::negotiate::select(&local.store, &[c1], &[]).unwrap();
    let built = vault::thinpack::build(&local.store, &sel).unwrap();
    let before = f.refs();

    let mut s = f.raw();
    s.write_all(&hello()).unwrap();
    let update = Update {
        name: "refs/heads/main".into(),
        old: None,
        new: Some(c1),
        force: false,
        check_old: true,
    };
    s.write_all(&frame::encode(
        proto::T_PUSH,
        &Message::Push {
            updates: vec![update],
        }
        .encode(),
    ))
    .unwrap();
    let half = built.bytes.len() / 2;
    s.write_all(&frame::encode(proto::T_PACK_DATA, &built.bytes[..half]))
        .unwrap();
    drop(s); // vanish without PackEnd

    thread::sleep(Duration::from_millis(200));
    f.assert_alive();
    assert_eq!(f.refs(), before);
    assert!(
        !f.origin.store.contains(&c1),
        "nothing from the cut-off pack may be stored"
    );
    let report = vault::fsck::fsck(&f.origin).unwrap();
    assert!(report.problems.is_empty(), "{:?}", report.problems);
}

#[test]
fn forged_packs_are_rejected_and_store_nothing() {
    let f = Fixture::new("forged");
    let local = new_repo(&temp("forged-local"));
    let c1 = commit(&local, "a.txt", "real\n", "real", 1_700_000_000);
    let sel = vault::negotiate::select(&local.store, &[c1], &[]).unwrap();
    let good = vault::thinpack::build(&local.store, &sel).unwrap();
    let up = |name: &str, new| Update {
        name: name.into(),
        old: None,
        new,
        force: false,
        check_old: true,
    };

    let push_bytes = |bytes: Vec<u8>, objects: u32, update: Update| -> Message {
        let mut c = Conn::new(f.raw());
        c.send(&Message::Hello {
            version: proto::VERSION,
            repo: "proj".into(),
            token: String::new(),
        })
        .unwrap();
        c.recv_reply().unwrap();
        c.send(&Message::Push {
            updates: vec![update],
        })
        .unwrap();
        c.send_pack(&vault::thinpack::Built {
            bytes,
            objects,
            deltas: 0,
        })
        .unwrap();
        c.recv().unwrap()
    };

    // Flip a byte somewhere in the object data.
    for at in [10usize, good.bytes.len() / 2, good.bytes.len() - 5] {
        let mut bad = good.bytes.clone();
        bad[at] ^= 0x55;
        let reply = push_bytes(bad, good.objects, up("refs/heads/main", Some(c1)));
        assert!(
            matches!(reply, Message::Error { .. }),
            "flip at {at} accepted: {reply:?}"
        );
    }
    // A pack announcing the wrong object count.
    let reply = push_bytes(
        good.bytes.clone(),
        good.objects + 5,
        up("refs/heads/main", Some(c1)),
    );
    assert!(matches!(reply, Message::Error { .. }));
    // Garbage that is not a pack at all.
    let reply = push_bytes(
        b"this is not a pack".to_vec(),
        1,
        up("refs/heads/main", Some(c1)),
    );
    assert!(matches!(reply, Message::Error { .. }));
    // A valid pack with hostile ref names: the push goes through but every ref is refused.
    for name in [
        "refs/heads/../../escape",
        "refs/remotes/origin/x",
        "HEAD",
        "refs/heads/a b",
        "../x",
    ] {
        match push_bytes(good.bytes.clone(), good.objects, up(name, Some(c1))) {
            Message::PushResult { results } => {
                assert!(results[0].error.is_some(), "{name} was accepted")
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(f.origin.branches().unwrap().is_empty());
    assert!(!f.root.join("escape").exists() && !f.root.parent().unwrap().join("escape").exists());
    f.assert_alive();
}

#[test]
fn many_simultaneous_pushes_to_one_branch_let_exactly_one_win() {
    let f = Fixture::new("race");
    let local = new_repo(&temp("race-local"));
    let base = commit(&local, "base.txt", "base\n", "base", 1_700_000_000);
    {
        let mut c = f.client();
        let u = Update {
            name: "refs/heads/main".into(),
            old: None,
            new: Some(base),
            force: false,
            check_old: true,
        };
        assert!(c.push(&local.store, &[u], &[]).unwrap()[0].error.is_none());
        c.close();
    }
    // Eight divergent children of `base`, built in separate repositories.
    let mut tips = Vec::new();
    for i in 0..8 {
        let r = new_repo(&temp(&format!("race-{i}")));
        let b = commit(&r, "base.txt", "base\n", "base", 1_700_000_000);
        assert_eq!(b, base, "identical content and time give the same commit");
        let t = commit(
            &r,
            &format!("f{i}.txt"),
            &format!("{i}\n"),
            &format!("child {i}"),
            1_700_000_100 + i,
        );
        tips.push((r, t));
    }
    let url = f.url();
    let handles: Vec<_> = tips
        .into_iter()
        .map(|(r, t)| {
            let url = url.clone();
            thread::spawn(move || {
                let mut c = Client::connect(&url, "", Duration::from_secs(5)).unwrap();
                let u = Update {
                    name: "refs/heads/main".into(),
                    old: Some(base),
                    new: Some(t),
                    force: false,
                    check_old: true,
                };
                let res = c.push(&r.store, &[u], &[base]).unwrap();
                c.close();
                (t, res[0].error.is_none())
            })
        })
        .collect();
    let outcomes: Vec<(Id, bool)> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let winners: Vec<_> = outcomes.iter().filter(|(_, ok)| *ok).collect();
    assert_eq!(winners.len(), 1, "{outcomes:?}");
    assert_eq!(
        f.origin.read_ref("refs/heads/main").unwrap(),
        Some(winners[0].0)
    );
    assert!(vault::fsck::fsck(&f.origin).unwrap().problems.is_empty());
}

/// A server that completes the handshake, then misbehaves.
fn fake_server(script: impl FnOnce(TcpStream) + Send + 'static) -> (Url, thread::JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        script(s);
    });
    (
        Url {
            host: "127.0.0.1".into(),
            port,
            path: "x".into(),
        },
        h,
    )
}

fn greet(s: &mut TcpStream) {
    let _ = frame::read_frame(s, frame::MAX_FRAME).unwrap();
    let ok = Message::HelloOk {
        version: proto::VERSION,
        writable: true,
    };
    s.write_all(&frame::encode(ok.type_code(), &ok.encode()))
        .unwrap();
}

#[test]
fn an_interrupted_fetch_stores_nothing_and_a_lying_server_is_caught() {
    let origin = new_repo(&temp("fetchcut-origin"));
    let c1 = commit(
        &origin,
        "a.txt",
        &"data\n".repeat(10_000),
        "one",
        1_700_000_000,
    );
    let sel = vault::negotiate::select(&origin.store, &[c1], &[]).unwrap();
    let built = vault::thinpack::build(&origin.store, &sel).unwrap();
    let local = new_repo(&temp("fetchcut-local"));

    // 1. The server sends half the pack and hangs up.
    let bytes = built.bytes.clone();
    let (url, h) = fake_server(move |mut s| {
        greet(&mut s);
        let _ = frame::read_frame(&mut s, frame::MAX_FRAME); // the Fetch
        let _ = s.write_all(&frame::encode(
            proto::T_PACK_DATA,
            &bytes[..bytes.len() / 2],
        ));
    });
    let mut c = Client::connect(&url, "", Duration::from_secs(5)).unwrap();
    assert!(c.fetch(&local.store, &[c1], &[]).is_err());
    h.join().unwrap();
    assert!(!local.store.contains(&c1));

    // 2. The server sends a complete, correctly framed pack of the wrong objects.
    let mut forged = built.bytes.clone();
    let last = forged.len() - 3;
    forged[last] ^= 0x01;
    let n = built.objects;
    let (url, h) = fake_server(move |mut s| {
        greet(&mut s);
        let _ = frame::read_frame(&mut s, frame::MAX_FRAME);
        let mut c = Conn::new(&s);
        let _ = c.send_pack(&vault::thinpack::Built {
            bytes: forged,
            objects: n,
            deltas: 0,
        });
    });
    let mut c = Client::connect(&url, "", Duration::from_secs(5)).unwrap();
    assert!(c.fetch(&local.store, &[c1], &[]).is_err());
    h.join().unwrap();
    assert!(!local.store.contains(&c1));
    assert!(
        local.store.all_ids().unwrap().is_empty(),
        "no object of a rejected pack may be stored"
    );
}
