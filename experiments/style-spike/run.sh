#!/usr/bin/env bash
# Run every probe from a release build and record the output under results/.
# Usage (from the repository root):
#   CARGO_TARGET_DIR=/path/to/target nix develop -c experiments/style-spike/run.sh [suffix]
# The naive 100k-line case takes a few minutes and several GB of memory; pass SKIP_NAIVE=1 to
# leave it out.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
suffix="${1:-}"
out="$here/results"
mkdir -p "$out"
cargo build --release --manifest-path "$here/Cargo.toml"
bin="${CARGO_TARGET_DIR:-$here/target}/release"

run() {
  local name="$1"
  shift
  echo "== $name: $*"
  { uptime; "$@"; uptime; } > "$out/$name$suffix.txt" 2>&1
}

run blitz_demo "$bin/blitz_demo"
run buffer_leaf "$bin/buffer_bench" leaf
run buffer_between "$bin/buffer_bench" between
run buffer_direct "$bin/buffer_bench" direct
run mini_hand "$bin/mini_demo" hand
run mini_stylo "$bin/mini_demo" stylo
if [ -z "${SKIP_NAIVE:-}" ]; then
  run buffer_naive "$bin/buffer_bench" naive
fi
