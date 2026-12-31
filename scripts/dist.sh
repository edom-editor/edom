#!/usr/bin/env bash
# The distribution the app is built from (decisions 0182, 0199), and cargo run on it with
# edom's crates taken from this checkout.
#
#   scripts/dist.sh DIR fetch          clone the distribution into DIR, or update it
#   scripts/dist.sh DIR cargo ARGS...  cargo ARGS --manifest-path DIR/Cargo.toml
#   scripts/dist.sh DIR patch          write the same patches to DIR/.cargo/config.toml
#
# A distribution names edom's crates either by path or by git URL, $EDOM_URL (as
# https://github.com/edom-editor/dist does). In the second case each of edom's crates is patched to this checkout (`--config patch...`), so
# the app is built from the Rust and the Lisp of the same checkout, whatever revision of
# edom the distribution's Cargo.lock pins. A package it names by URL ($EDOM_ORG/edom-NAME)
# is taken from the repository beside DIR (DIR/../edom-NAME) when there is one, else at the
# revision Cargo.lock pins. The patches would rewrite Cargo.lock: `cargo` puts it back.
# fetch clones $EDOM_DIST_URL (default https://github.com/edom-editor/dist), or pulls it
# when DIR is a clone already (restoring Cargo.lock, which the patches rewrite). patch is
# for any repository naming edom by URL (a package's too): plain cargo there, `just check`
# in CI (.github/workflows/package.yml), then builds against this checkout.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
dist="${1:?usage: dist.sh DIR fetch | cargo ARGS... | patch}"
what="${2:?usage: dist.sh DIR fetch | cargo ARGS... | patch}"
shift 2
edom_url="${EDOM_URL:-https://github.com/edom-editor/edom}"
org="${EDOM_ORG:-https://github.com/edom-editor}"
dist_url="${EDOM_DIST_URL:-https://github.com/edom-editor/dist}"

# "NAME DIR" for each of this workspace's crates that DIR's Cargo.lock names (all of them
# when it has no lock), when DIR's Cargo.toml names edom by URL; nothing otherwise.
edom_crates() {
    grep -qF "\"$edom_url\"" "$dist/Cargo.toml" || return 0
    cargo metadata --no-deps --format-version 1 --manifest-path "$root/Cargo.toml" \
        | python3 -c 'import json, os, re, sys
lock = sys.argv[1]
used = None
if os.path.exists(lock):
    text = open(lock).read()
    used = set(re.findall(r"^name = \"([^\"]+)\"$", text, re.M))
for p in json.load(sys.stdin)["packages"]:
    if used is None or p["name"] in used:
        print(p["name"], os.path.dirname(p["manifest_path"]))' "$dist/Cargo.lock"
}

# "NAME DIR" for each package DIR names by URL (itself or through another) that has a
# repository beside DIR.
packages_beside() {
    local name beside
    beside="$(cd "$dist/.." && pwd)"
    { cat "$dist/Cargo.toml"; cat "$dist/Cargo.lock" 2> /dev/null || true; } \
        | sed -nE "s#.*\"(git\+)?$org/(edom-[a-z0-9-]+)[\"?].*#\2#p" | sort -u \
        | while read -r name; do
            if [ -f "$beside/$name/Cargo.toml" ]; then echo "$name $beside/$name"; fi
        done
}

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
        while read -r name dir; do
            args+=(--config "patch.\"$edom_url\".$name.path=\"$dir\"")
        done < <(edom_crates)
        while read -r name dir; do
            args+=(--config "patch.\"$org/$name\".$name.path=\"$dir\"")
        done < <(packages_beside)
        sub="${1:?dist.sh DIR cargo needs a cargo command}"
        shift
        if [ "${#args[@]}" -gt 0 ] && [ -f "$dist/Cargo.lock" ]; then
            lock="$(mktemp "${TMPDIR:-/tmp}/edom-dist-lock.XXXXXX")"
            cp "$dist/Cargo.lock" "$lock"
            trap 'cp "$lock" "$dist/Cargo.lock"; rm -f "$lock"' EXIT
        fi
        cargo ${args[@]+"${args[@]}"} "$sub" --manifest-path "$dist/Cargo.toml" "$@"
        ;;
    patch)
        grep -qF "\"$edom_url\"" "$dist/Cargo.toml" \
            || { echo "dist: $dist/Cargo.toml does not name $edom_url" >&2; exit 1; }
        mkdir -p "$dist/.cargo"
        {
            echo "# Written by edom's scripts/dist.sh: edom's crates from $root."
            echo "[patch.\"$edom_url\"]"
            while read -r name dir; do echo "$name = { path = \"$dir\" }"; done < <(edom_crates)
            while read -r name dir; do
                echo "[patch.\"$org/$name\"]"
                echo "$name = { path = \"$dir\" }"
            done < <(packages_beside)
        } > "$dist/.cargo/config.toml"
        echo "dist: $dist builds against $root ($dist/.cargo/config.toml)" >&2
        ;;
    *)
        echo "usage: dist.sh DIR fetch | cargo ARGS... | patch" >&2
        exit 2
        ;;
esac
