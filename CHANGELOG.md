# Changelog

## [Unreleased]

### Added
- Remotes: a TCP protocol (checksummed frames, token authentication, thin packs of only the
  missing objects with deltas), `serve`, `clone`, `fetch`, `push`, `pull`, `ls-remote` and
  `remote add/remove/rename/set-url/get-url/show`.
- Local directories as remotes (`vault clone ../repo`, `remote add backup /srv/repo`).
- Remote-tracking branches (`origin/main`), upstream tracking (`branch -u`, ahead/behind in `status`
  and `branch -vv`, `branch -r`), `push --force-with-lease`, `--delete`, `--tags`, `--dry-run`.
- Server safety: path restriction, read-only mode, connection limit, timeouts, graceful shutdown,
  receive lock, refusal to update a checked-out branch unless `receive.denyCurrentBranch=updateInstead`.
- SHA-256, hex encoding, an LZSS compressor and a UTC date formatter, all from scratch.
- Loose, hash-verified object store with blobs, trees and commits.
- Staging index, `.vaultignore` matching and a Myers line diff with unified and `--stat` output.
- HEAD, branches, lightweight tags and revision syntax (`HEAD~2`, abbreviated ids).
- Commands: `init`, `add`, `status` (`-s`), `commit` (`-a`, `--amend`, `--allow-empty`), `log`,
  `diff`, `show`, `cat-file`, `hash-object`, `ls-tree`, `ls-files`, `branch`, `checkout`
  (`-b`), `reset` (`--soft`/`--mixed`/`--hard`), `tag`, `config`, `rm`, `mv`, `restore`, `clean`.
- Safe checkout that refuses to overwrite local work.
- Documentation (format, architecture, command reference), demo script and bash completion.
- Merging: merge-base search with a recursive virtual base for criss-cross histories, a line-level
  three-way merge, path-by-path tree merge (add/add, modify/delete, binary, mode and
  directory/file cases), conflict markers, conflict stages in the index, and `merge` with
  fast-forward, `--no-ff`, `--ff-only`, `--no-commit`, `--continue` and `--abort`.
- `cherry-pick` and `revert` (also over `A..B` ranges), `rebase` with `--continue`, `--skip`
  and `--abort`, and `stash` (`push`, `list`, `show`, `pop`, `apply`, `drop`, `clear`, `branch`).
- `blame`, `merge-base`, `log --graph`, `log --first-parent`, `--merges`, `--no-merges`, a
  `Merge:` header for merge commits, `branch --merged/--no-merged`, `ls-files -u` and
  `checkout --ours/--theirs`.
- Diff ranges (`A..B`, `A...B`), `diff --cached`, and similarity-based rename detection in
  `diff -M`, `status -M` and during merges (edits follow renames).
- `merge --squash`, `rebase --onto`, `blame -L`, `log -p`, and `diff --name-only` / `--name-status`.
- `status` explains merges, cherry-picks, reverts and rebases that stopped part way.
- Randomised tests for the text merge, merge bases, graph drawing and blame; end-to-end tests
  for conflicts; `scripts/demo_merge.sh` run in CI.

- Storage efficiency: packfiles with a fanout index and per-entry CRC-32, copy/insert delta
  compression with bounded chains, and transparent reads from loose objects and packs.
- A second compression format (64 KiB window, hash chains, lazy matching) that every reader
  recognises next to the original; new objects are written in it.
- `repack` (`-a`, `-d`, `--no-delta`, `--window`, `--depth`), `gc` (`--prune`, `--reflog-expire`),
  `prune` (`--expire`, `-n`), `fsck` (alias `verify`; `--dangling`), `count-objects -v` and
  `verify-pack -v`.
- Reflogs for HEAD and branches, `reflog` and `reflog expire`, and `HEAD@{n}` / `branch@{n}`
  revisions.
- `gc` and `prune` treat refs, the stash, the index, stopped-operation state and reflogs as roots and
  refuse to run on a damaged object graph.
- Fault-injection tests for interrupted `repack` and `gc`, a seeded model test of random history
  surgery against random maintenance, end-to-end tests of `gc` during a merge, rebase and stash,
  `scripts/demo_storage.sh` and `scripts/bench_pack.sh` (both run in CI).

### Changed
- `commit` refuses while conflicts are unresolved and concludes a pending merge with two parents.
- `checkout` is refused during a merge, cherry-pick, revert or rebase; `reset` also ends a pending
  merge (and is refused during a rebase).
- `rm` can resolve a conflicted path.
- Object lookups, prefix resolution and `Store::write` consult packs as well as loose files;
  writing an object a pack already holds creates no loose copy.
- Moving a branch or HEAD now appends to a reflog (the command line becomes the entry message).
