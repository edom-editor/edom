#!/bin/bash
# For demo/shots/jj.script: ~/limiter as a jj repository beside git, with a few changes.
set -euo pipefail

"$(dirname "$0")/limiter.sh"
cd "$HOME/limiter"
jj() { command jj --quiet --config user.name="edom demo" --config user.email=demo@example.org "$@"; }
jj git init --colocate
jj describe -m "Say how long to wait"
printf '\n/// Seconds until a call is allowed again.\npub const WAIT: u64 = 1;\n' >> src/lib.rs
jj new main -m "A test for a limit of none"
printf '\n#[test]\nfn none_allows_nothing() {\n    assert!(!Limiter::new(0).allow());\n}\n' >> tests/limit.rs
jj new
