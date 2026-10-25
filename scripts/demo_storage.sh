#!/usr/bin/env bash
# A tour of Vault's storage tools. Usage: scripts/demo_storage.sh [path/to/vault]
set -euo pipefail

VAULT=$(realpath "${1:-target/release/vault}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

export VAULT_AUTHOR_NAME="Demo User" VAULT_AUTHOR_EMAIL="demo@example.com"
step() { printf '\n\033[1m$ vault %s\033[0m\n' "$*"; "$VAULT" "$@"; }

step init
for v in $(seq 1 12); do
  for i in $(seq 1 120); do echo "row $i: the same long document, version-independent text"; done \
    | sed "7s/.*/row 7 changed in version $v/" > report.txt
  "$VAULT" add report.txt >/dev/null
  "$VAULT" commit -m "report v$v" >/dev/null
done

echo "== twelve versions of one file, stored loose"
step count-objects -v

echo "== gc packs them and stores most versions as deltas"
step gc
step count-objects -v

echo "== everything still reads back, and fsck agrees"
step log --oneline
step fsck

echo "== inspect the pack"
pack=$(basename "$(ls .vault/objects/pack/*.idx | head -1)" .idx)
step verify-pack -v "$pack"

echo "== the reflog remembers where HEAD has been"
step reset --hard HEAD~3
step reflog -n 3
step show HEAD@{1}

echo "== unreachable objects are kept for two weeks, then pruned"
step gc --prune=now
step reflog expire --expire=now
step gc --prune=now
step count-objects -v
