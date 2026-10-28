# Architecture

Vault is a library (`src/lib.rs`) plus a thin binary (`src/main.rs`) that
calls `vault::cli::run`. Modules form layers; a module only uses those above
it in this list.

| layer | modules | responsibility |
| --- | --- | --- |
| primitives | `hex`, `sha256`, `crc32`, `compress`, `delta`, `expiry`, `timefmt`, `error`, `id` | no knowledge of repositories |
| data model | `object`, `store`, `tree`, `commit` | framing, loose objects, trees, commits |
| packs | `packidx`, `pack`, `packwrite`, `packread` | index, entry format, delta planning and writing, reading with delta chains |
| state | `index`, `ignore`, `repo`, `refs`, `worktree` | staging area, config, HEAD, branches, files on disk |
| algorithms | `diff`, `diffview`, `status`, `history`, `mergebase`, `merge3`, `treemerge`, `rename`, `graph`, `blame` | Myers diff, snapshot comparison, ancestry walks, the three-way merge stack, rename detection, graph drawing, line attribution |
| operations | `stage`, `switch`, `branches`, `fileops`, `inspect`, `apply`, `merge`, `pick`, `rebase`, `stash`, `resolve`, `opstate` | the commands themselves |
| maintenance | `reach`, `repack`, `gc`, `prune`, `fsck`, `counts`, `fault`, `reflog` | what is reachable, repacking, garbage collection, verification, size reports, reflogs |
| network | `wire`, `frame`, `proto`, `conn`, `negotiate`, `thinpack`, `lockfile`, `receive`, `serve`, `client`, `transport`, `remote`, `upstream` | byte codec, checksummed frames, protocol messages, pack transfer, deciding what to send, verifying and applying a push, the TCP server and client, remote config, upstream tracking |
| remote operations | `fetch`, `push`, `pull`, `clone` | the commands built on the client |
| interface | `args`, `help`, `cli`, `cli_ops`, `cli_store`, `cli_remote` | option parsing, per-command help and typo suggestions, dispatch |

## Data flow of a commit

1. `stage::add` hashes working files, writes blobs into the object store and
   records `(mode, blob id)` for each path in the index.
2. `stage::commit` calls `tree::build`, which groups the flat index by
   directory and writes one tree object per directory, bottom-up.
3. A `Commit` pointing at the root tree and at the current HEAD commit is
   written, and `Repo::advance_head` moves the current branch (or detached
   HEAD) to it.

Because trees and blobs are content-addressed, unchanged directories reuse
existing objects and identical files are stored once.

## Comparing three states

`status` is the comparison of three file maps: HEAD's tree flattened into a
`FileMap`, the index, and the working tree hashed on the fly. `diffview`
renders differences between any two *snapshots*, where each file is backed
either by a stored blob or by the working file, so the same code serves
`diff`, `diff --staged`, `diff <rev>` and `show`.

## Switching commits safely

`switch::checkout` computes the paths that differ between HEAD and the
target, refuses if any of them has staged changes, local modifications or an
untracked file in the way, and only then rewrites exactly those paths and the
matching index entries. Local edits to files the two commits share survive,
as in Git. `reset --hard` is the deliberate way to throw local work away.

## How merging is layered

Every history-combining command boils down to one question: given a base
tree, our tree and their tree, what is the merged tree?

1. `mergebase::merge_bases` finds the best common ancestor(s) of two
   commits: common ancestors that are not ancestors of another common one.
   When there is more than one (a criss-cross history), `merge` merges the
   ancestors with each other first into a dangling "virtual" commit and uses
   that as the base, recursively.
2. `treemerge::merge_trees` goes path by path. Equal on both sides or
   unchanged on one side is settled at once. Otherwise both contents go to
   `merge3::merge`, a diff3-style line merge built on the Myers diff: base
   lines that survive on both sides are synchronisation points, and between
   them an untouched side yields to the other while two different edits
   become a conflict. Binary files, modify/delete and mode clashes are
   reported as conflicts without markers. Before the walk, `rename::detect`
   pairs deleted and added files (identical, or at least half the lines in
   common), so an edit on one side follows a rename on the other.
3. `apply::apply_outcome` writes the result: clean paths into the working
   tree and index, conflicted paths with markers plus an entry with the
   three stages in the index. It first refuses if an untracked file would be
   overwritten.
4. The caller decides what a clean outcome means. `merge` makes a commit
   with two parents; `pick` makes a commit with one parent and (for
   cherry-pick) the original author; `rebase` repeats `pick` along a todo
   list; `stash` applies a snapshot commit against the commit it was taken
   on. `revert` is a pick with the commit's tree as base and its parent's tree
   as "theirs".

Half-finished operations leave small state files (see the format document),
checked by `opstate`, so only one runs at a time and `status`, `checkout`,
`reset` and `commit` can explain or refuse. `reset` and `merge --abort` go
through `switch::reset_inner`, which also clears the stale markers.

## Integrity

Every object read re-hashes its content, whether it came from a loose file or
from a pack. The store never overwrites an existing object, writes through a
temporary file and `rename`, and the index and refs are replaced atomically
the same way.

## Loose objects and packs

`Store` is the only module that knows where an object lives. `read` tries the
loose file, then each pack; `contains`, `all_ids` and prefix lookup see both.
Packs are found by listing `objects/pack/*.idx` and cached in the store; the
cache is refreshed when the directory's modification time or file count
changes, and maintenance commands call `invalidate_packs` after touching the
directory. A pack that cannot be opened is skipped by readers and reported by
`fsck`.

`packwrite` decides how to store each object (see `docs/FORMAT.md` for the
rules), `packread` reconstructs it by following a delta chain down to a full
entry. Deltas only ever point at objects of the same pack, so a pack is
self-contained and can be verified or removed on its own.

## Reachability and maintenance

`reach::roots` collects every id the repository still needs (refs, HEAD,
operation markers, the stash, rebase state, the index and all reflogs) and
`reach::walk` follows commits, trees and blobs from there, recording missing
or unreadable objects instead of aborting. `walk_checked` is the gate used by
`gc` and `prune`: they refuse to delete anything unless the graph is whole.

`gc` is ordered so that every step leaves a repository in which every object
that was readable before is still readable:

1. expire old reflog entries;
2. walk reachability (and bail out if the graph is damaged);
3. write the single new pack containing all reachable objects, index last;
4. copy recent unreachable objects that live only in old packs out as loose files;
5. delete loose files that the new pack now holds, and expired loose junk;
6. delete the old packs, index first;
7. remove stale temporary files.

`fault::Fault` lets tests make `gc` or `repack` fail between those steps, and
the tests then check that nothing was lost and that a second run finishes
the work.

## Talking to other repositories

The wire format is documented in [PROTOCOL.md](PROTOCOL.md); this is how the
pieces fit together.

* **Selecting objects** (`negotiate::select`). Given what the receiver wants
  and the commit ids it says it has, the sender walks commits from the wants
  until it reaches a have. The trees and blobs of those boundary commits form
  an exclusion set (and a table of `path -> blob` delta bases); every tree
  and blob of the new commits outside that set is sent. Cost is proportional
  to the new history, not the whole history, apart from computing the
  ancestors of the haves.
* **Thin packs** (`thinpack`). A new blob with the same path as a boundary
  blob is sent as a delta when that saves space. Parsing is strict and
  two-phase: everything is decompressed, resolved and hash-checked in memory
  first, closure is checked, and only then does anything touch the store.
  This is what makes an interrupted or forged transfer harmless.
* **Where a remote lives** (`transport`). `fetch`, `push`, `pull` and `clone`
  talk to a `Transport`: either a `Client` on a TCP connection or a
  `LocalTransport` over another repository on disk. The local one still builds,
  parses and verifies packs, so both kinds behave identically.
* **One session type for both directions** (`conn::Conn`). It sends and
  receives typed messages and chunked packs over any `Read + Write`, which is
  also how the tests drive fake servers and clients without sockets.
* **The server** (`serve`) is one thread per connection plus an accept loop.
  Shutdown closes idle connections at once, lets busy ones finish, then cuts
  them off after a grace period. Handlers run under `catch_unwind`.
* **Applying a push** (`receive`) verifies the pack, then takes
  `vault.lock` (the same lock local commands hold, see `lockfile`) for the duration of the ref updates so that the
  fast-forward and `check_old` tests and the writes are one atomic step with
  respect to other pushes.
* **Remote-tracking refs** live under `refs/remotes/<remote>/`. They are
  roots for `gc`, `prune` and `fsck`, and resolve as plain names
  (`origin/main`).

Unknown peers are never trusted: every length is bounded before allocation,
every list count must fit in its message, every id is recomputed, and ref
names are limited to branches and tags.

## Reflogs

`Repo::write_ref`, `set_head_branch` and `set_head_detached` append to
`logs/` whenever a branch or HEAD actually moves. The message is a
thread-local note that the CLI sets to the command line before dispatching,
so library callers get the generic note `update`.

## Testing

* Unit tests live beside each module and use a throw-away repository from
  `testutil`.
* `tests/*.rs` drive the compiled binary in temporary directories, with a
  fixed identity and optional `VAULT_DATE`, and check output, exit codes and
  files on disk.
* Property-style tests (random inputs from a seeded generator) cover the
  compressor, the diff algorithm, the text merge (identity laws, well
  separated edits merge cleanly in both directions), merge bases and the
  graph drawing on random histories (against a brute-force definition), and
  blame (against a "first writer" oracle).
* Merge, rebase, cherry-pick, stash, conflict and criss-cross scenarios have
  both unit tests and end-to-end tests (`tests/merging.rs`,
  `tests/conflicts.rs`, `tests/rebasing.rs`, `tests/stashing.rs`).
* Storage has its own layers of tests: delta and compression round trips on
  random edits and random garbage input, pack writing and reading over random
  object families (including hand-assembled malformed packs: missing bases,
  delta cycles, lying headers), a seeded model test that applies random
  history surgery and random `repack`/`gc` runs and checks no reachable
  object is ever lost, fault-injection tests for interrupted maintenance,
  and end-to-end tests (`tests/storage.rs`) that run `gc` in the middle of a
  merge, rebase and stash.
* `scripts/demo_merge.sh` and `scripts/demo_storage.sh` run full tours, and
  `scripts/bench_pack.sh` a small benchmark; all are part of CI.
