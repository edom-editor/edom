#!/usr/bin/env bash
# Run every package repository's tests, and the owner's distribution's, against this working
# checkout (decision 0182, docs/design/package-model.md §8.4): an API change is seen breaking
# the packages before it lands.
#
# Each repository under $EDOM_PACKAGES (default ~/edom-packages) names edom's crates and the
# other repositories by git URL, patched to an edom checkout and to the repositories beside
# it by .cargo/config.toml (scripts/dist.sh DIR patch, run here for one that has none).
# When that checkout is this one they run where they are; otherwise (a worktree) they are
# copied, with the path replaced by this checkout's, into $CARGO_TARGET_DIR/test-packages and run there with a
# target directory of their own (a full build). Run inside
# edom's dev shell (`nix develop -c scripts/test-packages.sh`). With names
# (`scripts/test-packages.sh edom-magit dist`) only those repositories run.
#
# Exit status: 0 when every repository's tests pass; each one's summary is printed.
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
packages="${EDOM_PACKAGES:-$HOME/edom-packages}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
logs="$CARGO_TARGET_DIR"

if [ "$#" -gt 0 ]; then
    repos=()
    for name in "$@"; do repos+=("$packages/$name"); done
else
    repos=("$packages"/edom-* "$packages/dist")
fi

# The edom checkout the repositories name (that of edom-api in the first one).
for repo in "$packages"/edom-* "$packages/dist"; do
    if [ -f "$repo/Cargo.toml" ] && [ ! -f "$repo/.cargo/config.toml" ]; then
        "$root/scripts/dist.sh" "$repo" patch
    fi
done
first="$(ls -d "$packages"/edom-* 2>/dev/null | head -1)"
named="$(sed -n 's|^edom-api = { path = "\(.*\)/packages/api".*|\1|p' "$first/.cargo/config.toml" | head -1)"
if [ -n "$named" ] && [ "$(cd "$named" 2>/dev/null && pwd -P)" != "$(cd "$root" && pwd -P)" ]; then
    copy="$CARGO_TARGET_DIR/test-packages"
    rm -rf "$copy" && mkdir -p "$copy"
    for repo in "$packages"/edom-* "$packages/dist"; do
        [ -f "$repo/Cargo.toml" ] || continue
        rsync -a --exclude .git --exclude target "$repo/" "$copy/$(basename "$repo")/"
        config="$copy/$(basename "$repo")/.cargo/config.toml"
        sed -i.orig "s|path = \"$named/|path = \"$root/|g; s|path = \"$packages/|path = \"$copy/|g" "$config"
        rm -f "$config.orig"
    done
    # A target directory of their own: Cargo gives a copy's crates the hashes of the
    # originals', and a test binary built for one would run in the other's directory.
    export CARGO_TARGET_DIR="$copy-target"
    echo "the repositories name $named: testing copies against $root in $CARGO_TARGET_DIR" >&2
    for i in "${!repos[@]}"; do repos[i]="$copy/$(basename "${repos[i]}")"; done
fi

failed=0
for repo in "${repos[@]}"; do
    [ -f "$repo/Cargo.toml" ] || continue
    name="$(basename "$repo")"
    # The patches rewrite the lock, which pins what others build: it is put back.
    cp "$repo/Cargo.lock" "$logs/test-packages-$name.lock"
    if ! (cd "$repo" && cargo nextest run --no-fail-fast > "$logs/test-packages-$name.log" 2>&1); then
        failed=1
        echo "$name: FAILED (see $logs/test-packages-$name.log)"
    fi
    cp "$logs/test-packages-$name.lock" "$repo/Cargo.lock"
    grep -E '^ *Summary' "$logs/test-packages-$name.log" | sed "s/^ */$name: /"
done
exit "$failed"
