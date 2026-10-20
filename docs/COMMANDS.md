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
| `vault log [--oneline] [-n N] [rev]` | newest first, with branch and tag decorations; merge commits get a `Merge:` line |
| `vault log -p` | follow each commit with the diff it introduced |
| `vault log --graph` | the same, one line per commit, with the history drawn in the margin |
| `vault log --first-parent` | follow only each commit's first parent (a branch's own line) |
| `vault log --merges` / `--no-merges` | only merge commits / skip them |
| `vault blame [-L start[,end\|,+n]] <file> [rev]` | the commit, author and date that last changed each line; `-L` limits the lines |
| `vault show [rev]` | commit plus diff, a tree listing, or a blob's bytes |
| `vault diff` | working tree against the index |
| `vault diff --staged [rev]` | index against HEAD (or `rev`) |
| `vault diff <rev>` / `<a> <b>` | tree against working files, or two commits |
| `vault diff A..B` | the same as `vault diff A B` |
| `vault diff A...B` | what B changed since it diverged from A (against their merge base) |
| `vault diff ... --stat` | per-file counts instead of patches |
| `vault diff ... --name-only` / `--name-status` | only the changed paths, optionally with `A`/`M`/`D` |
| `vault diff ... -M` | show a deleted and an added file that look alike as one rename |
| `vault diff ... -- <path>...` | limit to paths |

Revisions: `HEAD`, branch and tag names, full or abbreviated ids (4+ digits),
and `~N` / `^` suffixes such as `HEAD~2`.

## Branches and tags

| command | effect |
| --- | --- |
| `vault branch` | list branches (`*` marks the current one) |
| `vault branch <name> [start]` | create |
| `vault branch -d <name>` / `-D` | delete if merged / delete regardless |
| `vault branch --merged [rev]` / `--no-merged [rev]` | branches already contained in `rev` (default HEAD) / not yet |
| `vault checkout <branch-or-rev>` | switch; a revision gives a detached HEAD |
| `vault checkout -b <name> [start]` | create and switch |
| `vault reset [--soft\|--mixed\|--hard] [rev]` | move the current branch; mixed (default) also resets the index, hard also the files |
| `vault tag [name [rev]]`, `vault tag -d <name>` | lightweight tags |

## Combining histories

| command | effect |
| --- | --- |
| `vault merge <rev>` | fast-forward when HEAD is an ancestor, otherwise a true merge |
| `vault merge --no-ff -m <msg> <rev>` | always create a merge commit |
| `vault merge --ff-only <rev>` | refuse unless it can fast-forward |
| `vault merge --squash <rev>` | stage the combined changes of the branch without recording a merge; `vault commit` then makes one ordinary commit with a prepared message |
| `vault merge --no-commit <rev>` | merge and stage the result, then stop; `vault commit` finishes |
| `vault merge --continue` / `--abort` | finish a merge that stopped on conflicts / put everything back |
| `vault cherry-pick [-n] <rev>` | apply the change a commit made onto HEAD (`-n`: stage only) |
| `vault revert [-n] <rev>` | add a commit that undoes another |
| `vault cherry-pick A..B` / `revert A..B` | every non-merge commit in the range, oldest first (newest first for revert) |
| `vault cherry-pick` / `revert` `--continue` / `--abort` | resume or give up after a conflict |
| `vault rebase <upstream>` | replay this branch's commits on top of `upstream` |
| `vault rebase --onto <newbase> <upstream>` | replay only the commits after `upstream` on top of `newbase` |
| `vault rebase --continue` / `--skip` / `--abort` | resume, drop the conflicting commit, or restore the branch |
| `vault stash [push [-m msg]]` | shelve changes to tracked files and clean the tree |
| `vault stash list` / `show [n]` | list entries / show one as a diff |
| `vault stash pop [n]` / `apply [n]` | re-apply (and for `pop`, drop) entry `n` (default 0) |
| `vault stash drop [n]` / `clear` / `branch <name> [n]` | discard / discard all / turn into a branch |
| `vault merge-base [--all] <a> <b>` | the best common ancestor(s) |
| `vault merge-base --is-ancestor <a> <b>` | exit 0 if `a` is an ancestor of `b`, else 1 |

### When a merge stops

A conflicted path is rewritten in the working tree with markers,

```
<<<<<<< main
our version
=======
their version
>>>>>>> topic
```

and recorded in the index as unmerged. `vault status` lists it as
`both modified` (`UU` in short form) and `vault ls-files -u` shows its three
versions (stage 1 is the common base, 2 ours, 3 theirs). To resolve a path,
edit it (or run `vault checkout --ours <path>` / `--theirs <path>` to take a
whole side), then `vault add <path>`; or `vault rm <path>` to resolve by
deleting. When no unmerged paths are left, `vault commit` (or the command's
`--continue`) finishes the job. Until then `checkout` and rebase-time `reset`
are refused, and `vault status` explains what is in progress.

Edits follow renames: if one side moved a file and the other side edited it,
the edit lands on the new name. Binary files, and a file that is deleted on
one side and edited on the other, are conflicts that never get markers;
choose a side with `--ours`/`--theirs` or `rm`. A file on one side and a
directory of the same name on the other aborts the merge before anything is
written.

`vault status -M` shows a staged move as one `R  old -> new` row.

## Plumbing

| command | effect |
| --- | --- |
| `vault cat-file (-t\|-s\|-p) <rev>` | type, size or content of an object |
| `vault hash-object [-w] <file>` | blob id, optionally storing it |
| `vault ls-tree [-r] [rev]` | list a tree |
| `vault ls-files` | list staged paths |
| `vault ls-files -u` | list the stages of unmerged paths: `mode id stage<TAB>path` |
