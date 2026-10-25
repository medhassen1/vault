//! Writing packs: choosing delta bases and laying out the files.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::compress;
use crate::crc32::crc32;
use crate::delta;
use crate::error::Result;
use crate::id::Id;
use crate::object::Kind;
use crate::pack::{self, EntryType};
use crate::packidx::{PackIndex, Slot};
use crate::sha256;

/// An object queued for packing.
#[derive(Clone, Debug)]
pub struct Packable {
    pub id: Id,
    pub kind: Kind,
    pub body: Vec<u8>,
    /// File name the object was found under, used to put similar files
    /// next to each other when choosing delta bases. May be empty.
    pub hint: String,
}

#[derive(Clone, Debug)]
pub struct WriteOptions {
    /// How many earlier objects each object is compared against.
    pub window: usize,
    /// Longest chain of deltas leading back to a full object.
    pub max_depth: usize,
    /// Set to false to store every object in full.
    pub deltas: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        WriteOptions {
            window: 10,
            max_depth: 50,
            deltas: true,
        }
    }
}

/// What `write_pack` produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackInfo {
    /// Pack name without extension, e.g. `pack-3f2a...`.
    pub name: String,
    pub pack_path: PathBuf,
    pub idx_path: PathBuf,
    pub objects: usize,
    pub deltas: usize,
    /// Size of the `.pack` file in bytes.
    pub bytes: u64,
}

/// One object's place in the plan: stored in full, or as a delta against
/// another planned object.
#[derive(Clone, Debug)]
struct Planned {
    object: usize,
    base: Option<usize>,
    /// Delta bytes when `base` is set, else unused.
    delta: Vec<u8>,
}

fn kind_rank(kind: Kind) -> u8 {
    EntryType::of_kind(kind).code()
}

/// Order objects so likely delta partners are neighbours: by kind, then by
/// file name hint, then largest first.
fn layout_order(objects: &[Packable]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..objects.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&objects[a], &objects[b]);
        kind_rank(x.kind)
            .cmp(&kind_rank(y.kind))
            .then_with(|| x.hint.cmp(&y.hint))
            .then_with(|| y.body.len().cmp(&x.body.len()))
            .then_with(|| x.id.cmp(&y.id))
    });
    order
}

/// Objects smaller than this are never worth a delta.
const MIN_DELTA_SIZE: usize = 64;
/// Beyond this size only a couple of neighbours are tried, to bound the work.
const BIG_OBJECT: usize = 4 << 20;

/// Decide, for each object in layout order, whether to store it in full or
/// as a delta against one of the few objects just before it.
fn plan(objects: &[Packable], opts: &WriteOptions) -> Vec<Planned> {
    let order = layout_order(objects);
    let mut depth = vec![0usize; objects.len()];
    let mut planned = Vec::with_capacity(objects.len());
    for (pos, &obj) in order.iter().enumerate() {
        let target = &objects[obj];
        let mut best: Option<(usize, Vec<u8>)> = None;
        if opts.deltas && target.body.len() >= MIN_DELTA_SIZE {
            let window = if target.body.len() > BIG_OBJECT {
                opts.window.min(2)
            } else {
                opts.window
            };
            for &cand in order[pos.saturating_sub(window)..pos].iter().rev() {
                let base = &objects[cand];
                if base.kind != target.kind
                    || depth[cand] >= opts.max_depth
                    || base.body.len() < MIN_DELTA_SIZE
                    || base.body.len() / 16 > target.body.len()
                {
                    continue;
                }
                let d = delta::create(&base.body, &target.body);
                if best.as_ref().is_none_or(|(_, b)| d.len() < b.len()) {
                    best = Some((cand, d));
                }
            }
        }
        match best {
            Some((base, d)) if d.len() + 40 < target.body.len() * 3 / 4 => {
                depth[obj] = depth[base] + 1;
                planned.push(Planned {
                    object: obj,
                    base: Some(base),
                    delta: d,
                });
            }
            _ => planned.push(Planned {
                object: obj,
                base: None,
                delta: Vec::new(),
            }),
        }
    }
    planned
}

fn sync_dir(dir: &Path) {
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Write `objects` as one pack plus its index into `dir`. Returns `None`
/// when there is nothing to pack. The `.idx` appears last, so a pack
/// without an index is an unfinished write and is ignored by readers.
pub fn write_pack(
    dir: &Path,
    objects: Vec<Packable>,
    opts: &WriteOptions,
) -> Result<Option<PackInfo>> {
    if objects.is_empty() {
        return Ok(None);
    }
    fs::create_dir_all(dir)?;
    let planned = plan(&objects, opts);

    let mut file = Vec::new();
    file.extend_from_slice(pack::MAGIC);
    file.extend_from_slice(&pack::VERSION.to_be_bytes());
    file.extend_from_slice(&(planned.len() as u32).to_be_bytes());
    let mut slots = Vec::with_capacity(planned.len());
    let mut deltas = 0;
    for p in &planned {
        let obj = &objects[p.object];
        let entry = match p.base {
            Some(b) => {
                deltas += 1;
                encode_delta(&objects[b].id, &p.delta)
            }
            None => {
                let comp = compress::compress(&obj.body);
                pack::encode_entry(
                    EntryType::of_kind(obj.kind),
                    obj.body.len() as u64,
                    None,
                    &comp,
                )
            }
        };
        slots.push(Slot {
            id: obj.id,
            crc: crc32(&entry),
            offset: file.len() as u64,
        });
        file.extend_from_slice(&entry);
    }
    let checksum = sha256::digest(&file);
    file.extend_from_slice(&checksum);

    let index = PackIndex::build(slots, checksum)?;
    let name = format!("pack-{}", &crate::hex::encode(&checksum)[..32]);
    let pack_path = dir.join(format!("{name}.pack"));
    let idx_path = dir.join(format!("{name}.idx"));
    let tag = format!("{}-{}", std::process::id(), &name[5..13]);
    let tmp_pack = dir.join(format!("tmp-{tag}.pack"));
    let tmp_idx = dir.join(format!("tmp-{tag}.idx"));
    for (path, bytes) in [(&tmp_pack, &file), (&tmp_idx, &index.encode())] {
        let mut f = fs::File::create(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp_pack, &pack_path)?;
    fs::rename(&tmp_idx, &idx_path)?;
    sync_dir(dir);
    Ok(Some(PackInfo {
        name,
        pack_path,
        idx_path,
        objects: planned.len(),
        deltas,
        bytes: file.len() as u64,
    }))
}

fn encode_delta(base: &Id, delta: &[u8]) -> Vec<u8> {
    let comp = compress::compress(delta);
    pack::encode_entry(EntryType::Delta, delta.len() as u64, Some(base), &comp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object;
    use crate::packread::Pack;
    use crate::store::temp_dir;

    pub(crate) fn packable(kind: Kind, body: &[u8], hint: &str) -> Packable {
        Packable {
            id: object::hash(kind, body),
            kind,
            body: body.to_vec(),
            hint: hint.to_string(),
        }
    }

    #[test]
    fn nothing_to_pack_writes_nothing() {
        let dir = temp_dir("pw-empty");
        assert!(write_pack(&dir, vec![], &WriteOptions::default())
            .unwrap()
            .is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn written_pack_reads_back_every_object() {
        let dir = temp_dir("pw-roundtrip");
        let objs = vec![
            packable(Kind::Blob, b"first blob", "a.txt"),
            packable(Kind::Blob, b"", "empty"),
            packable(Kind::Tree, b"tree-ish bytes", ""),
            packable(Kind::Commit, b"commit-ish bytes", ""),
            packable(Kind::Blob, &vec![9u8; 10_000], "big.bin"),
        ];
        let opts = WriteOptions {
            deltas: false,
            ..WriteOptions::default()
        };
        let info = write_pack(&dir, objs.clone(), &opts).unwrap().unwrap();
        assert_eq!(info.objects, 5);
        assert_eq!(info.deltas, 0);
        assert!(info.pack_path.is_file() && info.idx_path.is_file());
        assert_eq!(info.bytes, fs::metadata(&info.pack_path).unwrap().len());
        let pack = Pack::open(&info.idx_path).unwrap();
        assert_eq!(pack.name(), info.name);
        for o in &objs {
            let (kind, body) = pack.read(&o.id).unwrap().expect("object present");
            assert_eq!((kind, &body), (o.kind, &o.body));
        }
        assert!(pack.read(&Id([5; 32])).unwrap().is_none());
    }

    #[test]
    fn leaves_no_temporary_files_behind() {
        let dir = temp_dir("pw-tmp");
        write_pack(
            &dir,
            vec![packable(Kind::Blob, b"x", "")],
            &WriteOptions::default(),
        )
        .unwrap();
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.iter().all(|n| n.starts_with("pack-")));
    }

    #[test]
    fn same_content_gives_the_same_pack_name() {
        let a = temp_dir("pw-name-a");
        let b = temp_dir("pw-name-b");
        let objs = vec![
            packable(Kind::Blob, b"one", "1"),
            packable(Kind::Blob, b"two", "2"),
        ];
        let x = write_pack(&a, objs.clone(), &WriteOptions::default())
            .unwrap()
            .unwrap();
        let mut rev = objs;
        rev.reverse();
        let y = write_pack(&b, rev, &WriteOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(x.name, y.name);
    }

    /// `n` successive versions of one text file, each a small edit of the last.
    fn versions(n: usize) -> Vec<Vec<u8>> {
        let mut text: Vec<u8> = (0..400)
            .flat_map(|i| {
                format!("line {i}: the quick brown fox jumps over the lazy dog\n").into_bytes()
            })
            .collect();
        let mut out = Vec::new();
        for v in 0..n {
            let at = (v * 977) % (text.len() - 40);
            text.splice(at..at + 6, format!("edit{v:02}").bytes());
            out.push(text.clone());
        }
        out
    }

    #[test]
    fn similar_versions_are_stored_as_deltas_and_read_back() {
        let dir = temp_dir("pw-deltas");
        let vs = versions(12);
        let objs: Vec<Packable> = vs
            .iter()
            .map(|b| packable(Kind::Blob, b, "notes.txt"))
            .collect();
        let info = write_pack(&dir, objs.clone(), &WriteOptions::default())
            .unwrap()
            .unwrap();
        assert!(info.deltas >= 10, "only {} deltas", info.deltas);
        let total: usize = vs.iter().map(Vec::len).sum();
        assert!(
            (info.bytes as usize) * 8 < total,
            "pack {} bytes vs {total} raw",
            info.bytes
        );
        let pack = Pack::open(&info.idx_path).unwrap();
        for o in &objs {
            assert_eq!(pack.read(&o.id).unwrap().unwrap().1, o.body);
        }
    }

    #[test]
    fn disabling_deltas_stores_everything_in_full() {
        let dir = temp_dir("pw-nodelta");
        let objs: Vec<Packable> = versions(6)
            .iter()
            .map(|b| packable(Kind::Blob, b, "n"))
            .collect();
        let opts = WriteOptions {
            deltas: false,
            ..WriteOptions::default()
        };
        let info = write_pack(&dir, objs, &opts).unwrap().unwrap();
        assert_eq!(info.deltas, 0);
    }

    #[test]
    fn chain_depth_never_exceeds_the_limit() {
        let dir = temp_dir("pw-depth");
        let objs: Vec<Packable> = versions(30)
            .iter()
            .map(|b| packable(Kind::Blob, b, "n"))
            .collect();
        let opts = WriteOptions {
            max_depth: 3,
            window: 30,
            ..WriteOptions::default()
        };
        let info = write_pack(&dir, objs.clone(), &opts).unwrap().unwrap();
        let pack = Pack::open(&info.idx_path).unwrap();
        let mut deepest = 0;
        for o in &objs {
            let d = pack.depth(&o.id).unwrap().unwrap();
            assert!(d <= 3, "depth {d}");
            deepest = deepest.max(d);
            assert_eq!(pack.read(&o.id).unwrap().unwrap().1, o.body);
        }
        assert!(deepest >= 1);
        assert!(pack.depth(&Id([1; 32])).unwrap().is_none());
    }

    #[test]
    fn deltas_only_pair_objects_of_the_same_kind() {
        let dir = temp_dir("pw-kinds");
        let body = versions(1).remove(0);
        let objs = vec![
            packable(Kind::Blob, &body, "f"),
            packable(Kind::Tree, &body, "f"),
            packable(Kind::Commit, &body, "f"),
        ];
        let info = write_pack(&dir, objs, &WriteOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(info.deltas, 0);
    }

    #[test]
    fn tiny_objects_are_never_deltified() {
        let dir = temp_dir("pw-tiny");
        let objs: Vec<Packable> = (0..20)
            .map(|i| {
                packable(
                    Kind::Blob,
                    format!("small object number {i}").as_bytes(),
                    "s",
                )
            })
            .collect();
        let info = write_pack(&dir, objs, &WriteOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(info.deltas, 0);
    }

    #[test]
    fn unrelated_large_objects_stay_full() {
        let dir = temp_dir("pw-unrelated");
        let mut x = 88172645463325252u64;
        let mut noise = |n: usize| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x >> 20) as u8
                })
                .collect()
        };
        let objs: Vec<Packable> = (0..6)
            .map(|_| packable(Kind::Blob, &noise(4000), "r"))
            .collect();
        let info = write_pack(&dir, objs, &WriteOptions::default())
            .unwrap()
            .unwrap();
        assert_eq!(info.deltas, 0);
    }

    #[test]
    fn random_object_sets_round_trip_through_packs() {
        let mut x = 0x0123_4567_89ab_cdefu64;
        let mut next = move |n: usize| -> usize {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n.max(1) as u64) as usize
        };
        for round in 0..25 {
            let dir = temp_dir(&format!("pw-random-{round}"));
            let families = 1 + next(4);
            let mut objs: Vec<Packable> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for f in 0..families {
                let mut text: Vec<u8> = (0..(30 + next(200)))
                    .flat_map(|i| format!("family {f} row {i} padding padding\n").into_bytes())
                    .collect();
                for v in 0..(1 + next(8)) {
                    if text.len() > 20 {
                        let at = next(text.len() - 10);
                        let cut = (at + next(30)).min(text.len());
                        text.splice(at..cut, format!("<edit {v}>").bytes());
                    }
                    let kind = match next(6) {
                        0 => Kind::Tree,
                        1 => Kind::Commit,
                        _ => Kind::Blob,
                    };
                    let p = packable(kind, &text, &format!("file{f}"));
                    if seen.insert(p.id) {
                        objs.push(p);
                    }
                }
            }
            for _ in 0..next(5) {
                let tiny = vec![next(256) as u8; next(30)];
                let p = packable(Kind::Blob, &tiny, "");
                if seen.insert(p.id) {
                    objs.push(p);
                }
            }
            let opts = WriteOptions {
                window: 1 + next(12),
                max_depth: 1 + next(8),
                deltas: next(5) != 0,
            };
            let info = write_pack(&dir, objs.clone(), &opts).unwrap().unwrap();
            let pack = Pack::open(&info.idx_path).unwrap();
            assert!(pack.verify().unwrap().is_empty(), "round {round}");
            for o in &objs {
                let (kind, body) = pack.read(&o.id).unwrap().unwrap();
                assert_eq!((kind, body), (o.kind, o.body.clone()), "round {round}");
                assert!(pack.depth(&o.id).unwrap().unwrap() <= opts.max_depth);
            }
        }
    }
}
