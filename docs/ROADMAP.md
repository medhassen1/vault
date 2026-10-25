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
- [ ] Thin packs and cross-pack delta bases (a pack's deltas stay inside the pack)
- [x] `gc --auto` with `gc.auto` / `gc.autopacklimit` thresholds
- [ ] Multi-process locking (maintenance assumes a single writer)

## Day 4 - Remotes
- [ ] A simple TCP protocol for object transfer
- [ ] `serve`, `clone`, `fetch`, `push`, `pull`

## Day 5 - Release
- [ ] Benchmarks, documentation polish, CI matrix, 0.1.0 release notes
