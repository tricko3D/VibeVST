# VibeVST

A music language (`.vibe`) and runtime for code-defined instruments and effects: the compiler, a reference interpreter engine, the `vibe` command-line tool, and a VST3 plugin that plays `.vibe` files and reloads them when they are saved.

The language design lives in the design doc: https://claude.ai/artifact/YUsmKUHosbR7E5dGv5fPiq

## Layout

| Crate | Role |
|---|---|
| `vibe-ir` | The versioned IR: instructions, rates, parameters, validation. The contract between compiler and runtime. |
| `vibe-compiler` | Lexer, parser, type/unit/rate checking, inlining to IR, range analysis for contracts, the test library, and the standard prelude written in Vibe (`src/prelude.vibe`). |
| `vibe-engine` | The reference interpreter: control ticks of 32 samples, sample-accurate notes, voice allocation and stealing, parameter smoothing, run-time checks. |
| `vibe-cli` | The `vibe` binary: `check`, `test`, `render`, `ir`. |
| `vibe-plugin` | The VST3 plugin (`VibeVST.vst3`): one bundle with two classes, VibeVST Instrument and VibeVST Effect. Bindings come from the MIT/Apache-2.0 `vst3` crate. |
| `vibe-host` | A test host that loads the built bundle and checks it against `vibe render`. |
| `xtask` | `cargo xtask bundle` builds and ad-hoc signs `target/bundle/VibeVST.vst3`. |

## Commands

```bash
cargo build --release
```

```bash
./target/release/vibe check examples/supersaw.vibe
```

```bash
./target/release/vibe test examples/filter.vibe
```

```bash
./target/release/vibe render examples/supersaw.vibe --midi examples/chords.mid -o out/supersaw.wav --checked
```

```bash
./target/release/vibe render examples/filter.vibe --signal noise --param cutoff=500Hz --param mode=bandpass -o out/filter.wav
```

- `check` reports diagnostics (text, or `--json`) and labels each contract `proved` or `tested`.
- `test` runs the file's `test` blocks, then a generated sweep: parameters at minimum, default, maximum and 32 seeded random settings; instruments get notes across the keyboard at three velocities; effects get silence, an impulse, white noise and a sine sweep. Every failure names a case number that `vibe test file --case N` reruns exactly.
- `render` writes a 32-bit float stereo WAV. Notes come from `--midi` or `--note pitch:start:length:velocity`; effect input from `--input file.wav` or `--signal sine:1kHz|noise|impulse|sweep`.
- `ir` prints the compiled IR with the rate of every instruction.

## The plugin

```bash
cargo xtask bundle
```

```bash
cargo build --release -p vibe-host && ./target/release/vibe-host target/bundle/VibeVST.vst3
```

```bash
hosts/reaper/run.sh
```

- Each plugin instance plays one entry file. A new instance creates `Instrument N.vibe` or `Effect N.vibe` from a template in `$VIBEVST_HOME`, or `~/Music/VibeVST` when that is unset.
- Saving the file reloads it: compile off the audio thread, swap at a block boundary, 20 ms crossfade. Held notes carry over. A file that fails to compile leaves the old program playing.
- Knobs you have moved keep their values across reloads, matched by parameter name. Knobs you have not touched follow the defaults in the code, and a removed untouched knob frees its slot. A `was "old name"` attribute keeps a renamed knob's slot and value.
- The host sees 128 fixed automatable slots; unused slots read `–`. Instruments also accept CC64 sustain.
- Beside the entry file, `<name>.status.json` reports health (`playing`, `error`, `changed_on_disk`, `missing_file`), compile time, diagnostics with line and column, the slot of each knob, contract counts and silenced samples. It is the plugin's interface for agents.
- The project saves the entry path, a snapshot of the source and knob values by name. Reopening plays the snapshot; if the file on disk differs, the status says `changed_on_disk` until the file is saved again.
- There is no editor window yet: edit the `.vibe` file in any editor.
- `hosts/reaper/run.sh` runs REAPER from the command line with a throwaway configuration: it does not touch your REAPER settings or plug-in folders. REAPER also scans the standard VST3 folders, so the script stops if a `VibeVST.vst3` installed there differs from the build.
- `songs/80s/build.sh` adds an 8-bar 80s groove (lead, bass, drums, all VibeVST) to the project open in a running REAPER, as one undo step.
- `songs/boombap/` is a 2:37 boom bap instrumental at 90 BPM in D minor: acoustic guitar, upright bass, Rhodes, vibraphone, kick, snare and hats, a drum bus, a room reverb and a mastering chain, all written in Vibe.
  - `mix.py <dir>` renders every part with `vibe render`, mixes them from `mix.json` and reports loudness, true peak and band balance.
  - `build.sh` builds the song in a new project tab of your running REAPER, with a Drums folder, reverb sends and the master chain, then renders `boombap-reaper.wav` beside the offline mix.
  - `isolated.sh` does the same in a throwaway REAPER and compares the two renders.

## What works

- Milestone language subset: `const`, `fn`, `instrument`, `effect`, `test`; `let`, `var`, `state`, `if`/`else`, `for`, `return`, assignment, `assert`, `done when`; `float`, `int`, `bool`, `Freq`, `Time`, `Stereo`, `Note`, arrays and named tuples; units `Hz kHz ms s dB st ct`.
- Parameters with ranges, choices, `log`, `smooth`, `unit`, `label`; 128-slot limit.
- Rate inference: knob-dependent math runs every 32 samples, audio math every sample.
- Each call site gets its own state, with stable slot paths such as `Filter/process/tpt_svf#1/ic1` for later hot reload.
- Channel lifting: a `float` function given `Stereo` runs once per channel with separate state.
- Contracts: `requires`, `ensures`, `assert`, plugin `ensures { ... output ... }`. Range analysis over parameter ranges, note ranges and callee `ensures` proves what it can; a condition proved false blocks the build; the rest compile to run-time checks that cost nothing when checks are off.
- Built-in check that output and state stay finite.
- Delay lines: `state echo = delayline(1s)`, then `echo.read(time)`, `echo.read_cubic(time)` and `echo.write(x)`. The length is a constant of at most 20 s. A read of at least one sample returns the same value before or after the write in that sample, so a feedback loop through `read(t)` is exactly `t` long. Reads clamp to the line; a sample nobody wrote reads 0. `[delayline(50ms); 8]` makes eight separate lines, and a write inside an `if` only lands when the branch runs.

## Verified

- `cargo test`: 52 tests pass, including bit-identical output at buffer sizes 1, 37, 64 and 512, voice stealing and release, sustain pedal, smoothing ramps, control-tick timing and stable cutoff automation at resonance 0.95.
- The design doc's examples 1 (SuperSaw), 3 (Filter) and 4 (Eq3) compile, pass their own tests and survive the generated sweep. Measured: A4 renders at 440.06 Hz, a flat Eq3 is exactly unity, a 12 dB bell gives +12.0 dB at its center.
- `examples/broken_contract.vibe` fails the sweep identically on every run.

- `vibe-host`, 16 checks against the bundle loaded the way a host loads it:
  - SuperSaw output is bit-identical to `vibe render` in 64-bit and 32-bit processing, at block sizes 1, 37, 64 and 512.
  - Filter automation inside blocks (cutoff, resonance, mode) is bit-identical to `vibe render`.
  - A saved edit is heard 137–154 ms later. The crossfade's largest sample step stays at the level of the steady signal.
  - The remaining checks cover a broken edit, renaming, untouched knobs following the code, save and restore, default files, the sustain pedal, sample-rate changes and 25 create/destroy cycles.
- REAPER 7.86 (`hosts/reaper/run.sh`):
  - Both classes load. The template file is created and the example is hot-loaded into it.
  - The renders match `vibe render` to within 3e-8, the float32 rounding of the reference file. That covers the instrument from MIDI and the effect with a host-set cutoff.
  - Listenable copies are written to `out/reaper-instrument.wav` and `out/reaper-effect.wav`.
- The boom bap song (`songs/boombap/isolated.sh`):
  - All ten programs compile and play in REAPER; REAPER stores every note tick and velocity as sent.
  - The master render measures -11.4 LUFS against -11.43 offline, true peak -2.5 dBTP; each track's loudness matches within 0.12 LU.
  - Note onsets land on the same sample or one sample earlier than `vibe render`; the Rhodes and vibraphone spectra match within 0.02 dB per third octave.
  - Every part passes its own tests: guitar, bass, Rhodes and vibraphone play in tune, muted strings and dampers stop, ghost snares sit 17 dB under full hits, the limiter holds its ceiling.
  - Offline, all parts together take about 16% of one core.

## Not done yet

- Cranelift code generation (the interpreter is the reference it will be tested against).
- A second DAW: only REAPER is installed here. Bitwig is the planned second host.
- Windows and Linux builds of the plugin: entry points and bundle layout exist but are untested, and the host is not told about parameter changes outside macOS.
- An editor window, the CPU overload guard under real load, and state migration across edits (held notes restart in the new program).
- Transport units (`beat`, `bar`), the `delay`, `allpass` and `comb` shortcuts, tables, samples, sidechains, note handlers and `emit`.
- Nobody has listened to the boom bap song yet: every check above is a measurement.

## License

No license has been chosen yet. Every current dependency is under MIT, Apache-2.0, Unlicense or Unicode-3.0.
