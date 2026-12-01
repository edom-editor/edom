# Shared by make-app.sh and make-example-apps.sh: put a binary into an application bundle
# with its load command stamped with this system's SDK, and sign the bundle with the
# hardened runtime. Sourced, not run. make-app.sh says why the stamp matters.

# The system's own tools, without the nix shell's idea of where the developer tools are.
system_tool() { env -u DEVELOPER_DIR -u SDKROOT "$@"; }

# The running system's version as major.minor, which is what the SDK stamp says.
system_version() {
    sw_vers -productVersion | awk -F. '{print $1 "." ($2 == "" ? 0 : $2)}'
}

# stamp_binary BINARY DEST: copy BINARY to DEST with its build-version load command saying
# it was built with this system's SDK. The minimum system the build declared is kept.
# Falls back to a plain copy, with a warning, when vtool is missing.
stamp_binary() {
    local binary="$1" dest="$2" system minimum before
    system="$(system_version)"
    if [ -x /usr/bin/vtool ]; then
        minimum="$(system_tool /usr/bin/otool -l "$binary" | awk '/LC_BUILD_VERSION/ {f=1} f && /minos/ {print $2; exit}')"
        before="$(system_tool /usr/bin/otool -l "$binary" | awk '/LC_BUILD_VERSION/ {f=1} f && /sdk/ {print $2; exit}')"
        system_tool /usr/bin/vtool -set-build-version macos "${minimum:-14.0}" "$system" -replace \
            -output "$dest" "$binary" > /dev/null
        echo "$(basename "$dest"): SDK stamp set to $system (was $before)"
    else
        cp "$binary" "$dest"
        echo "vtool not found: the SDK stamp of $(basename "$dest") is unchanged" >&2
    fi
}

# use_system_libraries BINARY: point BINARY's load commands for libraries of the nix store
# at the system's own copies. The hardened runtime loads only libraries signed by Apple or
# by the team that signed the program, and a library of the store is neither, so dyld
# refuses to start the bundle ("different Team IDs", checked; SEC-0052). The only one is
# libiconv, which the nix toolchain links and which is Apple's libiconv (the system's is
# the same library, compatibility version 7.0.0, in the shared cache). Any other library of
# the store stops the build: it would need the exception entitlement this avoids.
use_system_libraries() {
    local binary="$1" library
    for library in $(system_tool /usr/bin/otool -L "$binary" | awk 'NR > 1 && /\/nix\/store\// {print $1}'); do
        case "$library" in
            */libiconv.2.dylib)
                system_tool /usr/bin/install_name_tool -change "$library" /usr/lib/libiconv.2.dylib \
                    "$binary" 2> /dev/null
                echo "$(basename "$binary"): links /usr/lib/libiconv.2.dylib instead of $library"
                ;;
            *)
                echo "$(basename "$binary") links $library from the nix store, which the hardened" \
                    "runtime will not load" >&2
                return 1
                ;;
        esac
    done
}

# workspace_version ROOT: the version of the workspace's crates ([workspace.package] in
# ROOT/Cargo.toml), which the bundles carry.
workspace_version() {
    sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$1/Cargo.toml"
}

# write_info_plist APP EXECUTABLE IDENTIFIER NAME [EXTRA]: the bundle's Info.plist, at
# version $BUNDLE_VERSION (0.1.0 when unset). EXTRA is more plist keys and values, inserted
# as they are.
write_info_plist() {
    local app="$1" executable="$2" identifier="$3" name="$4" extra="${5:-}"
    local version="${BUNDLE_VERSION:-0.1.0}"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>$executable</string>
<key>CFBundleIdentifier</key><string>$identifier</string>
<key>CFBundleName</key><string>$name</string>
<key>CFBundleDisplayName</key><string>$name</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSSupportsAutomaticGraphicsSwitching</key><true/>
$extra
</dict></plist>
PLIST
}

# copy_lisp ROOT RESOURCES: put the compiled Lisp of the checkout ROOT into RESOURCES/lisp
# (tests left out), and the fetched Elisp libraries into RESOURCES/third_party after their
# checksums are checked (they are GPL: copied into the local bundle, never committed);
# then make both read-only. `raco make` must have run (just build-lisp): what is copied is
# what is loaded, and a missing compiled file would be compiled in memory at every start.
copy_lisp() {
    local root="$1" resources="$2"
    [ -f "$root/lisp/runtime/compiled/main_rkt.zo" ] \
        || { echo "compile the Lisp first: just build-lisp" >&2; return 1; }
    mkdir -p "$resources"
    /usr/bin/rsync -a --exclude tests --exclude 'tools' "$root/lisp" "$resources/"
    if [ -d "$root/third_party" ] && [ -f "$root/scripts/elisp.sha256" ]; then
        if (cd "$root/third_party" && /usr/bin/shasum -a 256 -c --quiet "$root/scripts/elisp.sha256"); then
            /usr/bin/rsync -a --include '*/' --include '*.el' --exclude '*' \
                "$root/third_party" "$resources/"
        else
            echo "third_party/ does not match scripts/elisp.sha256: not copied" >&2
        fi
    fi
    chmod -R a-w "$resources/lisp"
    if [ -d "$resources/third_party" ]; then chmod -R a-w "$resources/third_party"; fi
}

# signing_identity: what sign_app signs with. EDOM_SIGN_IDENTITY when set (`-` for ad hoc),
# else the first "Apple Development" certificate in the keychains, by its hash, else ad hoc.
# An ad hoc signature changes with every build, so the Keychain asks again for edom's cookie
# key after each one (WV-0026); a certificate keeps the designated requirement the same
# across builds, and the Keychain asks once (WV-0029).
signing_identity() {
    if [ -n "${EDOM_SIGN_IDENTITY:-}" ]; then
        echo "$EDOM_SIGN_IDENTITY"
        return
    fi
    local found
    found="$(system_tool /usr/bin/security find-identity -v -p codesigning 2> /dev/null \
        | awk '/"Apple Development: / { print $2; exit }')"
    echo "${found:--}"
}

# sign_app APP [ENTITLEMENTS]: sign every executable beside the main one, then the bundle,
# all with the hardened runtime (`--options runtime`: no DYLD_INSERT_LIBRARIES, no debugger
# without the owner's consent, only libraries signed by Apple or by the same team; P-19,
# SEC-0052). ENTITLEMENTS, a plist, would go with the bundle's own signature; edom needs
# none. No timestamp: a
# development build is not notarized, and a timestamp would ask Apple's server each build.
sign_app() {
    local identity exe main entitlements=()
    identity="$(signing_identity)"
    if [ -n "${2:-}" ]; then entitlements=(--entitlements "$2"); fi
    main="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")"
    for exe in "$1"/Contents/MacOS/*; do
        [ "$(basename "$exe")" = "$main" ] && continue
        system_tool /usr/bin/codesign --force --timestamp=none --options runtime \
            --sign "$identity" "$exe"
    done
    system_tool /usr/bin/codesign --force --timestamp=none --options runtime \
        ${entitlements[@]+"${entitlements[@]}"} --sign "$identity" "$1"
    if [ "$identity" = "-" ]; then
        echo "signed $1 ad hoc (the Keychain will ask again for the cookie key)"
    else
        echo "signed $1 with $(system_tool /usr/bin/codesign -dvv "$1" 2>&1 \
            | awk -F= '/^Authority=/ { print $2; exit }' | sed 's/:.*//')"
    fi
}
