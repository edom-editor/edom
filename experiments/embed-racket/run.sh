#!/usr/bin/env bash
# Builds the experiment and runs every probe. From the repository root:
#   nix develop ./experiments/embed-racket -c ./experiments/embed-racket/run.sh [N]
# N is the number of timed calls per latency case (default 100000).
set -u
cd "$(dirname "$0")"
N="${1:-100000}"
bin=./target/release/embed-racket

raco make racket/upcase.rkt racket/server.rkt || exit 1
cargo build --release || exit 1

section() { printf '\n===== %s =====\n' "$*"; }

section "environment"
date -u +"%Y-%m-%dT%H:%M:%SZ"
uname -srm
sysctl -n machdep.cpu.brand_string hw.ncpu hw.memsize 2>/dev/null
racket --version
rustc --version
echo "RACKET_PREFIX=$RACKET_PREFIX"
uptime

section "inproc $N (modules from the installation)"
$bin inproc "$N"
section "inproc $N (EDOM_EMBED_MODS=1: modules linked into the executable)"
EDOM_EMBED_MODS=1 $bin inproc "$N"
section "subproc $N"
$bin subproc "$N"
uptime

section "gc"
$bin gc
uptime
for mode in sexp native native-minor; do
  section "mem $mode"
  $bin mem "$mode"
done

section "sched (spawned thread)"
$bin sched
section "sched main"
$bin sched main
section "host"
$bin host
section "raise"
$bin raise
echo "exit status $?"
section "xthread"
$bin xthread
echo "exit status $?"
uptime
