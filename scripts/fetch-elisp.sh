#!/usr/bin/env bash
# Download the third-party Elisp libraries used as elisp-lite targets into third_party/.
# They are GPL-licensed and deliberately not committed: edom is 0BSD and ships no GPL code.
# Versions are pinned by tag and verified by SHA-256 so test pass rates are reproducible.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dest="$root/third_party"

# name  repo  tag  files...
fetch() {
  local name="$1" repo="$2" tag="$3"
  shift 3
  for file in "$@"; do
    local out="$dest/$name/$file"
    mkdir -p "$(dirname "$out")"
    if [[ ! -s "$out" ]]; then
      echo "fetching $name $tag $file" >&2
      curl --fail --silent --show-error --location \
        "https://raw.githubusercontent.com/$repo/$tag/$file" --output "$out.tmp"
      mv "$out.tmp" "$out"
    fi
  done
  echo "$tag" > "$dest/$name/VERSION"
}

fetch s magnars/s.el 1.13.0 s.el dev/examples.el dev/examples-to-tests.el
fetch dash magnars/dash.el 2.19.1 dash.el dev/examples.el dev/dash-defs.el
# Tier 1 targets (docs/design/decisions/elisp-lite.md C-14): a file library, a hash-table library and two
# command-style packages, each with its own ERT suite.
fetch f rejeep/f.el v0.21.0 f.el test/test-helper.el test/f-destructive-test.el \
  test/f-io-test.el test/f-misc-test.el test/f-paths-test.el test/f-predicates-test.el \
  test/f-stats-test.el
fetch ht Wilfred/ht.el 2.3 ht.el test/ht-test.el
fetch string-inflection akicho8/string-inflection v1.0.16 string-inflection.el \
  test/string-inflection-test.el
fetch move-text emacsfodder/move-text 2.0.10 move-text.el move-text-tests.el

# The coverage corpus (decision 0105): widely used libraries with their own ERT suites, the
# suites GNU Emacs 30.1 ships for the documented libraries elisp-lite provides itself (seq,
# map, pcase, subr-x, cl-lib, gv: these test elisp-lite, nothing of Emacs's is loaded), and
# bigger packages that are only loaded, to see how far they get.
fetch compat emacs-compat/compat 30.1.0.0 compat.el compat-macs.el compat-tests.el
fetch ts alphapapa/ts.el 0.3 ts.el test/test.el
fetch xr mattiase/xr fc4d6b5ddae9eb2c8adc2b117e6f33f3a09a4e96 xr.el xr-test.el
fetch yaml zkry/yaml.el v1.2.4 yaml.el yaml-tests.el
fetch cond-let tarsius/cond-let v1.1.5 cond-let.el cond-let-tests.el
fetch llama tarsius/llama v1.0.6 llama.el llama-tests.el
fetch emacs emacs-mirror/emacs emacs-30.1 \
  $(for t in seq map pcase subr-x cl-lib cl-seq cl-extra gv; do
      echo "test/lisp/emacs-lisp/$t-tests.el"
    done)
# The gate suites of C-22: GNU Emacs 30.1's own tests of the documented primitives and
# libraries (buffers, editing, text properties, markers, search, syntax, fns, data,
# keymaps, the minibuffer, case conversion, subr, simple, minibuffer, files, thingatpt,
# EIEIO, cl-generic). They test elisp-lite; nothing of Emacs's is loaded.
fetch emacs emacs-mirror/emacs emacs-30.1 \
  $(for t in buffer editfns textprop marker search syntax fns data keymap minibuf casefiddle; do
      echo "test/src/$t-tests.el"
    done) \
  $(for t in subr simple minibuffer files thingatpt; do echo "test/lisp/$t-tests.el"; done) \
  test/lisp/emacs-lisp/cl-generic-tests.el \
  test/lisp/emacs-lisp/eieio-tests/eieio-tests.el \
  test/lisp/emacs-lisp/eieio-tests/eieio-test-methodinvoke.el
# Packages staged for C-22 (only loaded, for now): A, then B.
fetch markdown-mode jrblevin/markdown-mode v2.8 markdown-mode.el
fetch rainbow-delimiters Fanael/rainbow-delimiters 2.1.5 rainbow-delimiters.el
fetch hl-todo tarsius/hl-todo v3.9.5 hl-todo.el
fetch which-key justbur/emacs-which-key v3.6.0 which-key.el
fetch marginalia minad/marginalia 2.13 marginalia.el
fetch embark oantolin/embark 1.2 embark.el
fetch cape minad/cape 2.10 cape.el
fetch yasnippet joaotavora/yasnippet 0.14.0 yasnippet.el
fetch smartparens Fuco1/smartparens 1.11.0 smartparens.el
fetch avy abo-abo/avy 0.5.0 avy.el
fetch expand-region magnars/expand-region.el 1.0.0 expand-region.el expand-region-core.el \
  expand-region-custom.el er-basic-expansions.el
fetch orderless oantolin/orderless 1.8 orderless.el
fetch consult minad/consult 3.10 consult.el
fetch transient magit/transient v0.13.9 lisp/transient.el
fetch magit-section magit/magit v4.7.2 lisp/magit-section.el
# Step 13 of the package model (decision 0192): the upstream packages edom-wgrep and
# edom-envrc stand in for, with their own suites (marginalia, above, has none).
fetch wgrep mhayashi1120/Emacs-wgrep 3.0.0 wgrep.el wgrep-test.el
fetch envrc purcell/envrc 0.16 envrc.el envrc-tests.el

sums="$root/scripts/elisp.sha256"
if [[ -f "$sums" ]]; then
  (cd "$dest" && shasum -a 256 --check --quiet "$sums")
else
  echo "warning: $sums missing; run 'just pin-elisp' to record checksums" >&2
fi
echo "third-party Elisp is in $dest" >&2
