use vibe_compiler::{Compiled, ConditionStatus, Diagnostic, Options, Session};
use vibe_ir::{Inst, Rate, UnOp};

fn compile(text: &str) -> Result<Compiled, Vec<Diagnostic>> {
    Session::new("test.vibe", text).compile(&Options { checks: true })
}

fn first_error(text: &str) -> Diagnostic {
    match compile(text) {
        Ok(_) => panic!("expected an error"),
        Err(mut diagnostics) => diagnostics.remove(0),
    }
}

fn effect(body: &str) -> String {
    format!(
        "effect Test {{\n    param cutoff = 1kHz in 20Hz to 20kHz log\n    process(input: Stereo) -> Stereo {{\n{body}\n    }}\n}}\n"
    )
}

#[test]
fn every_example_compiles() {
    let dir = format!("{}/../../examples", env!("CARGO_MANIFEST_DIR"));
    let mut count = 0;
    for entry in std::fs::read_dir(&dir).expect("examples folder") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "vibe") {
            let text = std::fs::read_to_string(&path).expect("readable");
            let session = Session::new(&path.display().to_string(), &text);
            if let Err(diagnostics) = session.compile(&Options { checks: true }) {
                panic!(
                    "{}",
                    diagnostics
                        .iter()
                        .map(|d| d.render(session.sources()))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
            count += 1;
        }
    }
    assert!(count >= 4);
}

#[test]
fn a_plain_number_where_a_time_is_expected_suggests_units() {
    let error = first_error(
        "instrument Pluck {\n    voice(note: Note) -> Stereo {\n        return sine(note.freq) * adsr(note.gate, attack: 10, decay: 1s, sustain: 0.5, release: 1s)\n    }\n}\n",
    );
    assert_eq!(error.code, "E0203");
    assert_eq!(error.message, "expected a Time, found a plain number");
    assert_eq!(error.help.as_deref(), Some("add a unit: `10ms` or `1s`"));
}

#[test]
fn adding_a_frequency_to_a_time_is_an_error() {
    let error = first_error(&effect("        return input * (cutoff + 10ms / 1s)"));
    assert_eq!(error.code, "E0203");
}

#[test]
fn unknown_names_suggest_the_closest_one() {
    let error = first_error(&effect("        return lowpass(input, cutof)"));
    assert_eq!(error.code, "E0201");
    assert_eq!(error.help.as_deref(), Some("did you mean `cutoff`?"));
}

#[test]
fn decibel_literals_are_linear_gains() {
    let compiled = compile("effect Gain {\n    param gain = -6dB in -24dB to 0dB\n    process(input: Stereo) -> Stereo {\n        return input * gain\n    }\n}\n").expect("compiles");
    let default = compiled.program.params[0].default;
    assert!((default - 0.501_187).abs() < 1e-6, "{default}");
    assert_eq!(compiled.program.params[0].format(default), "-6.0 dB");
}

#[test]
fn recursion_is_rejected() {
    let error = first_error(&format!(
        "fn loop_forever(x: float) -> float {{\n    return loop_forever(x)\n}}\n{}",
        effect("        return input * loop_forever(1.0)")
    ));
    assert_eq!(error.code, "E0206");
}

#[test]
fn state_initializers_cannot_read_audio() {
    let error = first_error(&format!(
        "fn hold(x: float) -> float {{\n    state y = x\n    return y\n}}\n{}",
        effect("        return hold(input)")
    ));
    assert_eq!(error.code, "E0221");
}

#[test]
fn contracts_are_proved_from_parameter_ranges() {
    let compiled = compile(&effect("        return lowpass(input, cutoff)")).expect("compiles");
    let site = compiled
        .sites
        .iter()
        .find(|s| s.text == "cutoff > 0Hz")
        .expect("site");
    assert_eq!(site.status(), ConditionStatus::Proved);
}

#[test]
fn contracts_that_cannot_hold_block_the_build() {
    let error = first_error(&effect("        return lowpass(input, cutoff - 30kHz)"));
    assert_eq!(error.code, "E0301");
}

#[test]
fn unproved_contracts_become_run_time_checks() {
    let compiled = compile(&format!(
        "fn shape(x: float) -> float\n    ensures {{ result in -1.0 to 1.0 }}\n{{\n    return x * 2.0\n}}\n{}",
        effect("        return shape(input)")
    ))
    .expect("compiles");
    let site = compiled
        .sites
        .iter()
        .find(|s| s.text == "result in -1.0 to 1.0")
        .expect("site");
    assert_eq!(site.status(), ConditionStatus::Tested);
    let process = compiled.program.process.as_ref().expect("process");
    assert!(process.insts.iter().any(|i| matches!(i, Inst::Assert(..))));
}

#[test]
fn checks_cost_nothing_when_disabled() {
    let text = format!(
        "fn shape(x: float) -> float\n    ensures {{ result in -1.0 to 1.0 }}\n{{\n    return x * 2.0\n}}\n{}",
        effect("        return shape(input)")
    );
    let compiled = Session::new("t.vibe", &text)
        .compile(&Options { checks: false })
        .expect("compiles");
    let process = compiled.program.process.as_ref().expect("process");
    assert!(!process.insts.iter().any(|i| matches!(i, Inst::Assert(..))));
}

#[test]
fn coefficients_that_depend_on_a_knob_run_at_control_rate() {
    let compiled = compile(&effect("        return lowpass(input, cutoff)")).expect("compiles");
    let process = compiled.program.process.as_ref().expect("process");
    let tan = process
        .insts
        .iter()
        .position(|i| matches!(i, Inst::Unary(UnOp::Tan, _)))
        .expect("a tan");
    assert_eq!(process.rates[tan], Rate::Control);
}

#[test]
fn each_call_site_gets_its_own_state() {
    let one = compile(&effect("        return onepole(input, cutoff)")).expect("compiles");
    let two = compile(&effect(
        "        return onepole(onepole(input, cutoff), cutoff)",
    ))
    .expect("compiles");
    let slots = |c: &Compiled| {
        c.program
            .process
            .as_ref()
            .map(|b| b.state_init.len())
            .unwrap_or(0)
    };
    assert_eq!(slots(&one), 2, "one filter per channel");
    assert_eq!(slots(&two), 4);
    let names = &two.program.process.as_ref().expect("process").state_names;
    assert!(
        names.contains(&"Test/process/onepole#1/y".to_string()),
        "{names:?}"
    );
}

#[test]
fn choices_compare_by_name() {
    let error = first_error(
        "effect Test {\n    param mode = \"soft\" in [\"soft\", \"hard\"]\n    process(input: Stereo) -> Stereo {\n        if mode == \"hrad\" {\n            return input\n        }\n        return -input\n    }\n}\n",
    );
    assert_eq!(error.code, "E0214");
    assert_eq!(error.help.as_deref(), Some("did you mean \"hard\"?"));
}

#[test]
fn missing_returns_are_reported() {
    let error = first_error(&effect(
        "        if cutoff > 100Hz {\n            return input\n        }",
    ));
    assert_eq!(error.code, "E0224");
}

#[test]
fn parse_errors_point_at_the_token() {
    let error = first_error(
        "effect Test {\n    process(input: Stereo) -> Stereo {\n        return input *\n    }\n}\n",
    );
    assert_eq!(error.code, "E0100");
}

#[test]
fn integer_division_rounds_down_and_modulo_is_floored() {
    let compiled = compile(&format!(
        "const a = -7 / 2\nconst b = -1 % 8\n{}",
        effect("        assert a == -4\n        assert b == 7\n        return input")
    ))
    .expect("compiles");
    assert!(
        compiled
            .sites
            .iter()
            .all(|s| s.status() == ConditionStatus::Proved)
    );
}

#[test]
fn json_reports_have_a_stable_shape() {
    let session = Session::new("test.vibe", &effect("        return lowpass(input, cutof)"));
    let diagnostics = session.compile(&Options::default()).expect_err("fails");
    let report = diagnostics[0].report(session.sources());
    assert_eq!(
        (report.code.as_str(), report.line, report.column),
        ("E0201", 4, 31)
    );
}

#[test]
fn delay_lines_need_a_state() {
    let diagnostic = first_error(&effect(
        "        let line = delayline(10ms)\n        let y = line.read(1ms)\n        return input",
    ));
    assert_eq!(diagnostic.code, "E0905");
}

#[test]
fn delay_line_lengths_must_be_constant_and_bounded() {
    let varying = first_error(&effect(
        "        state line = delayline(1.0 / cutoff)\n        return input",
    ));
    assert_eq!(varying.code, "E0906");
    let huge = first_error(&effect(
        "        state line = delayline(30s)\n        return input",
    ));
    assert_eq!(huge.code, "E0906");
}

#[test]
fn a_state_cannot_mix_numbers_and_delay_lines() {
    let diagnostic = first_error(&effect(
        "        state both = (level: 0.0, line: delayline(10ms))\n        return input",
    ));
    assert_eq!(diagnostic.code, "E0220");
}

#[test]
fn delay_reads_take_a_time() {
    let diagnostic = first_error(&effect(
        "        state line = delayline(10ms)\n        let y = line.read(5.0)\n        return input",
    ));
    assert!(
        diagnostic.message.contains("Time") || diagnostic.message.contains("time"),
        "{}",
        diagnostic.message
    );
}

#[test]
fn delay_lines_compile_to_reads_and_one_write() {
    let compiled = compile(&effect(
        "        state line = delayline(10ms)\n        line.write(input.left)\n        line.write(input.right)\n        let y = line.read(1ms)\n        return Stereo(y, y)",
    ))
    .expect("compiles");
    let body = compiled.program.process.expect("process body");
    assert_eq!(body.delay_lines, vec![0.01]);
    let writes = body
        .insts
        .iter()
        .filter(|inst| matches!(inst, Inst::DelayWrite(..)))
        .count();
    assert_eq!(writes, 1);
}
