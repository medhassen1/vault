# Benchmarks

Measured with `scripts/bench.sh` and `scripts/bench_pack.sh` on the machine
below. These are single runs of a small, deterministic workload, not a
statistical study: use them to see the shape of the costs, not to compare
against other tools.

| | |
| --- | --- |
| CPU | 13th Gen Intel Core i5-13420H, 10 logical cores |
| Memory | 9 GiB |
| Toolchain | rustc 1.98.1, `cargo build --release` (LTO, one codegen unit) |
| Platform | Linux under WSL2, working files on its virtual disk |
| Load | the machine was shared with other builds the whole time (1-minute load average 8 to 14 on 10 cores), so absolute times are pessimistic and noisy |

## Everyday operations

Each repository has *N* files of 24 lines in about N/50 directories, 31
commits that touch roughly 1% of the files each, and a branch ten commits
back. Rows marked "median" are the median of five runs of a read-only
command; the rest are single runs because they change the repository.
"Clone" and "push" go over a TCP server on `127.0.0.1`.

| operation | 100 files | 1,000 files | 5,000 files |
| --- | ---: | ---: | ---: |
| add all files | 31 ms | 143 ms | 738 ms |
| commit | 10 ms | 9 ms | 16 ms |
| status (clean) (median of 5) | 9 ms | 15 ms | 60 ms |
| log --oneline (31 commits) (median of 5) | 6 ms | 4 ms | 5 ms |
| status (1% modified) (median of 5) | 6 ms | 16 ms | 64 ms |
| diff (1% modified) (median of 5) | 9 ms | 19 ms | 79 ms |
| checkout other (10 commits back) | 7 ms | 9 ms | 30 ms |
| checkout main | 7 ms | 10 ms | 37 ms |
| diff HEAD~10 HEAD (median of 5) | 12 ms | 24 ms | 113 ms |
| gc (31 commits) | 85 ms | 403 ms | 1.79 s |
| log --oneline (packed) (median of 5) | 8 ms | 5 ms | 6 ms |
| checkout other (packed) | 8 ms | 12 ms | 53 ms |
| clone over TCP | 115 ms | 272 ms | 1.39 s |
| push (1% of files changed) | 18 ms | 27 ms | 115 ms |
| fetch (nothing new) (median of 5) | 7 ms | 4 ms | 4 ms |
| object store, loose | 1.3 MiB | 7.1 MiB | 33.2 MiB |
| object store, after `gc` | 0.1 MiB | 0.8 MiB | 5.2 MiB |

Reading the table:

* **Scaling is roughly linear in the number of files** for everything that
  touches the whole tree (`add`, `status`, `gc`, `clone`) and nearly flat for
  `log` and `fetch`, which only look at commits.
* **`status` and `diff` of a clean or lightly modified tree** hash every
  tracked file: 5,000 files take about 60 ms. There is no stat cache yet.
* **`gc` is the expensive step** (about 2 s for 5,000 files and 31
  commits) because it reads every reachable object, picks delta bases and
  compresses. It shrinks the store 6.4x here.
* **Pushing a change costs about what the change costs**: 51 modified files
  took about 0.1 s because only the new blobs travel, as deltas against the
  versions the server has.

## Loose versus packed

`make bench-pack` builds 401 commits over 30 files and measures the same
commands against loose objects and after `gc`:

|  | loose | packed |
| --- | ---: | ---: |
| objects | 1,633 | 1,633 |
| store size | 1013.0 KiB | 278.5 KiB (3.6x smaller) |
| `log --oneline` | 10 ms | 32 ms |
| checkout of the oldest commit | 20 ms | 44 ms |
| checkout of `main` | 5 ms | 17 ms |

`gc` took 1.0 s and stored 823 objects as deltas, with chains up to the
limit of 50. Reads from a pack are slower in absolute terms because each
object may need several deltas applied, but stay in the tens of
milliseconds. See [STORAGE.md](STORAGE.md) for the design.

## Large files

One incompressible 60 MiB file, same machine, release build:

| operation | time | peak memory |
| --- | ---: | ---: |
| `add` | 1.6 s | 195 MB |
| `restore` (rewrite it from the store) | 0.4 s | 195 MB |
| `clone` over TCP | 8.9 s | 196 MB |
| `push` after appending 5 bytes | 11.3 s | 273 MB |

Whole objects live in memory, so peak memory is a small multiple of the
largest file. The match table of the compressor is bounded by its 64 KiB
window; before that change `add` of the same file peaked at 441 MB. Files
larger than 16 MiB are sent whole rather than as deltas, because searching a
60 MiB base for matches took 33 s and 646 MB; the push above therefore
re-sends (and re-compresses) the file. Both limits are listed in
[STORAGE.md](STORAGE.md).

## Reproducing

```bash
cargo build --release
scripts/bench.sh target/release/vault 100 1000 5000   # the first table
scripts/bench_pack.sh 400 30                          # loose versus packed
```
