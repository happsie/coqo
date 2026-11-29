#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Spike S8: one real run. Copies a fixture into a fresh git repo under
# $S8_WORK, then runs the driver on it. Each run spends ONE prompt of your
# own Claude Code usage.
#
#   S8_WORK=<dir> S8_ADAPTER=<coqo data>/claude-acp/node_modules/.bin/claude-agent-acp \
#     ./run.sh <run-name> <fixture-dir> <scenario-file> [driver args...]
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
name="$1"; fixture="$2"; scenario="$3"; shift 3
work="$S8_WORK/$name"
rm -rf "$work"
mkdir -p "$work/repo"
cp -a "$fixture/." "$work/repo/"
(
  cd "$work/repo"
  git init -q
  git add -A
  git -c user.name=s8 -c user.email=s8@coqo.invalid -c commit.gpgsign=false commit -q -m base
)
export S8_CLAUDE="${S8_CLAUDE:-$(realpath "$(command -v claude)")}"
# Temporary Coqo dirs: the driver never talks to the user's coqod, but keep
# anything Coqo-shaped away from the real ones.
export COQO_RUNTIME_DIR="$work/run" COQO_DATA_DIR="$work/data" COQO_CONFIG_DIR="$work/config"
mkdir -p "$COQO_RUNTIME_DIR" "$COQO_DATA_DIR" "$COQO_CONFIG_DIR"
"${S8_DRIVER:-$here/target/release/spike-s8-skeleton-plan-mode}" \
  --cwd "$work/repo" --out "$work/out" --prompt-file "$scenario" "$@" \
  > "$work/summary.stdout" 2> "$work/driver.log"
python3 -I "$here/report.py" "$work"
