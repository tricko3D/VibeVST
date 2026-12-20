#!/bin/zsh
set -euo pipefail

root=${0:A:h:h:h}
reaper=${REAPER:-/Applications/REAPER.app/Contents/MacOS/REAPER}
work=$(mktemp -d -t vibevst-reaper)
results=$root/out
bundle_dir=$root/target/bundle
mkdir -p $results $work/resources/Scripts

cd $root
cargo xtask bundle >$work/build.log 2>&1 || { cat $work/build.log; exit 1; }
cargo build --release --quiet -p vibe-cli
installed=~/Library/Audio/Plug-Ins/VST3/VibeVST.vst3/Contents/MacOS/VibeVST
if [[ -e $installed ]] && ! cmp -s $installed $bundle_dir/VibeVST.vst3/Contents/MacOS/VibeVST; then
  echo "REAPER would load the installed VibeVST.vst3, which differs from this build; reinstall it first"
  exit 1
fi

cat > $work/resources/reaper.ini <<INI
[REAPER]
vstpath_arm64=$bundle_dir
vstpath64=$bundle_dir
splashshow=0
renderclosewhendone=4
newprojdo=0
verchk=0
INI
cp hosts/reaper/render.lua $work/resources/Scripts/__startup.lua
python3 -I hosts/reaper/check.py noise $work/noise.wav

failed=0
run_case() {
  local name=$1 source=$2 program=$3 input=${4:-}
  local out=$work/$name
  mkdir -p $out/home
  echo "== $name: $source in REAPER"
  env VIBEVST_HOME=$out/home VIBEVST_REAPER_OUT=$out VIBEVST_SOURCE=$root/$source \
    VIBEVST_PROGRAM=$program ${input:+VIBEVST_EFFECT_INPUT=$input} \
    $reaper -cfgfile $work/resources/reaper.ini -newinst -nosplash -ignoreerrors -new >$out/stdout.txt 2>&1 &
  local pid=$!
  for _ in {1..120}; do
    kill -0 $pid 2>/dev/null || break
    sleep 1
  done
  if kill -0 $pid 2>/dev/null; then
    kill $pid
    echo "REAPER did not finish; log: $out/reaper.log"
    failed=1
    return
  fi
  grep -E "^(fx name|reloaded|param|exit)" $out/reaper.log || true
  if ! grep -q "^exit 0" $out/reaper.log; then
    failed=1
    return
  fi
  local params=("${(@f)$(python3 -I hosts/reaper/check.py params "$out/VibeVST test.rpp")}")
  local reference=(--rate 48000)
  if [[ -n $input ]]; then
    reference+=(--input $input)
  else
    reference+=(--seconds 4
      --note 48:0s:1.5s:1 --note 55:0s:1.5s:1 --note 60:0s:1.5s:1 --note 64:0s:1.5s:1
      --note 45:1.5s:1.5s:1 --note 52:1.5s:1.5s:1 --note 57:1.5s:1.5s:1 --note 60:1.5s:1.5s:1
      --note 72:0.75s:0.25s:1 --note 76:2.25s:0.25s:1)
  fi
  ./target/release/vibe render $source -o $out/vibe.wav $reference $params >/dev/null
  if python3 -I hosts/reaper/check.py compare $out/reaper.wav $out/vibe.wav; then
    echo "PASS $name matches vibe render"
  else
    echo "FAIL $name differs from vibe render"
    failed=1
  fi
  afconvert -f WAVE -d LEI24 $out/reaper.wav $results/reaper-$name.wav
}

run_case instrument examples/supersaw.vibe SuperSaw
run_case effect examples/filter.vibe Filter $work/noise.wav
rm -rf $work
exit $failed
