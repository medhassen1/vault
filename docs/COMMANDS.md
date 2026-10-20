# Command reference

Exit status: `0` success, `1` an operation failed (message on stderr),
`2` the command line was wrong (usage on stderr).

## Setting up

| command | effect |
| --- | --- |
| `vault init [path]` | create `.vault/` (fails if one exists) |
| `vault config user.name "Name"` | set a value; `vault config key` reads, `--list` shows all |

An author identity (`user.name`, `user.email`, or the `VAULT_AUTHOR_*`
environment variables) is required to commit.

## Recording changes

| command | effect |
| --- | --- |
| `vault add <path>...` | stage files; directories recurse and honour `.vaultignore`; vanished paths are unstaged |
| `vault status [-s]` | staged, unstaged and untracked changes; `-s` prints `XY path` lines |
| `vault commit -m <msg> [-m <para>] [-a] [--allow-empty] [--amend]` | record the index; `-a` first re-stages tracked files; `--amend` replaces the tip, keeping its message unless `-m` is given |
| `vault rm [-r] [-f] [--cached] <path>...` | unstage and delete; refuses local modifications without `-f` |
| `vault mv <src> <dst>` | rename or move into a directory |
| `vault restore [--staged] <path>...` | rewrite files from the index, or reset the index to HEAD |
| `vault clean (-n \| -f) [-d]` | delete untracked, non-ignored files (`-d` includes directories) |

## Looking at history

| command | effect |
| --- | --- |
| `vault log [--oneline] [-n N] [rev]` | newest first, with branch and tag decorations |
| `vault show [rev]` | commit plus diff, a tree listing, or a blob's bytes |
| `vault diff` | working tree against the index |
| `vault diff --staged [rev]` | index against HEAD (or `rev`) |
| `vault diff <rev>` / `<a> <b>` | tree against working files, or two commits |
| `vault diff ... --stat` | per-file counts instead of patches |
| `vault diff ... -- <path>...` | limit to paths |

Revisions: `HEAD`, branch and tag names, full or abbreviated ids (4+ digits),
and `~N` / `^` suffixes such as `HEAD~2`.

## Branches and tags

| command | effect |
| --- | --- |
| `vault branch` | list branches (`*` marks the current one) |
| `vault branch <name> [start]` | create |
| `vault branch -d <name>` / `-D` | delete if merged / delete regardless |
| `vault checkout <branch-or-rev>` | switch; a revision gives a detached HEAD |
| `vault checkout -b <name> [start]` | create and switch |
| `vault reset [--soft\|--mixed\|--hard] [rev]` | move the current branch; mixed (default) also resets the index, hard also the files |
| `vault tag [name [rev]]`, `vault tag -d <name>` | lightweight tags |

## Plumbing

| command | effect |
| --- | --- |
| `vault cat-file (-t\|-s\|-p) <rev>` | type, size or content of an object |
| `vault hash-object [-w] <file>` | blob id, optionally storing it |
| `vault ls-tree [-r] [rev]` | list a tree |
| `vault ls-files` | list staged paths |
