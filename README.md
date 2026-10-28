# Vault

A Git-like version control system in dependency-free Rust: snapshots,
branches, merging, rebasing, stashing, blame, packed storage with garbage
collection, and a network protocol for clone, fetch, push and pull.

Vault stores a directory as content-addressed objects (blobs, trees and
commits) identified by SHA-256. It does **not** interoperate with real Git:
the object store, pack format, compressor and wire protocol are its own, and
each is documented in [`docs/`](docs/).

* **No external crates.** SHA-256, the compressor, the Myers diff, the delta
  coder, the option parser, the date formatter and the TCP protocol are all in
  this repository, and the crate is `#![forbid(unsafe_code)]`.
* **Verified on read.** Every object read recomputes its hash; every byte
  from a network peer is bounded, checksummed and hash-checked before anything
  is stored.
* **Tested hard.** About 600 tests: unit tests per module, end-to-end tests
  that drive the real binary and a real server process, randomised tests of
  diff, merge, compression, packs, gc and the parsers, hostile-peer tests, and
  fault injection that interrupts `gc` at every step.

## Try it

```bash
cargo build --release
export PATH="$PWD/target/release:$PATH"

mkdir demo && cd demo
vault init
vault config user.name "Ada Lovelace"
vault config user.email ada@example.com

echo "hello" > greeting.txt
vault add .
vault commit -m "First snapshot"

echo "brave new" >> greeting.txt
vault diff
vault commit -am "Extend greeting"

vault checkout -b experiment
vault log --oneline
```

Run `make demo` for a scripted tour, `vault help` for the command list, or
`vault help <command>` for one command. See [`docs/COMMANDS.md`](docs/COMMANDS.md)
for every command and option. Source `completions/vault.bash` for tab completion.

Symbolic links are skipped (with a warning) and file names containing a
newline are not supported. Mistyped commands get a suggestion.

## Merging

```bash
vault checkout -b topic       # work on a branch
vault commit -am "..."
vault checkout main
vault merge topic             # fast-forward, or a merge commit with two parents
vault log --graph             # see the shape of the history
```

When both sides edit the same lines the merge stops, marks the file with
`<<<<<<<` / `=======` / `>>>>>>>`, and `vault status` lists it as unmerged.
Fix it (or take a side with `vault checkout --theirs <file>`), `vault add`
it, and `vault commit`; or give up with `vault merge --abort`. Edits follow
renames, criss-cross histories get a recursive merge base, and `cherry-pick`,
`revert`, `rebase`, `stash` and `blame` build on the same machinery. Run
`make demo-merge` for a tour.

## Storage

Objects begin life as loose compressed files. `vault gc` packs them: all
reachable objects go into one pack file with a sorted index, and similar
versions of a file are stored as small deltas against each other.

```
$ vault count-objects -v      # 401 commits, 30 files, loose
count: 1633          size: 1013.0 KiB
$ vault gc
Packed 1633 objects (823 as deltas); store went from 1013.0 KiB to 278.5 KiB.
$ vault fsck
Checked 0 loose and 1633 packed objects in 1 packs; 0 dangling.
```

On that synthetic history (`make bench-pack`) the store shrinks 3.6x, `gc`
takes about half a second, and `log` and `checkout` stay within a few
milliseconds of their loose-object speed. `gc` only deletes unreachable
objects once they are two weeks old, treats the stash, the index, stopped
merges and rebases, and every reflog entry as live, and can be interrupted at
any point without losing an object. `vault reflog`, `HEAD@{1}`, `fsck`,
`prune`, `repack` and `verify-pack` round out the toolbox; see
[`docs/COMMANDS.md`](docs/COMMANDS.md), and [`docs/STORAGE.md`](docs/STORAGE.md) for the
design notes, measurements and limits.

## Sharing work

```
$ vault serve --root ~/repos --token s3cret          # on the server
listening on 127.0.0.1:4177

$ vault clone --token s3cret vault://server:4177/app   # on a laptop
$ cd app && vault commit -am "work" && vault push
$ vault pull            # fetch, then merge (or --rebase / --ff-only)
$ vault status          # "Your branch is ahead of 'origin/main' by 1 commit."
```

Remote branches are tracked as `origin/main`. Pushes are refused unless
they are fast-forwards (or forced, with `--force-with-lease` as the safe
form), and the server verifies every object it receives before storing
anything. Only the objects the other side lacks are sent, and changed
files travel as deltas. The protocol is described in
[docs/PROTOCOL.md](docs/PROTOCOL.md); it is **not encrypted**, so run it on a
trusted network or through a tunnel.

## How it behaves

* `checkout` refuses to overwrite staged changes, locally modified files or
  untracked files in the way, and tells you which paths are the problem.
  Edits to files that are identical on both sides carry over.
* `reset --hard` and `clean -f` are the only commands that delete local work,
  and `clean` requires `-f` or `-n`.
* `.vaultignore` supports `*`, `?`, trailing `/`, anchoring with `/` and `!`
  negation. See the format document.
* Commits are deterministic: the same files, author and `VAULT_DATE` give the
  same commit id.

## Layout

```
src/            library modules (see docs/ARCHITECTURE.md) and the CLI
tests/          end-to-end tests that run the compiled binary
docs/           format, protocol, architecture, command reference, storage notes, roadmap
scripts/        demos (demo*.sh) and benchmarks (bench.sh, bench_pack.sh)
completions/    bash completion
```

## Development

```bash
make check     # rustfmt, clippy with -D warnings, all tests
make demo      # build a release binary and run scripts/demo.sh
make demo-merge  # the same for merging, rebasing, stashing and blame
make demo-storage  # gc, verify-pack, reflog and pruning
make demo-remote # clone, push and pull between two people through a server
make bench-pack  # loose versus packed size and speed on a synthetic history
make bench       # timings of everyday operations at three repository sizes
```

## Status

Version 0.1.0: everything above is implemented and tested; see
[CHANGELOG.md](CHANGELOG.md) for the full list and its *Known limitations*
(Unix only, no symbolic links, no encryption or shallow clones, whole objects
held in memory). [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) has timings.

## Licence

MIT, see [LICENSE](LICENSE).
