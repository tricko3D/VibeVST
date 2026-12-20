#!/bin/zsh
set -euo pipefail
here=${0:A:h}
root=${here:h:h}
reaper=${REAPER:-/Applications/REAPER.app/Contents/MacOS/REAPER}
out=${1:-$root/out/boombap}
run=$(mktemp -d -t vibevst-boombap)
mkdir -p $out
(cd $root && cargo build --release -q -p vibe-cli)
python3 -I $here/mix.py $out > $out/offline-report.jsonl
cp $here/build.lua $out/setup.lua $out/parts/parts.lua $run/
cp $out/programs/*.vibe $run/
print -r -- $out > $run/render.txt
$reaper -nonewinst $run/build.lua >/dev/null 2>&1 &
for _ in {1..2400}; do
  [[ -s $run/result.json ]] && break
  sleep 0.25
done
if [[ ! -s $run/result.json ]]; then
  echo "REAPER did not finish the build script"
  exit 1
fi
cat $run/result.json
