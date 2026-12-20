use crate::host::{Block, Instance, Module, Note, pump};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use vibe_cli::render::{ScheduledEvent, Source, render_events};
use vibe_compiler::{Options, Session};
use vibe_engine::Event;
use vibe_ir::Program;
use vst3::Steinberg::TUID;

pub const RATE: f64 = 48000.0;
const SUSTAIN_ID: u32 = 128;
const TITLES_AND_VALUES: i32 = 16 | 4;

pub struct Context {
    pub module: Module,
    pub home: PathBuf,
    pub examples: PathBuf,
    pub instrument: TUID,
    pub effect: TUID,
}

pub type Outcome = Result<String, String>;

const SINE: &str = r#"instrument Sine {
    param level = -6dB in -48dB to 0dB
    voice(note: Note) -> Stereo {
        let amp = adsr(note.gate, attack: 5ms, decay: 50ms, sustain: 0.8, release: 100ms)
        return sine(note.freq) * amp * level
    }
}
"#;

const SINE_BRIGHTER: &str = r#"instrument Sine {
    param level = -6dB in -48dB to 0dB
    voice(note: Note) -> Stereo {
        let amp = adsr(note.gate, attack: 5ms, decay: 50ms, sustain: 0.8, release: 100ms)
        return (sine(note.freq) + 0.5 * sine(note.freq * 2.0)) * amp * level * 0.7
    }
}
"#;

#[derive(Clone, Copy)]
struct Timed {
    at: usize,
    what: What,
}

#[derive(Clone, Copy)]
enum What {
    On(i16, f32),
    Off(i16),
    Param(u32, f64),
}

fn program(name: &str, text: &str) -> Result<Program, String> {
    let session = Session::new(name, text);
    session
        .compile(&Options { checks: false })
        .map(|c| c.program)
        .map_err(|errors| {
            errors
                .iter()
                .map(|e| e.render(session.sources()))
                .collect::<Vec<_>>()
                .join("\n")
        })
}

fn state(kind: &str, entry: &Path, source: &str) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "format": 1,
        "language": "1",
        "plugin": kind,
        "entry": entry,
        "source": source,
    }))
    .expect("serializable")
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
}

fn status(entry: &Path) -> Value {
    std::fs::read(entry.with_extension("status.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null)
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let started = Instant::now();
    loop {
        if condition() {
            return true;
        }
        if started.elapsed() > timeout {
            return false;
        }
        pump(0.005);
    }
}

fn settled_restarts(instance: &Instance) -> usize {
    pump(0.05);
    instance.restarts().len()
}

fn slot_of(instance: &Instance, name: &str) -> Result<u32, String> {
    (0..instance.parameter_count())
        .filter_map(|i| instance.parameter(i))
        .find(|(_, title, _)| title == name)
        .map(|(id, _, _)| id)
        .ok_or_else(|| format!("no parameter titled {name}"))
}

fn param_index(program: &Program, name: &str) -> usize {
    program
        .params
        .iter()
        .position(|p| p.name == name)
        .expect("parameter exists")
}

fn reference(
    program: &Program,
    frames: usize,
    timeline: &[Timed],
    slots: &[(u32, usize)],
    input: Option<&[[f64; 2]]>,
) -> [Vec<f64>; 2] {
    let events: Vec<ScheduledEvent> = timeline
        .iter()
        .filter_map(|t| {
            let event = match t.what {
                What::On(pitch, velocity) => Event::NoteOn {
                    pitch: f64::from(pitch),
                    velocity: f64::from(velocity),
                },
                What::Off(pitch) => Event::NoteOff {
                    pitch: f64::from(pitch),
                    velocity: 0.0,
                },
                What::Param(id, value) if id == SUSTAIN_ID => Event::Sustain(value >= 0.5),
                What::Param(id, value) => {
                    let index = slots.iter().find(|(slot, _)| *slot == id)?.1;
                    Event::Param {
                        index,
                        value: program.params[index].denormalize(value),
                    }
                }
            };
            Some(ScheduledEvent {
                time: t.at as f64 / RATE,
                event,
            })
        })
        .collect();
    let source = input.map_or(Source::Silence, Source::Samples);
    let output = render_events(
        program,
        RATE,
        frames as f64 / RATE,
        &[],
        &events,
        source,
        false,
    );
    [output.signal.left, output.signal.right]
}

fn block_of(timeline: &[Timed], start: usize, frames: usize) -> (Vec<Note>, Vec<(u32, i32, f64)>) {
    let mut notes = Vec::new();
    let mut params = Vec::new();
    for t in timeline
        .iter()
        .filter(|t| t.at >= start && t.at < start + frames)
    {
        let offset = (t.at - start) as i32;
        match t.what {
            What::On(pitch, velocity) => notes.push(Note {
                offset,
                pitch,
                velocity,
                on: true,
            }),
            What::Off(pitch) => notes.push(Note {
                offset,
                pitch,
                velocity: 0.0,
                on: false,
            }),
            What::Param(id, value) => params.push((id, offset, value)),
        }
    }
    (notes, params)
}

fn render(
    instance: &Instance,
    frames: usize,
    block: usize,
    timeline: &[Timed],
    input: Option<&[[f64; 2]]>,
) -> [Vec<f64>; 2] {
    let mut out = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut start = 0;
    while start < frames {
        let length = block.min(frames - start);
        let (notes, params) = block_of(timeline, start, length);
        let channels: Option<[Vec<f64>; 2]> = input.map(|samples| {
            [
                samples[start..start + length]
                    .iter()
                    .map(|f| f[0])
                    .collect(),
                samples[start..start + length]
                    .iter()
                    .map(|f| f[1])
                    .collect(),
            ]
        });
        let produced = instance.process(&Block {
            frames: length,
            input: channels
                .as_ref()
                .map(|c| [c[0].as_slice(), c[1].as_slice()]),
            notes,
            params,
        });
        out[0].extend_from_slice(&produced[0]);
        out[1].extend_from_slice(&produced[1]);
        start += length;
    }
    out
}

fn first_difference(a: &[Vec<f64>; 2], b: &[Vec<f64>; 2]) -> Option<usize> {
    (0..a[0].len().min(b[0].len())).find(|i| {
        a[0][*i].to_bits() != b[0][*i].to_bits() || a[1][*i].to_bits() != b[1][*i].to_bits()
    })
}

fn identical(a: &[Vec<f64>; 2], b: &[Vec<f64>; 2]) -> Result<(), String> {
    if a[0].len() != b[0].len() {
        return Err(format!("lengths differ: {} and {}", a[0].len(), b[0].len()));
    }
    match first_difference(a, b) {
        None => Ok(()),
        Some(i) => Err(format!(
            "first difference at sample {i} ({:.4} s): {:?} vs {:?}",
            i as f64 / RATE,
            [a[0][i], a[1][i]],
            [b[0][i], b[1][i]]
        )),
    }
}

fn peak(signal: &[Vec<f64>; 2], from: usize, to: usize) -> f64 {
    signal
        .iter()
        .flat_map(|c| c[from.min(c.len())..to.min(c.len())].iter())
        .fold(0.0, |m, v| m.max(v.abs()))
}

fn db(x: f64) -> f64 {
    20.0 * x.max(1e-12).log10()
}

fn max_step(signal: &[Vec<f64>; 2], from: usize, to: usize) -> f64 {
    signal
        .iter()
        .map(|c| {
            (from.max(1)..to.min(c.len()))
                .map(|i| (c[i] - c[i - 1]).abs())
                .fold(0.0, f64::max)
        })
        .fold(0.0, f64::max)
}

fn seconds(s: f64) -> usize {
    (s * RATE).round() as usize
}

fn instrument_timeline() -> Vec<Timed> {
    let mut timeline = vec![];
    for pitch in [48, 55, 60, 64] {
        timeline.push(Timed {
            at: 0,
            what: What::On(pitch, 0.8),
        });
    }
    timeline.push(Timed {
        at: 24_007,
        what: What::On(67, 1.0),
    });
    timeline.push(Timed {
        at: 48_000,
        what: What::Off(48),
    });
    timeline.push(Timed {
        at: 48_000,
        what: What::Off(55),
    });
    for k in 0..20 {
        let at = 57_600 + k * 1_201;
        timeline.push(Timed {
            at,
            what: What::On(70 + k as i16, 0.5),
        });
        timeline.push(Timed {
            at: at + 9_000,
            what: What::Off(70 + k as i16),
        });
    }
    for pitch in [60, 64, 67] {
        timeline.push(Timed {
            at: 120_000,
            what: What::Off(pitch),
        });
    }
    timeline
}

pub fn factory(context: &Context) -> Outcome {
    let classes = context.module.classes();
    let found: Vec<String> = classes
        .iter()
        .map(|c| format!("{} [{}; {}]", c.name, c.category, c.subcategories))
        .collect();
    let expected = [
        ("VibeVST Instrument", "Instrument|Synth"),
        ("VibeVST Effect", "Fx"),
    ];
    let matches = classes.len() == 2
        && expected.iter().all(|(name, sub)| {
            classes.iter().any(|c| {
                c.name == *name && c.subcategories == *sub && c.category == "Audio Module Class"
            })
        });
    if matches {
        Ok(found.join(", "))
    } else {
        Err(format!("classes were {found:?}"))
    }
}

fn supersaw(context: &Context, file: &str) -> Result<(PathBuf, String, Program), String> {
    let text = std::fs::read_to_string(context.examples.join("supersaw.vibe"))
        .map_err(|e| e.to_string())?;
    let entry = context.home.join(file);
    write(&entry, &text);
    let program = program(file, &text)?;
    Ok((entry, text, program))
}

pub fn instrument_matches_offline_render(context: &Context) -> Outcome {
    let (entry, text, program) = supersaw(context, "SuperSaw.vibe")?;
    let frames = seconds(3.0);
    let timeline = instrument_timeline();
    let expected = reference(&program, frames, &timeline, &[], None);
    let mut report = Vec::new();
    for wide in [true, false] {
        let mut instance = context.module.instantiate(&context.instrument)?;
        if !instance.set_state(&state("instrument", &entry, &text)) {
            return Err("setState refused the state".into());
        }
        instance.start(RATE, 512, wide, false)?;
        let produced = render(&instance, frames, 512, &timeline, None);
        if wide {
            identical(&produced, &expected).map_err(|e| format!("64-bit: {e}"))?;
        } else {
            let narrowed = expected
                .clone()
                .map(|c| c.iter().map(|v| f64::from(*v as f32)).collect());
            identical(&produced, &narrowed).map_err(|e| format!("32-bit: {e}"))?;
        }
        report.push(if wide { "64-bit" } else { "32-bit" });
    }
    Ok(format!(
        "{} s of SuperSaw with 26 notes and voice stealing, peak {:.1} dB, bit-identical to vibe render in {}",
        frames as f64 / RATE,
        db(peak(&expected, 0, frames)),
        report.join(" and ")
    ))
}

pub fn block_sizes(context: &Context) -> Outcome {
    let (entry, text, program) = supersaw(context, "SuperSaw Blocks.vibe")?;
    let frames = seconds(2.0);
    let timeline = instrument_timeline();
    let expected = reference(&program, frames, &timeline, &[], None);
    for block in [1, 37, 64, 512] {
        let mut instance = context.module.instantiate(&context.instrument)?;
        instance.set_state(&state("instrument", &entry, &text));
        instance.start(RATE, block, true, false)?;
        let produced = render(&instance, frames, block, &timeline, None);
        identical(&produced, &expected).map_err(|e| format!("block size {block}: {e}"))?;
    }
    Ok("block sizes 1, 37, 64 and 512 give output bit-identical to vibe render".into())
}

pub fn effect_automation(context: &Context) -> Outcome {
    let text =
        std::fs::read_to_string(context.examples.join("filter.vibe")).map_err(|e| e.to_string())?;
    let entry = context.home.join("Filter.vibe");
    write(&entry, &text);
    let program = program("Filter.vibe", &text)?;
    let mut instance = context.module.instantiate(&context.effect)?;
    instance.set_state(&state("effect", &entry, &text));
    instance.start(RATE, 256, true, false)?;
    let slots: Vec<(u32, usize)> = ["mode", "cutoff", "resonance"]
        .iter()
        .map(|name| Ok((slot_of(&instance, name)?, param_index(&program, name))))
        .collect::<Result<_, String>>()?;
    let frames = seconds(2.0);
    let mut seed: u64 = 0x2545F4914F6CDD1D;
    let mut noise = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    };
    let input: Vec<[f64; 2]> = (0..frames).map(|_| [noise(), noise()]).collect();
    let cutoff = slots[1].0;
    let mut timeline: Vec<Timed> = (0..frames / 300)
        .map(|k| Timed {
            at: k * 300 + (k * 7) % 256,
            what: What::Param(cutoff, (k as f64 * 0.37).sin().abs()),
        })
        .collect();
    timeline.push(Timed {
        at: seconds(0.5) + 3,
        what: What::Param(slots[2].0, 0.9),
    });
    timeline.push(Timed {
        at: seconds(1.0) + 100,
        what: What::Param(slots[0].0, 1.0 / 3.0),
    });
    timeline.sort_by_key(|t| t.at);
    let produced = render(&instance, frames, 256, &timeline, Some(&input));
    let expected = reference(&program, frames, &timeline, &slots, Some(&input));
    identical(&produced, &expected)?;
    Ok(format!(
        "{} cutoff points, a resonance and a mode change inside 256-sample blocks: bit-identical to vibe render",
        timeline.len() - 2
    ))
}

pub fn sustain_pedal(context: &Context) -> Outcome {
    let entry = context.home.join("Sine Sustain.vibe");
    write(&entry, SINE);
    let program = program("Sine.vibe", SINE)?;
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.set_state(&state("instrument", &entry, SINE));
    instance.start(RATE, 128, true, false)?;
    let timeline = vec![
        Timed {
            at: 0,
            what: What::On(57, 0.9),
        },
        Timed {
            at: seconds(0.1) + 5,
            what: What::Param(SUSTAIN_ID, 1.0),
        },
        Timed {
            at: seconds(0.2),
            what: What::Off(57),
        },
        Timed {
            at: seconds(0.6) + 11,
            what: What::Param(SUSTAIN_ID, 0.0),
        },
    ];
    let frames = seconds(1.0);
    let produced = render(&instance, frames, 128, &timeline, None);
    identical(
        &produced,
        &reference(&program, frames, &timeline, &[], None),
    )?;
    let held = peak(&produced, seconds(0.4), seconds(0.55));
    let after = peak(&produced, seconds(0.95), frames);
    if db(held) < -20.0 || after > 1e-4 {
        return Err(format!(
            "held at {:.1} dB, after release {:.1} dB",
            db(held),
            db(after)
        ));
    }
    Ok(format!(
        "CC64 parameter holds the note at {:.1} dB after note-off and releases it to {:.0} dB; matches vibe render",
        db(held),
        db(after)
    ))
}

fn paced(
    instance: &Instance,
    block: usize,
    frames: usize,
    timeline: &[Timed],
    mut at_block: impl FnMut(usize, Instant),
) -> ([Vec<f64>; 2], Vec<Instant>) {
    let mut out = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut starts = Vec::new();
    let began = Instant::now();
    let mut start = 0;
    while start < frames {
        let deadline = began + Duration::from_secs_f64(start as f64 / RATE);
        while Instant::now() < deadline {
            pump(0.001);
        }
        let now = Instant::now();
        at_block(start, now);
        starts.push(now);
        let (notes, params) = block_of(timeline, start, block);
        let produced = instance.process(&Block {
            frames: block,
            input: None,
            notes,
            params,
        });
        out[0].extend_from_slice(&produced[0]);
        out[1].extend_from_slice(&produced[1]);
        start += block;
    }
    (out, starts)
}

pub fn hot_reload_latency(context: &Context) -> Outcome {
    let (entry, text, old_program) = supersaw(context, "SuperSaw Reload.vibe")?;
    let changed = text.replace(
        "attack: 1ms, decay: 400ms, sustain: 0.0",
        "attack: 1ms, decay: 1500ms, sustain: 0.0",
    );
    if changed == text {
        return Err("the sweep decay line was not found in supersaw.vibe".into());
    }
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.set_state(&state("instrument", &entry, &text));
    instance.start(RATE, 256, true, true)?;
    let restarts_before = settled_restarts(&instance);
    let block = 256;
    let frames = seconds(1.6);
    let timeline: Vec<Timed> = [48, 55, 60, 64]
        .iter()
        .map(|p| Timed {
            at: 0,
            what: What::On(*p, 0.8),
        })
        .collect();
    let mut written = None;
    let (produced, starts) = paced(&instance, block, frames, &timeline, |start, now| {
        if written.is_none() && start >= seconds(0.5) {
            write(&entry, &changed);
            written = Some(now);
        }
    });
    let written = written.ok_or("the file was never rewritten")?;
    let old = reference(&old_program, frames, &timeline, &[], None);
    let swap =
        first_difference(&produced, &old).ok_or("the output never changed after the edit")?;
    let heard = starts[swap / block].duration_since(written);
    let window = (swap + seconds(0.1), swap + seconds(0.4));
    let difference = peak(
        &[
            produced[0][window.0..window.1]
                .iter()
                .zip(&old[0][window.0..window.1])
                .map(|(a, b)| a - b)
                .collect(),
            produced[1][window.0..window.1]
                .iter()
                .zip(&old[1][window.0..window.1])
                .map(|(a, b)| a - b)
                .collect(),
        ],
        0,
        window.1 - window.0,
    );
    let notified = wait_until(Duration::from_secs(1), || {
        instance.restarts()[restarts_before..].contains(&TITLES_AND_VALUES)
    });
    let report = status(&entry);
    let compile_ms = report["compile_ms"].as_f64().unwrap_or(f64::NAN);
    if report["health"] != "playing" {
        return Err(format!("status after reload: {report}"));
    }
    if !notified {
        return Err(format!(
            "no restartComponent(titles|values); saw {:?}",
            instance.restarts()
        ));
    }
    if heard > Duration::from_millis(200) {
        return Err(format!("the edit was heard after {} ms", heard.as_millis()));
    }
    if db(difference) < -40.0 {
        return Err(format!(
            "the new program sounds the same: difference {:.1} dB",
            db(difference)
        ));
    }
    Ok(format!(
        "sweep decay 400 ms → 1500 ms during a held chord: heard {} ms after the save (compile {compile_ms:.1} ms), output differs by {:.1} dB peak afterwards, host told to refresh parameters",
        heard.as_millis(),
        db(difference)
    ))
}

fn swap_with_wait(
    instance: &Instance,
    entry: &Path,
    new_text: &str,
    frames: usize,
    switch_at: usize,
    timeline: &[Timed],
) -> Result<[Vec<f64>; 2], String> {
    let block = 128;
    let mut out = [Vec::with_capacity(frames), Vec::with_capacity(frames)];
    let mut start = 0;
    while start < frames {
        if start == switch_at {
            let restarts_before = settled_restarts(instance);
            write(entry, new_text);
            let loaded = wait_until(Duration::from_secs(2), || {
                instance.restarts()[restarts_before..].contains(&TITLES_AND_VALUES)
            });
            if !loaded {
                return Err(format!("no reload; status {}", status(entry)));
            }
            pump(0.05);
        }
        let (notes, params) = block_of(timeline, start, block);
        let produced = instance.process(&Block {
            frames: block,
            input: None,
            notes,
            params,
        });
        out[0].extend_from_slice(&produced[0]);
        out[1].extend_from_slice(&produced[1]);
        start += block;
    }
    Ok(out)
}

pub fn crossfade_has_no_click(context: &Context) -> Outcome {
    let entry = context.home.join("Sine Crossfade.vibe");
    write(&entry, SINE);
    let old_program = program("Sine.vibe", SINE)?;
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.set_state(&state("instrument", &entry, SINE));
    instance.start(RATE, 128, true, false)?;
    let timeline = vec![Timed {
        at: 0,
        what: What::On(57, 0.9),
    }];
    let frames = seconds(1.2);
    let switch_at = 128 * 200;
    let produced = swap_with_wait(
        &instance,
        &entry,
        SINE_BRIGHTER,
        frames,
        switch_at,
        &timeline,
    )?;
    let old = reference(&old_program, frames, &timeline, &[], None);
    let differs = first_difference(&produced, &old).ok_or("the program never switched")?;
    let swap = differs - differs % 128;
    if swap != switch_at {
        return Err(format!(
            "switched at sample {differs}, expected the block at {switch_at}"
        ));
    }
    let before = max_step(&produced, swap - seconds(0.2), swap);
    let during = max_step(&produced, swap, swap + seconds(0.05));
    let after = max_step(&produced, swap + seconds(0.1), swap + seconds(0.3));
    let brighter = program("Brighter.vibe", SINE_BRIGHTER)?;
    let steady_brighter = reference(&brighter, swap + 1, &timeline, &[], None);
    let hard_cut = (produced[0][swap - 1] - steady_brighter[0][swap]).abs();
    let limit = 1.5 * before.max(after);
    if during > limit {
        return Err(format!(
            "largest step during the crossfade {during:.5} exceeds {limit:.5} (steady {before:.5} before, {after:.5} after)"
        ));
    }
    Ok(format!(
        "largest sample step {during:.4} during the 20 ms crossfade vs {before:.4} before and {after:.4} after; an instant switch would step {hard_cut:.3}"
    ))
}

pub fn broken_edit_keeps_playing(context: &Context) -> Outcome {
    let entry = context.home.join("Sine Broken.vibe");
    write(&entry, SINE);
    let old_program = program("Sine.vibe", SINE)?;
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.set_state(&state("instrument", &entry, SINE));
    instance.start(RATE, 128, true, false)?;
    let timeline = vec![Timed {
        at: 0,
        what: What::On(60, 0.7),
    }];
    let frames = seconds(0.6);
    let broken = SINE.replace("attack: 5ms", "attack: 5");
    let mut out = [Vec::new(), Vec::new()];
    let mut start = 0;
    let mut diagnostic = String::new();
    while start < frames {
        if start == 128 * 100 {
            write(&entry, &broken);
            let failed = wait_until(Duration::from_secs(2), || {
                status(&entry)["health"] == "error"
            });
            let report = status(&entry);
            if !failed {
                return Err(format!("the broken file was not reported: {report}"));
            }
            diagnostic = format!(
                "{} at line {}: {}",
                report["diagnostics"][0]["code"].as_str().unwrap_or("?"),
                report["diagnostics"][0]["line"],
                report["diagnostics"][0]["message"].as_str().unwrap_or("?")
            );
        }
        let (notes, params) = block_of(&timeline, start, 128);
        let produced = instance.process(&Block {
            frames: 128,
            input: None,
            notes,
            params,
        });
        out[0].extend_from_slice(&produced[0]);
        out[1].extend_from_slice(&produced[1]);
        start += 128;
    }
    identical(&out, &reference(&old_program, frames, &timeline, &[], None))
        .map_err(|e| format!("the old program did not keep playing: {e}"))?;
    if !diagnostic.starts_with("E0203") {
        return Err(format!("unexpected diagnostic {diagnostic}"));
    }
    write(&entry, SINE);
    let recovered = wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    });
    if !recovered {
        return Err(format!(
            "reverting the file did not clear the error: {}",
            status(&entry)
        ));
    }
    Ok(format!(
        "status file reported {diagnostic}; audio stayed bit-identical to the old program; reverting cleared the error"
    ))
}

pub fn rename_keeps_slot(context: &Context) -> Outcome {
    let before = r#"effect Rename {
    param brightness = 0.5 in 0.0 to 1.0
    param other = 0.2 in 0.0 to 1.0
    process(input: Stereo) -> Stereo {
        return input * brightness
    }
}
"#;
    let after = r#"effect Rename {
    param other = 0.2 in 0.0 to 1.0
    param added = 0.1 in 0.0 to 1.0
    param tone = 0.5 in 0.0 to 1.0 was "brightness"
    process(input: Stereo) -> Stereo {
        return input * tone
    }
}
"#;
    let entry = context.home.join("Rename.vibe");
    write(&entry, before);
    let mut instance = context.module.instantiate(&context.effect)?;
    instance.set_state(&state("effect", &entry, before));
    instance.start(RATE, 256, true, false)?;
    let slot = slot_of(&instance, "brightness")?;
    instance.process_flush(&[(slot, 0, 0.8)]);
    let restarts_before = settled_restarts(&instance);
    write(&entry, after);
    let renamed = wait_until(Duration::from_secs(2), || {
        instance.restarts()[restarts_before..].contains(&TITLES_AND_VALUES)
    });
    if !renamed {
        return Err(format!("no reload; status {}", status(&entry)));
    }
    let title = instance
        .parameter(slot as i32)
        .map(|p| p.1)
        .unwrap_or_default();
    let value = instance.value(slot);
    let added = slot_of(&instance, "added")?;
    let ones = vec![1.0; 2048];
    let produced = instance.process(&Block {
        frames: 2048,
        input: Some([&ones, &ones]),
        ..Block::default()
    });
    let last = produced[0][2047];
    if title != "tone" || value != 0.8 || last != 0.8 || added == slot {
        return Err(format!(
            "slot {slot} is now titled {title:?} with value {value}; output {last}; added took slot {added}"
        ));
    }
    let empty = instance.parameter(100).map(|p| p.1).unwrap_or_default();
    Ok(format!(
        "brightness → tone kept slot {slot}, value 0.8 and the audio gain; a new parameter took slot {added}; unused slots read {empty:?}"
    ))
}

pub fn persistence(context: &Context) -> Outcome {
    let (entry, text, program) = supersaw(context, "SuperSaw Saved.vibe")?;
    let saved = {
        let mut first = context.module.instantiate(&context.instrument)?;
        first.set_state(&state("instrument", &entry, &text));
        first.start(RATE, 256, true, false)?;
        let cutoff = slot_of(&first, "cutoff")?;
        let volume = slot_of(&first, "volume")?;
        first.process_flush(&[(cutoff, 0, 0.3), (volume, 0, 0.75)]);
        first.state()
    };
    let parsed: Value = serde_json::from_slice(&saved).map_err(|e| e.to_string())?;
    let timeline = vec![
        Timed {
            at: 0,
            what: What::On(57, 0.9),
        },
        Timed {
            at: seconds(0.5),
            what: What::Off(57),
        },
    ];
    let frames = seconds(1.0);
    let restored_output = {
        let mut second = context.module.instantiate(&context.instrument)?;
        if !second.set_state(&saved) {
            return Err("setState refused the saved state".into());
        }
        second.start(RATE, 256, true, false)?;
        let cutoff = slot_of(&second, "cutoff")?;
        let volume = slot_of(&second, "volume")?;
        if second.value(cutoff) != 0.3 || second.value(volume) != 0.75 {
            return Err(format!(
                "restored values {} and {}",
                second.value(cutoff),
                second.value(volume)
            ));
        }
        render(&second, frames, 256, &timeline, None)
    };
    let cutoff_index = param_index(&program, "cutoff");
    let volume_index = param_index(&program, "volume");
    let values = [
        (cutoff_index, program.params[cutoff_index].denormalize(0.3)),
        (volume_index, program.params[volume_index].denormalize(0.75)),
    ];
    let events: Vec<ScheduledEvent> = vec![
        ScheduledEvent {
            time: 0.0,
            event: Event::NoteOn {
                pitch: 57.0,
                velocity: f64::from(0.9f32),
            },
        },
        ScheduledEvent {
            time: 0.5,
            event: Event::NoteOff {
                pitch: 57.0,
                velocity: 0.0,
            },
        },
    ];
    let expected = render_events(
        &program,
        RATE,
        1.0,
        &values,
        &events,
        Source::Silence,
        false,
    );
    identical(
        &restored_output,
        &[expected.signal.left, expected.signal.right],
    )?;
    write(&entry, &text.replace("volume = -6dB", "volume = -9dB"));
    let mut third = context.module.instantiate(&context.instrument)?;
    third.set_state(&saved);
    third.start(RATE, 256, true, false)?;
    let flagged = wait_until(Duration::from_secs(1), || {
        status(&entry)["health"] == "changed_on_disk"
    });
    if !flagged {
        return Err(format!(
            "an edit made while closed was not flagged: {}",
            status(&entry)
        ));
    }
    let snapshot_output = render(&third, frames, 256, &timeline, None);
    identical(&snapshot_output, &restored_output)
        .map_err(|e| format!("the snapshot did not play: {e}"))?;
    write(&entry, &text.replace("volume = -6dB", "volume = -10dB"));
    let reloaded = wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    });
    if !reloaded {
        return Err(format!(
            "saving the file again did not load it: {}",
            status(&entry)
        ));
    }
    Ok(format!(
        "state is {} bytes of JSON with entry, source snapshot and {} values by name; a new instance restored cutoff and volume and rendered bit-identically to vibe render; an edit made while closed was flagged and the snapshot played until the file was saved again",
        saved.len(),
        parsed["values"].as_object().map_or(0, |v| v.len())
    ))
}

pub fn default_program_file(context: &Context) -> Outcome {
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.start(RATE, 512, true, false)?;
    let saved: Value = serde_json::from_slice(&instance.state()).map_err(|e| e.to_string())?;
    let entry = PathBuf::from(saved["entry"].as_str().ok_or("no entry in the state")?);
    if entry.parent() != Some(context.home.as_path()) {
        return Err(format!(
            "entry {} is not in {}",
            entry.display(),
            context.home.display()
        ));
    }
    let playing = wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    });
    if !playing {
        return Err(format!(
            "the default program did not load: {}",
            status(&entry)
        ));
    }
    let timeline = vec![Timed {
        at: 0,
        what: What::On(60, 0.8),
    }];
    let produced = render(&instance, seconds(0.5), 512, &timeline, None);
    let level = peak(&produced, seconds(0.1), seconds(0.5));
    if db(level) < -40.0 {
        return Err(format!(
            "the default program is silent: {:.1} dB",
            db(level)
        ));
    }
    Ok(format!(
        "a fresh instance created {:?} from the template and plays it at {:.1} dB peak",
        entry.file_name().unwrap_or_default(),
        db(level)
    ))
}

fn zero_crossing_frequency(signal: &[f64], rate: f64) -> f64 {
    let crossings: Vec<f64> = signal
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0)
        .map(|(i, w)| i as f64 + w[0] / (w[0] - w[1]))
        .collect();
    if crossings.len() < 2 {
        return 0.0;
    }
    (crossings.len() - 1) as f64 * rate / (crossings[crossings.len() - 1] - crossings[0])
}

pub fn lifecycle(context: &Context) -> Outcome {
    let text =
        std::fs::read_to_string(context.examples.join("filter.vibe")).map_err(|e| e.to_string())?;
    let entry = context.home.join("Filter Lifecycle.vibe");
    write(&entry, &text);
    for _ in 0..25 {
        let mut instance = context.module.instantiate(&context.effect)?;
        instance.set_state(&state("effect", &entry, &text));
        instance.start(RATE, 64, false, false)?;
        instance.process_flush(&[(1, 0, 0.5)]);
        let ones = vec![0.25; 64];
        for _ in 0..4 {
            let out = instance.process(&Block {
                frames: 64,
                input: Some([&ones, &ones]),
                ..Block::default()
            });
            if out.iter().flatten().any(|v| !v.is_finite()) {
                return Err("non-finite output".into());
            }
        }
        instance.stop();
        instance.start(RATE, 64, false, false)?;
    }
    let entry = context.home.join("Sine Rates.vibe");
    write(&entry, SINE);
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.set_state(&state("instrument", &entry, SINE));
    let mut measured = Vec::new();
    for rate in [44100.0, 96000.0, 48000.0] {
        instance.stop();
        instance.start(rate, 512, true, false)?;
        let frames = (0.5 * rate) as usize;
        let mut left = Vec::new();
        let mut start = 0;
        while start < frames {
            let notes = if start == 0 {
                vec![Note {
                    offset: 0,
                    pitch: 69,
                    velocity: 0.9,
                    on: true,
                }]
            } else {
                vec![]
            };
            let out = instance.process(&Block {
                frames: 512,
                notes,
                ..Block::default()
            });
            left.extend_from_slice(&out[0]);
            start += 512;
        }
        let frequency = zero_crossing_frequency(&left[(0.1 * rate) as usize..], rate);
        if (frequency - 440.0).abs() > 0.5 {
            return Err(format!("A4 measured {frequency:.2} Hz at {rate} Hz"));
        }
        measured.push(format!("{frequency:.2} Hz at {} kHz", rate / 1000.0));
        instance.process(&Block {
            frames: 16,
            notes: vec![Note {
                offset: 0,
                pitch: 69,
                velocity: 0.0,
                on: false,
            }],
            ..Block::default()
        });
    }
    Ok(format!(
        "25 create/activate/process/deactivate/terminate cycles and an empty parameter flush ran cleanly; A4 measured {}",
        measured.join(", ")
    ))
}

fn default_entry(instance: &Instance) -> Result<PathBuf, String> {
    let saved: Value = serde_json::from_slice(&instance.state()).map_err(|e| e.to_string())?;
    saved["entry"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| "no entry in the state".to_string())
}

pub fn first_program_starts_at_full_level(context: &Context) -> Outcome {
    let mut instance = context.module.instantiate(&context.instrument)?;
    instance.start(RATE, 512, true, false)?;
    let entry = default_entry(&instance)?;
    if !wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    }) {
        return Err(format!(
            "the default program did not compile: {}",
            status(&entry)
        ));
    }
    let restarts_before = settled_restarts(&instance);
    write(&entry, SINE);
    let reloaded = wait_until(Duration::from_secs(2), || {
        status(&entry)["program"] == "Sine"
            && instance.restarts()[restarts_before..].contains(&TITLES_AND_VALUES)
    });
    if !reloaded {
        return Err(format!(
            "the saved program was not loaded: {}",
            status(&entry)
        ));
    }
    let program = program("Sine.vibe", SINE)?;
    let timeline = vec![Timed {
        at: 0,
        what: What::On(57, 0.9),
    }];
    let frames = seconds(0.5);
    let produced = render(&instance, frames, 512, &timeline, None);
    identical(
        &produced,
        &reference(&program, frames, &timeline, &[], None),
    )?;
    Ok("a program saved before the host's first process call plays from sample 0 without a fade-in, bit-identical to vibe render".into())
}

pub fn effect_fades_in_from_passthrough(context: &Context) -> Outcome {
    let entry = context.home.join("Mute.vibe");
    let muted = "effect Mute {\n    process(input: Stereo) -> Stereo {\n        return input * 0.0\n    }\n}\n";
    write(&entry, &muted.replace("input * 0.0", "input *"));
    let mut instance = context.module.instantiate(&context.effect)?;
    let saved = json!({"format": 1, "language": "1", "plugin": "effect", "entry": entry});
    instance.set_state(&serde_json::to_vec(&saved).expect("serializable"));
    instance.start(RATE, 128, true, false)?;
    if !wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "error"
    }) {
        return Err(format!(
            "the broken effect was not reported: {}",
            status(&entry)
        ));
    }
    let level = vec![0.5; 128];
    let input = || Block {
        frames: 128,
        input: Some([&level, &level]),
        ..Block::default()
    };
    let before = instance.process(&input());
    if before.iter().flatten().any(|v| *v != 0.5) {
        return Err("an effect without a program did not pass audio through".into());
    }
    let restarts_before = settled_restarts(&instance);
    write(&entry, muted);
    let loaded = wait_until(Duration::from_secs(2), || {
        instance.restarts()[restarts_before..].contains(&TITLES_AND_VALUES)
    });
    if !loaded {
        return Err(format!(
            "the effect program did not load: {}",
            status(&entry)
        ));
    }
    let out: Vec<f64> = (0..16)
        .flat_map(|_| instance.process(&input())[0].clone())
        .collect();
    let step = out
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max);
    let end = out[out.len() - 1];
    if out[0] != 0.5 || step > 0.001 || end != 0.0 {
        return Err(format!(
            "first sample {}, largest step {step:.5}, final level {end}",
            out[0]
        ));
    }
    Ok(format!(
        "an effect passes audio through until its first program compiles, then fades into it over 20 ms (largest step {step:.5} on a 0.5 DC input)"
    ))
}

fn reload_and_wait(instance: &Instance, entry: &Path, text: &str) -> Result<(), String> {
    let before = settled_restarts(instance);
    write(entry, text);
    if wait_until(Duration::from_secs(2), || {
        instance.restarts()[before..].contains(&TITLES_AND_VALUES)
    }) {
        Ok(())
    } else {
        Err(format!("no reload; status {}", status(entry)))
    }
}

fn settled_level(instance: &Instance) -> f64 {
    let ones = vec![1.0; 256];
    let mut last = 0.0;
    for _ in 0..8 {
        last = instance.process(&Block {
            frames: 256,
            input: Some([&ones, &ones]),
            ..Block::default()
        })[0][255];
    }
    last
}

pub fn untouched_knobs_follow_the_code(context: &Context) -> Outcome {
    let gain = |default: &str| {
        format!(
            "effect Gain {{\n    param gain = {default} in 0.0 to 1.0\n    process(input: Stereo) -> Stereo {{\n        return input * gain\n    }}\n}}\n"
        )
    };
    let entry = context.home.join("Gain.vibe");
    write(&entry, &gain("0.5"));
    let mut instance = context.module.instantiate(&context.effect)?;
    instance.set_state(&state("effect", &entry, &gain("0.5")));
    instance.start(RATE, 256, true, false)?;
    let before = settled_level(&instance);
    reload_and_wait(&instance, &entry, &gain("0.25"))?;
    let followed = settled_level(&instance);
    let slot = slot_of(&instance, "gain")?;
    instance.process_flush(&[(slot, 0, 0.8)]);
    let moved = settled_level(&instance);
    reload_and_wait(&instance, &entry, &gain("0.1"))?;
    let kept = settled_level(&instance);
    if (before, followed, moved, kept) != (0.5, 0.25, 0.8, 0.8) || instance.value(slot) != 0.8 {
        return Err(format!(
            "gain went {before} → {followed} after a default change, {moved} after the host moved it, {kept} after another default change"
        ));
    }
    Ok("an untouched knob follows a new default in the code (0.5 → 0.25); once the host moves it to 0.8, a later default change leaves it at 0.8".into())
}

pub fn untouched_slots_are_released(context: &Context) -> Outcome {
    let mut fresh = context.module.instantiate(&context.instrument)?;
    fresh.start(RATE, 512, true, false)?;
    let entry = default_entry(&fresh)?;
    if !wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    }) {
        return Err(format!("the template did not load: {}", status(&entry)));
    }
    reload_and_wait(&fresh, &entry, SINE)?;
    let level = slot_of(&fresh, "level")?;
    if level != 0 {
        return Err(format!(
            "after untouched template knobs, `level` took slot {level} instead of 0"
        ));
    }

    let mut moved = context.module.instantiate(&context.instrument)?;
    moved.start(RATE, 512, true, false)?;
    let entry = default_entry(&moved)?;
    if !wait_until(Duration::from_secs(2), || {
        status(&entry)["health"] == "playing"
    }) {
        return Err(format!("the template did not load: {}", status(&entry)));
    }
    let template = std::fs::read_to_string(&entry).map_err(|e| e.to_string())?;
    let cutoff = slot_of(&moved, "cutoff")?;
    moved.process_flush(&[(cutoff, 0, 0.2)]);
    reload_and_wait(&moved, &entry, SINE)?;
    let level = slot_of(&moved, "level")?;
    let reserved = moved
        .parameter(cutoff as i32)
        .map(|p| p.1)
        .unwrap_or_default();
    reload_and_wait(&moved, &entry, &template)?;
    let back = slot_of(&moved, "cutoff")?;
    let value = moved.value(back);
    if level == cutoff || reserved != "–" || back != cutoff || (value - 0.2).abs() > 1e-9 {
        return Err(format!(
            "level took slot {level}, slot {cutoff} read {reserved:?}, cutoff came back in slot {back} at {value}"
        ));
    }
    Ok(format!(
        "untouched template knobs gave up their slots (`level` took slot 0); a moved cutoff kept slot {cutoff} while absent and came back at 0.2"
    ))
}
