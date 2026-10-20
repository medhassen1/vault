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
- [ ] Packfiles with delta compression
- [ ] `gc`, `fsck`, object counting and size reports

## Day 4 - Remotes
- [ ] A simple TCP protocol for object transfer
- [ ] `serve`, `clone`, `fetch`, `push`, `pull`

## Day 5 - Release
- [ ] Benchmarks, documentation polish, CI matrix, 0.1.0 release notes
