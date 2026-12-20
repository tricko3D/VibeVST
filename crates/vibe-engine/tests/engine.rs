use vibe_compiler::{Options, Session};
use vibe_engine::{Engine, Event, TimedEvent};
use vibe_ir::Program;

fn example(name: &str) -> String {
    let path = format!("{}/../../examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn compile(name: &str, text: &str) -> Program {
    let session = Session::new(name, text);
    match session.compile(&Options { checks: false }) {
        Ok(compiled) => compiled.program,
        Err(diagnostics) => panic!(
            "{}",
            diagnostics
                .iter()
                .map(|d| d.render(session.sources()))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

fn param_index(program: &Program, name: &str) -> usize {
    program
        .params
        .iter()
        .position(|p| p.name == name)
        .expect("parameter exists")
}

fn render_in_blocks(
    program: &Program,
    block: usize,
    length: usize,
    events: &[(usize, Event)],
) -> Vec<[f64; 2]> {
    let mut engine = Engine::new(program.clone(), 48000.0, false);
    let input: Vec<[f64; 2]> = (0..length)
        .map(|i| {
            let x = (i as f64 * 0.05).sin();
            [x, -x]
        })
        .collect();
    let mut output = vec![[0.0; 2]; length];
    let mut start = 0;
    while start < length {
        let end = (start + block).min(length);
        let local: Vec<TimedEvent> = events
            .iter()
            .filter(|(at, _)| *at >= start && *at < end)
            .map(|(at, event)| TimedEvent {
                offset: at - start,
                event: *event,
            })
            .collect();
        engine.process_block(&input[start..end], &mut output[start..end], &local);
        start = end;
    }
    output
}

#[test]
fn output_is_bit_identical_across_buffer_sizes() {
    let program = compile("supersaw.vibe", &example("supersaw.vibe"));
    let cutoff = param_index(&program, "cutoff");
    let volume = param_index(&program, "volume");
    let events = vec![
        (
            0,
            Event::NoteOn {
                pitch: 60.0,
                velocity: 0.8,
            },
        ),
        (
            1001,
            Event::NoteOn {
                pitch: 64.0,
                velocity: 0.5,
            },
        ),
        (
            2333,
            Event::Param {
                index: cutoff,
                value: 500.0,
            },
        ),
        (
            4100,
            Event::Param {
                index: volume,
                value: 0.25,
            },
        ),
        (
            9001,
            Event::NoteOff {
                pitch: 60.0,
                velocity: 0.0,
            },
        ),
        (
            12345,
            Event::NoteOn {
                pitch: 67.0,
                velocity: 1.0,
            },
        ),
        (
            20000,
            Event::NoteOff {
                pitch: 64.0,
                velocity: 0.0,
            },
        ),
        (
            20000,
            Event::NoteOff {
                pitch: 67.0,
                velocity: 0.0,
            },
        ),
    ];
    let length = 30000;
    let reference = render_in_blocks(&program, 1, length, &events);
    assert!(
        reference.iter().any(|f| f[0].abs() > 0.01),
        "the render is not silent"
    );
    for block in [37, 64, 512] {
        let other = render_in_blocks(&program, block, length, &events);
        let identical = reference
            .iter()
            .zip(&other)
            .all(|(a, b)| a[0].to_bits() == b[0].to_bits() && a[1].to_bits() == b[1].to_bits());
        assert!(identical, "block size {block} differs from block size 1");
    }
}

#[test]
fn effects_are_bit_identical_across_buffer_sizes() {
    let program = compile("filter.vibe", &example("filter.vibe"));
    let cutoff = param_index(&program, "cutoff");
    let events: Vec<(usize, Event)> = (0..40)
        .map(|i| {
            (
                i * 500 + 7,
                Event::Param {
                    index: cutoff,
                    value: 100.0 + 400.0 * i as f64,
                },
            )
        })
        .collect();
    let reference = render_in_blocks(&program, 1, 20000, &events);
    for block in [37, 64, 512] {
        assert_eq!(
            reference
                .iter()
                .map(|f| (f[0].to_bits(), f[1].to_bits()))
                .collect::<Vec<_>>(),
            render_in_blocks(&program, block, 20000, &events)
                .iter()
                .map(|f| (f[0].to_bits(), f[1].to_bits()))
                .collect::<Vec<_>>(),
            "block size {block}"
        );
    }
}

#[test]
fn cutoff_automation_stays_finite_and_bounded() {
    let program = compile("filter.vibe", &example("filter.vibe"));
    let cutoff = param_index(&program, "cutoff");
    let resonance = param_index(&program, "resonance");
    let mut engine = Engine::new(program, 48000.0, true);
    engine.handle(Event::Param {
        index: resonance,
        value: 0.95,
    });
    let mut peak: f64 = 0.0;
    for i in 0..96000usize {
        if i % 32 == 0 {
            let phase = i as f64 / 96000.0;
            engine.handle(Event::Param {
                index: cutoff,
                value: 20.0 * 1000f64.powf((phase * 8.0).sin().abs()),
            });
        }
        let x = if i % 97 < 48 { 0.5 } else { -0.5 };
        let out = engine.tick([x, x]);
        assert!(
            out[0].is_finite() && out[1].is_finite(),
            "non-finite output at sample {i}"
        );
        peak = peak.max(out[0].abs());
    }
    assert!(peak < 20.0, "peak {peak} suggests instability");
    assert!(engine.failures().is_empty(), "{:?}", engine.failures());
}

#[test]
fn voices_are_stolen_and_freed() {
    let program = compile("supersaw.vibe", &example("supersaw.vibe"));
    let mut engine = Engine::new(program, 48000.0, false);
    for pitch in 40..60 {
        engine.handle(Event::NoteOn {
            pitch: pitch as f64,
            velocity: 0.7,
        });
        engine.tick([0.0; 2]);
    }
    assert_eq!(engine.active_voices(), 16);
    for pitch in 40..60 {
        engine.handle(Event::NoteOff {
            pitch: pitch as f64,
            velocity: 0.0,
        });
    }
    for _ in 0..48000 {
        engine.tick([0.0; 2]);
    }
    assert_eq!(
        engine.active_voices(),
        0,
        "released voices end after their release and 20 ms of silence"
    );
}

#[test]
fn sustain_pedal_holds_the_gate() {
    let program = compile("supersaw.vibe", &example("supersaw.vibe"));
    let mut engine = Engine::new(program, 48000.0, false);
    engine.handle(Event::Sustain(true));
    engine.handle(Event::NoteOn {
        pitch: 60.0,
        velocity: 0.7,
    });
    for _ in 0..4800 {
        engine.tick([0.0; 2]);
    }
    engine.handle(Event::NoteOff {
        pitch: 60.0,
        velocity: 0.0,
    });
    for _ in 0..96000 {
        engine.tick([0.0; 2]);
    }
    assert_eq!(
        engine.active_voices(),
        1,
        "the pedal keeps the note sounding"
    );
    engine.handle(Event::Sustain(false));
    for _ in 0..48000 {
        engine.tick([0.0; 2]);
    }
    assert_eq!(engine.active_voices(), 0);
}

#[test]
fn smoothed_parameters_ramp_without_steps() {
    let program = compile(
        "gain.vibe",
        "effect Gain {\n    param gain = 0dB in -60dB to 0dB smooth 20ms\n    process(input: Stereo) -> Stereo {\n        return input * gain\n    }\n}\n",
    );
    let mut engine = Engine::new(program, 48000.0, false);
    for _ in 0..64 {
        engine.tick([1.0, 1.0]);
    }
    engine.handle(Event::Param {
        index: 0,
        value: 0.001,
    });
    let outputs: Vec<f64> = (0..2000).map(|_| engine.tick([1.0, 1.0])[0]).collect();
    let largest_step = outputs
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f64::max);
    assert!(largest_step < 1.0 / 900.0, "largest step {largest_step}");
    assert!(
        (outputs[1999] - 0.001).abs() < 1e-12,
        "the ramp reaches its target after 20 ms"
    );
}

#[test]
fn unsmoothed_parameters_change_on_the_control_tick() {
    let program = compile(
        "gain.vibe",
        "effect Gain {\n    param gain = 1.0 in 0.0 to 1.0\n    process(input: Stereo) -> Stereo {\n        return input * gain\n    }\n}\n",
    );
    let mut engine = Engine::new(program, 48000.0, false);
    for _ in 0..40 {
        engine.tick([1.0, 1.0]);
    }
    engine.handle(Event::Param {
        index: 0,
        value: 0.5,
    });
    let outputs: Vec<f64> = (40..70).map(|_| engine.tick([1.0, 1.0])[0]).collect();
    assert!(
        outputs[..24].iter().all(|v| *v == 1.0),
        "unchanged until sample 64"
    );
    assert!(
        outputs[24..].iter().all(|v| *v == 0.5),
        "changed from sample 64"
    );
}

#[test]
fn notes_start_at_their_exact_sample() {
    let program = compile(
        "click.vibe",
        "instrument Click {\n    voice(note: Note) -> Stereo {\n        return if note.gate { 1.0 } else { 0.0 }\n    }\n}\n",
    );
    let mut engine = Engine::new(program, 48000.0, false);
    let mut output = vec![[0.0; 2]; 100];
    engine.process_block(
        &[],
        &mut output,
        &[TimedEvent {
            offset: 45,
            event: Event::NoteOn {
                pitch: 60.0,
                velocity: 1.0,
            },
        }],
    );
    assert_eq!(output[44][0], 0.0);
    assert_eq!(output[45][0], 1.0);
}

fn effect_response(text: &str, input: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let program = compile("lines.vibe", text);
    let mut engine = Engine::new(program, 48000.0, false);
    let mut output = vec![[0.0; 2]; input.len()];
    engine.process_block(input, &mut output, &[]);
    output
}

fn impulses(length: usize, at: &[(usize, [f64; 2])]) -> Vec<[f64; 2]> {
    let mut input = vec![[0.0; 2]; length];
    for &(index, value) in at {
        input[index] = value;
    }
    input
}

fn nonzero(output: &[[f64; 2]], channel: usize) -> Vec<(usize, f64)> {
    output
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame[channel] != 0.0)
        .map(|(index, frame)| (index, frame[channel]))
        .collect()
}

#[test]
fn a_delay_line_delays_by_its_read_time_whether_read_before_or_after_the_write() {
    let output = effect_response(
        "effect Echo {\n    process(input: Stereo) -> Stereo {\n        state line = delayline(100ms)\n        let late = line.read(10ms)\n        line.write(input.left)\n        let early = line.read(1ms)\n        return Stereo(late, early)\n    }\n}\n",
        &impulses(1000, &[(3, [1.0, 1.0])]),
    );
    assert_eq!(nonzero(&output, 0), vec![(483, 1.0)]);
    assert_eq!(nonzero(&output, 1), vec![(51, 1.0)]);
}

#[test]
fn fractional_reads_interpolate_between_neighbours() {
    let output = effect_response(
        "effect Half {\n    process(input: Stereo) -> Stereo {\n        state line = delayline(10ms)\n        line.write(input.left)\n        return Stereo(line.read(2.5 / samplerate), line.read_cubic(2.0 / samplerate))\n    }\n}\n",
        &impulses(16, &[(0, [1.0, 1.0])]),
    );
    assert_eq!(nonzero(&output, 0), vec![(2, 0.5), (3, 0.5)]);
    assert_eq!(nonzero(&output, 1), vec![(2, 1.0)]);
}

#[test]
fn a_write_inside_a_branch_only_lands_when_the_branch_runs() {
    let output = effect_response(
        "effect Gate {\n    process(input: Stereo) -> Stereo {\n        state line = delayline(10ms)\n        if input.left > 0.5 {\n            line.write(input.left)\n        }\n        let y = line.read(1.0 / samplerate)\n        return Stereo(y, y)\n    }\n}\n",
        &impulses(16, &[(2, [1.0, 1.0]), (6, [0.3, 0.3])]),
    );
    assert_eq!(nonzero(&output, 0), vec![(3, 1.0)]);
}

#[test]
fn each_delay_line_in_an_array_is_its_own() {
    let output = effect_response(
        "effect Pair {\n    process(input: Stereo) -> Stereo {\n        state lines = [delayline(10ms); 2]\n        lines[0].write(input.left)\n        lines[1].write(input.right)\n        return Stereo(lines[0].read(2.0 / samplerate), lines[1].read(4.0 / samplerate))\n    }\n}\n",
        &impulses(16, &[(0, [1.0, -1.0])]),
    );
    assert_eq!(nonzero(&output, 0), vec![(2, 1.0)]);
    assert_eq!(nonzero(&output, 1), vec![(4, -1.0)]);
}

#[test]
fn reads_clamp_to_the_line_length() {
    let output = effect_response(
        "effect Clamp {\n    process(input: Stereo) -> Stereo {\n        state line = delayline(1ms)\n        line.write(input.left)\n        return Stereo(line.read(1s), line.read(0s))\n    }\n}\n",
        &impulses(200, &[(0, [1.0, 1.0])]),
    );
    assert_eq!(nonzero(&output, 0), vec![(48, 1.0)]);
    assert_eq!(nonzero(&output, 1), vec![(1, 1.0)]);
}
