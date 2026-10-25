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
* Small commits, one change each, with an imperative subject line.
