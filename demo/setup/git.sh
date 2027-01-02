#!/bin/bash
# For the shots of magit: ~/limiter with a few commits, a remote it is ahead of, two hunks
# of one file to stage apart, and a file git does not know yet.
set -euo pipefail

"$(dirname "$0")/limiter.sh"
cd "$HOME/limiter"
git clone -q --bare . "$HOME/.limiter.git"
git remote add origin "$HOME/.limiter.git"
git fetch -q
git branch -q -u origin/main

/usr/bin/sed -i '' 's/^    used: u32,$/    used: u32, \/\/ since it was made/' src/lib.rs
git commit -q -a -m "Say what used counts"
cat >> tests/limit.rs <<'END'

#[test]
fn a_limit_of_none_refuses() {
    assert!(!Limiter::new(0).allow());
}
END
git commit -q -a -m "Test a limit of none"
cat >> src/lib.rs <<'END'

impl Default for Limiter {
    fn default() -> Self {
        Self::new(10)
    }
}
END
git commit -q -a -m "Ten calls by default"

/usr/bin/sed -i '' -e 's/often\.$/often, politely./' -e 's/Self::new(10)/Self::new(100)/' src/lib.rs
echo "Ideas: a limit for each caller." > NOTES
