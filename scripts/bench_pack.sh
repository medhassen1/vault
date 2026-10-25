#!/usr/bin/env bash
# Compare a vault repository's size and speed before and after `gc`.
#
#   scripts/bench_pack.sh [commits] [files]
#
# Builds a synthetic history in a temporary directory (every commit edits a
# few lines of a few of `files` text files), then reports object-store size,
# `log` time and a checkout of the oldest commit, loose versus packed.
set -euo pipefail

COMMITS=${1:-150}
FILES=${2:-20}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${VAULT_BIN:-$ROOT/target/release/vault}
if [ ! -x "$BIN" ]; then
  (cd "$ROOT" && cargo build --release -q)
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
export VAULT_AUTHOR_NAME="Bench" VAULT_AUTHOR_EMAIL="bench@example.com"
"$BIN" init >/dev/null

# Deterministic pseudo-random numbers without external tools.
SEED=12345
rand() { SEED=$(( (SEED * 1103515245 + 12345) & 0x7fffffff )); echo $(( SEED % $1 )); }

mkdir -p src
for f in $(seq 1 "$FILES"); do
  for i in $(seq 1 200); do echo "module $f line $i: lorem ipsum dolor sit amet"; done > "src/file$f.txt"
done
"$BIN" add . >/dev/null && "$BIN" commit -m "initial" >/dev/null

for c in $(seq 1 "$COMMITS"); do
  for _ in 1 2 3; do
    f=$(( $(rand "$FILES") + 1 ))
    line=$(( $(rand 200) + 1 ))
    sed -i "${line}s/.*/edit $c at line $line of module $f/" "src/file$f.txt"
  done
  "$BIN" add . >/dev/null && "$BIN" commit -m "change $c" >/dev/null
done

now() { date +%s.%N; }
elapsed() { awk -v a="$1" -v b="$2" 'BEGIN { printf "%.3f", b - a }'; }
store_bytes() {
  # loose size plus pack size, parsed from count-objects -v ("N.N KiB")
  "$BIN" count-objects -v | awk '/^size(-pack)?:/ { s += $2 } END { printf "%.1f", s }'
}
objects() { "$BIN" count-objects -v | awk '/^count:|^in-pack:/ { s += $2 } END { print s }'; }
measure() {
  local t0 t1 t2 t3
  t0=$(now); "$BIN" log --oneline >/dev/null; t1=$(now)
  "$BIN" checkout "$(git_first)" >/dev/null 2>&1; t2=$(now)
  "$BIN" checkout main >/dev/null 2>&1; t3=$(now)
  echo "$(elapsed "$t0" "$t1") $(elapsed "$t1" "$t2") $(elapsed "$t2" "$t3")"
}
git_first() { "$BIN" log --oneline | tail -1 | cut -d' ' -f1; }

LOOSE_KIB=$(store_bytes); LOOSE_OBJS=$(objects)
read -r L_LOG L_CO L_BACK <<<"$(measure)"
G0=$(now); "$BIN" gc -q; G1=$(now)
PACK_KIB=$(store_bytes)
read -r P_LOG P_CO P_BACK <<<"$(measure)"
"$BIN" fsck -q
DELTAS=$("$BIN" count-objects -v | awk '/^deltas:/ { print $2 }')
DEPTH=$("$BIN" count-objects -v | awk '/^max-delta-depth:/ { print $2 }')

printf '\n%-28s %12s %12s\n' "" "loose" "packed"
printf '%-28s %12s %12s\n' "objects" "$LOOSE_OBJS" "$LOOSE_OBJS"
printf '%-28s %12s %12s\n' "store size (KiB)" "$LOOSE_KIB" "$PACK_KIB"
printf '%-28s %12s %12s\n' "log --oneline (s)" "$L_LOG" "$P_LOG"
printf '%-28s %12s %12s\n' "checkout oldest commit (s)" "$L_CO" "$P_CO"
printf '%-28s %12s %12s\n' "checkout main (s)" "$L_BACK" "$P_BACK"
printf '\ncommits: %s  files: %s  gc time: %ss  deltas: %s  longest chain: %s  shrink: %sx\n' \
  "$((COMMITS + 1))" "$FILES" "$(elapsed "$G0" "$G1")" "$DELTAS" "$DEPTH" \
  "$(awk -v a="$LOOSE_KIB" -v b="$PACK_KIB" 'BEGIN { printf "%.1f", a / b }')"
