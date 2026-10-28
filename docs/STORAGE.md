# Storage notes

How Vault keeps objects on disk, why it does it that way, and what it costs.
The byte-level layouts are in [`FORMAT.md`](FORMAT.md); the commands are in
[`COMMANDS.md`](COMMANDS.md).

## Why packs

Every commit creates a handful of small loose files (one commit, one tree
per changed directory, one blob per changed file). A repository with a few
thousand commits ends up with tens of thousands of small files, each rounded
up to a file-system block and each costing an `open`. A pack stores the same
objects in one file with one sorted index, and lets similar versions share
bytes.

## Deltas

When `gc` or `repack` builds a pack it sorts objects so that versions of the
same file are neighbours, then tries to express each object as a *delta*
(copy these ranges of the earlier object, insert these literal bytes) against
one of the ten objects before it. The smallest delta wins if it is clearly
worth it. A delta's base may itself be a delta, so a chain is followed to its
root on read; chains are capped at 50 when writing so reading the oldest
version never needs more than 50 reconstruction steps.

Trade-offs this design accepts:

* **Bases are chosen only among nearby objects.** A window of ten is cheap
  and finds the previous version of a file in nearly every real history. It
  will miss a good base that the layout order put far away.
* **Deltas stay inside one pack.** Combining packs (`gc`, `repack -a`)
  recomputes them; nothing refers to objects in other packs. This keeps a
  pack independently verifiable and removable.
* **Hints are file names only.** Trees and commits have no names, so they are
  grouped by kind and size.
* **The newest version is not favoured.** Git stores the newest version in
  full and older ones as deltas; Vault orders by size and name only, so any
  version might be the full one. Reading cost is bounded by the chain cap
  either way.

## Measured

`scripts/bench_pack.sh 400 30` builds 401 commits editing three lines each
across 30 files of 200 lines (`make bench-pack`). On the development machine,
which was busy with other builds at the time:

| | loose | packed |
| --- | --- | --- |
| objects | 1633 | 1633 |
| store size | 1013.0 KiB | 278.5 KiB |
| `log --oneline` | 0.017 s | 0.024 s |
| checkout oldest commit | 0.023 s | 0.027 s |
| checkout `main` | 0.007 s | 0.006 s |

`gc` took 0.50 s and produced 823 deltas with a longest chain of 50, a 3.6x
reduction. Packed reads are somewhat slower than loose reads here because
each lookup may inflate a few earlier versions; for this repository size the
absolute difference is milliseconds.

Compression format 2 against format 1, over this repository's own sources,
tests and docs (75 files, 688,806 bytes), compressing each file separately:

| format | compressed | ratio | time |
| --- | --- | --- | --- |
| 1 (4 KiB window) | 293,000 | 42.5% | 3.5 ms |
| 2 (64 KiB window, hash chains) | 281,428 | 40.9% | 10.3 ms |

Format 2 is about 4% smaller on ordinary source files and three times slower
to compress. It wins by much more on data with long-range repeats (the unit
tests construct a case where it is under 70% of format 1's size), and
decompression speed is the same.

## Garbage collection

`gc` keeps what is reachable and deletes what is both unreachable and old.
Reachable means named by a branch, tag or HEAD, by the stash, by a stopped
merge, cherry-pick, revert or rebase, by anything in the index, or by any
reflog entry. Old means older than `--prune` (two weeks by default): the
modification time of the loose file, or of the pack for an object that lives
only in a pack. Reflog entries themselves expire after 90 days.

Safety rules the implementation follows, each covered by a test:

1. Before deleting anything `gc` walks the whole reachable graph. If any
   object a commit or tree refers to is missing, or any reachable object
   fails to parse, it stops and changes nothing.
2. The replacement pack is written and indexed (index last) before any old
   file is removed.
3. Recent unreachable objects that exist only inside an old pack are copied
   out as loose files before that pack is removed.
4. Old packs are removed index first, so a reader never sees half a pack.
5. Interrupting `gc` at any of those points leaves a repository in which
   every object that was readable before still is, and rerunning finishes.

## Limits

* **Writers take turns.** Every command that changes a repository (and a
  server applying a push) holds `.vault/vault.lock` while it runs, so `gc`
  cannot overlap a commit and two commits cannot lose each other's work.
  Waiting commands retry for five seconds and then fail with a clear message;
  a lock older than two minutes is assumed to belong to a crashed process and
  is taken over. Read-only commands (`log`, `status`, `diff`, `fsck`, ...) do
  not lock and may see a repository mid-operation, but every file they read
  is replaced atomically. `fetch` and `push` write only whole files
  atomically and do not hold the lock while talking to the network.
* **Whole objects in memory.** Objects are read and written as whole byte
  vectors, so a multi-gigabyte file needs that much memory (twice, while
  deltifying). Measured on this machine, `add` of a 60 MiB incompressible
  file peaks at about 195 MB (the body, the compressed copy and the written
  buffer; the compressor's match table is bounded by its 64 KiB window), and
  a `clone` of a repository holding such a file peaks at roughly 7 times the
  file's size because the pack is held in memory while it is verified. Bases
  over 64 MiB are not deltified.
* **On-disk packs are not thin.** A pack never contains deltas against objects
  outside itself. (The pack stream used on the network *is* thin; see
  [PROTOCOL.md](PROTOCOL.md).)
* **Unix only.** Pack reads use positional reads (`pread`).
