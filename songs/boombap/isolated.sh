#!/bin/zsh
set -euo pipefail
here=${0:A:h}
root=${here:h:h}
reaper=${REAPER:-/Applications/REAPER.app/Contents/MacOS/REAPER}
out=${1:-$root/out/boombap}
work=$(mktemp -d -t vibevst-boombap-isolated)
scripts=$work/resources/Scripts
mkdir -p $scripts $work/home $out

(cd $root && cargo xtask bundle >$work/bundle.log 2>&1) || { cat $work/bundle.log; exit 1; }
(cd $root && cargo build --release -q -p vibe-cli)
installed=~/Library/Audio/Plug-Ins/VST3/VibeVST.vst3/Contents/MacOS/VibeVST
if [[ -e $installed ]] && ! cmp -s $installed $root/target/bundle/VibeVST.vst3/Contents/MacOS/VibeVST; then
  echo "REAPER would load the installed VibeVST.vst3, which differs from this build; reinstall it first"
  exit 1
fi
python3 -I $here/mix.py $out > $out/offline-report.jsonl

cat > $work/resources/reaper.ini <<INI
[REAPER]
vstpath_arm64=$root/target/bundle
vstpath64=$root/target/bundle
splashshow=0
renderclosewhendone=4
newprojdo=0
verchk=0
INI
cp $here/build.lua $scripts/__startup.lua
cp $out/setup.lua $out/parts/parts.lua $out/programs/*.vibe $scripts/
print -r -- $work/render > $scripts/render.txt
print quit > $scripts/quit.txt
[[ -n ${STEMS:-} ]] && print stems > $scripts/stems.txt
mkdir -p $work/render

env VIBEVST_HOME=$work/home $reaper -cfgfile $work/resources/reaper.ini -newinst -nosplash -ignoreerrors -new >$work/stdout.txt 2>&1 &
pid=$!
for _ in {1..600}; do
  kill -0 $pid 2>/dev/null || break
  sleep 0.5
done
if kill -0 $pid 2>/dev/null; then
  kill $pid
  echo "isolated REAPER did not finish"
fi
cat $scripts/result.json 2>/dev/null || { echo "no result from REAPER"; exit 1; }
print -r -- $work
[[ -n ${STEMS:-} ]] || python3 -I $here/compare.py $out/boombap.wav $work/render/boombap-reaper.wav
