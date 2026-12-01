#!/usr/bin/env python3
"""Check that the repository's links to its own files resolve.

It reads every file git tracks (plus untracked files not ignored, so new pages count)
and checks three kinds of reference:

1. Markdown links, `[text](target)`, in `.md` files: the target, without its `#anchor`,
   must exist relative to the file. Web links and bare anchors are not checked.
2. Paths under `docs/` named anywhere (prose, code comments, strings): `docs/x/y.md`
   must exist relative to the repository's root.
3. In `.md` files, a path in backticks that ends in `.md` and contains a `/`
   (`../reference/protocol.md`, `decisions/evil.md`): it must exist relative to the file
   or to the root.

Files that are never published are not read: `scripts/private/`, and the files that
`scripts/private/check-links-skip.txt` lists (one path per line), if it exists.

Run it from anywhere in the checkout: `python3 scripts/check-links.py`. It prints each
reference that does not resolve as `FILE:LINE: TARGET` and exits 1 if there was one.
Standard library only.
"""

import os
import re
import subprocess
import sys

ROOT = subprocess.run(
    ["git", "rev-parse", "--show-toplevel"],
    capture_output=True,
    text=True,
    check=True,
    cwd=os.path.dirname(os.path.abspath(__file__)),
).stdout.strip()

# What is read: text files of these kinds.
SUFFIXES = (".md", ".rs", ".rkt", ".toml", ".sh", ".nix", ".el", ".js", ".swift", ".txt")
NAMES = ("justfile",)

# Not links: made-up paths in tests of the file pickers, and paths in other projects'
# repositories that the decision records cite (helia's, neomacs's).
IGNORED = {
    "docs/domain.md",
    "docs/readme.md",
    "docs/manual/cli.md",
    "crates/helia-daemon/README.md",
    "docs/ARCHITECTURE.md",
    "docs/elisp-core-analysis.md",
    "docs/ongoing-tasks.md",
}

# Files that are not published and are not checked: those a private list names.
try:
    with open(os.path.join(ROOT, "scripts", "private", "check-links-skip.txt")) as f:
        SKIPPED = {line.strip() for line in f if line.strip() and not line.startswith("#")}
except FileNotFoundError:
    SKIPPED = set()

MARKDOWN_LINK =re.compile(r"\]\(([^)\s]+)\)")
DOCS_PATH = re.compile(r"(?<![\w./-])(docs/[\w./-]*\w\.md)")
BACKTICK_MD = re.compile(r"`([\w./-]+/[\w.-]+\.md)(?:#[\w-]+)?`")


def files():
    out = subprocess.run(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard"],
        capture_output=True,
        text=True,
        check=True,
        cwd=ROOT,
    ).stdout
    for name in out.splitlines():
        base = os.path.basename(name)
        if name in SKIPPED or name.startswith("scripts/private/"):
            continue
        if name.endswith(SUFFIXES) or base in NAMES:
            path = os.path.join(ROOT, name)
            if os.path.isfile(path):
                yield name


def exists(base, target):
    return os.path.exists(os.path.normpath(os.path.join(base, target)))


def main():
    bad = []
    for name in files():
        try:
            with open(os.path.join(ROOT, name), encoding="utf-8") as f:
                lines = f.read().splitlines()
        except UnicodeDecodeError:
            continue
        here = os.path.dirname(os.path.join(ROOT, name))
        is_md = name.endswith(".md")
        fenced = False
        for number, line in enumerate(lines, 1):
            if is_md and line.lstrip().startswith("```"):
                fenced = not fenced
            if is_md and not fenced:
                for target in MARKDOWN_LINK.findall(line):
                    if re.match(r"^[a-z]+:", target) or target.startswith("#"):
                        continue
                    path = target.split("#", 1)[0]
                    if path and not exists(here, path):
                        bad.append(f"{name}:{number}: {target}")
            for target in DOCS_PATH.findall(line):
                if target not in IGNORED and not exists(ROOT, target):
                    bad.append(f"{name}:{number}: {target}")
            if is_md:
                for target in BACKTICK_MD.findall(line):
                    if target.startswith("docs/"):
                        continue  # checked above
                    if target in IGNORED:
                        continue
                    if not exists(here, target) and not exists(ROOT, target):
                        bad.append(f"{name}:{number}: {target}")
    for line in bad:
        print(line)
    if bad:
        print(f"{len(bad)} references do not resolve", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
