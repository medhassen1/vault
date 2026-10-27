#!/usr/bin/env bash
# Two people share work through a Vault server.
# Usage: scripts/demo_remote.sh [path/to/vault]
set -euo pipefail

VAULT=$(realpath "${1:-target/release/vault}")
work=$(mktemp -d)
srv_pid=""
cleanup() { [ -n "$srv_pid" ] && kill "$srv_pid" 2>/dev/null || true; rm -rf "$work"; }
trap cleanup EXIT
cd "$work"

export VAULT_AUTHOR_NAME="Demo User" VAULT_AUTHOR_EMAIL="demo@example.com"
step() { printf '\n\033[1m$ vault %s\033[0m\n' "$*"; "$VAULT" "$@"; }

echo "== a repository to share, served from $work/srv"
mkdir -p srv/project && (cd srv/project && "$VAULT" init >/dev/null \
  && "$VAULT" config receive.denyCurrentBranch updateInstead \
  && echo "hello" > README && "$VAULT" add README && "$VAULT" commit -m "first commit" >/dev/null)
(cd srv && exec "$VAULT" serve --addr 127.0.0.1:0 --port-file ../port --quiet >/dev/null 2>&1) &
srv_pid=$!
for _ in $(seq 1 100); do [ -s port ] && break; sleep 0.05; done
url="vault://$(cat port)/project"
echo "server at $url"

step ls-remote "$url"

echo "== alice clones and pushes a change"
step clone "$url" alice
(cd alice && echo "alice was here" >> README && "$VAULT" commit -a -m "alice's edit" >/dev/null)
(cd alice && step push)

echo "== bob clones, sees it, and works in parallel"
step clone "$url" bob
(cd bob && cat README && echo "bob's file" > bob.txt && "$VAULT" add bob.txt && "$VAULT" commit -m "bob's file" >/dev/null)
(cd alice && echo "more from alice" >> README && "$VAULT" commit -a -m "alice again" >/dev/null && "$VAULT" push >/dev/null)

echo "== bob's push is refused until he integrates"
(cd bob && "$VAULT" push || echo "(refused, as expected)")
(cd bob && step pull && step push && step status)

echo "== alice catches up"
(cd alice && step pull && step log --oneline --graph)
test "$(cd alice && "$VAULT" log --oneline | wc -l)" -ge 4
echo
echo "demo finished"
