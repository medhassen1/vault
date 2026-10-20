# Architecture

Vault is a library (`src/lib.rs`) plus a thin binary (`src/main.rs`) that
calls `vault::cli::run`. Modules form layers; a module only uses those above
it in this list.

| layer | modules | responsibility |
| --- | --- | --- |
| primitives | `hex`, `sha256`, `compress`, `timefmt`, `error`, `id` | no knowledge of repositories |
| data model | `object`, `store`, `tree`, `commit` | framing, loose objects, trees, commits |
| state | `index`, `ignore`, `repo`, `refs`, `worktree` | staging area, config, HEAD, branches, files on disk |
| algorithms | `diff`, `diffview`, `status`, `history` | Myers diff, snapshot comparison, ancestry walks |
| operations | `stage`, `switch`, `branches`, `fileops`, `inspect` | the commands themselves |
| interface | `args`, `cli` | option parsing and dispatch |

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
  compressor and the diff algorithm.
