# Changelog

## [Unreleased]

## [0.1.0] - 2026-10-28

First release: a complete local workflow, history rewriting, packed storage,
remotes, and the tests and documentation to go with them. Everything is
written from scratch in Rust with no dependencies.

### Local workflow
- SHA-256, hex encoding, an LZ compressor and a UTC date formatter, all from scratch.
- A loose, hash-verified object store with blobs, trees and commits; a staging index;
  `.vaultignore`; a Myers line diff with unified, `--stat`, `--name-only` and `--name-status` output.
- `init`, `add`, `status` (`-s`, `-M`), `commit` (`-a`, `--amend`, `--allow-empty`), `log`
  (`--oneline`, `--graph`, `-p`, `--first-parent`, `--merges`, `--no-merges`), `diff` (ranges
  `A..B` and `A...B`, `--staged`), `show`, `cat-file`, `hash-object`, `ls-tree`, `ls-files`,
  `branch`, `checkout`, `reset`, `tag`, `config`, `rm`, `mv`, `restore` and `clean`.
- Revision syntax: `HEAD~2`, abbreviated ids, `HEAD@{n}`, `branch@{n}`, `origin/main`.
- Safe checkout that refuses to overwrite local work and names the paths in the way.

### Merging and rewriting history
- Merge-base search with a recursive virtual base for criss-cross histories; a line-level
  three-way merge; a path-by-path tree merge (add/add, modify/delete, binary, mode and
  directory/file cases); conflict markers and conflict stages in the index.
- `merge` (`--no-ff`, `--ff-only`, `--squash`, `--no-commit`, `--continue`, `--abort`),
  `cherry-pick` and `revert` (also over ranges), `rebase` (`--onto`, `--continue`, `--skip`,
  `--abort`), `stash` (`push`, `list`, `show`, `pop`, `apply`, `drop`, `clear`, `branch`),
  `blame` (`-L`), `merge-base`, `branch --merged/--no-merged`, `ls-files -u`, `checkout --ours/--theirs`.
- Similarity-based rename detection in `diff -M`, `status -M` and during merges.

### Storage
- Packfiles with a fanout index and per-entry CRC-32, copy/insert delta compression with
  bounded chains, and transparent reads from loose objects and packs.
- A second compression format (64 KiB window, hash chains, lazy matching) readable next to the
  original; its match table is bounded by the window, not the input.
- `repack`, `gc` (`--prune`, `--reflog-expire`, `--auto`), `prune`, `fsck`/`verify`,
  `count-objects -v`, `verify-pack -v`, and reflogs (`reflog`, `reflog expire`).
- `gc` and `prune` treat refs, remote-tracking refs, the stash, the index, stopped-operation
  state and reflogs as roots and refuse to run on a damaged object graph; interrupted runs lose
  nothing (fault-injection tests).

### Remotes
- A documented TCP protocol: checksummed frames, versioned handshake, token authentication, and
  bounds on every length ([docs/PROTOCOL.md](docs/PROTOCOL.md)). It is not encrypted.
- Thin packs: only objects the other side lacks are sent, changed files as deltas, and everything
  is verified (hashes, sizes, completeness) before anything is stored.
- `serve` (read-only mode, path restriction, connection limit, timeouts, graceful shutdown),
  `clone`, `fetch` (`--all`, `--prune`, `--no-tags`), `push` (`-u`, `--force`,
  `--force-with-lease`, `--delete`, `--tags`, `--dry-run`), `pull` (`--ff-only`, `--rebase`),
  `ls-remote`, and `remote add/remove/rename/set-url/get-url/show`.
- Local directories work as remotes (`vault clone ../repo`).
- Remote-tracking branches (`origin/main`), upstream tracking (`branch -u`, `--unset-upstream`),
  ahead/behind in `status`, `branch -r` and `branch -vv`.
- Pushes to the checked-out branch are refused unless `receive.denyCurrentBranch` is
  `updateInstead`; concurrent pushes are serialised so exactly one of several racing updates wins.

### Usability and robustness
- `vault help <command>` and `<command> --help`; usage errors show only the relevant command;
  unknown commands get a "did you mean" suggestion.
- Symlinks and file names Vault cannot represent are skipped with a warning when adding
  directories (and never break `status`); naming one explicitly is an error.
- Commands that change a repository take `.vault/vault.lock`, so concurrent processes cannot
  lose each other's adds or commits (tests start many at once).
- I/O errors name the file; damaged HEAD, refs, index, config and objects are reported by name
  without panicking.
- Bash completion for every command; `tests/help.rs` fails when a command is missing from the usage
  text, `docs/COMMANDS.md` or the completion script.

### Tests, tooling and documentation
- About 600 tests: unit tests per module, end-to-end tests that run the compiled binary and a real
  server process, randomised tests of diff, merge, compression, packs, gc and the wire parsers,
  hostile-peer tests, and a doctest.
- `scripts/`: `demo.sh`, `demo_merge.sh`, `demo_storage.sh`, `demo_remote.sh`, `bench_pack.sh`,
  `bench.sh`.
- CI on Linux and macOS, a minimum-Rust-version build, a docs build with warnings denied, and a
  release workflow that builds archives for tagged versions.
- Documentation: [format](docs/FORMAT.md), [protocol](docs/PROTOCOL.md),
  [architecture](docs/ARCHITECTURE.md), [commands](docs/COMMANDS.md),
  [storage notes](docs/STORAGE.md), [benchmarks](docs/BENCHMARKS.md).

### Known limitations
- Unix only. Symbolic links are not tracked.
- Read-only commands do not take the lock and can observe a repository while another process is
  in the middle of an operation.
- The network protocol is unencrypted and has no shallow clones.
- Whole objects are held in memory (see [docs/STORAGE.md](docs/STORAGE.md)).
- Rename/rename and rename/delete conflicts are not detected; both new names simply appear.
