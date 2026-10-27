# Network protocol (version 1)

Vault speaks a small binary request/response protocol over TCP. It is
implemented in `frame.rs` (framing), `proto.rs` (messages), `thinpack.rs`
(object transfer), `serve.rs` (server) and `client.rs` (client).

**Security model.** The protocol is *not encrypted*. A shared token gives
coarse access control; it is sent in the clear. Run the server on a trusted
network or behind a tunnel (SSH port forwarding, WireGuard). The server
verifies every byte it is sent, but anyone who can read the wire can read
the repository.

## Framing

Every message is one frame:

```
len: u32      bytes that follow, excluding the checksum (type + payload)
type: u8
payload       len - 1 bytes
crc32: u32    CRC-32 over type and payload
```

All integers are big-endian. A frame larger than 8 MiB or with a bad
checksum ends the connection; the length is checked before any payload is
read, so a hostile length cannot make the server allocate memory.

Field encodings inside payloads: `u8`, `u32`, `u64`; a *string* or *bytes* is
`u32 length` plus data (at most 16 MiB, strings must be UTF-8); an *id* is 32
raw bytes; an *optional id* is a `0`/`1` byte, then the id when `1`. A list is
`u32 count` followed by the items, and the count must fit in what is left of
the message.

## Session

```
client                                 server
Hello{version, repo, token}  ------->
                             <-------  HelloOk{version, writable}   or Error
ListRefs                     ------->
                             <-------  Refs{head, refs}
Fetch{wants, haves}          ------->
                             <-------  PackData* PackEnd
Push{updates} PackData* PackEnd ---->
                             <-------  PushResult{results}
Bye                          ------->  (connection closes)
```

Any request may be answered with `Error{code, message}`. The server closes
the connection after reporting an error to a request it could not parse.
`code` is one of `1` bad request, `2` authentication failed, `3` not found,
`4` read-only, `5` busy, `6` internal.

| type | name | payload |
| ---: | --- | --- |
| 1 | Hello | `u32 version`, `string repo`, `string token` |
| 2 | HelloOk | `u32 version`, `u8 writable` |
| 3 | Error | `u8 code`, `string message` |
| 4 | ListRefs | empty |
| 5 | Refs | `u8 has_head` `[string head]`, list of (`string name`, `id`) |
| 6 | Fetch | list of wanted ids, list of have ids |
| 7 | PackData | raw pack bytes (a chunk of at most 1 MiB) |
| 8 | PackEnd | `u32 objects`, `id` SHA-256 of all PackData bytes |
| 9 | Push | list of (`string ref`, `opt id old`, `opt id new`, `u8 force`, `u8 check_old`) |
| 10 | PushResult | list of (`string ref`, `u8 failed` `[string reason]`) |
| 11 | Bye | empty |

`repo` is a path relative to the directory the server was started with.
Components `.` and `..`, any `.vault` component, paths with backslashes or NUL, and
symlinks that leave the root are all answered with `not found`.

## Negotiation

There is a single round. For a fetch the client sends the ids it wants and a
list of *haves*: its branch, tag and tracking tips plus up to 32 first-parent
ancestors of each (at most 256 ids). The server ignores haves it does not
know, computes every commit reachable from the wants but not from the haves,
and sends those commits with the trees and blobs they introduce that are not
already part of the boundary commits' trees.

A push is the mirror image: the client uses the server's advertised ref tips
as its haves.

## Thin packs

The pack stream is `"VPK1"`, `u32 count`, then `count` entries:

```
kind: u8        1 blob, 2 tree, 3 commit
flags: u8       bit 0: the payload is a delta
id: 32 bytes    id of the finished object
[base id: 32]   when the delta flag is set
raw_len: u64    length of the finished object body
payload: u64 length + bytes    compress(body) or compress(delta)
```

A delta's base is either an earlier entry of the same pack or an object the
receiver already holds, which is why the pack is called *thin*: a changed
file travels as a small delta against the version the other side has. The
sender picks, for each new blob, the blob that had the same path in the
boundary commits.

The receiver:

1. reassembles all `PackData` chunks and checks the SHA-256 and count from
   `PackEnd` (a connection that dies mid-pack therefore stores nothing);
2. decompresses and resolves every entry, enforcing `raw_len` and the
   per-object and object-count limits;
3. recomputes each object's id from its kind and body and compares it with
   the announced id;
4. checks that every commit's tree and parents, and every tree's entries, are
   either in the pack or already stored (the pack is *closed*);
5. only then writes objects to the store.

## Push semantics

Each update names a full ref (`refs/heads/x` or `refs/tags/x`, nothing else),
the value the client expects the ref to have (`old`) and the new value
(`none` deletes). Under the repository's receive lock the server applies the
updates one at a time:

* `check_old` set and the ref differs from `old` → `stale info`;
* a branch update that is not a fast-forward → `non-fast-forward`, unless
  `force` is set; moving an existing tag also needs `force`;
* the new id must be a commit the server holds;
* the branch that is checked out in the server's working tree is refused
  unless `receive.denyCurrentBranch` is `updateInstead`, in which case the
  working tree must be clean and is updated along with the branch.

The client always sets `check_old`: normally to the value it saw in
`Refs`, with `--force-with-lease` to the value of its own tracking branch,
so a concurrent change is noticed instead of being overwritten.

## Limits

| limit | default |
| --- | --- |
| frame size | 8 MiB |
| pack size | 1 GiB |
| objects per pack | 5,000,000 |
| single object | 256 MiB |
| concurrent connections | 32 |
| idle/read/write timeout | 30 s |
