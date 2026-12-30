#!/bin/sh
# Repeatable real-world merge benchmark: clones ~14 public repositories into a temporary
# directory (data only: nothing from them is ever built or run), extracts 10,000+ real
# both-sides-modified file merges, and compares Git against knujia-core.
#
# Usage: ./bench/merges/run.sh [scratch_dir]
set -eu

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
SCRATCH="${1:-${TMPDIR:-/tmp}/knujia-merge-bench}"
REPOS="$SCRATCH/repos"
CORPUS="$SCRATCH/corpus"
TARGET="$SCRATCH/target"

mkdir -p "$REPOS" "$CORPUS"

REPOS_LIST="
git/git
webpack/webpack
rust-lang/cargo
rust-lang/rust-clippy
pytest-dev/pytest
numpy/numpy
prometheus/prometheus
moby/moby
bitcoin/bitcoin
rails/rails
symfony/symfony
junit-team/junit5
"

for repo in $REPOS_LIST; do
  name="${repo##*/}"
  if [ ! -d "$REPOS/$name.git" ]; then
    echo "Cloning $repo..."
    git clone --bare --quiet --shallow-since=2019-01-01 "https://github.com/$repo.git" "$REPOS/$name.git"
  fi
done

echo "Building bench-merges..."
CARGO_TARGET_DIR="$TARGET" cargo build --release --manifest-path "$SCRIPT_DIR/Cargo.toml" --quiet
BIN="$TARGET/release/bench-merges"

echo "Extracting real merge corpus..."
"$BIN" extract "$REPOS" "$CORPUS" 1200

echo ""
echo "=== Strict mode (keep_both=false) ==="
"$BIN" eval "$CORPUS"

echo ""
echo "=== Strict mode + Meaning (keep_both=false, --syntax) ==="
"$BIN" eval "$CORPUS" --syntax

echo ""
echo "=== Keep-both mode (keep_both=true) ==="
"$BIN" eval "$CORPUS" --keep-both

echo ""
echo "=== Keep-both mode + Meaning (keep_both=true, --syntax) ==="
"$BIN" eval "$CORPUS" --keep-both --syntax

echo ""
echo "=== 100,000-file snapshot merge benchmark ==="
"$BIN" tree-bench
