#!/bin/sh
# Runs one project of the JVM click matrix (#970) through Coqo's UI with real
# servers, and prints its PASS/FAIL table. See README.md.
#
#   fixtures/jvm-matrix/run.sh <project> <languages>
#
# A Gradle twin (<name>-gradle) runs its Maven project's specs.
# COQO_MATRIX_DIR   where the projects and logs go (default ~/.cache/coqo-jvm-matrix)
# COQO_MATRIX_DATA  Coqo's data folder (default: a fresh one per project, so
#                   Coqo installs the servers and the JDK itself)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
project=$1
langs=$2
dir=${COQO_MATRIX_DIR:-$HOME/.cache/coqo-jvm-matrix}
data=${COQO_MATRIX_DATA:-$dir/data-$project}
if [ -z "${COQO_MATRIX_DATA:-}" ]; then rm -rf "$data"; fi
mkdir -p "$data" "$dir/projects" "$dir/out"
python3 "$here/make.py" "$dir/projects" "$project"
cd "$repo"
status=0
COQO_REAL_SERVERS=1 COQO_CLICK_DATA="$data" COQO_CLICK_PROJECT="$dir/projects/$project" \
  COQO_CLICK_LANG="$langs" COQO_CLICK_SPECS="$here/specs/${project%-gradle}.specs" \
  cargo test -q -p coqo --bin coqo -- --ignored jvm_matrix_in_the_ui --nocapture \
  > "$dir/out/$project.log" 2>&1 || status=$?
grep -E '^(PASS|FAIL|====)|^ON in|ROW .*(Ready|Failed)|panicked' "$dir/out/$project.log" | cut -c1-240 || true
exit $status
