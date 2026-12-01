#!/bin/sh
# How many tests skipped, by test binary and kind, from the log the tests append to
# (EDOM_SKIP_LOG; tests/support/src/skip.rs, decision 0153). One line per binary.
# Usage: scripts/skip-summary.sh <log>
log="${1:?usage: skip-summary.sh <log>}"
if [ ! -s "$log" ]; then
  echo "skipped: none"
  exit 0
fi
awk -F '\t' '
  { total[$1]++; kinds[$1 SUBSEP $2]++; seen[$1] = 1 }
  END {
    for (b in seen) {
      line = ""
      for (k in kinds) {
        split(k, parts, SUBSEP)
        if (parts[1] == b) line = line (line == "" ? "" : ", ") parts[2] " " kinds[k]
      }
      printf "skipped in %s: %d (%s)\n", b, total[b], line
    }
  }' "$log" | sort
