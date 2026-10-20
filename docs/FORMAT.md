# On-disk format

Everything lives in `<repo>/.vault/`:

```
.vault/
  HEAD            "ref: refs/heads/<branch>" or a full commit id (detached)
  config          "key = value" lines
  index           the staging area, one text line per file
  objects/ab/cdef...   loose objects (the file name is the id minus 2 hex digits)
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

### LZSS stream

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

## Index

Text, one line per staged file, sorted by path:

```
<octal mode> <64 hex id> <path>
```

The path is everything after the second space, so it may contain spaces but
not newlines. The file is replaced atomically through `index.lock`.

## Refs

A ref file holds one hex id and a newline. Branch names may contain `/`
(`refs/heads/feature/x`); empty directories left by deletions are removed.
Names may not start with `-`, `.` or `/`, contain `..`, `//`, control
characters or any of ` ~^:?*[\`, or end in `/`, `.` or `.lock`.

## Configuration and identity

`config` keys used today: `user.name` and `user.email`. The environment
variables `VAULT_AUTHOR_NAME` and `VAULT_AUTHOR_EMAIL` take precedence, and
`VAULT_DATE` (unix seconds) fixes the commit time.

## `.vaultignore`

One pattern per line. `*` and `?` match within one path component, a
trailing `/` restricts a pattern to directories, a leading or inner `/`
anchors it to the repository root, `!` re-includes, and later lines win.
The `.vault` directory is always ignored.
