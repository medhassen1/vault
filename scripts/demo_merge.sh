#!/usr/bin/env bash
# A tour of Vault's merging tools. Usage: scripts/demo_merge.sh [path/to/vault]
set -euo pipefail

VAULT=$(realpath "${1:-target/release/vault}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

export VAULT_AUTHOR_NAME="Demo User" VAULT_AUTHOR_EMAIL="demo@example.com"
step() { printf '\n\033[1m$ vault %s\033[0m\n' "$*"; "$VAULT" "$@"; }
# A command that is expected to stop with exit status 1 (a conflict).
stops() { printf '\n\033[1m$ vault %s\033[0m\n' "$*"; "$VAULT" "$@" && { echo "expected a conflict" >&2; exit 1; } || true; }

step init
printf 'alpha\nbeta\ngamma\ndelta\n' > letters.txt
echo "hello" > notes.txt
step add .
step commit -m "Start"

echo "== two branches edit different parts: a clean merge"
step checkout -b feature
printf 'alpha\nbeta\ngamma\nDELTA\n' > letters.txt
step commit -am "Shout delta"
step checkout main
printf 'ALPHA\nbeta\ngamma\ndelta\n' > letters.txt
step commit -am "Shout alpha"
step merge feature
cat letters.txt

echo "== both branches edit the same line: a conflict"
step checkout -b risky
echo "from risky" > notes.txt
step commit -am "Risky notes"
step checkout main
echo "from main" > notes.txt
step commit -am "Main notes"
stops merge risky
step status
cat notes.txt
step checkout --theirs notes.txt
step add notes.txt
step commit
step log --graph

echo "== rebase a branch onto main, then undo and redo a change"
step checkout -b tidy
echo "tidy" > tidy.txt
step add tidy.txt
step commit -m "Add tidy"
step checkout main
echo "more" >> letters.txt
step commit -am "Grow letters"
step checkout tidy
step rebase main
step log --oneline -n 3
step checkout main
step cherry-pick tidy
step revert HEAD

echo "== stash and blame"
echo "unfinished" >> letters.txt
step stash
step stash list
step stash pop
step blame letters.txt

echo
echo "merge demo finished"
