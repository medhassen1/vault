#!/usr/bin/env bash
# Times everyday operations on synthetic repositories.
# Usage: scripts/bench.sh [path/to/vault] [files...]     (default sizes: 100 1000 5000)
# Prints a Markdown table per repository size.
set -euo pipefail

VAULT=$(realpath "${1:-target/release/vault}")
shift || true
SIZES=("$@")
[ ${#SIZES[@]} -gt 0 ] || SIZES=(100 1000 5000)

export VAULT_AUTHOR_NAME="Bench" VAULT_AUTHOR_EMAIL="bench@example.com"
work=$(mktemp -d)
srv_pid=""
cleanup() { [ -n "$srv_pid" ] && kill "$srv_pid" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT

now() { date +%s.%N; }
# time <label> <command...>: runs the command, appends a table row.
rows=""
t() {
  local label=$1; shift
  local s e
  s=$(now); "$@" >/dev/null 2>&1; e=$(now)
  rows+=$(printf '| %s | %.3f s |\n' "$label" "$(echo "$e - $s" | bc -l)")$'\n'
}
# tr <label> <command...>: for read-only commands; runs five times, reports the median.
tr() {
  local label=$1; shift
  local samples=() s e
  for _ in 1 2 3 4 5; do
    s=$(now); "$@" >/dev/null 2>&1; e=$(now)
    samples+=("$(echo "$e - $s" | bc -l)")
  done
  local med
  med=$(printf '%s\n' "${samples[@]}" | sort -n | sed -n 3p)
  rows+=$(printf '| %s (median of 5) | %.3f s |\n' "$label" "$med")$'\n'
}
size_of() { du -sk "$1" | cut -f1; }

# Deterministic pseudo-text: 24 lines per file, so versions delta well.
make_file() { # <path> <seed>
  awk -v seed="$2" 'BEGIN { for (i = 1; i <= 24; i++) printf "line %d of file %d: the quick brown fox jumps over the lazy dog %d\n", i, seed, (seed * 31 + i * 17) % 1000 }' > "$1"
}

# Path of file number $1 in the current repository (needs $dirs).
pathof() { echo "src/pkg$(( $1 % dirs ))/f$1.txt"; }

for n in "${SIZES[@]}"; do
  rows=""
  dir="$work/repo-$n"
  mkdir -p "$dir" && cd "$dir"
  "$VAULT" init >/dev/null
  dirs=$(( n / 50 + 1 ))
  for i in $(seq 1 "$n"); do
    p=$(pathof "$i"); mkdir -p "$(dirname "$p")"; make_file "$p" "$i"
  done

  t "add $n files" "$VAULT" add .
  t "commit ($n files)" "$VAULT" commit -m "initial"
  tr "status (clean)" "$VAULT" status

  # 30 more commits touching ~1% of the files each, so history has depth.
  touched=$(( n / 100 + 1 ))
  for c in $(seq 1 30); do
    for k in $(seq 1 "$touched"); do
      i=$(( (c * 37 + k * 11) % n + 1 ))
      echo "edit $c $k" >> "$(pathof "$i")"
    done
    "$VAULT" commit -am "change $c" >/dev/null
  done
  tr "log --oneline (31 commits)" "$VAULT" log --oneline

  for k in $(seq 1 "$touched"); do echo "uncommitted $k" >> "$(pathof $(( k + 1 )))"; done
  tr "status ($touched modified)" "$VAULT" status
  tr "diff ($touched modified)" "$VAULT" diff
  "$VAULT" commit -am "wip" >/dev/null

  "$VAULT" branch other HEAD~10 >/dev/null
  t "checkout other (10 commits back)" "$VAULT" checkout other
  t "checkout main" "$VAULT" checkout main
  tr "diff HEAD~10 HEAD" "$VAULT" diff HEAD~10 HEAD

  loose_kb=$(size_of .vault)
  t "gc (31 commits)" "$VAULT" gc
  packed_kb=$(size_of .vault)
  tr "log --oneline (packed)" "$VAULT" log --oneline
  t "checkout other (packed)" "$VAULT" checkout other
  "$VAULT" checkout main >/dev/null 2>&1

  # Network: serve this repository and clone it, then push a small change.
  mkdir -p "$work/srv-$n" && rm -rf "$work/srv-$n/repo" && cp -r "$dir" "$work/srv-$n/repo"
  ( cd "$work/srv-$n" && exec "$VAULT" serve --addr 127.0.0.1:0 --port-file "$work/port-$n" --quiet >/dev/null 2>&1 ) &
  srv_pid=$!
  for _ in $(seq 1 100); do [ -s "$work/port-$n" ] && break; sleep 0.05; done
  url="vault://$(cat "$work/port-$n")/repo"
  ( cd "$work/srv-$n/repo" && "$VAULT" config receive.denyCurrentBranch updateInstead )
  t "clone over TCP" "$VAULT" clone "$url" "$work/clone-$n"
  cd "$work/clone-$n"
  for k in $(seq 1 "$touched"); do echo "pushed $k" >> "$(pathof $(( k + 2 )))"; done
  "$VAULT" commit -am "to push" >/dev/null
  t "push ($touched files changed)" "$VAULT" push
  tr "fetch (nothing new)" "$VAULT" fetch
  kill "$srv_pid" 2>/dev/null || true; srv_pid=""
  cd "$dir"

  printf '\n### %s files (%s commits)\n\n| operation | time |\n| --- | --- |\n%s\n' "$n" 33 "$rows"
  printf 'Object store: %s KiB loose, %s KiB after gc.\n' "$loose_kb" "$packed_kb"
done
