pub mod irtext;
pub mod midi;
pub mod render;
pub mod testing;
pub mod values;

use render::{ScheduledEvent, Source, note_events, render_events};
use serde_json::{Value as Json, json};
use std::path::{Path, PathBuf};
use testing::{Host, run_case, run_sweep, sweep_cases};
use vibe_compiler::{
    Compiled, ConditionStatus, Diagnostic, InputSpec, Options, Session, Signal, Site,
};
use vibe_ir::{PluginKind, Program};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAILED: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

pub fn load(path: &Path) -> Result<Session, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(Session::new(&path.display().to_string(), &text))
}

fn diagnostics_json(session: &Session, diagnostics: &[Diagnostic]) -> Json {
    serde_json::to_value(
        diagnostics
            .iter()
            .map(|d| d.report(session.sources()))
            .collect::<Vec<_>>(),
    )
    .unwrap_or(Json::Null)
}

fn print_diagnostics(session: &Session, diagnostics: &[Diagnostic]) {
    for diagnostic in diagnostics {
        eprintln!("{}\n", diagnostic.render(session.sources()));
    }
}

fn status_word(status: ConditionStatus) -> &'static str {
    match status {
        ConditionStatus::Proved => "proved",
        ConditionStatus::Tested => "tested",
        ConditionStatus::Failed => "failed",
        ConditionStatus::Unreached => "unreached",
    }
}

fn kind_text(program: &Program) -> String {
    match program.kind {
        PluginKind::Instrument => format!(
            "instrument, {} parameters, {} voices",
            program.params.len(),
            program.voices
        ),
        PluginKind::Effect => format!("effect, {} parameters", program.params.len()),
    }
}

fn condition_counts(sites: &[Site]) -> (usize, usize, usize) {
    let count = |status| sites.iter().filter(|s| s.status() == status).count();
    (
        count(ConditionStatus::Proved),
        count(ConditionStatus::Tested),
        count(ConditionStatus::Failed),
    )
}

fn compile(session: &Session, checks: bool, json: bool) -> Result<Compiled, i32> {
    match session.compile(&Options { checks }) {
        Ok(compiled) => {
            if !json {
                print_diagnostics(session, &compiled.warnings);
            }
            Ok(compiled)
        }
        Err(diagnostics) => {
            if json {
                println!(
                    "{}",
                    json!({ "ok": false, "diagnostics": diagnostics_json(session, &diagnostics) })
                );
            } else {
                print_diagnostics(session, &diagnostics);
                eprintln!(
                    "{} error{} in {}",
                    diagnostics.len(),
                    if diagnostics.len() == 1 { "" } else { "s" },
                    session.sources().get(session.entry()).name
                );
            }
            Err(EXIT_FAILED)
        }
    }
}

pub fn check(path: &Path, json: bool) -> i32 {
    let session = match load(path) {
        Ok(session) => session,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_USAGE;
        }
    };
    let compiled = match compile(&session, false, json) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    let program = &compiled.program;
    let (proved, tested, _) = condition_counts(&compiled.sites);
    if json {
        let conditions: Vec<Json> = compiled
            .sites
            .iter()
            .map(|site| json!({ "status": status_word(site.status()), "kind": site.kind.word(), "condition": site.text, "owner": site.owner, "location": site.location }))
            .collect();
        let params: Vec<Json> = program
            .params
            .iter()
            .map(|p| json!({ "name": p.name, "label": p.label, "default": p.format(p.default) }))
            .collect();
        println!(
            "{}",
            json!({
                "ok": true,
                "diagnostics": diagnostics_json(&session, &compiled.warnings),
                "plugin": { "name": program.name, "kind": if program.kind == PluginKind::Instrument { "instrument" } else { "effect" }, "voices": program.voices, "params": params },
                "conditions": conditions,
                "tests": session.tests().len(),
            })
        );
    } else {
        println!("{}: {}", program.name, kind_text(program));
        println!("conditions: {proved} proved, {tested} left to `vibe test`");
        for site in &compiled.sites {
            println!(
                "  {:<9} {}  ({})",
                status_word(site.status()),
                site.message(),
                site.location
            );
        }
        println!(
            "{} test{}",
            session.tests().len(),
            if session.tests().len() == 1 { "" } else { "s" }
        );
    }
    EXIT_OK
}

pub struct RenderArgs {
    pub path: PathBuf,
    pub output: PathBuf,
    pub midi: Option<PathBuf>,
    pub input: Option<PathBuf>,
    pub signal: Option<String>,
    pub notes: Vec<String>,
    pub params: Vec<String>,
    pub rate: Option<f64>,
    pub seconds: Option<f64>,
    pub checked: bool,
}

fn read_wav(path: &Path) -> Result<(Vec<[f64; 2]>, f64), String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f64> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|s| s.map(f64::from))
            .collect::<Result<_, _>>(),
        hound::SampleFormat::Int => {
            let scale = 2f64.powi(spec.bits_per_sample as i32 - 1);
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f64 / scale))
                .collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let frames = samples
        .chunks(channels.max(1))
        .map(|frame| [frame[0], *frame.get(1).unwrap_or(&frame[0])])
        .collect();
    Ok((frames, spec.sample_rate as f64))
}

fn write_wav(path: &Path, signal: &Signal) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: signal.rate.round() as u32,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    for (l, r) in signal.left.iter().zip(&signal.right) {
        writer.write_sample(*l as f32).map_err(|e| e.to_string())?;
        writer.write_sample(*r as f32).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

fn parse_signal(text: &str) -> Result<InputSpec, String> {
    let (name, argument) = text.split_once(':').unwrap_or((text, ""));
    match name {
        "silence" => Ok(InputSpec::Silence),
        "impulse" => Ok(InputSpec::Impulse),
        "noise" => Ok(InputSpec::Noise(argument.parse().unwrap_or(1))),
        "sweep" => Ok(InputSpec::Sweep {
            from: 20.0,
            to: 20000.0,
        }),
        "sine" => {
            let hz = argument
                .strip_suffix("kHz")
                .map(|k| k.parse::<f64>().map(|v| v * 1000.0))
                .or_else(|| argument.strip_suffix("Hz").map(|h| h.parse::<f64>()))
                .unwrap_or_else(|| argument.parse::<f64>())
                .map_err(|_| format!("`{text}`: write sine:440Hz or sine:1kHz"))?;
            Ok(InputSpec::Sine(hz))
        }
        _ => Err(format!(
            "unknown signal `{text}`; use sine:<freq>, noise, impulse, sweep or silence"
        )),
    }
}

fn level_db(value: f64) -> String {
    if value > 0.0 {
        format!("{:.1} dB", 20.0 * value.log10())
    } else {
        "-inf dB".into()
    }
}

pub fn render(args: &RenderArgs) -> i32 {
    let session = match load(&args.path) {
        Ok(session) => session,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_USAGE;
        }
    };
    let compiled = match compile(&session, args.checked, false) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    match render_compiled(&compiled, args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            EXIT_USAGE
        }
    }
}

fn render_compiled(compiled: &Compiled, args: &RenderArgs) -> Result<i32, String> {
    let program = &compiled.program;
    let params = args
        .params
        .iter()
        .map(|p| values::parse_param(p, &compiled.params))
        .collect::<Result<Vec<_>, _>>()?;
    let mut events: Vec<ScheduledEvent> = Vec::new();
    if let Some(midi) = &args.midi {
        let bytes =
            std::fs::read(midi).map_err(|e| format!("cannot read {}: {e}", midi.display()))?;
        events.extend(midi::read_midi(&bytes)?);
    }
    let notes = args
        .notes
        .iter()
        .map(|n| values::parse_note(n))
        .collect::<Result<Vec<_>, _>>()?;
    events.extend(note_events(&notes));
    let wav = args.input.as_ref().map(|path| read_wav(path)).transpose()?;
    let signal = args.signal.as_deref().map(parse_signal).transpose()?;
    if program.kind == PluginKind::Instrument && events.is_empty() {
        return Err("an instrument needs notes: pass --midi file.mid or --note 60:0s:1s".into());
    }
    if program.kind == PluginKind::Effect && wav.is_none() && signal.is_none() {
        return Err("an effect needs input: pass --input file.wav or --signal sine:1kHz".into());
    }
    let rate = match (args.rate, &wav) {
        (Some(rate), Some((_, wav_rate))) if (rate - wav_rate).abs() > 0.5 => {
            return Err(format!(
                "the input is {wav_rate} Hz but --rate is {rate} Hz; resampling comes later"
            ));
        }
        (Some(rate), _) => rate,
        (None, Some((_, wav_rate))) => *wav_rate,
        (None, None) => 48000.0,
    };
    let seconds = match (args.seconds, &wav) {
        (Some(seconds), _) => seconds,
        (None, Some((frames, wav_rate))) => frames.len() as f64 / wav_rate,
        (None, None) if !events.is_empty() => {
            events.iter().map(|e| e.time).fold(0.0, f64::max) + 2.0
        }
        (None, None) => 4.0,
    };
    let source = match (&wav, &signal) {
        (Some((frames, _)), _) => Source::Samples(frames),
        (None, Some(spec)) => Source::Spec(spec),
        (None, None) => Source::Silence,
    };
    let output = render_events(
        program,
        rate,
        seconds,
        &params,
        &events,
        source,
        args.checked,
    );
    write_wav(&args.output, &output.signal)?;
    println!(
        "rendered {:.2} s of {} at {} Hz to {}: peak {}, rms {}",
        seconds,
        program.name,
        rate,
        args.output.display(),
        level_db(output.signal.peak(None, None)),
        level_db(output.signal.rms(None, None))
    );
    if args.checked {
        for failure in &output.failures {
            println!("check failed at {:.4} s: {}", failure.time, failure.message);
        }
        if !output.failures.is_empty() {
            return Ok(EXIT_FAILED);
        }
        println!("all checks held");
    }
    Ok(EXIT_OK)
}

pub fn ir(path: &Path) -> i32 {
    let session = match load(path) {
        Ok(session) => session,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_USAGE;
        }
    };
    match compile(&session, false, false) {
        Ok(compiled) => {
            print!("{}", irtext::program_text(&compiled.program));
            EXIT_OK
        }
        Err(code) => code,
    }
}

struct SiteOutcome {
    status: &'static str,
    detail: Option<String>,
}

pub fn test(path: &Path, json: bool, only_case: Option<usize>, sweep: bool) -> i32 {
    let session = match load(path) {
        Ok(session) => session,
        Err(message) => {
            eprintln!("{message}");
            return EXIT_USAGE;
        }
    };
    let compiled = match compile(&session, true, json) {
        Ok(compiled) => compiled,
        Err(code) => return code,
    };
    let program = &compiled.program;
    let cases = sweep_cases(program);
    if let Some(index) = only_case {
        let Some(case) = cases.get(index) else {
            eprintln!(
                "there are {} sweep cases; {index} is not one of them",
                cases.len()
            );
            return EXIT_USAGE;
        };
        let output = run_case(program, case);
        println!("case {index}: {}", case.describe(program));
        for failure in &output.failures {
            println!("  failed at {:.4} s: {}", failure.time, failure.message);
        }
        return if output.failures.is_empty() {
            EXIT_OK
        } else {
            EXIT_FAILED
        };
    }
    let mut host = Host { program };
    let results = match session.run_tests(&mut host) {
        Ok(results) => results,
        Err(diagnostics) => {
            print_diagnostics(&session, &diagnostics);
            return EXIT_FAILED;
        }
    };
    let sweep_results = if sweep {
        run_sweep(program, &cases)
    } else {
        Vec::new()
    };
    let mut builtin_failure: Option<String> = None;
    let mut site_failures: Vec<Option<String>> = vec![None; compiled.sites.len()];
    for (index, failures) in sweep_results.iter().enumerate() {
        for failure in failures {
            let detail = format!(
                "case {index} at {:.4} s: {} (rerun with `vibe test {} --case {index}`)",
                failure.time,
                cases[index].describe(program),
                path.display()
            );
            match failure.site {
                Some(site) => {
                    let slot = &mut site_failures[site as usize];
                    if slot.is_none() {
                        *slot = Some(detail);
                    }
                }
                None => {
                    if builtin_failure.is_none() {
                        builtin_failure = Some(format!("{}: {detail}", failure.message));
                    }
                }
            }
        }
    }
    let outcomes: Vec<SiteOutcome> = compiled
        .sites
        .iter()
        .zip(&site_failures)
        .map(|(site, failure)| match (site.status(), failure) {
            (_, Some(detail)) => SiteOutcome {
                status: "failed",
                detail: Some(detail.clone()),
            },
            (ConditionStatus::Tested, None) if sweep => SiteOutcome {
                status: "tested",
                detail: None,
            },
            (ConditionStatus::Tested, None) => SiteOutcome {
                status: "untested",
                detail: None,
            },
            (status, None) => SiteOutcome {
                status: status_word(status),
                detail: None,
            },
        })
        .collect();
    let tests_passed = results.iter().all(|r| r.passed());
    let conditions_passed =
        outcomes.iter().all(|o| o.status != "failed") && builtin_failure.is_none();
    let passed = tests_passed && conditions_passed;
    if json {
        let tests: Vec<Json> = results
            .iter()
            .map(|r| {
                let mut failures = r.failures.clone();
                if let Some(error) = &r.error {
                    failures.push(error.render(session.sources()));
                }
                json!({ "name": r.name, "location": r.location, "passed": r.passed(), "failures": failures })
            })
            .collect();
        let conditions: Vec<Json> = compiled
            .sites
            .iter()
            .zip(&outcomes)
            .map(|(site, outcome)| json!({ "status": outcome.status, "kind": site.kind.word(), "condition": site.text, "owner": site.owner, "location": site.location, "failure": outcome.detail }))
            .collect();
        println!(
            "{}",
            json!({
                "ok": passed,
                "plugin": program.name,
                "tests": tests,
                "conditions": conditions,
                "builtin": { "finite": builtin_failure.is_none(), "failure": builtin_failure },
                "sweep_cases": if sweep { cases.len() } else { 0 },
            })
        );
        return if passed { EXIT_OK } else { EXIT_FAILED };
    }
    println!(
        "{}: {} test{}, {} sweep cases",
        program.name,
        results.len(),
        if results.len() == 1 { "" } else { "s" },
        if sweep { cases.len() } else { 0 }
    );
    for result in &results {
        println!(
            "test \"{}\" ... {}",
            result.name,
            if result.passed() { "ok" } else { "FAILED" }
        );
        for failure in &result.failures {
            println!("    {failure}");
        }
        if let Some(error) = &result.error {
            println!("{}", error.render(session.sources()));
        }
    }
    println!("conditions:");
    for (site, outcome) in compiled.sites.iter().zip(&outcomes) {
        println!(
            "  {:<9} {}  ({})",
            outcome.status,
            site.message(),
            site.location
        );
        if let Some(detail) = &outcome.detail {
            println!("            first failure: {detail}");
        }
    }
    if sweep {
        match &builtin_failure {
            Some(detail) => println!(
                "  failed    built-in: output and state stay finite\n            first failure: {detail}"
            ),
            None => println!("  tested    built-in: output and state stay finite"),
        }
    }
    println!(
        "{}",
        if passed {
            "result: ok"
        } else {
            "result: FAILED"
        }
    );
    if passed { EXIT_OK } else { EXIT_FAILED }
}
