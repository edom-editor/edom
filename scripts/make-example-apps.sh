#!/usr/bin/env bash
# Wrap the release builds of two web view examples in application bundles, treated as
# make-app.sh treats edom: stamped with this system's SDK and signed with the hardened
# runtime. They are the
# baselines of WV-0022 in docs/design/decisions/webview.md:
#   Plain.app  NSApplication, NSWindow and one WKWebView (examples/plain.rs); no winit
#   Bare.app   a winit window with one WKWebView (examples/bare.rs); no editor
# Made in target/ (under $CARGO_TARGET_DIR when that is set). Each takes a URL:
#   open target/Plain.app --args https://en.wikipedia.org/wiki/WebKit
#   open target/Plain.app --args --subview    (in a layer-backed view, as winit has it)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
. "$root/scripts/bundle-lib.sh"
target="${CARGO_TARGET_DIR:-$root/target}"

# make_bundle EXAMPLE NAME: target/NAME.app around the release build of EXAMPLE.
make_bundle() {
    local example="$1" name="$2"
    local binary="$target/release/examples/$example" app="$target/$name.app"
    [ -x "$binary" ] || {
        echo "build first: cargo build --release -p edom-webview --example $example" >&2
        exit 1
    }
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS"
    stamp_binary "$binary" "$app/Contents/MacOS/$example"
    use_system_libraries "$app/Contents/MacOS/$example"
    write_info_plist "$app" "$example" "local.edom.$example" "$name"
    sign_app "$app"
    echo "made $app"
}

make_bundle plain Plain
make_bundle bare Bare
