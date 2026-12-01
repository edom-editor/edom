# Contributing

Thank you for looking. edom is early and built around one person's use, so before a large
change, open an issue to talk it over: the design may be about to move under it
([ROADMAP.md](ROADMAP.md)).

## Building

You need macOS on Apple Silicon and Nix with flakes. Everything else comes from the flake.

```sh
nix develop          # or `direnv allow`
just fetch-elisp     # dash.el, s.el and the test corpus into third_party/ (not committed)
just run             # build and run edom from the checkout
just app             # target/edom.app, signed
```

## Testing

Tests are the definition of done. Before you call a change finished:

```sh
just quick           # unit tests, the protocol, the Racket reader and evaluator: < 1 min
just check           # cargo fmt --check, clippy -D warnings, just test
python3 scripts/check-links.py   # every link and docs/ path resolves
```

The tests come in tiers (decision 0153):

| Recipe | What | Required |
|---|---|---|
| `just quick` | unit tests, the protocol, Racket's reader and evaluator; no Racket process, pty, GPU or network | while you work |
| `just test` | every hermetic test (Racket, ptys, the GPU when there is one), with [cargo-nextest](.config/nextest.toml), then `raco test` | yes, and in CI |
| `just test-tools` | the same with `EDOM_REQUIRE`: a test that needs a tool (jj, direnv, agda, lake, helia, rust-analyzer, ...) or a GPU fails instead of skipping | before a release |
| `just test-timing` | timing checks made to fail (`EDOM_TIMING=1`) and the measurements, printed | advisory |

- No test asserts how fast something was except through `timing_assert!`
  (`tests/support`), which only prints unless `EDOM_TIMING=1`. Wait for an event (a
  waker, `edom_test_support::wait_until`) or move an injected clock on; never sleep for a
  fixed time and hope.
- A test that needs what a machine may lack skips through `edom_test_support::skip` or
  `tool`: it says `SKIPPED` on stderr, `EDOM_REQUIRE=<kinds>` (or `all`) turns it into a
  failure, and `just test` ends with how many skipped in each binary.
- Each crate's integration tests are one test binary, `tests/all.rs` with a module per
  file (`autotests = false`): add a file and its `mod` line there. Run one file's tests
  with `cargo test -p edom-core --test all -- pickers::`.
- Paths into the checkout come from `edom_test_support::manifest_dir!()` and
  `repo_root!()`, which stop a binary built in another worktree (one sharing the target
  directory) from reading that worktree's files.
- `just check` opens no window and runs in CI. The tests of web pages in a real window
  (`just test-web`) are not part of it; they make a window that is never shown.
- CI (`.github/workflows/ci.yml`, decision 0201) runs on macOS in the dev shell, with its
  Nix store and the compiled dependencies cached. Each package repository's CI runs its
  `just check` against edom's main, and edom's `packages` workflow runs them all after a
  push to main passes.
- The headless end-to-end tests are in `tests/integration/`; they drive keys through the
  core and the real Racket runtime.
- The guides' examples are tests: every `racket`, `elisp` and `rust` block in
  `docs/guide/` must be part of a fixture (`tests/integration/fixtures/guide/`,
  `packages/api/tests/guide/`), and every table headed `Key | Where | Command` is checked
  against a fresh edom (`core/tests/guide_keys.rs`). Change a guide and its fixture together.
- Stale compiled Racket files make the runtime fail at load. `just build-lisp` recompiles;
  when in doubt, `find lisp bench -type d -name compiled -prune -exec rm -rf {} +`.
- A test that checks a rule of the specification (`docs/spec/`, rules `R1`, `R2`, ...
  per file) says so in a comment on or just above it, naming the file without `.md`:
  `// spec: core/text#R1, core/text#R2` above `#[test]` in Rust,
  `; spec: lisp/control-language#R4` above `(test-case "..."` in Racket. The spec's
  Conformance section cites the test back (`path::test_name`, `path::"test-case"`).
  `just check-spec` (part of `just test`) fails on a citation of a test that does not
  exist or a comment naming no rule, and warns of rules no test is cited for and of
  cited tests without the comment; `just check-spec --strict` fails on those too.
- A performance claim needs a number: add a dated entry with the machine and the load to
  [`docs/design/measurements.md`](docs/design/measurements.md). `just bench` runs the
  latency bench.

## The clean-room rule

edom is under the BSD Zero Clause licence. Much of what it reimplements (GNU Emacs, evil,
magit, majutsu, dired, the completion packages) is GPL.

- You may read GPL sources and manuals to learn how something behaves. Do not copy their
  code, comments, docstrings or tests into edom, and do not translate them line by line.
  Write from the behaviour.
- Never commit GPL or share-alike material. dash.el, s.el and the Elisp test corpus are
  fetched by `scripts/fetch-elisp.sh` into `third_party/` (ignored by git) and checked
  against `scripts/elisp.sha256`; the content blocker's filter lists are fetched at run
  time.
- A new dependency must have a permissive licence (MIT, BSD, Apache-2.0, ISC, zlib,
  Unicode, or MPL-2.0 as Stylo is). Prefer small, plain dependencies, and ask in an issue
  before adding a heavy or unusual one.

## `unsafe`

`unsafe` is forbidden in the workspace (`unsafe_code = "forbid"`; the three crates below
`deny` it and allow it in one module each) except in three modules that wrap foreign
interfaces: `style/src/glue.rs` (Stylo), `webview/src/mac.rs` (WebKit and
AppKit) and `terminal/src/sys.rs` (libghostty-vt and ptys). Every `unsafe` block there
carries a comment saying why it is sound. A change that needs `unsafe` anywhere else needs
a decision record first.

## Commits

- Small steps, each of which builds and passes its tests.
- The subject line says what changed, in plain words; the body says why, and what was
  measured or left undone. Cite the decision a change carries out ("WV-0062", "decision
  0118").
- Keep documents in the same commit as the change they describe.

## Decisions

Every non-obvious choice is recorded where it is made, in
[`docs/design/`](docs/design/decisions/index.md): its date, context, the decision, and the
alternatives set aside. Project-wide records are numbered in `docs/design/decisions.md`;
records about one area go in that area's file with its prefix (`WV-`, `TERM-`, `EV-`, ...),
so that work on different areas does not touch the same file. A record that changes an
earlier one says which it revises; the earlier one stays.

The contract between the core and the Lisp is [`docs/reference/protocol.md`](docs/reference/protocol.md).
A change to it updates that file, bumps the version, and adds a changelog entry, in the same
commit as the code.

## Conduct

Everyone taking part is expected to follow the [code of conduct](CODE_OF_CONDUCT.md).
Security problems go to the address in [SECURITY.md](SECURITY.md), not to an issue.
