#!/usr/bin/env bash
# Check a bundle that make-app.sh made (target/edom.app unless given): signed, with the
# hardened runtime, with no entitlement, loading no library from the nix store, and with
# no usage description for the camera, the microphone or the location (P-19, SEC-0052,
# SEC-0053), and claiming the links and documents other applications may hand it
# (WV-0057). Prints what it checked; exits non-zero on the first thing that is wrong.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
. "$root/scripts/bundle-lib.sh"
app="${1:-${CARGO_TARGET_DIR:-$root/target}/edom.app}"
fail() { echo "check-app: $*" >&2; exit 1; }
[ -d "$app" ] || fail "no bundle at $app"

system_tool /usr/bin/codesign --verify --strict --deep "$app" 2> /dev/null \
    || fail "the signature of $app does not verify"
for exe in "$app"/Contents/MacOS/*; do
    flags="$(system_tool /usr/bin/codesign -dv "$exe" 2>&1 | grep -o 'flags=[^ ]*' | head -1)"
    case "$flags" in
        *runtime*) echo "ok   $(basename "$exe"): $flags" ;;
        *) fail "$(basename "$exe") is not signed with the hardened runtime ($flags)" ;;
    esac
    if system_tool /usr/bin/otool -L "$exe" | awk 'NR > 1' | grep -q /nix/store/; then
        fail "$(basename "$exe") loads a library from the nix store"
    fi
done
echo "ok   no library from the nix store"
for tool in edom-edit edom-ctl edom-ptyd edom-askpass; do
    [ -x "$app/Contents/MacOS/$tool" ] || fail "the bundle has no $tool beside edom-shell"
done
echo "ok   edom-edit, edom-ctl, edom-ptyd and edom-askpass beside edom-shell"

entitlements="$(system_tool /usr/bin/codesign -d --entitlements - --xml "$app" 2> /dev/null \
    | tr -d '\n\t ' )"
case "$entitlements" in
    *"<key>"*) fail "the bundle has entitlements: $entitlements" ;;
esac
echo "ok   no entitlement"

plist="$app/Contents/Info.plist"
for key in NSCameraUsageDescription NSMicrophoneUsageDescription NSLocationUsageDescription; do
    if /usr/libexec/PlistBuddy -c "Print :$key" "$plist" > /dev/null 2>&1; then
        fail "Info.plist has $key, but no page may be given that"
    fi
done
echo "ok   no usage description"

# What other applications may hand edom (WV-0057): http and https links (what lists it as
# a web browser), and HTML, PDF, image and text documents, text at rank Alternate.
pb() { /usr/libexec/PlistBuddy -c "Print :$1" "$plist" 2> /dev/null || true; }
schemes="$(pb CFBundleURLTypes:0:CFBundleURLSchemes | tr -d ' ')"
for scheme in http https; do
    printf '%s\n' "$schemes" | grep -qx "$scheme" || fail "Info.plist does not claim $scheme links"
done
[ "$(pb CFBundleURLTypes:0:CFBundleTypeRole)" = Viewer ] || fail "the URL types are not Viewer"
[ -z "$(pb CFBundleURLTypes:1)" ] || fail "Info.plist claims more URL types than http and https"
types=""
i=0
while [ -n "$(pb "CFBundleDocumentTypes:$i")" ]; do
    role="$(pb "CFBundleDocumentTypes:$i:CFBundleTypeRole")"
    rank="$(pb "CFBundleDocumentTypes:$i:LSHandlerRank")"
    for uti in $(pb "CFBundleDocumentTypes:$i:LSItemContentTypes" | sed '1d;$d'); do
        types="$types $uti:$role:$rank"
    done
    i=$((i + 1))
done
for want in public.html:Viewer:Default public.xhtml:Viewer:Default \
    com.adobe.pdf:Viewer:Alternate public.image:Viewer:Alternate public.plain-text:Editor:Alternate \
    public.source-code:Editor:Alternate; do
    case " $types " in
        *" $want "*) ;;
        *) fail "Info.plist does not declare the document type $want (it has:$types)" ;;
    esac
done
echo "ok   claims http and https links and HTML, PDF, image and text documents"

# The bundle's own Lisp (SEC-0073): there, read-only, and run unless it is a development
# bundle.
[ -f "$app/Contents/Resources/lisp/runtime/main.rkt" ] || fail "the bundle has no Lisp of its own"
[ -f "$app/Contents/Resources/lisp/runtime/compiled/main_rkt.zo" ] \
    || fail "the bundle's Lisp is not compiled"
if [ -n "$(find "$app/Contents/Resources/lisp" -perm -u+w -print -quit)" ]; then
    fail "the bundle's Lisp is writable"
fi
if /usr/libexec/PlistBuddy -c "Print :LSEnvironment:EDOM_ROOT" "$plist" > /dev/null 2>&1; then
    echo "ok   a development bundle: it runs the checkout's Lisp (--dev-lisp)"
else
    echo "ok   it runs its own Lisp"
fi
echo "check-app: $app is fine"
