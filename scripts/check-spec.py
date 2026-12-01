#!/usr/bin/env python3
"""Check the specification's rules against the tests that check them.

The specification (`docs/spec/AREA/FILE.md`, see `docs/spec/README.md`) numbers its rules
(`- **R7.**`, `**R10a.**`, `- **P2**`, ...) and ends each file with a Conformance section that
cites, for each rule, the tests that check it. A test says which rules it checks with a
comment on or just above it:

    // spec: core/text#R1, core/text#R2         (Rust: above #[test], or above fn)
    ; spec: lisp/control-language#R4             (Racket: above (test-case "..." ...))

Several ids may share a comment, separated by spaces or commas; an id without a file
(`R3`, `#R3`) takes the file of the one before it.

Errors (exit 1):
  - a Conformance citation whose test does not exist (or whose file does not);
  - a `spec:` comment naming a spec file or a rule that does not exist;
  - a rule id defined twice in one file.

Warnings (exit 0, or 1 with --strict):
  - a rule with neither a test citation nor a mention among the untested rules;
  - a test that a Conformance section cites for a rule but that has no `spec:` comment
    for that rule;
  - a `spec:` comment whose rule's Conformance section does not cite that test;
  - a `spec:` comment that is not on a test, or that names a withdrawn rule;
  - a Conformance row naming a rule the file does not define.

Then a summary per area: rules, rules with a tagged test, rules cited only by untagged
tests, and rules no test is cited for.

How citations are read. A Conformance table row is `| RULES | TESTS |`. In TESTS, a code
span `path::test_name` (Rust; module segments such as `tests::` may come between) or
`path::"test-case string"` (rackunit) is a citation; `::name` reuses the row's last path;
a bare `name` or `"string"` is a test in the row's last path; `path::{a, b}` cites several.
The prose before the table may name abbreviations (`` `C` is `lisp/.../control-test.rkt` ``,
`` `packages/vc/tests/vc.rs` (V) ``, `` `text::` means the unit tests in `...` ``, "Tests are
in `...` unless a path is given"), which then stand for their paths. A bare snake_case name
with no path is looked up among all tests; one that is no test but a word of the sources is
taken to name an item, not a test. The rules that prose lines of the section mention (and
rows with no test) count as listed untested.

Run it from anywhere in the checkout: `python3 scripts/check-spec.py [--strict] [-q]`.
A package repository (decision 0182) runs edom's copy on its own spec files, sources and
tests: `python3 EDOM/scripts/check-spec.py --root . --refs EDOM`, where `--refs` names the
edom checkout whose rules the package's `spec:` comments may also name and whose tests its
Conformance sections may cite. Standard library
only.
"""

import argparse
import bisect
import os
import re
import sys
from collections import defaultdict

SOURCE_DIRS = (
    "core",
    "engine",
    "shell",
    "lisp-host",
    "protocol",
    "terminal",
    "syntax",
    "webview",
    "style",
    "packages",
    "tests",
    "bench",
    "lisp",
    "tools",
)
SKIP_DIRS = {"compiled", "target", ".git", "node_modules", "third_party"}

# --- the specification -------------------------------------------------------------------

RULE_DEF = re.compile(r"^\s*(?:[-*]\s+)?\*\*([A-Z]\d+[a-z]?)\.?\*\*")
# The ids that are rules (D ids are divergences: defined, but not rules a test checks).
RULE_KINDS = ("R", "P")
RANGE = re.compile(
    r"\b([RP])(\d+)([a-z]?)\s*(?:–|—|-|\bto\b|\bthrough\b)\s*\1?(\d+)([a-z]?)\b"
)
RULE_REF = re.compile(r"\b([RP]\d+[a-z]?)\b")
SECTION = re.compile(r"^##\s+(?:\d+\.\s*)?(.*?)\s*$")


def rule_sort_key(rid):
    m = re.match(r"([A-Z])(\d+)([a-z]?)", rid)
    return (m.group(1), int(m.group(2)), m.group(3))


class Spec:
    def __init__(self, key, path):
        self.key = key  # "core/text"
        self.path = path  # repository-relative
        self.rules = {}  # id -> line
        self.withdrawn = set()
        self.duplicates = []  # (id, line, first line)
        self.conf_line = None
        self.aliases = {}
        self.default = None  # default test path, Rust
        self.racket_default = None
        self.rows = []  # Row
        self.listed = set()  # rules mentioned as untested
        self.prose_cites = []  # citations outside the table (existence only)

    @property
    def area(self):
        return self.key.split("/")[0]

    def rule_ids(self):
        return sorted(
            (r for r in self.rules if r[0] in RULE_KINDS and r not in self.withdrawn),
            key=rule_sort_key,
        )


class Row:
    def __init__(self, line, rules, text):
        self.line = line
        self.rules = rules
        self.text = text
        self.cites = []


class Cite:
    """One citation: KIND is "rs" or "rkt"; FILE is resolved or None; NAME is a fn name or
    a test-case string; STRONG when the path was written, so a miss is an error."""

    def __init__(self, kind, file, name, line, strong, raw):
        self.kind = kind
        self.file = file
        self.name = name
        self.line = line
        self.strong = strong
        self.raw = raw
        self.tests = []  # resolved Test objects
        self.skip = False  # a bare word that names no test but an item


def expand_rules(text, defined=None):
    """The rule ids TEXT names, ranges (`R20 to R22`, `R1–R3`) expanded."""
    out = []
    spans = []
    for m in RANGE.finditer(text):
        kind, lo, hi = m.group(1), int(m.group(2)), int(m.group(4))
        if hi < lo or hi - lo > 200:
            continue
        spans.append((m.start(), m.end()))
        for n in range(lo, hi + 1):
            out.append(f"{kind}{n}")
            if defined:
                out.extend(
                    sorted(
                        r
                        for r in defined
                        if re.fullmatch(rf"{kind}{n}[a-z]", r)
                        and (n != hi or (m.group(5) and r <= f"{kind}{n}{m.group(5)}"))
                    )
                )
        if m.group(3):
            out.append(f"{kind}{lo}{m.group(3)}")
        if m.group(5):
            out.append(f"{kind}{hi}{m.group(5)}")
    for m in RULE_REF.finditer(text):
        if any(a <= m.start() < b for a, b in spans):
            continue
        out.append(m.group(1))
    seen = []
    for r in out:
        if r not in seen:
            seen.append(r)
    return seen


def split_row(line):
    """Cells of a Markdown table row, `|` inside backticks kept."""
    cells, cur, tick = [], [], False
    s = line.strip()
    if s.startswith("|"):
        s = s[1:]
    if s.endswith("|"):
        s = s[:-1]
    for ch in s:
        if ch == "`":
            tick = not tick
        if ch == "|" and not tick:
            cells.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    cells.append("".join(cur))
    return [c.strip() for c in cells]


ALIAS_PATTERNS = (
    re.compile(r"`([^`]+)`\s+is\s+`([^`]+)`"),
    re.compile(r"`([^`]+)`\s+(?:means the (?:unit )?tests in|those in)\s+`([^`]+)`"),
    re.compile(r"`([^`]+)`\s+tests are in\s+`([^`]+)`"),
)
ALIAS_AFTER = re.compile(r"`([^`]+)`\s*\(([A-Z][A-Za-z]{0,3})\)")
WRITTEN_AS = re.compile(r"tests in\s+`([^`]+)`\s+are written as\s+`([\w:]+?)::")
DEFAULT = re.compile(r"[Tt]ests are in\s+`([^`]+)`(?:\s+\(module[^)]*\))?(?:\s+unless a path is given|\s*\.)")
RACKET_DEFAULT = re.compile(r"`([^`]+\.rkt)`\s+cases by their title")


def parse_spec(root, key, path):
    spec = Spec(key, path)
    with open(os.path.join(root, path), encoding="utf-8") as f:
        lines = f.read().split("\n")
    section = None
    fence = False
    prose = []
    for i, line in enumerate(lines, 1):
        if line.lstrip().startswith("```"):
            fence = not fence
            continue
        if fence:
            continue
        m = SECTION.match(line)
        if m:
            section = m.group(1).lower()
            if section.startswith("conformance"):
                spec.conf_line = i
            continue
        m = RULE_DEF.match(line)
        if m and not (section or "").startswith(("conformance", "divergences")):
            rid = m.group(1)
            if rid in spec.rules:
                spec.duplicates.append((rid, i, spec.rules[rid]))
            else:
                spec.rules[rid] = i
            rest = line[m.end() :].lstrip(" *_.")
            if rest.lower().startswith("withdrawn"):
                spec.withdrawn.add(rid)
            continue
        if (section or "").startswith("conformance"):
            if line.lstrip().startswith("|"):
                cells = split_row(line)
                if len(cells) < 2 or set(cells[0]) <= set("-: ") or cells[0].lower() == "rule":
                    continue
                spec.rows.append(Row(i, expand_rules(cells[0], spec.rules), " | ".join(cells[1:])))
            else:
                prose.append((i, line))
    # Abbreviations come from the prose before the table and after it.
    last_dir = None
    paragraphs, cur = [], []
    for _, line in prose:
        if line.strip():
            cur.append(line.strip())
        elif cur:
            paragraphs.append(" ".join(cur))
            cur = []
    if cur:
        paragraphs.append(" ".join(cur))
    for line in paragraphs:
        for pat in ALIAS_PATTERNS:
            for m in pat.finditer(line):
                k, v = m.group(1), m.group(2)
                if looks_like_path(v.split("::")[0]):
                    spec.aliases[k.rstrip(":").rstrip("/")] = v
        for m in WRITTEN_AS.finditer(line):
            spec.aliases[m.group(2)] = m.group(1)
        for m in ALIAS_AFTER.finditer(line):
            v = m.group(1)
            if not looks_like_path(v):
                continue
            if "/" not in v and last_dir:
                v = last_dir + v
            spec.aliases[m.group(2)] = v
            last_dir = v if v.endswith("/") else os.path.dirname(v) + "/"
        m = DEFAULT.search(line)
        if m and looks_like_path(m.group(1)):
            spec.default = m.group(1)
        m = RACKET_DEFAULT.search(line)
        if m:
            spec.racket_default = m.group(1)
    spec.prose = prose
    return spec


def looks_like_path(s):
    return bool(re.search(r"\.(rs|rkt)$", s)) or (s.endswith("/") and "/" in s.rstrip("/")) or (
        "/" in s and re.fullmatch(r"[\w./-]+", s) is not None and not s.startswith("spec/")
    )


# --- the sources -------------------------------------------------------------------------


class Test:
    def __init__(self, kind, file, name, line, insert_line, indent):
        self.kind = kind
        self.file = file
        self.name = name
        self.line = line
        self.insert_line = insert_line  # 1-based line a new spec: comment goes above
        self.indent = indent
        self.tags = []  # (spec key, rule id, line)
        self.pattern = None  # for a test-case named by format: what its names match


class Tag:
    def __init__(self, file, line, text, comment):
        self.file = file
        self.line = line
        self.text = text
        self.comment = comment  # Rust // or Racket ;


SPEC_RS = re.compile(r"//+\s*spec:\s*(.*?)\s*$")
SPEC_RKT = re.compile(r";+\s*spec:\s*(.*?)\s*$")
TEST_ATTR = re.compile(r"^\s*#\[(?:[\w:]*::)?test\b")
ATTR = re.compile(r"^\s*#!?\[")
FN = re.compile(r"^\s*(?:pub(?:\([\w ]+\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+(\w+)")
TEST_CASE = re.compile(r'\(test-case\s+(\(format\s+)?"((?:[^"\\]|\\.)*)"')


class Sources:
    def __init__(self):
        self.tests = []
        self.by_file = defaultdict(list)
        self.rs_by_name = defaultdict(list)
        self.rkt_by_name = defaultdict(list)
        self.patterned = []  # test-cases named by format
        self.files = set()
        self.words = set()
        self.orphans = []  # (file, line, tag text)

    def add(self, t):
        self.tests.append(t)
        self.by_file[t.file].append(t)
        (self.rs_by_name if t.kind == "rs" else self.rkt_by_name)[t.name].append(t)
        if t.kind == "rkt" and t.raw != t.name:
            # Cited as written in the source too: `"\\N{U+X} is read"`.
            self.rkt_by_name[t.raw].append(t)
        if t.pattern is not None:
            self.patterned.append(t)


def parse_tags(text, file, line, out_errors, specs):
    """The (spec key, rule) pairs of a `spec:` comment's text."""
    pairs = []
    last = None
    for tok in re.split(r"[\s,;]+", text):
        tok = tok.strip().rstrip(".")
        if not tok:
            continue
        m = re.fullmatch(r"(?:docs/)?(?:spec/)?([\w./-]+?)(?:\.md)?#([A-Z]\d+[a-z]?)", tok)
        if m:
            last = m.group(1)
            pairs.append((last, m.group(2)))
            continue
        m = re.fullmatch(r"#?([A-Z]\d+[a-z]?)", tok)
        if m and last:
            pairs.append((last, m.group(1)))
            continue
        out_errors.append((file, line, f"spec: comment has an unreadable id `{tok}`"))
    return pairs


def scan_rust(rel, text, src, errors, specs):
    lines = text.split("\n")
    pending = []  # Tags
    block_start = None  # first attribute line of the current block
    is_test = False
    i = 0
    last_test = None
    while i < len(lines):
        line = lines[i]
        n = i + 1
        stripped = line.strip()
        m = SPEC_RS.search(line)
        if m and (stripped.startswith("//") or ATTR.match(line) or FN.match(line)):
            tag = Tag(rel, n, m.group(1), "//")
        else:
            tag = None
        if stripped.startswith("//"):
            if tag:
                # Just after a test's opening line: on the test.
                if last_test is not None and not pending and block_start is None:
                    last_test.tags.extend(
                        (k, r, n) for k, r in parse_tags(tag.text, rel, n, errors, specs)
                    )
                else:
                    pending.append(tag)
            i += 1
            continue
        if ATTR.match(line):
            if block_start is None:
                block_start = n
            if TEST_ATTR.match(line):
                is_test = True
            if tag:
                pending.append(tag)
            last_test = None
            i += 1
            continue
        fm = FN.match(line)
        if fm and is_test:
            indent = re.match(r"\s*", lines[block_start - 1]).group(0)
            t = Test("rs", rel, fm.group(1), n, block_start, indent)
            if tag:
                pending.append(tag)
            for p in pending:
                t.tags.extend((k, r, p.line) for k, r in parse_tags(p.text, rel, p.line, errors, specs))
            src.add(t)
            last_test = t if stripped.endswith("{") else None
            pending, block_start, is_test = [], None, False
            i += 1
            continue
        if stripped == "" and not pending and block_start is None:
            last_test = None
            i += 1
            continue
        for p in pending:
            src.orphans.append((rel, p.line, p.text))
            parse_tags(p.text, rel, p.line, errors, specs)
        if tag:
            src.orphans.append((rel, n, tag.text))
        pending, block_start, is_test, last_test = [], None, False, None
        i += 1


def scan_racket(rel, text, src, errors, specs):
    lines = text.split("\n")
    starts = [0]
    for line in lines:
        starts.append(starts[-1] + len(line) + 1)
    cases = {}
    for m in TEST_CASE.finditer(text):
        n = bisect.bisect_right(starts, m.start())
        name = m.group(2).replace('\\"', '"').replace("\\\\", "\\")
        indent = re.match(r"\s*", lines[n - 1]).group(0)
        t = Test("rkt", rel, name, n, n, indent)
        t.raw = m.group(2)
        if m.group(1):
            # `(test-case (format "~a ..." x) ...)`: any text stands for a directive.
            t.pattern = re.compile(
                ".+".join(re.escape(p) for p in re.split(r"~[a-zA-Z]", name)) + r"\Z", re.S
            )
        cases.setdefault(n, []).append(t)
        src.add(t)
    pending = []
    for i, line in enumerate(lines):
        n = i + 1
        m = SPEC_RKT.search(line)
        stripped = line.strip()
        if n in cases:
            if m:
                pending.append((n, m.group(1)))
            for p_line, p_text in pending:
                for t in cases[n]:
                    t.tags.extend((k, r, p_line) for k, r in parse_tags(p_text, rel, p_line, errors, specs))
            pending = []
            continue
        if m and stripped.startswith(";"):
            pending.append((n, m.group(1)))
            continue
        if stripped.startswith(";") and pending:
            continue
        for p_line, p_text in pending:
            src.orphans.append((rel, p_line, p_text))
            parse_tags(p_text, rel, p_line, errors, specs)
        pending = []
        if m:
            src.orphans.append((rel, n, m.group(1)))
            parse_tags(m.group(1), rel, n, errors, specs)


WORD = re.compile(r"\b[a-z_][a-z0-9_]*\b")


def scan_sources(root, dirs, errors, specs, src=None):
    src = Sources() if src is None else src
    for d in dirs:
        top = os.path.join(root, d)
        if not os.path.isdir(top):
            continue
        for dirpath, dirnames, filenames in os.walk(top):
            dirnames[:] = sorted(x for x in dirnames if x not in SKIP_DIRS)
            for fn in sorted(filenames):
                if not fn.endswith((".rs", ".rkt")):
                    continue
                full = os.path.join(dirpath, fn)
                rel = os.path.relpath(full, root).replace(os.sep, "/")
                src.files.add(rel)
                try:
                    with open(full, encoding="utf-8") as f:
                        text = f.read()
                except (UnicodeDecodeError, OSError):
                    continue
                if fn.endswith(".rs"):
                    scan_rust(rel, text, src, errors, specs)
                    src.words.update(WORD.findall(text))
                else:
                    scan_racket(rel, text, src, errors, specs)
    return src


# --- citations -----------------------------------------------------------------------------

TOKEN = re.compile(r'`[^`]*`|"(?:[^"\\]|\\.)*"|[()]|[A-Za-z][\w./-]*[\w]|[A-Za-z]|.', re.S)
IDENT = re.compile(r"[a-z_][a-z0-9_]*")
# A name with `*` or `...` in it stands for every test it matches: `*_looks_as_vello_draws_it`.
GLOB = re.compile(r"(?=.*(?:\*|\.\.\.))[a-z0-9_*.]+")


def glob_rx(name):
    parts = re.split(r"\*|\.\.\.", name)
    return re.compile(".*".join(re.escape(p) for p in parts) + r"\Z")


class Resolver:
    def __init__(self, root, src):
        self.root = root
        self.src = src
        self.dirs = set()
        for f in src.files:
            d = os.path.dirname(f)
            while d:
                self.dirs.add(d + "/")
                d = os.path.dirname(d)

    def exists(self, p):
        return p in self.src.files or p in self.dirs or os.path.exists(os.path.join(self.root, p))

    def resolve_path(self, spec, head, ctx):
        """A repository-relative file or directory (ending /) for HEAD, or None."""
        head = head.strip()
        first, _, rest = head.partition("/")
        if head in spec.aliases:
            head = spec.aliases[head].split("::")[0]
        elif rest and (first in spec.aliases or first + "/" in spec.aliases):
            base = spec.aliases.get(first) or spec.aliases.get(first + "/")
            head = base.split("::")[0].rstrip("/") + "/" + rest
        if self.exists(head):
            return self.norm(head)
        bases = []
        if ctx:
            bases.append(ctx if ctx.endswith("/") else os.path.dirname(ctx) + "/")
        for v in spec.aliases.values():
            v = v.split("::")[0]
            bases.append(v if v.endswith("/") else os.path.dirname(v) + "/")
        for b in bases:
            cand = os.path.normpath(b + head).replace(os.sep, "/")
            if self.exists(cand):
                return self.norm(cand)
        matches = [f for f in self.src.files if f.endswith("/" + head)]
        if len(matches) == 1:
            return matches[0]
        return None

    def norm(self, p):
        if p in self.dirs or (os.path.isdir(os.path.join(self.root, p)) and not p.endswith("/")):
            return p.rstrip("/") + "/"
        return p

    def in_place(self, place, tests):
        if place is None:
            return tests
        if place.endswith("/"):
            return [t for t in tests if t.file.startswith(place)]
        return [t for t in tests if t.file == place]


def parse_cell(spec, text, line, resolver, errors, state):
    """The citations in TEXT. STATE carries, from row to row of one file, the last rackunit
    citation and the previous row's citations, which `same` stands for."""
    cites = []
    ctx = spec.default
    depth = 0
    listing = []  # per open parenthesis: whether it lists test-cases of a .rkt path
    prev = None  # previous significant token kind
    first = True

    def rkt_ctx():
        return ctx is not None and ctx.endswith(".rkt")

    for m in TOKEN.finditer(text):
        tok = m.group(0)
        if tok.isspace():
            continue
        was_first, first = first, False
        if tok == "(":
            listing.append(prev in ("path", "alias", "test-case") and rkt_ctx())
            depth += 1
            prev = None
            continue
        if tok == ")":
            depth = max(0, depth - 1)
            if listing:
                listing.pop()
            prev = None
            continue
        notes = depth > 0 and not (listing and listing[-1])
        if tok.startswith("`"):
            s = tok[1:-1].strip()
            if notes and s.startswith('"'):
                prev = None
                continue
            got, new_ctx = parse_span(spec, s, ctx, line, resolver, errors)
            cites.extend(got)
            if new_ctx and depth == 0:
                ctx = new_ctx
            prev = "path" if new_ctx and not got else ("cite" if got else None)
            continue
        if tok.startswith('"'):
            if not notes and rkt_ctx():
                cites.append(Cite("rkt", ctx, tok[1:-1].replace('\\"', '"'), line, True, tok))
                prev = "cite"
            continue
        if depth == 0 and (tok in spec.aliases or tok.split("/")[0] in spec.aliases):
            place = resolver.resolve_path(spec, tok, ctx)
            if place is None and "/" in tok:
                place = resolver.resolve_path(spec, tok + ".rkt", ctx)
            if place is None:
                errors.append((spec.path, line, f"no file `{tok}`"))
            ctx = place or ctx
            prev = "alias"
            continue
        if depth == 0 and "/" in tok:
            # A path written without backticks or its suffix: `init/tests/remote-control-test`.
            place = resolver.resolve_path(spec, tok, ctx) or resolver.resolve_path(spec, tok + ".rkt", ctx)
            if place:
                ctx = place
                prev = "path"
                continue
        if tok == "test-case":
            prev = "test-case" if prev in ("path", "alias") else prev
            continue
        if tok == "same" and depth == 0:
            if prev == "alias" and state.get("last_rkt") is not None:
                c = state["last_rkt"]
                cites.append(Cite("rkt", c.file, c.name, line, True, "same"))
                prev = "cite"
                continue
            if was_first and state.get("prev_row"):
                for c in state["prev_row"]:
                    d = Cite(c.kind, c.file, c.name, line, c.strong, "same")
                    cites.append(d)
                    ctx = c.file or ctx
                prev = "cite"
                continue
        if tok in (",", ";") and prev == "cite":
            continue
        if re.fullmatch(r"and|or", tok) and prev == "cite":
            continue
        prev = None
    for c in cites:
        if c.kind == "rkt":
            state["last_rkt"] = c
    state["prev_row"] = cites
    return cites


def parse_span(spec, s, ctx, line, resolver, errors):
    """Citations in one code span, and the path it names (for context)."""
    # `path::{a, b, c}`
    m = re.fullmatch(r"(.*?)::\{([^}]*)\}", s)
    if m:
        place = resolver.resolve_path(spec, m.group(1), ctx) if m.group(1) else ctx
        return [
            Cite("rs", place, n.strip().split("::")[-1], line, True, s)
            for n in m.group(2).split(",")
            if n.strip()
        ], place
    if s.startswith('"') and s.endswith('"') and len(s) > 1:
        place = ctx if ctx and (ctx.endswith(".rkt") or ctx.endswith("/")) else spec.racket_default
        return [Cite("rkt", place, s[1:-1].replace('\\"', '"'), line, place is not None, s)], None
    if "::" in s:
        head, rest = None, None
        for k in sorted(spec.aliases, key=len, reverse=True):
            if s.startswith(k + "::"):
                head, rest = k, s[len(k) + 2 :]
                break
        if head is None:
            head, _, rest = s.partition("::")
            if head and not looks_like_path(head) and head.split("/")[0] not in spec.aliases:
                return [], None
        place = resolver.resolve_path(spec, head, ctx) if head else ctx
        if head and place is None:
            errors.append((spec.path, line, f"no file `{head}` (in `{s}`)"))
            return [], None
        if rest.startswith('"'):
            return [Cite("rkt", place, rest.strip('"').replace('\\"', '"'), line, True, s)], place
        name = rest.split("::")[-1].strip()
        if not name or name in ("tests", "name", "test_name") or name.endswith("_tests"):
            return [], place
        if not (IDENT.fullmatch(name) or GLOB.fullmatch(name)):
            return [], place
        return [Cite("rs", place, name, line, True, s)], place
    if looks_like_path(s):
        return [], resolver.resolve_path(spec, s, ctx)
    if s in spec.aliases:
        return [], resolver.resolve_path(spec, s, ctx)
    if IDENT.fullmatch(s) and "_" in s.strip("_"):
        return [Cite("rs", ctx, s, line, False, s)], None
    if GLOB.fullmatch(s) and "_" in s:
        return [Cite("rs", ctx, s, line, True, s)], None
    return [], None


def rkt_matches(name, src):
    """The test-cases NAME cites: `...` in NAME stands for any text, and so does a format
    directive in the name of a test-case made by format."""
    exact = src.rkt_by_name.get(name, [])
    if exact:
        return exact
    out = []
    if "..." in name or "…" in name:
        parts = re.split(r"\s*(?:\.\.\.|…)\s*", name)
        rx = re.compile(r"\s*.*?\s*".join(re.escape(p) for p in parts) + r"\Z", re.S)
        out = [t for t in src.tests if t.kind == "rkt" and rx.match(t.name)]
    if not out:
        out = [t for t in src.patterned if t.pattern.match(name)]
    return out


def resolve(c, resolver, src):
    if c.kind == "rs" and GLOB.fullmatch(c.name):
        rx = glob_rx(c.name)
        found = [t for t in resolver.in_place(c.file, src.tests) if t.kind == "rs" and rx.match(t.name)]
        if found:
            c.tests = found
            return None
        return f"no test matches `{c.name}` in {c.file or 'the sources'}"
    if c.kind == "rs":
        found = resolver.in_place(c.file, src.rs_by_name.get(c.name, []))
        if found:
            c.tests = found
            return None
        anywhere = src.rs_by_name.get(c.name, [])
        if not c.strong:
            if anywhere:
                c.tests = anywhere
                return None
            if c.name in src.words:
                c.skip = True
                return None
            return f"no test `{c.name}` (cited bare)"
        where = f" (there is one in {', '.join(sorted({t.file for t in anywhere}))})" if anywhere else ""
        return f"no test `{c.name}` in {c.file or 'the sources'}{where}"
    anywhere = rkt_matches(c.name, src)
    found = resolver.in_place(c.file, anywhere)
    if found:
        c.tests = found
        return None
    if not c.strong and anywhere:
        c.tests = anywhere
        return None
    where = f" (there is one in {', '.join(sorted({t.file for t in anywhere}))})" if anywhere else ""
    return f'no test-case "{c.name}" in {c.file or "the sources"}{where}'


# --- the check -----------------------------------------------------------------------------


def load_specs(root):
    specs = {}
    base = os.path.join(root, "docs", "spec")
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames.sort()
        for fn in sorted(filenames):
            if not fn.endswith(".md") or (fn == "README.md" and dirpath == base):
                continue
            full = os.path.join(dirpath, fn)
            key = os.path.relpath(full, base)[:-3].replace(os.sep, "/")
            specs[key] = parse_spec(root, key, os.path.relpath(full, root).replace(os.sep, "/"))
    return specs


class Report:
    def __init__(self):
        self.errors = []  # (file, line, message)
        self.warnings = defaultdict(list)  # kind -> [(file, line, message)]


# A package repository (decision 0182): its crate's sources and tests.
PACKAGE_DIRS = ("src", "tests", "examples")


def check(root, dirs=None, refs=None):
    """Read the specs and the sources and compare them. Returns (specs, sources, report).

    `refs` is another checkout (edom's, for a package repository) whose specs the sources'
    `spec:` comments may name: they are read to resolve those names, not checked."""
    rep = Report()
    if dirs is None:
        dirs = SOURCE_DIRS if os.path.isdir(os.path.join(root, "core")) else PACKAGE_DIRS
    specs = load_specs(root)
    foreign = {k: v for k, v in (load_specs(refs) if refs else {}).items() if k not in specs}
    for spec in specs.values():
        for rid, n, first in spec.duplicates:
            rep.errors.append((spec.path, n, f"rule {rid} is defined twice (first at line {first})"))
    tag_errors = []
    src = scan_sources(root, dirs, tag_errors, {**foreign, **specs})
    if refs:
        # The other checkout's tests may be cited too (a package's rule checked by a test of
        # the core); their own `spec:` comments are theirs to check.
        theirs = scan_sources(refs, SOURCE_DIRS, [], {**foreign, **specs})
        own_files = set(src.files)
        for t in theirs.tests:
            if t.file not in own_files:
                t.tags = [tag for tag in t.tags if tag[0] in specs]
                src.add(t)
        src.files |= theirs.files
        src.words |= theirs.words
    rep.errors.extend(tag_errors)
    resolver = Resolver(root, src)

    # Citations, rule by rule.
    cited = defaultdict(lambda: defaultdict(list))  # spec key -> rule -> [Test]
    cite_pairs = []  # (spec, rule, Cite)
    for spec in specs.values():
        state = {}
        for row in spec.rows:
            row.cites = parse_cell(spec, row.text, row.line, resolver, rep.errors, state)
            for c in row.cites:
                err = resolve(c, resolver, src)
                if err:
                    rep.errors.append((spec.path, c.line, err))
        for row in spec.rows:
            live = [c for c in row.cites if c.tests]
            if not live:
                m = re.match(r"\s*as\s+([RP]\d+[a-z]?)\b", row.text)
                if m:
                    for other in spec.rows:
                        if m.group(1) in other.rules:
                            live.extend(c for c in other.cites if c.tests)
            if not live:
                spec.listed.update(row.rules)
            for rid in row.rules:
                for c in live:
                    cited[spec.key][rid].extend(c.tests)
                    cite_pairs.append((spec, rid, c))
            for rid in row.rules:
                if rid not in spec.rules:
                    rep.warnings["undefined"].append(
                        (spec.path, row.line, f"Conformance names {rid}, which the file does not define")
                    )
        for n, line in spec.prose:
            spec.listed.update(expand_rules(line, spec.rules))
            for c in parse_cell(spec, line, n, resolver, rep.errors, {}):
                if c.kind == "rkt" and not c.strong:
                    continue
                err = resolve(c, resolver, src)
                if err:
                    rep.errors.append((spec.path, n, err))

    # The spec: comments.
    for t in src.tests:
        for key, rid, n in t.tags:
            spec = specs.get(key)
            if spec is None and key in foreign:
                # A rule of the other checkout's: it must exist; its Conformance is theirs.
                if rid not in foreign[key].rules:
                    rep.errors.append((t.file, n, f"spec: names {key}#{rid}, which {refs}/{foreign[key].path} does not define"))
                continue
            if spec is None and key.startswith("packages/"):
                # A package's rule, kept in the package's own repository (decision 0182),
                # whose check-spec run sees this test through `--refs`.
                rep.warnings["elsewhere"].append((t.file, n, f"spec: names {key}#{rid}, a package's spec kept in its own repository"))
            elif spec is None:
                rep.errors.append((t.file, n, f"spec: names `{key}`, which is no file of docs/spec"))
            elif rid not in spec.rules:
                rep.errors.append((t.file, n, f"spec: names {key}#{rid}, which {spec.path} does not define"))
            elif rid in spec.withdrawn:
                rep.warnings["withdrawn"].append((t.file, n, f"spec: names {key}#{rid}, which is withdrawn"))
            elif t not in cited[key].get(rid, []):
                rep.warnings["uncited-tag"].append(
                    (t.file, n, f"{t.name if t.kind == 'rs' else repr(t.name)} is tagged {key}#{rid}, "
                     f"but {spec.path}'s Conformance does not cite it for {rid}")
                )
    for f, n, text in src.orphans:
        rep.warnings["orphan"].append((f, n, f"spec: comment not on a test: {text}"))
        for key, rid in parse_tags(text, f, n, [], {**foreign, **specs}):
            if key in foreign or (key not in specs and key.startswith("packages/")):
                continue
            spec = specs.get(key)
            if spec is None:
                rep.errors.append((f, n, f"spec: names `{key}`, which is no file of docs/spec"))
            elif rid not in spec.rules:
                rep.errors.append((f, n, f"spec: names {key}#{rid}, which {spec.path} does not define"))

    # Cited tests without the tag.
    seen = set()
    for spec, rid, c in cite_pairs:
        tagged = [t for t in c.tests if (spec.key, rid) in {(k, r) for k, r, _ in t.tags}]
        if tagged:
            continue
        for t in c.tests:
            k = (spec.key, rid, t.file, t.name)
            if k in seen:
                continue
            seen.add(k)
            label = t.name if t.kind == "rs" else f'"{t.name}"'
            rep.warnings["untagged"].append(
                (t.file, t.line, f"{label} is cited for {spec.key}#{rid} but has no spec: comment for it")
            )

    # Rules no test is cited for and no untested list names.
    for spec in specs.values():
        for rid in spec.rule_ids():
            if not cited[spec.key].get(rid) and rid not in spec.listed:
                rep.warnings["unaccounted"].append(
                    (spec.path, spec.rules[rid], f"{rid} has no test cited and is not listed as untested")
                )
    rep.cited = cited
    rep.cite_pairs = cite_pairs
    return specs, src, rep


def summary(specs, rep):
    areas = defaultdict(lambda: [0, 0, 0, 0])
    tagged_rules = set()
    for spec in specs.values():
        for rid in spec.rule_ids():
            tests = rep.cited[spec.key].get(rid, [])
            row = areas[spec.area]
            row[0] += 1
            if any((spec.key, rid) in {(k, r) for k, r, _ in t.tags} for t in tests):
                row[1] += 1
            elif tests:
                row[2] += 1
            else:
                row[3] += 1
    return areas


WARNING_TITLES = {
    "unaccounted": "rules with no test cited and not listed as untested",
    "untagged": "cited tests without a spec: comment for the rule",
    "uncited-tag": "spec: comments the rule's Conformance does not cite",
    "orphan": "spec: comments not on a test",
    "withdrawn": "spec: comments naming a withdrawn rule",
    "undefined": "Conformance rows naming undefined rules",
    "elsewhere": "spec: comments naming a package's spec kept in its own repository",
}


def main(argv=None):
    here = os.path.dirname(os.path.abspath(__file__))
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--root", default=os.path.dirname(here), help="the checkout (default: this one)")
    ap.add_argument("--strict", action="store_true", help="fail on warnings too")
    ap.add_argument("-q", "--quiet", action="store_true", help="count warnings, do not list them")
    ap.add_argument(
        "--refs",
        help="another checkout whose specs `spec:` comments may name (edom's, for a package "
        "repository's own spec files)",
    )
    args = ap.parse_args(argv)

    specs, src, rep = check(args.root, refs=args.refs)
    for f, n, msg in sorted(set(rep.errors)):
        print(f"error: {f}:{n}: {msg}")
    nwarn = 0
    for kind, title in WARNING_TITLES.items():
        items = sorted(set(rep.warnings.get(kind, [])))
        nwarn += len(items)
        if not items:
            continue
        if args.quiet:
            print(f"warning: {len(items)} {title}")
        else:
            for f, n, msg in items:
                print(f"warning: {f}:{n}: {msg}")
    areas = summary(specs, rep)
    print()
    print(f"{'area':<18}{'rules':>7}{'tagged':>8}{'untagged':>10}{'untested':>10}")
    tot = [0, 0, 0, 0]
    for area in sorted(areas):
        r = areas[area]
        tot = [a + b for a, b in zip(tot, r)]
        print(f"{area:<18}{r[0]:>7}{r[1]:>8}{r[2]:>10}{r[3]:>10}")
    print(f"{'total':<18}{tot[0]:>7}{tot[1]:>8}{tot[2]:>10}{tot[3]:>10}")
    print("(tagged: a cited test carries its spec: comment; untagged: cited, but no cited test is")
    print(" tagged; untested: no test cited)")
    nerr = len(set(rep.errors))
    print(f"\n{nerr} errors, {nwarn} warnings, {len(src.tests)} tests read")
    if nerr or (args.strict and nwarn):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
