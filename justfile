# Run inside the dev shell: `nix develop -c just <recipe>`.

default: check

# Everything that must pass before work is called finished.
check: fmt-check lint test

# The tests in tiers (decision 0153):
#   quick       unit tests, the protocol and the Racket reader and evaluator: no Racket
#               process, pty, GPU or network; under a minute once built.
#   test        everything hermetic (Racket, ptys, the GPU when there is one): what must pass.
#   test-tools  the same with EDOM_REQUIRE: a test that would skip for want of a tool or a
#               GPU fails instead (jj, direnv, agda, lake, helia, rust-analyzer, ...).
#   test-timing what depends on the machine's speed: timing checks made to fail
#               (EDOM_TIMING=1) and the measurements, printed. Advisory.
# A test that skips says so (`SKIPPED`), and each run ends with how many skipped, by binary.

skip-log := env_var_or_default("CARGO_TARGET_DIR", "target") + "/skips.log"

quick:
    cargo nextest run --workspace --lib -E 'not (package(petra) | package(edom-terminal) | package(edom-shell) | package(edom-bench) | package(edom-lisp-host) | package(edom-webview) | package(edom-style))'
    raco test lisp/elisp-lite/tests/reader-test.rkt lisp/elisp-lite/tests/eval-test.rkt lisp/runtime/tests/wire-test.rkt

test: test-rust test-lisp test-scripts check-spec

# The specification's rules against the tests that check them (docs/spec/README.md):
# errors fail; warnings (rules untested, tests cited but not tagged) do not, yet.
check-spec *args:
    python3 scripts/check-spec.py -q {{args}}

# The tests of the scripts themselves (scripts/tests/).
test-scripts:
    python3 -B -m unittest discover -s scripts/tests

test-rust: build-lisp
    rm -f {{skip-log}}
    EDOM_SKIP_LOG={{skip-log}} cargo nextest run --workspace
    cargo test --workspace --doc
    scripts/skip-summary.sh {{skip-log}}

# The tests that need a tool or a GPU run, or fail: none may skip.
test-tools: build-lisp
    rm -f {{skip-log}}
    EDOM_SKIP_LOG={{skip-log}} EDOM_REQUIRE=gpu,jj,git,rg,agda,lake,helia,direnv,rust-analyzer,sqlite3,zsh,racket,sandbox cargo nextest run --workspace
    scripts/skip-summary.sh {{skip-log}}

# Timing checks fail here (they only print elsewhere), and the measurements print.
test-timing: build-lisp
    EDOM_TIMING=1 cargo nextest run --workspace --no-fail-fast -E 'test(/hold_up|holds_up|never_blocks|cannot_hold|cannot_block|does_not_wait|nothing_waits|stays_quick|stays_bounded|blocked_for|budget|deadline|goes_to_the_background|flood/)'
    cargo test -p edom-core --lib -- --ignored --nocapture filtering_fifty_thousand_file_names_is_quick
    cargo test -p edom-terminal --test all -- --ignored --nocapture memory_of_a_full_scrollback

# Compile the Lisp runtime. Stale compiled/ files make it fail at load, so do this after edits.
build-lisp:
    raco make lisp/runtime/main.rkt lisp/init/main.rkt lisp/examples/main.rkt lisp/init/remote-control.rkt
    # Loaded with dynamic-require, so not compiled by the line above: each start would
    # compile them from source (performance round 2).
    raco make lisp/elisp-lite/package.rkt lisp/elisp-lite/analyze.rkt lisp/elisp-lite/out-of-scope.rkt lisp/elisp-lite/unsupported.rkt

test-lisp: build-lisp
    raco test --make lisp bench/lisp

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings

# Download dash.el and s.el into third_party/ (GPL, not committed).
fetch-elisp:
    scripts/fetch-elisp.sh

# Record checksums of the fetched Elisp files.
pin-elisp: 
    rm -f scripts/elisp.sha256
    scripts/fetch-elisp.sh
    cd third_party && find . -name '*.el' | sort | xargs shasum -a 256 > ../scripts/elisp.sha256

# End-to-end tests of web pages in the real window (WKWebView), and of one edom per user
# (decision 0036). The window is made but never shown, the app never activates and has no
# Dock icon, and each shell is watched to stay so (WV-0058). Fixtures load from 127.0.0.1.
# Not part of `check`.
test-web:
    cargo test -p edom-shell --test all -- --ignored --test-threads=1 --skip real_key --skip real_fullscreen --skip measurements web:: instance::

# The one web test that posts real key presses. It shows the window and takes the keyboard
# for about a second.
test-web-keys:
    cargo test -p edom-shell --test all -- --ignored --test-threads=1 web::real_key

# The one web test that fills the screen with a page, and comes back: about ten seconds.
test-web-fullscreen:
    cargo test -p edom-shell --test all -- --ignored --test-threads=1 web::real_fullscreen

# Key latency while pages load and what the mirror costs, printed (release build).
measure-web:
    cargo test --release -p edom-shell --test all -- --ignored --nocapture web::measurements

# Who gets a key when a WKWebView is in a winit window (takes the keyboard for a second).
web-key-experiment:
    cargo run -p edom-webview --example keys

# A web view and nothing else, to compare the trackpad against edom on the same page.
web-bare url="https://en.wikipedia.org/wiki/WebKit":
    cargo run --release -p edom-webview --example bare -- {{url}}

# A web view in a plain AppKit window, with no winit: the baseline below web-bare (WV-0022).
# `just web-plain --subview <url>` puts it in a layer-backed view, as winit's window does.
web-plain *args="https://en.wikipedia.org/wiki/WebKit":
    cargo run --release -p edom-webview --example plain -- {{args}}

# Run edom and record what its threads do while the trackpad is used. Open a page, wait for
# "sampling now" in the terminal (15 seconds in), then swipe and pinch for ten seconds, and
# quit. Leaves trace-stalls.txt and trace-sample.txt here.
trace-gestures: build-lisp
    cargo build --release -p edom-shell
    (sleep 15; echo "sampling now: use the trackpad for 10 seconds"; sample edom-shell 10 1 -file trace-sample.txt > /dev/null 2>&1; echo "sampling done: quit when you like") &
    EDOM_TRACE_STALLS=8 ./target/release/edom-shell 2> trace-stalls.txt

# The distribution (decisions 0182, 0199): a crate naming edom-shell and the packages, from
# which `app` and `app-dist` build. EDOM_DIST names one; else ~/edom-packages/dist when it is
# there (the owner's, beside his checkout); else distribution/ here, which `fetch-dist`
# clones from https://github.com/edom-editor/dist and `app` clones when it is not there.
# EDOM_DIST=none builds the core alone.
dist := env_var_or_default("EDOM_DIST", if path_exists(home_directory() / "edom-packages/dist/Cargo.toml") == "true" { home_directory() / "edom-packages/dist" } else { justfile_directory() / "distribution" })

# Clone the distribution into distribution/ (gitignored), or update the clone.
fetch-dist:
    scripts/dist.sh "{{dist}}" fetch

# Build target/edom.app: the release build as an application bundle stamped with this
# system's SDK (scripts/make-app.sh says why). Run it with `open target/edom.app`. The app is
# the distribution's (`{{dist}}`, the core and its packages, cloned first when it is the
# default distribution/ and not there), built with this checkout's crates
# (scripts/dist.sh), else the core alone with remote-control (edom-shell).
app: build-lisp
    #!/usr/bin/env bash
    set -euo pipefail
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}"
    if [ ! -e "{{dist}}" ] && [ "{{dist}}" = "{{justfile_directory()}}/distribution" ]; then
        scripts/dist.sh "{{dist}}" fetch
    fi
    if [ -f "{{dist}}/Cargo.toml" ]; then
        scripts/dist.sh "{{dist}}" cargo build --release --bin edom
        export EDOM_APP_BINARY="$CARGO_TARGET_DIR/release/edom"
    else
        echo "app: no distribution at {{dist}}: the core alone, with remote-control" >&2
        cargo build --release -p edom-shell
    fi
    # The clients make-app.sh puts beside it: a build of the distribution has only its `edom`.
    cargo build --release -p edom-shell --bin edom-edit --bin edom-ctl
    cargo build --release -p edom-terminal --bin edom-ptyd --bin edom-askpass
    scripts/make-app.sh

# Build the app as it is handed to someone else: as `app`, in target/dist/edom.app (its own
# target directory, so that `app`'s builds are not redone), with no directory of this
# machine in its binaries: the home directory and the checkout are remapped
# (`--remap-path-prefix`), and the debug information, whose object-file paths the linker
# writes as they are, is left out (symbol names stay, for backtraces). `strings` on the
# binaries finds no `/Users/` (SEC-0176). From the distribution when it is there, as `app`.
app-dist: build-lisp
    #!/usr/bin/env bash
    set -euo pipefail
    root="{{justfile_directory()}}"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}/dist"
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~ --remap-path-prefix=$root=."
    export CARGO_PROFILE_RELEASE_DEBUG=0
    export CARGO_PROFILE_RELEASE_STRIP=debuginfo
    if [ ! -e "{{dist}}" ] && [ "{{dist}}" = "$root/distribution" ]; then
        scripts/dist.sh "{{dist}}" fetch
    fi
    if [ -f "{{dist}}/Cargo.toml" ]; then
        scripts/dist.sh "{{dist}}" cargo build --release --bin edom
        export EDOM_APP_BINARY="$CARGO_TARGET_DIR/release/edom"
    else
        cargo build --release -p edom-shell
    fi
    # The clients make-app.sh puts beside it: a build of the distribution has only its `edom`.
    cargo build --release -p edom-shell --bin edom-edit --bin edom-ctl
    cargo build --release -p edom-terminal --bin edom-ptyd --bin edom-askpass
    scripts/make-app.sh
    app="$CARGO_TARGET_DIR/edom.app"
    if strings -a "$app"/Contents/MacOS/* | grep -F -e "$HOME" -e "$root" \
        || grep -rlF -e "$HOME" -e "$root" "$app/Contents/Resources"; then
        echo "app-dist: what is above names a directory of this machine" >&2
        exit 1
    fi

# Every package repository's tests (~/edom-packages/edom-*) and the distribution's against
# this working checkout (decision 0182, design §8.4): an API change is seen breaking its
# users before it lands.
test-packages *args:
    scripts/test-packages.sh {{args}}

# Run after a dependency changes (CI checks the file is current); make-app.sh bundles it.
# Write THIRD-PARTY-LICENSES from Cargo.lock and libghostty-vt's tarballs.
licenses:
    scripts/third-party-licenses.sh

# nixpkgs' cargo-deny, fetched when run: not a dependency of the build.
# Check the dependencies' licences, sources and advisories against deny.toml.
deny:
    nix shell --inputs-from . nixpkgs#cargo-deny -c cargo deny check

# Check target/edom.app: hardened runtime, no entitlement, no library from the nix store,
# no usage description (P-19). make-app.sh runs it too.
check-app:
    scripts/check-app.sh

# The windowed web tests against the signed bundle's binary, hardened runtime and all (P-19).
test-web-app: app
    EDOM_WEB_SHELL="${CARGO_TARGET_DIR:-target}/edom.app/Contents/MacOS/edom-shell" cargo test -p edom-shell --test all -- --ignored --test-threads=1 --skip real_key --skip real_fullscreen --skip measurements web::

# Build target/edom.app, target/Plain.app and target/Bare.app, all stamped and signed the
# same way, to compare the trackpad in each on one page (WV-0022). Pass a URL with
# `open target/Plain.app --args <url>`.
apps: app
    cargo build --release -p edom-webview --example plain --example bare
    scripts/make-example-apps.sh

run: build-lisp
    cargo build --release -p edom-shell --bin edom-edit --bin edom-ctl
    cargo run --release -p edom-shell

bench: build-lisp
    cargo run --release -p edom-bench

# The headless measurements in one go, release builds, numbers on stdout
# (docs/performance.md): everyday cases, startup, scrolling, wrapping, the terminal grid and
# the keystroke bench with Lisp. Opens no window. Needs third_party/ for the Lisp cases.
bench-all: build-lisp
    cargo build --release -p petra --examples -p edom-bench
    # The everyday cases run on the owner's app, with its packages (decision 0182).
    if [ -f "{{dist}}/Cargo.toml" ]; then CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-{{justfile_directory()}}/target}" scripts/dist.sh "{{dist}}" cargo run --release --example perf_bench; else echo "bench-all: no distribution at {{dist}}: perf_bench is its example" >&2; fi
    cargo run --release -p petra --example startup_bench
    cargo run --release -p petra --example startup_bench
    cargo run --release -p petra --example startup_bench -- --no-lisp
    cargo run --release -p petra --example scroll_bench -- 1
    cargo run --release -p petra --example wrap_bench -- 50000
    cargo run --release -p petra --example terminal_bench
    cargo run --release -p edom-bench -- --keys 1000 --warmup 100 --require-lisp

# Startup to the first frame in the window, idle CPU and session restore (release). Opens a
# window four times with Lisp and four without, without taking the keyboard.
measure-startup: build-lisp
    cargo test --release -p edom-shell --test all -- --ignored --nocapture --test-threads=1 startup::

# Film the demo (decision 0204, spec/shell/film.md): the distribution's app runs each
# script of demo/shots/ with its window invisible and films itself: target/demo/NAME.mp4 and
# NAME.gif. Nothing of yours is shown: each shot has a temporary HOME with the demo's own
# configuration (`--config DIR` adds the keys, looks and commands of another) and a clone of
# edom's public history. ffmpeg from PATH or `nix run nixpkgs#ffmpeg`. Arguments go to
# scripts/demo.py (`just demo --shots git,help --keep-frames`), whose `--app` films an app
# that is built already (docs/images/README.md).
demo *args: build-lisp
    #!/usr/bin/env bash
    set -euo pipefail
    root="{{justfile_directory()}}"
    # Built as `app-dist` builds (its target directory, shared with it): no directory of
    # this machine in the binary, so help's source locations name none (`~/...`, `./...`).
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}/dist"
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~ --remap-path-prefix=$root=."
    export CARGO_PROFILE_RELEASE_DEBUG=0
    export CARGO_PROFILE_RELEASE_STRIP=debuginfo
    if [ ! -e "{{dist}}" ] && [ "{{dist}}" = "$root/distribution" ]; then
        scripts/dist.sh "{{dist}}" fetch
    fi
    if [ -f "{{dist}}/Cargo.toml" ]; then
        scripts/dist.sh "{{dist}}" cargo build --release --bin edom
        binary="$CARGO_TARGET_DIR/release/edom"
    else
        echo "demo: no distribution at {{dist}}: the core alone (no magit, no marginalia)" >&2
        cargo build --release -p edom-shell
        binary="$CARGO_TARGET_DIR/release/edom-shell"
    fi
    cargo build --release -p edom-webview --example invisible
    python3 scripts/demo.py --binary "$binary" --watch "$CARGO_TARGET_DIR/release/examples/invisible" {{args}}

# Drive the engine with no window and write a frame per key into DIR as BMP files.
frames dir *args:
    cargo run --release -p petra --example headless_frames -- {{dir}} {{args}}
