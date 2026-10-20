#!/usr/bin/env bash
# A tour of Vault. Usage: scripts/demo.sh [path/to/vault]
set -euo pipefail

VAULT=$(realpath "${1:-target/release/vault}")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

export VAULT_AUTHOR_NAME="Demo User" VAULT_AUTHOR_EMAIL="demo@example.com"
step() { printf '\n\033[1m$ vault %s\033[0m\n' "$*"; "$VAULT" "$@"; }

step init
printf 'hello\nworld\n' > greeting.txt
mkdir src && printf 'fn main() {}\n' > src/main.rs
printf '*.log\n' > .vaultignore
echo noise > debug.log
step status
step add .
step commit -m "Initial snapshot"
printf 'hello\nbrave\nworld\n' > greeting.txt
step diff
step commit -am "Greet bravely"
step checkout -b experiment
echo "new idea" > idea.txt
step add idea.txt
step commit -m "Try an idea"
step log --oneline
step checkout main
ls
step branch
step tag v1
step diff --stat HEAD~1 HEAD
step ls-tree -r HEAD
echo
echo "demo finished"
