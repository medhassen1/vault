# Architecture

Vault is a library (`src/lib.rs`) plus a thin binary (`src/main.rs`) that
calls `vault::cli::run`. Modules form layers; a module only uses those above
it in this list.

| layer | modules | responsibility |
| --- | --- | --- |
| primitives | `hex`, `sha256`, `compress`, `timefmt`, `error`, `id` | no knowledge of repositories |
| data model | `object`, `store`, `tree`, `commit` | framing, loose objects, trees, commits |
| state | `index`, `ignore`, `repo`, `refs`, `worktree` | staging area, config, HEAD, branches, files on disk |
| algorithms | `diff`, `diffview`, `status`, `history`, `mergebase`, `merge3`, `treemerge`, `rename`, `graph`, `blame` | Myers diff, snapshot comparison, ancestry walks, the three-way merge stack, rename detection, graph drawing, line attribution |
| operations | `stage`, `switch`, `branches`, `fileops`, `inspect`, `apply`, `merge`, `pick`, `rebase`, `stash`, `resolve`, `opstate` | the commands themselves |
| interface | `args`, `cli`, `cli_ops` | option parsing and dispatch |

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
   on. Only `merge` swaps base and sides in interesting ways: `revert` is a
   pick with the commit's tree as base and its parent's as "theirs".

Half-finished operations leave small state files (see the format document),
checked by `opstate`, so only one runs at a time and `status`, `checkout`,
`reset` and `commit` can explain or refuse. `reset` and `merge --abort` go
through `switch::reset_inner`, which also clears the stale markers.

## Integrity

Every object read re-hashes its content. The store never overwrites an
existing object, writes through a temporary file and `rename`, and the index
and refs are replaced atomically the same way.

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
* `scripts/demo_merge.sh` runs a full tour and is part of CI.
