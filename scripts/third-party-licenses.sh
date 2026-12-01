#!/usr/bin/env bash
# Write THIRD-PARTY-LICENSES: what the binaries of edom.app (edom-shell, edom-edit, edom-ctl,
# edom-ptyd) contain that is not edom's, with the licence texts those parts ship.
#
#   scripts/third-party-licenses.sh [OUT]        (default: THIRD-PARTY-LICENSES at the root)
#   scripts/third-party-licenses.sh --check      (fail if the committed file is out of date)
#
# Run inside the dev shell (`nix develop -c ...`): it needs cargo, python3 and nix. The Rust
# crates come from `cargo metadata` (Cargo.lock, aarch64-apple-darwin, normal and build
# dependencies of edom-shell and edom-terminal, no dev-dependencies); their texts are the
# LICENSE*, LICENCE*, COPYING*, COPYRIGHT* and NOTICE* files in each crate's source.
# libghostty-vt and the Zig packages linked into it come from the tarballs nix/libghostty-vt.nix
# fetches. Identical texts are written once, with the crates that ship them. No new
# dependency: cargo, python3 and nix are already in the dev shell.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
check=0
out="$root/THIRD-PARTY-LICENSES"
case "${1:-}" in
    --check) check=1 ;;
    "") ;;
    *) out="$1" ;;
esac

work="$(mktemp -d "${TMPDIR:-/tmp}/edom-licenses.XXXXXX")"
trap 'rm -rf "$work"' EXIT

cargo metadata --format-version 1 --locked --filter-platform aarch64-apple-darwin \
    --manifest-path "$root/Cargo.toml" > "$work/metadata.json"

# libghostty-vt's release tarball and the tarball of the Zig packages it builds with.
ghostty="$work/ghostty"
mkdir -p "$ghostty"
src="$(nix build --no-link --print-out-paths "$root#libghostty-vt.src")"
deps="$(nix build --no-link --print-out-paths "$root#libghostty-vt.zigDeps")"
tar -xzf "$src" -C "$ghostty"
tar -xzf "$deps" -C "$ghostty"
version="$(nix eval --raw "$root#libghostty-vt.version")"

python3 - "$work/metadata.json" "$ghostty" "$version" "$root/licenses" > "$work/out" <<'EOF'
import json, os, re, sys, hashlib

metadata_path, ghostty, ghostty_version, licenses_dir = sys.argv[1:5]
meta = json.load(open(metadata_path))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
members = set(meta["workspace_members"])

# The crates whose binaries edom.app ships: edom-shell (edom-shell, edom-edit, edom-ctl)
# and edom-terminal (edom-ptyd).
roots = [pid for pid in members if packages[pid]["name"] in ("edom-shell", "edom-terminal")]
seen, todo = set(), list(roots)
while todo:
    pid = todo.pop()
    if pid in seen:
        continue
    seen.add(pid)
    for dep in nodes[pid]["deps"]:
        kinds = {k["kind"] for k in dep["dep_kinds"]}
        if kinds & {None, "build"}:
            todo.append(dep["pkg"])
crates = sorted(
    (packages[pid] for pid in seen if pid not in members),
    key=lambda p: (p["name"], p["version"]),
)

LICENCE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|COPYRIGHT|NOTICE|UNLICENSE)", re.I)

def licence_files(directory):
    found = []
    for name in sorted(os.listdir(directory)):
        path = os.path.join(directory, name)
        if os.path.isfile(path) and LICENCE_FILE.match(name):
            found.append(path)
        elif os.path.isdir(path) and re.match(r"^licen[cs]es?$", name, re.I):
            found += [os.path.join(path, f) for f in sorted(os.listdir(path))
                      if os.path.isfile(os.path.join(path, f))]
    return found

texts = {}   # hash -> [text, [who]]
order = []

def add_text(path, who):
    try:
        text = open(path, encoding="utf-8", errors="replace").read().strip("\n")
    except OSError:
        return
    key = hashlib.sha256(" ".join(text.split()).encode()).hexdigest()
    if key not in texts:
        texts[key] = [text, []]
        order.append(key)
    if who not in texts[key][1]:
        texts[key][1].append(who)

by_licence = {}
missing = []
for p in crates:
    who = f'{p["name"]} {p["version"]}'
    licence = p.get("license") or ("see its licence file" if p.get("license_file") else "unknown")
    by_licence.setdefault(licence, []).append(who)
    directory = os.path.dirname(p["manifest_path"])
    files = licence_files(directory)
    if p.get("license_file"):
        extra = os.path.join(directory, p["license_file"])
        if os.path.isfile(extra) and extra not in files:
            files.append(extra)
    if not files:
        missing.append((who, licence, p.get("repository") or p.get("homepage") or ""))
    for f in files:
        add_text(f, who)

# libghostty-vt, and what is linked into libghostty-vt.a or used to build it.
gsrc = os.path.join(ghostty, f"libghostty-vt-{ghostty_version}")
gdeps = os.path.join(ghostty, f"libghostty-vt-{ghostty_version}-deps")
def dep_dir(prefix_or_marker):
    for d in sorted(os.listdir(gdeps)):
        full = os.path.join(gdeps, d)
        if d.startswith(prefix_or_marker) or os.path.exists(os.path.join(full, prefix_or_marker)):
            return full
    return None
ghostty_parts = [
    (f"libghostty-vt {ghostty_version} (Ghostty, https://ghostty.org)", "MIT", gsrc,
     "terminal state; linked into edom-shell"),
    ("simdutf (vendored in Ghostty's pkg/simdutf)", "MIT OR Apache-2.0",
     os.path.join(gsrc, "pkg", "simdutf", "vendor"), "linked into libghostty-vt"),
    ("Highway (Google)", "Apache-2.0 OR BSD-3-Clause", dep_dir("hwy"), "linked into libghostty-vt"),
    ("Wuffs (Google, release/c mirror)", "Apache-2.0 OR MIT", dep_dir("release"),
     "linked into libghostty-vt"),
    ("uucode (Jacob Sandlund)", "MIT; Unicode data under Unicode-3.0", dep_dir("uucode"),
     "Unicode tables, linked into libghostty-vt"),
    ("translate-c (Zig contributors)", "MIT", dep_dir("translate_c"), "build tool only"),
    ("Aro (Veikka Tuominen)", "MIT; Unicode data under Unicode-3.0", dep_dir("aro"),
     "build tool only (C front end of translate-c)"),
]

print("Third-party software in edom")
print("============================")
print()
print("Generated by scripts/third-party-licenses.sh from Cargo.lock and nix/libghostty-vt.nix;")
print("do not edit. edom itself is under the BSD Zero Clause License (LICENSE). NOTICE has the")
print("credits that are not licence texts (the brand artwork's font, Stylo's source).")
print()
print("The binaries of edom.app (edom-shell, edom-edit, edom-ctl, edom-ptyd) contain the")
print("following software. Where a part is offered under a choice of licences (\"A OR B\"),")
print("edom uses it under any one of them; every text the part ships is reproduced below.")
print()
print("1. libghostty-vt and the Zig packages it is built with")
print("-------------------------------------------------------")
print()
for name, licence, directory, role in ghostty_parts:
    print(f"- {name}: {licence} ({role})")
    if directory and os.path.isdir(directory):
        for f in licence_files(directory):
            add_text(f, name.split(" (")[0])
print()
print(f"2. Rust crates ({len(crates)}), by licence")
print("-" * len(f"2. Rust crates ({len(crates)}), by licence"))
for licence in sorted(by_licence, key=lambda l: (-len(by_licence[l]), l)):
    names = by_licence[licence]
    print()
    print(f"{licence} ({len(names)}):")
    line = " "
    for n in names:
        if len(line) + len(n) + 2 > 92:
            print(line.rstrip())
            line = " "
        line += " " + n + ","
    print(line.rstrip(","))
if missing:
    print()
    print("These crates ship no licence file in their published source. Each is under the")
    print("licence named, whose standard text is among those below; its copyright holders are")
    print("named in its repository:")
    for who, licence, where in missing:
        print(f"  {who}: {licence}" + (f", {where}" if where else ""))
print()
print("3. Licence texts")
print("----------------")
for key in order:
    text, who = texts[key]
    print()
    print("=" * 92)
    print("Shipped by: " + ", ".join(who))
    print("=" * 92)
    print()
    print(text)
print()
print("4. Colour palettes")
print("------------------")
print()
print("The built-in themes dracula and challenger-deep (core/src/theme/builtin/) carry these")
print("themes' published colour palettes, changed only where edom's contrast rules need it:")
for name, site, file in [
    ("Dracula", "https://draculatheme.com", "dracula-theme.txt"),
    ("Challenger Deep", "https://challenger-deep-theme.github.io", "challenger-deep-theme.txt"),
]:
    print()
    print("=" * 92)
    print(f"{name} ({site})")
    print("=" * 92)
    print()
    print(open(f"{licenses_dir}/{file}", encoding="utf-8").read().rstrip("\n"))
EOF

if [ "$check" = 1 ]; then
    if ! cmp -s "$work/out" "$out"; then
        echo "THIRD-PARTY-LICENSES is out of date: run scripts/third-party-licenses.sh" >&2
        exit 1
    fi
    echo "THIRD-PARTY-LICENSES is up to date"
else
    cp "$work/out" "$out"
    echo "wrote $out ($(wc -c < "$out" | tr -d ' ') bytes)"
fi
