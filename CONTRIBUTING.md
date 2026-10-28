# Contributing

## Before every commit

```bash
make check
```

That runs `cargo fmt --check`, `cargo clippy -- -D warnings` and every test.
CI additionally builds on Linux and macOS, builds with the minimum supported
Rust version (see `rust-version` in `Cargo.toml`), builds the docs with
warnings denied, and runs every script in `scripts/`.

To check that each commit of a series builds on its own:

```bash
git rebase --exec "cargo check --all-targets" origin/main
```

## Guidelines

* Keep the crate dependency-free and `unsafe`-free.
* A new command needs a unit test for its logic, an end-to-end test in
  `tests/` that runs the binary, a row in `docs/COMMANDS.md`, a line in the
  usage text in `src/cli.rs` and an entry in `completions/vault.bash`.
  `tests/help.rs` fails if any of these is missing.
* Anything that changes bytes on disk needs a round-trip test and an update to
  `docs/FORMAT.md`.
* Anything that deletes objects, or rewrites how they are stored, must keep
  every previously readable object readable at every step. Give new
  maintenance steps a `fault::Fault` point and extend
  `an_interrupted_gc_never_loses_an_object_and_a_rerun_finishes`, and make
  the command refuse to run when `reach::walk_checked` finds a damaged graph.
* Anything that moves a ref must go through `Repo::write_ref`,
  `set_head_branch` or `set_head_detached` so the reflog stays complete.
* Never let a command silently discard local work. Refuse, explain which
  paths are affected, and offer the explicit way out.
* Errors are `vault::Error`: `Invalid` for caller mistakes, `NotFound` for
  missing names, `Corrupt` for damaged data, `Io` for the operating system.
* Tests must not set process-wide environment variables, because they run in
  parallel. Pass options explicitly (`CommitOptions::time`) or set variables
  only on a spawned `Command`.
* Randomised tests take a seed and print it on failure; keep them fast (a few
  seconds at most) and deterministic.
* Anything that reads bytes from a peer (`wire`, `frame`, `proto`,
  `thinpack`, `serve`, `client`) must bound every length before allocating,
  verify every hash, and fail with `Error::Protocol` instead of panicking.
  Add the hostile case to `tests/protocol.rs` and, if it parses, to the
  mutation test there.
* A file Vault cannot represent (symlinks, odd names) is skipped with a
  warning while walking directories and is an error when named explicitly;
  it must never make `status` fail.
* Error messages should name the thing they are about (the path, the ref,
  the object) and say what to do next when there is something to do.
* Small commits, one change each, with an imperative subject line. Every
  commit should build.
