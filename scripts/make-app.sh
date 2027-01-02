#!/usr/bin/env bash
# Wrap the release build of edom-shell, or of a distribution, in an application bundle: target/edom.app (under
# $CARGO_TARGET_DIR when that is set).
#
# Two things differ from running the binary from a terminal, and both change how macOS
# treats the process:
#   - It is a bundle with an identifier, so the system knows it as an application.
#   - Its load command says it was built with the SDK of the system it runs on. The nix
#     toolchain links against an older SDK (14.4 at the time of writing), and Apple's
#     frameworks give programs built with an older SDK the behaviour of that older system.
#     Only the version stamp is changed; nothing is linked again.
#
# The bundle carries its own compiled Lisp in Contents/Resources/lisp, read-only and
# covered by the bundle's signature, and runs that, not the checkout (SEC-0058, SEC-0073):
# what runs next to the cookie jars is what was built and signed. `--dev-lisp` makes a
# development bundle instead, which sets EDOM_ROOT to this checkout and runs edom-shell
# with --dev-lisp; such a run never opens the jars with the Keychain's key. Either way it
# uses the racket of the shell that built it.
#
# A local build, not distributable: the bundle runs racket, rg and helia from this
# machine's nix store (their paths are in tools-path and LSEnvironment), and it is signed
# ad hoc or with the signer's own development certificate, not notarized. Copied to another
# Mac it does not start.
#
# The bundle identifier is $EDOM_BUNDLE_ID, `dev.edom.app` when unset (a placeholder until
# the project has a domain). macOS keeps the app's data by it (WebKit's stores, and the
# cookie jars' Keychain item, whose access asks for this identifier in the signature), so a
# build with another identifier does not see an earlier build's data: when target/edom.app
# exists with another identifier and EDOM_BUNDLE_ID is not set, this stops and says so.
#
# usage: make-app.sh [--dev-lisp]
set -euo pipefail
dev_lisp=0
for arg in "$@"; do
    case "$arg" in
        --dev-lisp) dev_lisp=1 ;;
        *) echo "usage: $0 [--dev-lisp]" >&2; exit 2 ;;
    esac
done

root="$(cd "$(dirname "$0")/.." && pwd)"
. "$root/scripts/bundle-lib.sh"
target="${CARGO_TARGET_DIR:-$root/target}"
# The program: edom-shell (the core alone), or a distribution's (decision 0182), which `just
# app` names in EDOM_APP_BINARY. Either is Contents/MacOS/edom-shell in the bundle.
binary="${EDOM_APP_BINARY:-$target/release/edom-shell}"
installed="$target/edom.app"
# While an edom runs from target/edom.app, its bundle is left alone: replacing a running
# app's bundle leaves a window manager (AeroSpace) holding a window that is gone. The new
# one is put beside it as edom-next.app, which restart-edom moves into place once the old
# process has exited (spec/shell/app.md R126). With none running it is built in place, and
# a staged one left from before goes, so that a restart does not bring back an older build.
# -a: a build started in one of edom's own terminals has edom among its ancestors, which
# pgrep leaves out otherwise. macOS's pgrep, whatever else is on PATH.
if /usr/bin/pgrep -af "^$installed/Contents/MacOS/edom-shell" > /dev/null; then
    app="$target/edom-next.app"
    staged=1
else
    app="$installed"
    staged=0
    if [ -d "$target/edom-next.app" ]; then chmod -R u+w "$target/edom-next.app"; fi
    rm -rf "$target/edom-next.app"
fi
identifier="${EDOM_BUNDLE_ID:-dev.edom.app}"
if [ -z "${EDOM_BUNDLE_ID:-}" ] && [ -f "$installed/Contents/Info.plist" ]; then
    before="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$installed/Contents/Info.plist" 2> /dev/null || true)"
    if [ -n "$before" ] && [ "$before" != "$identifier" ]; then
        echo "$installed was built as $before; this build would be $identifier. macOS keeps an" >&2
        echo "app's data (its web stores, the cookie jars' Keychain item) by that identifier." >&2
        echo "Set EDOM_BUNDLE_ID=$before to keep it, or EDOM_BUNDLE_ID=$identifier to change." >&2
        exit 1
    fi
fi
export BUNDLE_VERSION
BUNDLE_VERSION="$(workspace_version "$root")"
[ -x "$binary" ] || { echo "build first: $binary (cargo build --release -p edom-shell, or just app)" >&2; exit 1; }
[ -x "$target/release/edom-ptyd" ] && [ -x "$target/release/edom-askpass" ] \
    || { echo "build first: cargo build --release -p edom-terminal --bin edom-ptyd --bin edom-askpass" >&2; exit 1; }
racket="$(command -v racket || true)"
[ -n "$racket" ] || { echo "racket is not on PATH (run inside nix develop)" >&2; exit 1; }

# What the editor runs by name: the Lisp runtime's racket, and ripgrep for the pickers. An
# application opened from the Finder has neither on its PATH.
tools="$(dirname "$racket")"
if rg="$(command -v rg)"; then
    tools="$tools:$(dirname "$rg")"
else
    echo "rg is not on PATH: project search will not work in the bundle" >&2
fi
# helia for the helia package's commands and `helia lsp`; edom also looks in the nix profiles itself
# (HEL-0010).
if helia="$(command -v helia)"; then
    tools="$tools:$(dirname "$helia")"
fi
# jj for the vc and majutsu packages, which start it by name: the owner's own, in the
# per-user nix profile an application's PATH lacks, before the development shell's, which
# may be another version than the one run in a terminal. (git is found in /usr/bin.)
jj="/etc/profiles/per-user/$(id -un)/bin/jj"
if [ -x "$jj" ] || jj="$(command -v jj)"; then
    tools="$tools:$(dirname "$jj")"
else
    echo "jj is not on PATH: jj repositories will not work in the bundle" >&2
fi

if [ -d "$app" ]; then chmod -R u+w "$app"; fi
rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
# The Lisp the bundle runs: compiled, copied, made read-only, sealed by the signature.
copy_lisp "$root" "$app/Contents/Resources"
# The tools' directories, read by edom-shell at start (macOS does not always apply
# LSEnvironment, e.g. to an app opened by a window manager); sealed with the rest.
printf '%s\n' "$tools" > "$app/Contents/Resources/tools-path"
# edom's licence and the third parties' (scripts/third-party-licenses.sh writes the list).
cp "$root/LICENSE" "$root/NOTICE" "$root/THIRD-PARTY-LICENSES" "$app/Contents/Resources/"
# The icon: the sunset 𐤀𐤃𐤌 (docs/brand/README.md).
cp "$root/docs/brand/edom-sunset.icns" "$app/Contents/Resources/edom.icns"
stamp_binary "$binary" "$app/Contents/MacOS/edom-shell"
# The client of the editor server, beside edom-shell, where it looks for it: what the
# terminals name in EDITOR (docs/design/decisions/terminal.md, TERM-0025).
cp "$target/release/edom-edit" "$app/Contents/MacOS/edom-edit"
# The client of remote control, for tools outside edom (decision 0070).
cp "$target/release/edom-ctl" "$app/Contents/MacOS/edom-ctl"
# The daemon of terminal sessions, beside edom-shell, where it looks for it: it keeps the
# terminals' programs running when edom quits (docs/design/decisions/terminal.md, TERM-0026).
# Signed with the rest below.
cp "$target/release/edom-ptyd" "$app/Contents/MacOS/edom-ptyd"
# ssh's askpass helper for connections to hosts: it passes ssh's questions to the owner-only
# prompt of the edom that started that ssh (spec/platform/remote-files.md#R16, R17).
cp "$target/release/edom-askpass" "$app/Contents/MacOS/edom-askpass"
for exe in "$app"/Contents/MacOS/*; do
    use_system_libraries "$exe"
done
# What other applications may hand edom (WV-0057): http and https links, which with
# HTML documents are what lists edom under System Settings, Desktop & Dock, Default web
# browser; PDFs and images; and text and source files, at rank Alternate so that edom is offered under
# Open With but takes no file type that another application already has. LaunchServices
# links http, https and public.html: the browser chosen there gets all three.
open_with_plist() {
    local doc
    doc() { # doc NAME ROLE RANK UTI...
        local name="$1" role="$2" rank="$3"
        shift 3
        printf '  <dict><key>CFBundleTypeName</key><string>%s</string>' "$name"
        printf '<key>CFBundleTypeRole</key><string>%s</string>' "$role"
        printf '<key>LSHandlerRank</key><string>%s</string><key>LSItemContentTypes</key><array>' "$rank"
        printf '<string>%s</string>' "$@"
        printf '</array></dict>\n'
    }
    echo "<key>CFBundleURLTypes</key><array>
  <dict><key>CFBundleURLName</key><string>Web site URL</string><key>CFBundleTypeRole</key><string>Viewer</string><key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array></dict>
</array>
<key>CFBundleDocumentTypes</key><array>"
    doc "HTML document" Viewer Default public.html public.xhtml
    doc "PDF document" Viewer Alternate com.adobe.pdf
    doc "Image" Viewer Alternate public.image
    doc "Text document" Editor Alternate public.plain-text public.source-code
    echo "</array>"
}
# No usage description (NSCameraUsageDescription, NSMicrophoneUsageDescription,
# NSLocationUsageDescription): nothing of the kind may be given to a page yet, and without
# them WebKit offers pages no camera or microphone at all (SEC-0053). The hardened runtime
# needs no entitlement for what edom does (SEC-0052).
# The folders macOS guards: the text of the question it asks the first time edom opens one.
write_info_plist "$app" edom-shell "$identifier" edom "<key>CFBundleIconFile</key><string>edom</string>
<key>NSDownloadsFolderUsageDescription</key><string>edom opens and lists your files when you ask it to.</string>
<key>NSDocumentsFolderUsageDescription</key><string>edom opens and lists your files when you ask it to.</string>
<key>NSDesktopFolderUsageDescription</key><string>edom opens and lists your files when you ask it to.</string>
<key>NSRemovableVolumesUsageDescription</key><string>edom opens and lists your files when you ask it to.</string>
<key>NSNetworkVolumesUsageDescription</key><string>edom opens and lists your files when you ask it to.</string>
$(open_with_plist)
<key>LSEnvironment</key><dict>
$(if [ "$dev_lisp" = 1 ]; then echo "  <key>EDOM_ROOT</key><string>$root</string>
  <key>EDOM_DEV_LISP</key><string>1</string>"; fi)
  <key>PATH</key><string>$tools:/usr/bin:/bin:/usr/sbin:/sbin</string>
</dict>"
sign_app "$app"
"$root/scripts/check-app.sh" "$app"
echo "made $app"
if [ "$staged" = 1 ]; then
    echo "edom is running: restart-edom (SPC q R) puts the new build in place"
else
    echo "run it with: open $app"
fi
