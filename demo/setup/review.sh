#!/bin/bash
# For demo/shots/review.script: ~/limiter, a small invented repository with a branch to
# review, the order an agent would write (plan.json), and a stand-in for the agent. When the
# review is sent, the stand-in makes the one change the script asks for and answers, through
# the files edom-review's skill describes.
set -euo pipefail

repo=$HOME/limiter
"$(dirname "$0")/limiter.sh"
cd "$repo"
git checkout -q -b per-second

cat > src/lib.rs <<'END'
//! Say no to callers who ask too often.

use std::time::SystemTime;

/// Lets `limit` calls through in each second.
pub struct Limiter {
    limit: u32,
    used: u32,
    since: SystemTime,
}

impl Limiter {
    pub fn new(limit: u32) -> Self {
        let since = SystemTime::now();
        Self { limit, used: 0, since }
    }

    /// Whether one more call may go ahead.
    pub fn allow(&mut self) -> bool {
        let age = self.since.elapsed().unwrap();
        if age.as_secs() >= 1 {
            self.used = 0;
            self.since = SystemTime::now();
        }
        self.used += 1;
        self.used <= self.limit
    }
}
END
cat >> tests/limit.rs <<'END'

#[test]
fn a_new_second_starts_afresh() {
    let mut limiter = Limiter::new(1);
    assert!(limiter.allow());
    assert!(!limiter.allow());
    std::thread::sleep(
        std::time::Duration::from_secs(1),
    );
    assert!(limiter.allow());
}
END
git commit -q -a -m "Count calls by the second"

mkdir .edom-review
echo '*' > .edom-review/.gitignore
cat > .edom-review/plan.json <<'END'
{
  "title": "Limit calls per second",
  "summary": "The count starts again each second. Look at how time is measured.",
  "stops": [
    {"id": "allow", "chapter": "The limiter", "title": "Starting a new second",
     "file": "src/lib.rs", "start": 20, "end": 24,
     "why": "The clock is read here. I was unsure of the unwrap.",
     "risk": "high"},
    {"id": "state", "chapter": "The limiter", "title": "What it remembers",
     "file": "src/lib.rs", "start": 3, "end": 15,
     "why": "One more field, set in new.", "risk": "low"},
    {"id": "test", "chapter": "Tests", "title": "A second later",
     "file": "tests/limit.rs", "start": 10, "end": 21,
     "why": "It sleeps for a second.", "risk": "low"}
  ]
}
END

# The stand-in for the agent, for two minutes at most, as long as the home is there.
agent() {
    local dir=$repo/.edom-review
    for _ in $(seq 240); do
        [ -d "$dir" ] || return 0
        : > "$dir/waiting"
        if [ -s "$dir/feedback.md" ]; then
            sleep 1.5
            /usr/bin/sed -i '' -e 's/SystemTime/Instant/g' -e 's/elapsed().unwrap()/elapsed()/' src/lib.rs
            sleep 0.3
            printf '%s\n' '{"replies": [{"comment": 1, "body":' \
                '"Done: `Instant` only goes forward, and the unwrap is gone with it."}]}' \
                > "$dir/replies.json.new"
            mv "$dir/replies.json.new" "$dir/replies.json"
            rm -f "$dir/waiting"
            return 0
        fi
        sleep 0.5
    done
}
agent > /dev/null 2>&1 < /dev/null &
