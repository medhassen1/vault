# On-disk format

Everything lives in `<repo>/.vault/`:

```
.vault/
  HEAD            "ref: refs/heads/<branch>" or a full commit id (detached)
  config          "key = value" lines
  index           the staging area, one text line per file
  objects/ab/cdef...   loose objects (the file name is the id minus 2 hex digits)
  objects/pack/        packs: pack-<hash>.pack with its pack-<hash>.idx
  logs/HEAD            reflog of HEAD
  logs/refs/heads/...  reflog of each branch
  refs/heads/...  branch tips, one id per file
  refs/tags/...   lightweight tags, one id per file
```

## Identifiers

An id is the SHA-256 digest of an object's *framed* bytes, shown as 64
lowercase hex digits. Commands accept any unambiguous prefix of four or more
digits.

## Object framing

```
<kind> <body length in decimal>\0<body>
```

`kind` is `blob`, `tree` or `commit`. The id covers the header and body, so
two objects of different kinds never share an id.

## Loose object files

A loose object file contains the framed bytes compressed with Vault's own
LZSS format (below). Reading an object decompresses it, re-hashes the result
and compares with the id from the file name; a mismatch is reported as
corruption. Files are written to a temporary name and renamed into place.

### LZSS stream, format 1

The format used before packs existed; every reader still accepts it.

```
varint(original length)
group*       group := control byte, then up to 8 items
```

Bit *n* (least significant first) of the control byte describes item *n*:
a set bit is one literal byte; a clear bit is a two-byte match whose first
byte is `distance-1 >> 4` and whose second byte is
`((distance-1) & 15) << 4 | (length - 3)`. Distances are 1 to 4096 and lengths
3 to 18. The decoder rejects matches that reach before the start of the
output, overrun the declared length, or leave trailing bytes.

### LZSS stream, format 2

Everything is written in this format now (loose objects and pack entries).
A format 2 stream begins with the three bytes `80 00 02`. No format 1 stream
can start that way: it would be a length of zero written in a non-canonical
way, which the format 1 writer never produces. The decoder therefore
recognises the format from the first three bytes.

```
80 00 02
varint(original length)
group*       group := control byte, then up to 8 items
```

Items are as in format 1 except that a match is three bytes: a big-endian
`u16` holding `distance-1` followed by one byte holding `length-3`. Distances
are 1 to 65536 and lengths 3 to 258. The encoder finds matches with hash
chains (up to 48 candidates per position) and one step of lazy matching.
The decoder applies the same checks as for format 1 and refuses outputs
larger than 4 GiB regardless of what the header claims.

## Deltas

A delta rebuilds one object body (the target) from another (the base).

```
varint(base length)  varint(target length)  instruction*
```

* `01`..`7f` — insert: the next *n* bytes (where *n* is the instruction byte)
  are copied to the output.
* `80` — copy: followed by `varint(offset)` and `varint(length)` into the base.
* `00` and `81`..`ff` are invalid.

Applying a delta checks that the base length matches, every copy lies inside
the base, the output never exceeds the declared target length, and that it
ends at exactly that length. Targets above 1 GiB are refused. The encoder
indexes the base in aligned 16-byte blocks keyed by a rolling hash, scans the
target, extends each match forwards and backwards, and emits inserts for the
gaps. `varint` is little-endian base-128: seven bits per byte, high bit set
on all but the last.

## Packs

A pack stores many objects in one file, some as deltas against others.

```
"VPAK"  version:u32 (=1)  count:u32          (big-endian)
entry * count
checksum:32                                   SHA-256 of everything before it

entry := type:u8  raw_len:varint  [base_id:32 if type == 4]
         comp_len:varint  compressed[comp_len]
```

Entry types: 1 blob, 2 tree, 3 commit, 4 delta. For a full entry `raw_len` is
the body length; for a delta it is the length of the delta program. The
payload is compressed with LZSS format 2. A delta's base is named by id and
must be another entry in the same pack; a reader follows the chain down to a
full entry and applies the deltas back up. Chains are limited to 50 deltas
when writing and 200 when reading, so a corrupt cycle cannot loop forever.

Entries are laid out sorted by kind, then file-name hint, then largest
first, so versions of one file sit together. Each object is compared with up
to 10 of the entries before it (2 for objects above 4 MiB) and stored as a
delta when the best delta, plus its 33 bytes of header, is under three
quarters of the full size. Objects under 64 bytes are never deltified.

### Pack index

```
"VIDX"  version:u32 (=1)  fanout[256]:u32
ids[n]:32   crc32[n]:u32   offset[n]:u64
pack_checksum:32   index_checksum:32
```

All integers are big-endian. `fanout[b]` is the number of ids whose first
byte is at most `b`; a lookup binary-searches only the ids sharing the
wanted id's first byte. `crc32` is the CRC-32 (IEEE) of the whole entry as
stored, `offset` its position in the pack file, `pack_checksum` a copy of the
pack's trailer, and `index_checksum` the SHA-256 of the index so far. Ids are
strictly increasing; a decoder rejects an index whose fanout, size or
ordering disagree.

A pack is named `pack-` plus the first 32 hex digits of its checksum, so
identical contents give an identical name. Writing creates temporary files,
renames the `.pack` into place and the `.idx` last; a `.pack` without an
`.idx` is an unfinished write and readers ignore it. Removal deletes the
`.idx` first for the same reason.

## Blob

The file's bytes, unchanged.

## Tree

A sequence of entries sorted by name in plain byte order:

```
<octal mode> <name>\0<32 raw id bytes>
```

Modes: `100644` file, `100755` executable, `40000` directory. Names never
contain `/`. Note that, unlike Git, directories sort among files by their
bare name, not as `name/`.

## Commit

```
tree <hex>
parent <hex>          (zero or more, first parent first)
author Name <email> <unix seconds>

<message, ending in a newline>
```

A merge commit has two `parent` lines: the branch that was merged into
first, the merged-in commit second. `log --first-parent` follows only the
first.

## Index

Text, one line per staged file, sorted by path:

```
<octal mode> <64 hex id> <path>
```

The path is everything after the second space, so it may contain spaces but
not newlines. The file is replaced atomically through `index.lock`.

### Unmerged paths

A path whose merge could not be settled is *not* listed as a staged file.
After all staged lines come zero or more conflict lines:

```
U <base> <ours> <theirs> <path>
```

Each of the three fields is `-` (that side has no such file) or
`<octal mode>:<64 hex id>`. They correspond to stages 1, 2 and 3 in Git.
Staging a path (`add`, `rm`) removes its conflict line. Older indexes without
`U` lines load unchanged. While any conflict line exists, `commit` and
`checkout` refuse to run.

## Operation state

Operations that can stop part way keep small text files directly inside
`.vault/`. All of them are removed when the operation finishes or is
aborted.

| file | contents | written by |
| --- | --- | --- |
| `MERGE_HEAD` | hex id of the commit being merged in | `merge` |
| `MERGE_MSG` | message for the pending commit (merge, cherry-pick, revert) | those commands |
| `CHERRY_PICK_HEAD` / `REVERT_HEAD` | hex id of the commit being picked or reverted | `cherry-pick`, `revert`, `rebase` |
| `rebase/` | a directory: `head-name` (branch, or `detached`), `orig-head`, `onto`, `total`, and `todo` (one hex id per line, oldest first) | `rebase` |
| `SQUASH_MSG` | message prepared for the next commit (no second parent is recorded) | `merge --squash` |
| `stash` | one hex id per line, newest first | `stash` |

A stash entry is an ordinary commit object: its tree holds the tracked files
as they were in the working tree, its parent is the HEAD it was taken on,
and its message reads `WIP on <branch>: <id> <summary>` or
`On <branch>: <message>`.

`merge` also writes dangling "virtual" commits (message `virtual merge base`)
when two commits have more than one best common ancestor; they are never
referenced by any ref.

## Refs

A ref file holds one hex id and a newline. Branch names may contain `/`
(`refs/heads/feature/x`); empty directories left by deletions are removed.
Names may not start with `-`, `.` or `/`, contain `..`, `//`, control
characters or any of ` ~^:?*[\`, or end in `/`, `.` or `.lock`.

## Reflogs

`logs/HEAD` and `logs/refs/heads/<branch>` each hold one line per movement,
oldest first:

```
<old id> <new id> <unix time> <message>
```

A missing side (a ref being created or deleted) is 64 zeros. The message is
the command line that caused the movement, for example `commit -m fix` or
`reset --hard HEAD~2`; newlines in it become spaces. Moving a branch that
HEAD points at writes both logs. Tags have no reflog, and deleting a branch
deletes its log. Revisions `HEAD@{n}` and `<branch>@{n}` select the *n*-th
newest entry's new id. Reflog entries count as roots for `gc`, `prune` and
`fsck`, so commits stay recoverable until the entry expires (90 days by
default).

## Configuration and identity

`config` keys used today: `user.name` and `user.email`. The environment
variables `VAULT_AUTHOR_NAME` and `VAULT_AUTHOR_EMAIL` take precedence, and
`VAULT_DATE` (unix seconds) fixes the commit time.

## `.vaultignore`

One pattern per line. `*` and `?` match within one path component, a
trailing `/` restricts a pattern to directories, a leading or inner `/`
anchors it to the repository root, `!` re-includes, and later lines win.
The `.vault` directory is always ignored.
