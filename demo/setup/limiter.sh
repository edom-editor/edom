#!/bin/bash
# ~/limiter: a small invented repository, for the shots that edit, search and review code.
set -euo pipefail

repo=$HOME/limiter
mkdir -p "$repo/src" "$repo/tests"
cd "$repo"
git init -q

cat > Cargo.toml <<'END'
[package]
name = "limiter"
version = "0.1.0"
edition = "2021"
END
cat > src/lib.rs <<'END'
//! Say no to callers who ask too often.

/// Lets `limit` calls through, then no more.
pub struct Limiter {
    limit: u32,
    used: u32,
}

impl Limiter {
    pub fn new(limit: u32) -> Self {
        Self { limit, used: 0 }
    }

    /// Whether one more call may go ahead.
    pub fn allow(&mut self) -> bool {
        self.used += 1;
        self.used <= self.limit
    }
}
END
cat > tests/limit.rs <<'END'
use limiter::Limiter;

#[test]
fn the_third_call_of_two_is_refused() {
    let mut limiter = Limiter::new(2);
    assert!(limiter.allow());
    assert!(limiter.allow());
    assert!(!limiter.allow());
}
END
git add .
git commit -q -m "A limiter that counts calls"
