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

## Working with remotes

A remote is a named location: either `vault://host[:port]/path`, where
`path` is a repository under the directory a server was started with (default
port 4177), or a directory on this machine (`../other`, `/srv/repo`,
`file:///srv/repo`; relative paths are stored as absolute ones). Local
remotes use the same pack building and verification as network ones. Remote branches are kept locally as `refs/remotes/<remote>/<branch>`
and can be named like `origin/main`; they are never modified by your own
commits. The protocol and its safety checks are described in
[PROTOCOL.md](PROTOCOL.md).

| command | effect |
| --- | --- |
| `vault clone [-b branch] [--token T] [-o name] <url> [dir]` | create `dir` (default: the last path component), fetch everything, check out the remote's HEAD branch and make it track `origin/<branch>`. A failed clone removes what it created |
| `vault remote [-v]` | list remotes (`-v` adds URLs) |
| `vault remote add <name> <url>` / `remove <name>` / `rename <old> <new>` / `set-url <name> <url>` / `get-url <name>` | manage remotes; `remove` and `rename` also move tracking branches and upstream settings |
| `vault remote show <name>` | ask the server for its HEAD and branches and say which are tracked, new or stale |
| `vault fetch [--all] [--prune] [--no-tags] [remote]` | download new objects, update `origin/*` and add missing tags. A local tag that differs from the remote's is kept (with a warning). `--prune` deletes tracking branches the remote no longer has |
| `vault pull [--ff-only \| --rebase] [remote [branch]]` | `fetch`, then merge (or rebase onto) the upstream. On an unborn branch it simply creates the branch. Stops with a list of conflicted paths like `merge` does |
| `vault push [-u] [-f \| --force-with-lease] [--tags] [-n] [remote [refspec...]]` | send branches and tags. With no refspec the current branch goes to its upstream (or the same name). `-u` records the upstream, `-n` shows what would happen |
| `vault push -d <remote> <name>...` | delete branches or tags on the remote |
| `vault ls-remote <remote\|url> [--token T]` | list the remote's `HEAD` and refs |
| `vault branch -u <remote>/<branch> [name]` / `--unset-upstream` | set or clear what a branch tracks |
| `vault branch -r` / `-v` / `-vv` | list tracking branches; list branches with their tip, subject and `[origin/main: ahead 2]` |
| `vault status` | also says whether the branch is ahead of, behind or diverged from its upstream |
| `vault serve [--root DIR] [--addr A] [--read-only] [--token T] [--port-file F] [--exit-after N] [--max-connections N] [--quiet]` | serve repositories under `DIR` (default: the current directory). `--addr` takes `host:port` (port `0` picks a free one; the chosen address is printed and written to `--port-file`). The token may also come from `VAULT_SERVE_TOKEN`; clients use `remote.<name>.token` or `VAULT_TOKEN`. `--exit-after N` stops gracefully after `N` connections; otherwise the server runs until it is killed (Ctrl-C ends it at once) |

A refspec is `name` (same name locally and remotely), `src:dst`, or `:dst`
to delete. Pushes are refused when they are not fast-forwards, when the
remote has commits you have not fetched (`fetch first`), when the remote ref
changed while you were pushing (`stale info`), and for a branch that is
checked out on the server unless the server repository has
`receive.denyCurrentBranch = updateInstead`.

Not implemented: shallow clones (`--depth`), encryption, and fetching a
single branch.

## Storage and maintenance

Objects start out loose, one compressed file each. Packs store many objects
in one file with similar versions kept as deltas; they are smaller and need
far fewer files. Every command reads loose objects and packs transparently,
and none of the maintenance commands change what the repository contains,
only how it is stored. They assume nothing else is writing to the repository
while they run.

| command | effect |
| --- | --- |
| `vault repack [-a] [-d] [-q]` | pack loose objects that no pack holds yet. `-a` repacks every object into one new pack; `-d` then deletes the loose copies (and, with `-a`, the old packs) |
| `vault repack --no-delta` | store everything in full |
| `vault repack --window N --depth N` | compare each object with the previous *N* (default 10); allow delta chains up to *N* long (default 50) |
| `vault gc [--prune=AGE] [--reflog-expire=AGE]` | expire old reflog entries, pack every reachable object into a single pack, drop the old packs and loose copies, and delete unreachable objects older than `--prune` (default `2.weeks`) |
| `vault gc --auto` | do nothing unless there are more than `gc.auto` loose objects (default 1000) or more than `gc.autopacklimit` packs (default 20); `0` turns a check off. Otherwise behaves like `gc` and says why it ran |
| `vault prune [--expire AGE] [-n] [-v]` | delete unreachable *loose* objects older than `AGE` (default `2.weeks`); `-n` lists what would go |
| `vault fsck [--dangling] [-q]` | verify every pack, loose object and packed object, the graph reachable from refs and the index, and that refs point at commits; exits 1 and prints each problem if anything is wrong. `--dangling` lists unreachable objects. `verify` is an alias |
| `vault count-objects [-v]` | number and size of loose objects; with `-v` also packs, packed objects, delta count, longest chain, loose objects already packed and stray files |
| `vault verify-pack [-v] <pack>` | check one pack by name or `.idx` path; `-v` lists each entry with its kind, size, stored size, offset, and delta depth and base |
| `vault reflog [ref] [-n N]` | where HEAD (or a branch) used to point, newest first, as `id ref@{n}: command` |
| `vault reflog expire [--expire AGE]` | drop reflog entries older than `AGE` (default `90.days`) |

`AGE` is `now`, `never`, a number of seconds, or a number with a unit:
`s`, `m`, `h`, `d`, `w`, optionally spelled out and dotted (`2.weeks`,
`3 days`, `90m`).

What counts as reachable, and therefore safe from `gc` and `prune`: every
branch and tag, HEAD, the stash, the operation markers of a stopped merge,
cherry-pick, revert or rebase (including the commits a rebase still has to
replay), every blob in the index (including all three sides of a conflict),
and every commit named in any reflog. `gc` and `prune` first walk that whole
graph and refuse to delete anything if an object it needs is missing or
damaged (run `vault fsck` to see which).

An unreachable object is never deleted until it is old enough, so a commit
you abandoned this morning survives `gc`. Objects that only a pack holds are
treated as being as old as their pack; if they are recent, `gc` copies them
out as loose files before removing the old pack.

`gc` is safe to interrupt. The new pack is complete and indexed before
anything is removed, recent unreachable objects are copied out before old
packs go, and a rerun finishes the job. Leftover `tmp-*` files from an
interrupted write are removed once they are over an hour old and the prune
age has passed.

## Revisions

Anywhere a command takes a revision it accepts `HEAD`, a branch, a tag, an id
or unambiguous prefix of one (four digits or more), `rev~N`, `rev^`, and
`HEAD@{n}` or `branch@{n}` for the commit that ref pointed at *n* movements
ago (see `vault reflog`).

## Plumbing

| command | effect |
| --- | --- |
| `vault cat-file (-t\|-s\|-p) <rev>` | type, size or content of an object |
| `vault hash-object [-w] <file>` | blob id, optionally storing it |
| `vault ls-tree [-r] [rev]` | list a tree |
| `vault ls-files` | list staged paths |
| `vault ls-files -u` | list the stages of unmerged paths: `mode id stage<TAB>path` |
