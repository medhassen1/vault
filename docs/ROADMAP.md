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
- [ ] Merge-base search, three-way merge, conflict markers
- [ ] `merge`, `merge --abort`, fast-forward detection
- [ ] Rebase-lite (linear replay) and cherry-pick

## Day 3 - Storage efficiency
- [ ] Packfiles with delta compression
- [ ] `gc`, `fsck`, object counting and size reports

## Day 4 - Remotes
- [ ] A simple TCP protocol for object transfer
- [ ] `serve`, `clone`, `fetch`, `push`, `pull`

## Day 5 - Release
- [ ] Benchmarks, documentation polish, CI matrix, 0.1.0 release notes
