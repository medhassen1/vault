# Changelog

## [Unreleased]

### Added
- SHA-256, hex encoding, an LZSS compressor and a UTC date formatter, all from scratch.
- Loose, hash-verified object store with blobs, trees and commits.
- Staging index, `.vaultignore` matching and a Myers line diff with unified and `--stat` output.
- HEAD, branches, lightweight tags and revision syntax (`HEAD~2`, abbreviated ids).
- Commands: `init`, `add`, `status` (`-s`), `commit` (`-a`, `--amend`, `--allow-empty`), `log`,
  `diff`, `show`, `cat-file`, `hash-object`, `ls-tree`, `ls-files`, `branch`, `checkout`
  (`-b`), `reset` (`--soft`/`--mixed`/`--hard`), `tag`, `config`, `rm`, `mv`, `restore`, `clean`.
- Safe checkout that refuses to overwrite local work.
- Documentation (format, architecture, command reference), demo script and bash completion.
