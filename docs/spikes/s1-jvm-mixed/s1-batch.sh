#!/usr/bin/env bash
# For each option, a cold run and then a restart. Sequential, so the timings don't compete.
#   S1_TOOLS=/path/to/tools ./s1-batch.sh <repo>/fixtures/checkout-service
set -u
FIX=$(realpath "$1")
HERE=$(dirname "$(realpath "$0")")
OUT=${S1_TOOLS:-$HOME/coqo-spike-tools}/results
mkdir -p "$OUT"
for o in A B Bstitch Bstar; do
  rm -rf "$OUT/$o"
  S1_REPEATS=10 nice -n 19 python3 -I "$HERE/run.py" $o "$FIX" "$OUT/$o" > "$OUT/$o.out" 2>&1
  echo "done $o cold rc=$?"
  cp "$OUT/$o/results.json" "$OUT/$o-cold.json"
  S1_REPEATS=10 nice -n 19 python3 -I "$HERE/run.py" $o "$FIX" "$OUT/$o" --reuse-ws > "$OUT/$o-restart.out" 2>&1
  echo "done $o restart rc=$?"
  cp "$OUT/$o/results.json" "$OUT/$o-restart.json"
done
python3 -I "$HERE/report.py" "$OUT" > "$OUT/results.md"
