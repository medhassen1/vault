//! The pack stream used for network transfers.
//!
//! A "thin" pack may contain deltas whose base object is not in the pack but
//! is known to be on the receiving side, which keeps incremental transfers
//! small. Unlike on-disk packs it has no index: the receiver reads it once,
//! verifies every object against its id, and only then stores anything.
//!
//! ```text
//! "VPK1"  count:u32  entry*
//! entry := kind:u8 (1 blob, 2 tree, 3 commit)
//!          flags:u8 (bit 0: payload is a delta)
//!          id:32  [base id:32 if delta]
//!          raw_len:u64            length of the finished object body
//!          payload:blob           compress(body) or compress(delta)
//! ```

use std::collections::HashMap;

use crate::commit::Commit;
use crate::compress;
use crate::delta;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::negotiate::Selection;
use crate::object::{self, Kind};
use crate::store::Store;
use crate::wire::{Reader, Writer};

pub const MAGIC: [u8; 4] = *b"VPK1";

/// Largest single object body accepted from a peer.
pub const MAX_OBJECT: u64 = 256 << 20;

/// Smallest body worth trying to delta.
const MIN_DELTA_BODY: usize = 64;

/// Largest body that is delta-compressed against a known base. Finding
/// matches in bigger files costs seconds and hundreds of megabytes, which is
/// worse than just sending them.
pub const MAX_DELTA_BODY: usize = 16 << 20;

/// What the receiver is prepared to accept.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_objects: u32,
    pub max_object_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_objects: 5_000_000,
            max_object_bytes: MAX_OBJECT,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Built {
    pub bytes: Vec<u8>,
    pub objects: u32,
    pub deltas: u32,
}

fn kind_code(k: Kind) -> u8 {
    match k {
        Kind::Blob => 1,
        Kind::Tree => 2,
        Kind::Commit => 3,
    }
}

fn kind_from_code(c: u8) -> Result<Kind> {
    match c {
        1 => Ok(Kind::Blob),
        2 => Ok(Kind::Tree),
        3 => Ok(Kind::Commit),
        other => Err(Error::protocol(format!("unknown object kind code {other}"))),
    }
}

/// Serialise the selected objects.
pub fn build(store: &Store, sel: &Selection) -> Result<Built> {
    build_with(store, sel, MAX_DELTA_BODY)
}

/// As [`build`], delta-compressing only bodies up to `max_delta_body` bytes.
pub fn build_with(store: &Store, sel: &Selection, max_delta_body: usize) -> Result<Built> {
    let mut all: Vec<(Id, Kind)> = sel.commits.iter().map(|&c| (c, Kind::Commit)).collect();
    all.extend(sel.objects.iter().copied());
    let mut w = Writer::new();
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&(all.len() as u32).to_be_bytes());
    let mut deltas = 0u32;
    for (id, kind) in &all {
        let body = store.read_kind(id, *kind)?;
        let mut payload = None;
        let mut base_id = None;
        if *kind == Kind::Blob && (MIN_DELTA_BODY..=max_delta_body).contains(&body.len()) {
            if let Some(name) = sel.names.get(id) {
                if let Some(base) = sel.base_by_name.get(name).filter(|b| *b != id) {
                    if let Ok(base_body) = store.read_kind(base, Kind::Blob) {
                        let d = delta::create(&base_body, &body);
                        if d.len() + 32 < body.len() {
                            payload = Some(compress::compress(&d));
                            base_id = Some(*base);
                        }
                    }
                }
            }
        }
        let payload = payload.unwrap_or_else(|| compress::compress(&body));
        w.u8(kind_code(*kind)).u8(base_id.is_some() as u8).id(id);
        if let Some(b) = &base_id {
            w.id(b);
            deltas += 1;
        }
        w.u64(body.len() as u64).blob(&payload);
        out.extend_from_slice(&std::mem::take(&mut w).finish());
    }
    Ok(Built {
        bytes: out,
        objects: all.len() as u32,
        deltas,
    })
}

/// An object recovered from a pack, verified but not yet stored.
#[derive(Debug)]
pub struct Unpacked {
    pub id: Id,
    pub kind: Kind,
    pub body: Vec<u8>,
}

/// Parse and verify a pack stream without touching the store's contents.
/// Delta bases come from earlier entries or from `store`.
pub fn parse(store: &Store, data: &[u8], expected: u32, limits: &Limits) -> Result<Vec<Unpacked>> {
    if data.len() < 8 || data[..4] != MAGIC {
        return Err(Error::protocol("not a vault pack stream"));
    }
    let mut r = Reader::new(&data[4..]);
    let count = r.u32()?;
    if count != expected {
        return Err(Error::protocol(format!(
            "pack announces {count} objects but {expected} were declared"
        )));
    }
    if count > limits.max_objects {
        return Err(Error::protocol(format!(
            "pack of {count} objects exceeds the limit"
        )));
    }
    let mut out: Vec<Unpacked> = Vec::new();
    let mut index: HashMap<Id, usize> = HashMap::new();
    for _ in 0..count {
        let kind = kind_from_code(r.u8()?)?;
        let flags = r.u8()?;
        if flags > 1 {
            return Err(Error::protocol(format!("unknown entry flags {flags}")));
        }
        let id = r.id()?;
        let base = if flags == 1 { Some(r.id()?) } else { None };
        let raw_len = r.u64()?;
        if raw_len > limits.max_object_bytes {
            return Err(Error::protocol(format!(
                "object of {raw_len} bytes exceeds the limit"
            )));
        }
        let payload = r.blob(limits.max_object_bytes as usize)?;
        let inflated = compress::decompress(payload)
            .map_err(|e| Error::protocol(format!("bad entry data: {e}")))?;
        let body = match base {
            None => inflated,
            Some(b) => {
                let base_body = match index.get(&b) {
                    Some(&i) if out[i].kind == kind => out[i].body.clone(),
                    Some(_) => return Err(Error::protocol("delta base has a different kind")),
                    None => store.read_kind(&b, kind).map_err(|_| {
                        Error::protocol(format!("delta base {} is unknown", b.short(12)))
                    })?,
                };
                delta::apply(&base_body, &inflated)
                    .map_err(|e| Error::protocol(format!("bad delta: {e}")))?
            }
        };
        if body.len() as u64 != raw_len {
            return Err(Error::protocol(format!(
                "object {} has {} bytes, expected {raw_len}",
                id.short(12),
                body.len()
            )));
        }
        if object::hash(kind, &body) != id {
            return Err(Error::protocol(format!(
                "object {} does not match its id",
                id.short(12)
            )));
        }
        if index.contains_key(&id) {
            continue;
        }
        index.insert(id, out.len());
        out.push(Unpacked { id, kind, body });
    }
    r.finish()?;
    Ok(out)
}

/// Check that every object a received commit mentions is present, either in
/// `received` or already in the store. Trees are checked the same way.
pub fn check_closed(store: &Store, received: &[Unpacked]) -> Result<()> {
    let have: std::collections::HashSet<Id> = received.iter().map(|u| u.id).collect();
    let present = |id: &Id| have.contains(id) || store.contains(id);
    for u in received {
        match u.kind {
            Kind::Commit => {
                let c = Commit::decode(&u.body)
                    .map_err(|e| Error::protocol(format!("bad commit: {e}")))?;
                if !present(&c.tree) {
                    return Err(Error::protocol(format!(
                        "commit {} is missing its tree",
                        u.id.short(12)
                    )));
                }
                for p in &c.parents {
                    if !present(p) {
                        return Err(Error::protocol(format!(
                            "commit {} is missing a parent",
                            u.id.short(12)
                        )));
                    }
                }
            }
            Kind::Tree => {
                let entries = crate::tree::decode(&u.body)
                    .map_err(|e| Error::protocol(format!("bad tree: {e}")))?;
                for e in entries {
                    if !present(&e.id) {
                        return Err(Error::protocol(format!(
                            "tree {} is missing an entry",
                            u.id.short(12)
                        )));
                    }
                }
            }
            Kind::Blob => {}
        }
    }
    Ok(())
}

/// Write verified objects to the store; returns how many were new.
pub fn store_all(store: &Store, objects: &[Unpacked]) -> Result<usize> {
    let mut fresh = 0;
    for u in objects {
        if store.contains(&u.id) {
            continue;
        }
        let id = store.write(u.kind, &u.body)?;
        if id != u.id {
            return Err(Error::corrupt(
                "store computed a different id than the pack announced",
            ));
        }
        fresh += 1;
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::negotiate::select;
    use crate::testutil::{commit_file, repo};

    fn big(n: usize, tweak: usize) -> String {
        (0..n)
            .map(|i| format!("line {i} {}\n", if i == tweak { "changed" } else { "same" }))
            .collect()
    }

    #[test]
    fn a_full_pack_recreates_history_in_an_empty_store() {
        let a = repo("tp-full-a");
        commit_file(&a, "x.txt", "one\n", "1");
        let tip = commit_file(&a, "y.txt", "two\n", "2");
        let sel = select(&a.store, &[tip], &[]).unwrap();
        let built = build(&a.store, &sel).unwrap();
        assert_eq!(built.objects as usize, sel.len());
        let b = repo("tp-full-b");
        let objs = parse(&b.store, &built.bytes, built.objects, &Limits::default()).unwrap();
        check_closed(&b.store, &objs).unwrap();
        assert_eq!(store_all(&b.store, &objs).unwrap(), objs.len());
        assert_eq!(store_all(&b.store, &objs).unwrap(), 0);
        let w = crate::reach::walk(&b.store, &[tip]);
        assert!(w.missing.is_empty() && w.unreadable.is_empty());
        assert_eq!(
            w.reachable.len(),
            crate::reach::walk(&a.store, &[tip]).reachable.len()
        );
    }

    #[test]
    fn a_changed_file_travels_as_a_small_delta_against_a_known_base() {
        let a = repo("tp-delta-a");
        let c1 = commit_file(&a, "big.txt", &big(2000, 5), "1");
        let c2 = commit_file(&a, "big.txt", &big(2000, 1500), "2");
        // The receiver already has c1.
        let b = repo("tp-delta-b");
        let first = build(&a.store, &select(&a.store, &[c1], &[]).unwrap()).unwrap();
        let o = parse(&b.store, &first.bytes, first.objects, &Limits::default()).unwrap();
        store_all(&b.store, &o).unwrap();

        let sel = select(&a.store, &[c2], &[c1]).unwrap();
        let thin = build(&a.store, &sel).unwrap();
        assert_eq!(thin.deltas, 1);
        let full_blob = a
            .store
            .read_kind(
                &sel.objects
                    .iter()
                    .find(|(_, k)| *k == Kind::Blob)
                    .unwrap()
                    .0,
                Kind::Blob,
            )
            .unwrap();
        assert!(
            thin.bytes.len() < full_blob.len() / 4,
            "{} vs {}",
            thin.bytes.len(),
            full_blob.len()
        );
        let objs = parse(&b.store, &thin.bytes, thin.objects, &Limits::default()).unwrap();
        check_closed(&b.store, &objs).unwrap();
        store_all(&b.store, &objs).unwrap();
        assert_eq!(
            b.store
                .read_kind(
                    &objs.iter().find(|u| u.kind == Kind::Blob).unwrap().id,
                    Kind::Blob
                )
                .unwrap(),
            full_blob
        );
    }

    #[test]
    fn bodies_over_the_delta_limit_travel_whole() {
        let a = repo("tp-limit");
        let c1 = commit_file(&a, "big.txt", &big(2000, 5), "1");
        let c2 = commit_file(&a, "big.txt", &big(2000, 1500), "2");
        let sel = select(&a.store, &[c2], &[c1]).unwrap();
        assert_eq!(build(&a.store, &sel).unwrap().deltas, 1);
        let capped = build_with(&a.store, &sel, 1000).unwrap();
        assert_eq!(capped.deltas, 0);
        // Still a valid pack the receiver can verify.
        let objs = parse(&a.store, &capped.bytes, capped.objects, &Limits::default()).unwrap();
        assert!(objs.iter().any(|u| u.kind == Kind::Blob));
    }

    #[test]
    fn a_thin_pack_is_refused_by_a_receiver_that_lacks_the_base() {
        let a = repo("tp-nobase-a");
        let c1 = commit_file(&a, "big.txt", &big(2000, 5), "1");
        let c2 = commit_file(&a, "big.txt", &big(2000, 1500), "2");
        let thin = build(&a.store, &select(&a.store, &[c2], &[c1]).unwrap()).unwrap();
        let stranger = repo("tp-nobase-b");
        let err = parse(
            &stranger.store,
            &thin.bytes,
            thin.objects,
            &Limits::default(),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{err}");
    }

    #[test]
    fn every_single_byte_corruption_is_caught() {
        let a = repo("tp-corrupt-a");
        let tip = commit_file(&a, "f.txt", "some content\n", "1");
        let built = build(&a.store, &select(&a.store, &[tip], &[]).unwrap()).unwrap();
        let b = repo("tp-corrupt-b");
        for i in 0..built.bytes.len() {
            let mut bad = built.bytes.clone();
            bad[i] ^= 0x21;
            let got = parse(&b.store, &bad, built.objects, &Limits::default());
            assert!(got.is_err(), "flip at byte {i} was accepted");
        }
        for cut in 0..built.bytes.len() {
            assert!(
                parse(
                    &b.store,
                    &built.bytes[..cut],
                    built.objects,
                    &Limits::default()
                )
                .is_err(),
                "cut {cut}"
            );
        }
    }

    #[test]
    fn declared_count_and_limits_are_enforced() {
        let a = repo("tp-limits");
        let tip = commit_file(&a, "f.txt", "x\n", "1");
        let built = build(&a.store, &select(&a.store, &[tip], &[]).unwrap()).unwrap();
        assert!(parse(
            &a.store,
            &built.bytes,
            built.objects + 1,
            &Limits::default()
        )
        .is_err());
        let tiny = Limits {
            max_objects: 1,
            max_object_bytes: MAX_OBJECT,
        };
        assert!(parse(&a.store, &built.bytes, built.objects, &tiny).is_err());
        let small = Limits {
            max_objects: 100,
            max_object_bytes: 1,
        };
        assert!(parse(&a.store, &built.bytes, built.objects, &small).is_err());
        let mut trailing = built.bytes.clone();
        trailing.push(0);
        assert!(parse(&a.store, &trailing, built.objects, &Limits::default()).is_err());
    }

    #[test]
    fn a_commit_with_a_missing_parent_or_tree_is_not_closed() {
        let a = repo("tp-closed-a");
        let c1 = commit_file(&a, "f", "1\n", "1");
        let c2 = commit_file(&a, "f", "2\n", "2");
        // Send only the newest commit and nothing else.
        let sel = Selection {
            commits: vec![c2],
            ..Selection::default()
        };
        let built = build(&a.store, &sel).unwrap();
        let b = repo("tp-closed-b");
        let objs = parse(&b.store, &built.bytes, built.objects, &Limits::default()).unwrap();
        assert!(check_closed(&b.store, &objs).is_err());
        let _ = c1;
    }
}
