"""Dependency weight per option, from cargo metadata and cargo --timings reports.

usage, from the repository root:
  cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin \
      --manifest-path experiments/style-spike/Cargo.toml > spike.json
  cargo metadata --format-version 1 --filter-platform aarch64-apple-darwin > workspace.json
  python3 experiments/style-spike/weights.py spike.json workspace.json \
      $CARGO_TARGET_DIR/cargo-timings/cargo-timing-*.html

Each timing report covers only the units that build compiled, so pass the reports of the
builds that compiled the dependencies (the figures in the write-up are from the first debug
build, its completion, and the first release build).
"""
import json, re, sys, collections

spike = json.load(open(sys.argv[1]))
work = json.load(open(sys.argv[2]))
timing_files = sys.argv[3:]

def graph(meta):
    pk = {p["id"]: p for p in meta["packages"]}
    deps = {}
    for n in meta["resolve"]["nodes"]:
        deps[n["id"]] = [d["pkg"] for d in n["deps"]
                         if any(k["kind"] in (None, "build") for k in d["dep_kinds"])]
    return pk, deps

def closure(deps, roots):
    seen = set()
    stack = list(roots)
    while stack:
        x = stack.pop()
        if x in seen:
            continue
        seen.add(x)
        stack.extend(deps.get(x, []))
    return seen

spk, sdeps = graph(spike)
wpk, wdeps = graph(work)

def ids(pk, names):
    out = []
    for name in names:
        found = [i for i, p in pk.items() if p["name"] == name]
        assert found, name
        out.extend(found)
    return out

shell_roots = ids(wpk, ["edom-shell"])
work_all = closure(wdeps, [i for i, p in wpk.items() if p["source"] is None])
work_names = {wpk[i]["name"] for i in work_all}
work_nv = {(wpk[i]["name"], wpk[i]["version"]) for i in work_all}
print(f"workspace today: {len(work_all)} packages in the build graph (normal + build deps, this platform)")

options = {
    "3 taffy only": ["taffy"],
    "3 taffy + html5ever (to parse HTML)": ["taffy", "html5ever", "markup5ever_rcdom"],
    "1 stylo + stylo_taffy + taffy": ["stylo", "stylo_taffy", "taffy", "selectors", "cssparser",
                                      "stylo_dom", "stylo_traits", "stylo_atoms", "stylo_static_prefs"],
    "1 the same + html5ever": ["stylo", "stylo_taffy", "taffy", "html5ever", "markup5ever_rcdom"],
    "2 blitz-dom + blitz-paint (no HTML parser)": ["blitz-dom", "blitz-paint", "anyrender", "anyrender_vello"],
    "2 blitz-dom + blitz-html + blitz-paint": ["blitz-dom", "blitz-html", "blitz-paint", "anyrender", "anyrender_vello"],
    "everything the spike links": ["style-spike"],
}

# timings: seconds per package name+version, per report
def load_timings(path):
    s = open(path).read()
    m = re.search(r"const UNIT_DATA = (\[.*?\]);\n", s, re.S)
    units = json.loads(m.group(1))
    per = collections.defaultdict(float)
    for u in units:
        per[(u["name"], u["version"])] += u["duration"]
    total = re.search(r"Total time:</td><td>([^<]*)<", s)
    return per, (total.group(1) if total else "?"), len(units)

reports = []
for f in timing_files:
    per, total, n = load_timings(f)
    reports.append((f.split("-")[-2] if "-" in f else f, per, total, n))
    print(f"timing report {f.split('/')[-1]}: {n} units, total {total}, sum of unit times {sum(per.values()):.0f} s")

for label, roots in options.items():
    cl = closure(sdeps, ids(spk, roots))
    names = {(spk[i]["name"], spk[i]["version"]) for i in cl}
    new_names = {n for n, v in names if n not in work_names}
    new_versions = {(n, v) for n, v in names if (n, v) not in work_nv}
    dup = sorted({n for n, v in new_versions if n in work_names})
    line = f"{label:<46} closure {len(cl):>3}  new crate names {len(new_names):>3}  new (name,version) {len(new_versions):>3}"
    for tag, per, total, n in reports:
        secs = sum(per.get(nv, 0.0) for nv in new_versions)
        line += f"  | cpu-s of new units {secs:6.0f}"
    print(line)
    if label.startswith("2 blitz-dom + blitz-html") or label.startswith("3 taffy only") or label.startswith("1 stylo"):
        print("     second versions of crates the workspace already has:", ", ".join(dup))

# top units
for tag, per, total, n in reports:
    top = sorted(per.items(), key=lambda kv: -kv[1])[:14]
    print("top units:", ", ".join(f"{k[0]} {v:.0f}s" for k, v in top))

lic = collections.Counter()
cl = closure(sdeps, ids(spk, ["style-spike"]))
for i in cl:
    p = spk[i]
    if (p["name"], p["version"]) not in work_nv:
        lic[p.get("license") or "?"] += 1
print("licences of new packages:", dict(lic))
print("MPL packages:", sorted(spk[i]["name"] for i in cl if "MPL" in (spk[i].get("license") or "")))
print("other notable:", sorted((spk[i]["name"], spk[i].get("license")) for i in cl
      if not any(k in (spk[i].get("license") or "") for k in ("MIT", "Apache", "MPL", "Unicode", "BSD", "Zlib", "ISC", "CC0", "Unlicense"))))
