{
  description = "edom: an Emacs successor where every buffer, page and app UI is one tree";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      # edom is a macOS app for Apple Silicon: the shell, the web view and the app bundle
      # need macOS, so no other system is offered.
      systems = [ "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: {
        # The terminal-state library `terminal/` links (docs/design/decisions/terminal.md).
        libghostty-vt = pkgs.callPackage ./nix/libghostty-vt.nix { };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          # Where `terminal/build.rs` finds `lib/libghostty-vt.a`.
          LIBGHOSTTY_VT_DIR = "${self.packages.${pkgs.stdenv.hostPlatform.system}.libghostty-vt}";
          packages = [
            pkgs.cargo
            pkgs.rustc
            pkgs.clippy
            pkgs.rustfmt
            pkgs.rust-analyzer
            pkgs.racket
            pkgs.curl
            pkgs.just
            # The pickers' project search runs rg, and so do tests; make-app.sh puts it on
            # the bundle's PATH.
            pkgs.ripgrep
            # Stylo's build script runs Python; so does scripts/third-party-licenses.sh.
            pkgs.python3
            # The tests that drive the real jj and direnv (the vc and envrc packages), so
            # that CI runs them instead of skipping (`just test-tools`, decision 0153).
            pkgs.jujutsu
            pkgs.direnv
            # The test runner of `just test` and CI: a process per test, groups that bound
            # Racket, the GPU and ptys (.config/nextest.toml).
            pkgs.cargo-nextest
          ];
          RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          shellHook = ''
            # Make lisp/ a collection root so `#lang elisp-lite` and `#lang control` resolve.
            root="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
            export PLTCOLLECTS="$root/lisp:''${PLTCOLLECTS:-}"
            export EDOM_ROOT="$root"
          '';
        };
      });

      # `nix run` in a checkout: build target/edom.app with `just app` inside the dev shell.
      # The app is not built by nix itself: the build needs the checkout (the bundle carries
      # its compiled Lisp, and the dev shell's racket and rg are on its PATH), so a store
      # derivation would only wrap this. The app is a local build (scripts/make-app.sh).
      # It is not started: `open target/edom.app` does that.
      apps = forAllSystems (pkgs: {
        default = {
          type = "app";
          meta.description = "Build target/edom.app from this checkout (just app in the dev shell)";
          program = "${pkgs.writeShellScript "edom-build-app" ''
            set -euo pipefail
            root="$(${pkgs.git}/bin/git rev-parse --show-toplevel 2>/dev/null || true)"
            if [ -z "$root" ] || [ ! -f "$root/scripts/make-app.sh" ]; then
              echo "run this in a checkout of edom: nix run (from the checkout's directory)" >&2
              exit 1
            fi
            cd "$root"
            nix develop "$root" -c just app
            echo
            echo "built ''${CARGO_TARGET_DIR:-$root/target}/edom.app; start it with:"
            echo "  open ''${CARGO_TARGET_DIR:-$root/target}/edom.app"
          ''}";
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt);
    };
}
