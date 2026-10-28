# Roadmap

## Day 1 - Core objects and the local workflow
- [x] Repository scaffold, licence, Makefile, rustfmt config
- [x] SHA-256, hex helpers, LZ compression
- [x] Loose object store: blobs, trees, commits
- [x] Index (staging area) and `.vaultignore`
- [x] Line diff (Myers) with unified output
- [x] Refs: HEAD, branches, tags; revision parsing
- [x] Commands: init, add, status, commit, log, diff, show, cat-file,
      hash-object, ls-tree, branch, checkout, reset, tag, config
- [x] Extras: rm, mv, restore, clean, commit --amend, status -s, diff --stat
- [x] Documentation, demo script and bash completion
- [x] Unit tests per module and end-to-end tests of the binary

## Day 2 - Merging
- [x] Merge-base search (including criss-cross histories via a virtual base)
- [x] Line-level three-way merge with conflict markers
- [x] Tree merge: add/add, modify/delete, binary, mode and directory/file cases
- [x] Conflict stages in the index, `ls-files -u`, `checkout --ours/--theirs`
- [x] `merge` with fast-forward, `--no-ff`, `--ff-only`, `--no-commit`,
      `--continue` and `--abort`; merge commits with two parents
- [x] `cherry-pick` and `revert`, including `A..B` ranges
- [x] `rebase` with `--continue`, `--skip` and `--abort`
- [x] `stash` (push, list, show, pop, apply, drop, clear, branch)
- [x] `log --graph`, `--first-parent`, `--merges`, `--no-merges`
- [x] `diff` ranges (`A..B`, `A...B`), `--cached`, and `-M` rename output
- [x] Rename detection in `status -M`, `diff -M` and during merges
- [x] `blame`
- [x] `merge-base`, `branch --merged/--no-merged`, status hints for stopped operations
- [ ] Rename/rename and rename/delete conflicts (both sides moved a file
      differently; currently both new names simply appear)
- [ ] Combined diff for conflicted files

## Day 3 - Storage efficiency
- [x] Packfiles (own format, fanout index, CRCs) with copy/insert delta compression and bounded chains
- [x] A better compressor (64 KiB window, hash chains, lazy matching) readable alongside the old format
- [x] `repack`, `gc`, `prune`, `fsck`/`verify`, `count-objects`, `verify-pack`
- [x] Reflogs, `HEAD@{n}` / `branch@{n}`, `reflog expire`
- [x] Safe garbage collection: reachability from refs, stash, index, operation state and reflogs;
      interrupted runs lose nothing (fault-injection tests)
- [x] Benchmark of loose versus packed stores (`scripts/bench_pack.sh`)
- [ ] On-disk thin packs and cross-pack delta bases (a pack's deltas stay inside the pack; the
      *network* pack format is thin, see day 4)
- [x] `gc --auto` with `gc.auto` / `gc.autopacklimit` thresholds
- [x] Multi-process locking: mutating commands and pushes take `.vault/vault.lock` (day 5)

## Day 4 - Remotes
- [x] A documented TCP protocol: checksummed frames, versioned handshake, token authentication,
      bounded lengths everywhere ([PROTOCOL.md](PROTOCOL.md))
- [x] Network thin packs: only missing objects travel, changed files as deltas against versions the
      other side has; everything is verified before anything is stored
- [x] `serve` (read-only mode, path restriction, graceful shutdown, connection limit, timeouts)
- [x] `clone`, `fetch` (`--prune`, `--all`, tags), `push` (fast-forward checks, `--force`,
      `--force-with-lease`, deletes, `--tags`, `--dry-run`), `pull` (`--ff-only`, `--rebase`), `ls-remote`
- [x] Remote-tracking refs (`origin/main`) protected from `gc`, listed by `branch -r`
- [x] Upstream tracking: `branch -u`, ahead/behind in `status` and `branch -vv`
- [x] `remote add/remove/rename/set-url/get-url/show`; local directories work as remotes
- [x] Tests: end-to-end against a real server process, hostile and truncated peers, forged packs,
      eight racing pushes (exactly one wins)
- [ ] Shallow clones (`--depth`) - not implemented
- [ ] Encryption of the transport (use a tunnel)

## Day 5 - Release
- [x] Benchmarks with real numbers: everyday operations at three sizes, loose versus packed,
      large files ([BENCHMARKS.md](BENCHMARKS.md), `scripts/bench.sh`)
- [x] Robustness sweep: empty repositories, damaged objects/HEAD/refs/index/config, symlinks and
      odd file names (skipped with a warning), unreadable files, read-only directories,
      big files, thousands of files, deep trees, concurrent processes (`tests/robustness.rs`,
      `tests/concurrency.rs`)
- [x] Error-message polish: files named in I/O errors, corruption labelled once, damaged refs
      named, usage errors show only the command's usage, "did you mean", `help <command>`
- [x] `tests/help.rs` keeps the usage text, `docs/COMMANDS.md` and the bash completion in step
- [x] Memory: the compressor's match table is bounded by its window (60 MiB add: 441 to 195 MB);
      huge files are sent whole instead of searched for deltas
- [x] Repository lock for mutating commands and pushes
- [x] CI on Linux and macOS, minimum Rust version, docs build with warnings denied, release
      workflow that builds archives for tagged versions
- [x] README, architecture and contributor documentation; 0.1.0 release notes
- [x] Every commit of days 4 and 5 builds on its own (checked with a script)

## After 0.1.0
- [ ] Rename/rename and rename/delete conflicts (both sides moved a file differently; currently
      both new names simply appear)
- [ ] Combined diff for conflicted files
- [ ] Shallow clones, encrypted transport, fetching a single branch
- [ ] A stat cache so `status` need not hash every tracked file
- [ ] Streaming objects instead of holding them whole in memory
- [ ] Windows support (symlink and permission handling, `pread`)
