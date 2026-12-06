#!/bin/sh
# Every project of the JVM click matrix (#970), one after another; fails when
# any click missed. The same environment as run.sh.
set -u
here=$(cd "$(dirname "$0")" && pwd)
failed=""
for spec in java-single:java java-multi:java kotlin-single:kotlin kotlin-multi:kotlin \
  mixed-single:java,kotlin mixed-multi:java,kotlin checkout-service:java,kotlin \
  java-single-gradle:java java-multi-gradle:java kotlin-single-gradle:kotlin \
  kotlin-multi-gradle:kotlin mixed-single-gradle:java,kotlin mixed-multi-gradle:java,kotlin; do
  project=${spec%%:*}
  echo "## $project"
  "$here/run.sh" "$project" "${spec#*:}" || failed="$failed $project"
done
if [ -n "$failed" ]; then
  echo "missed clicks in:$failed"
  exit 1
fi
echo "every click landed"
