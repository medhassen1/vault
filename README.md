# Vault

A small Git-like version control system written in dependency-free Rust.
Vault stores snapshots of a directory as content-addressed objects (blobs,
trees and commits), keeps a staging area, and offers the everyday local
workflow: `init`, `add`, `commit`, `status`, `log`, `diff`, `branch`,
`checkout`, `reset`, `tag` and friends.

It does not interoperate with real Git: the object format uses SHA-256 and a
compact LZ compression of its own, documented in `docs/FORMAT.md`.

```bash
cargo build --release
vault init
vault add .
vault commit -m "first snapshot"
vault log --oneline
```

See `docs/ROADMAP.md` for the five-day plan and `docs/ARCHITECTURE.md` for
how the modules fit together.
