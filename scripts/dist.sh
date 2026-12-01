#!/usr/bin/env bash
# The distribution the app is built from (decisions 0182, 0199), and cargo run on it with
# edom's crates taken from this checkout.
#
#   scripts/dist.sh DIR fetch          clone the distribution into DIR, or update it
#   scripts/dist.sh DIR cargo ARGS...  cargo ARGS --manifest-path DIR/Cargo.toml
#
# A distribution names edom's crates either by path (the owner's, beside his checkout) or
# by git URL, $EDOM_URL (the published one, https://github.com/edom-editor/dist). In the
# second case each of edom's crates is patched to this checkout (`--config patch...`), so
# the app is built from the Rust and the Lisp of the same checkout, whatever revision of
# edom the distribution's Cargo.lock pins; the packages stay at the revisions it pins.
# fetch clones $EDOM_DIST_URL (default https://github.com/edom-editor/dist), or pulls it
# when DIR is a clone already (restoring Cargo.lock, which the patches rewrite).
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
dist="${1:?usage: dist.sh DIR fetch | dist.sh DIR cargo ARGS...}"
what="${2:?usage: dist.sh DIR fetch | dist.sh DIR cargo ARGS...}"
shift 2
edom_url="${EDOM_URL:-https://github.com/edom-editor/edom}"
dist_url="${EDOM_DIST_URL:-https://github.com/edom-editor/dist}"

case "$what" in
    fetch)
        if [ -d "$dist/.git" ]; then
            git -C "$dist" checkout -q -- Cargo.lock
            git -C "$dist" pull -q --ff-only
            echo "dist: $dist is at $(git -C "$dist" rev-parse --short HEAD)" >&2
        elif [ -e "$dist" ]; then
            echo "dist: $dist exists and is not a clone; leaving it alone" >&2
            exit 1
        else
            git clone -q "$dist_url" "$dist"
            echo "dist: cloned $dist_url into $dist" >&2
        fi
        ;;
    cargo)
        args=()
        if grep -qF "\"$edom_url\"" "$dist/Cargo.toml"; then
            # The crates of this workspace that the distribution's Cargo.lock names, from the
            # URL or (after a build here) by path; all of them when it has no lock.
            while read -r name dir; do
                args+=(--config "patch.\"$edom_url\".$name.path=\"$dir\"")
            done < <(cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" \
                | python3 -c 'import json, os, re, sys
lock = sys.argv[1]
used = None
if os.path.exists(lock):
    text = open(lock).read()
    used = set(re.findall(r"^name = \"([^\"]+)\"$", text, re.M))
for p in json.load(sys.stdin)["packages"]:
    if used is None or p["name"] in used:
        print(p["name"], os.path.dirname(p["manifest_path"]))' "$dist/Cargo.lock")
        fi
        sub="${1:?dist.sh DIR cargo needs a cargo command}"
        shift
        cargo ${args[@]+"${args[@]}"} "$sub" --manifest-path "$dist/Cargo.toml" "$@"
        ;;
    *)
        echo "usage: dist.sh DIR fetch | dist.sh DIR cargo ARGS..." >&2
        exit 2
        ;;
esac
