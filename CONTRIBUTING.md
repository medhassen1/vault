# Contributing

## Before every commit

```bash
make check
```

That runs `cargo fmt --check`, `cargo clippy -- -D warnings` and every test.

## Guidelines

* Keep the crate dependency-free and `unsafe`-free.
* A new command needs a unit test for its logic, an end-to-end test in
  `tests/` that runs the binary, a row in `docs/COMMANDS.md` and a line in the
  usage text in `src/cli.rs`.
* Anything that changes bytes on disk needs a round-trip test and an update to
  `docs/FORMAT.md`.
* Never let a command silently discard local work. Refuse, explain which
  paths are affected, and offer the explicit way out.
* Errors are `vault::Error`: `Invalid` for caller mistakes, `NotFound` for
  missing names, `Corrupt` for damaged data, `Io` for the operating system.
* Tests must not set process-wide environment variables, because they run in
  parallel. Pass options explicitly (`CommitOptions::time`) or set variables
  only on a spawned `Command`.
* Small commits, one change each, with an imperative subject line.
