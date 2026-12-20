#!/bin/zsh
set -euo pipefail
here=${0:A:h}
reaper=${REAPER:-/Applications/REAPER.app/Contents/MacOS/REAPER}
run=$(mktemp -d -t vibevst-song)
python3 -I $here/parts.py $run
cp $here/build.lua $here/*.vibe $run/
$reaper -nonewinst $run/build.lua >/dev/null 2>&1 &
for _ in {1..80}; do
  [[ -s $run/result.json ]] && break
  sleep 0.25
done
if [[ ! -s $run/result.json ]]; then
  echo "REAPER did not run the build script"
  exit 1
fi
cat $run/result.json
