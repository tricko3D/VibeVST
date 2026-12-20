use std::fmt::Write;
use vibe_ir::{Body, Input, Inst, ParamRange, PluginKind, Program};

fn input_text(input: Input, program: &Program) -> String {
    match input {
        Input::AudioIn(channel) => format!("audio_in {channel}"),
        Input::VoiceSum(channel) => format!("voice_sum {channel}"),
        Input::Param(index) => format!(
            "param {}",
            program
                .params
                .get(index as usize)
                .map(|p| p.name.as_str())
                .unwrap_or("?")
        ),
        Input::SampleRate => "samplerate".into(),
        Input::Note(field) => format!("note.{}", format!("{field:?}").to_lowercase()),
    }
}

fn body_text(out: &mut String, title: &str, body: &Body, program: &Program) {
    let _ = writeln!(
        out,
        "\n{title}: {} instructions, {} state slots",
        body.insts.len(),
        body.state_init.len()
    );
    for (slot, (name, init)) in body.state_names.iter().zip(&body.state_init).enumerate() {
        let _ = writeln!(out, "  state {slot} {name} = %{}", init.0);
    }
    for (line, seconds) in body.delay_lines.iter().enumerate() {
        let _ = writeln!(out, "  line {line} up to {seconds} s");
    }
    for (index, (inst, rate)) in body.insts.iter().zip(&body.rates).enumerate() {
        let text = match inst {
            Inst::Const(value) => format!("const {value}"),
            Inst::Input(input) => input_text(*input, program),
            Inst::LoadState(slot) => format!("load {slot}"),
            Inst::StoreState(slot, value) => format!("store {slot} %{}", value.0),
            Inst::Unary(op, a) => format!("{} %{}", format!("{op:?}").to_lowercase(), a.0),
            Inst::Binary(op, a, b) => {
                format!("{} %{} %{}", format!("{op:?}").to_lowercase(), a.0, b.0)
            }
            Inst::Select(c, a, b) => format!("select %{} %{} %{}", c.0, a.0, b.0),
            Inst::Noise(slot) => format!("noise {slot}"),
            Inst::DelayRead(line, delay, interpolation) => format!(
                "read {} line {line} %{}",
                format!("{interpolation:?}").to_lowercase(),
                delay.0
            ),
            Inst::DelayWrite(line, value) => format!("write line {line} %{}", value.0),
            Inst::Assert(cond, site) => format!("assert %{} site {site}", cond.0),
        };
        let _ = writeln!(
            out,
            "  %{index:<4} {:<8} {text}",
            format!("{rate:?}").to_lowercase()
        );
    }
    let _ = writeln!(
        out,
        "  outputs %{} %{}",
        body.outputs[0].0, body.outputs[1].0
    );
    if let Some(done) = body.done_when {
        let _ = writeln!(out, "  done when %{}", done.0);
    }
}

pub fn program_text(program: &Program) -> String {
    let mut out = String::new();
    let kind = match program.kind {
        PluginKind::Instrument => format!(
            "instrument, {} voices, steal {:?}",
            program.voices, program.steal
        )
        .to_lowercase(),
        PluginKind::Effect => format!("effect, {} input channel(s)", program.input_channels),
    };
    let _ = writeln!(
        out,
        "program {} ({kind}), IR version {}",
        program.name, program.ir_version
    );
    for (index, param) in program.params.iter().enumerate() {
        let range = match &param.range {
            ParamRange::Continuous { min, max, log } => {
                format!("{min} to {max}{}", if *log { " log" } else { "" })
            }
            ParamRange::Integer { min, max } => format!("{min} to {max}"),
            ParamRange::Choice { labels, .. } => labels.join(" | "),
            ParamRange::Toggle => "on | off".into(),
        };
        let smooth = param
            .smooth_seconds
            .map(|s| format!(" smooth {s}s"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "  param {index} {} = {} in {range}{smooth}",
            param.name,
            param.format(param.default)
        );
    }
    if let Some(voice) = &program.voice {
        body_text(&mut out, "voice", voice, program);
    }
    if let Some(process) = &program.process {
        body_text(&mut out, "process", process, program);
    }
    for (site, assert) in program.asserts.iter().enumerate() {
        let _ = writeln!(
            out,
            "  site {site}: {} ({})",
            assert.message, assert.location
        );
    }
    out
}
