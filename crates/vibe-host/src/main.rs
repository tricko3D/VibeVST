mod checks;
mod com;
mod host;

use checks::{Context, Outcome};

type Check = fn(&Context) -> Outcome;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const INSTRUMENT_NAME: &str = "VibeVST Instrument";
const EFFECT_NAME: &str = "VibeVST Effect";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(bundle) = args.first().map(PathBuf::from) else {
        eprintln!("usage: vibe-host <VibeVST.vst3> [check name ...]");
        return ExitCode::from(2);
    };
    let only: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let home = std::env::temp_dir().join(format!("vibe-host-{}", std::process::id()));
    if let Err(error) = std::fs::create_dir_all(&home) {
        eprintln!("cannot create {}: {error}", home.display());
        return ExitCode::from(2);
    }
    unsafe { std::env::set_var("VIBEVST_HOME", &home) };
    let module = match host::Module::load(&bundle) {
        Ok(module) => module,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(2);
        }
    };
    let classes = module.classes();
    let cid = |name: &str| classes.iter().find(|c| c.name == name).map(|c| c.cid);
    let (Some(instrument), Some(effect)) = (cid(INSTRUMENT_NAME), cid(EFFECT_NAME)) else {
        eprintln!("error: the bundle does not offer both VibeVST classes");
        return ExitCode::from(1);
    };
    let context = Context {
        module,
        home: home.clone(),
        examples: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples"),
        instrument,
        effect,
    };
    let all: [(&str, Check); 16] = [
        ("factory", checks::factory),
        ("instrument", checks::instrument_matches_offline_render),
        ("block-sizes", checks::block_sizes),
        ("effect-automation", checks::effect_automation),
        ("sustain", checks::sustain_pedal),
        ("reload-latency", checks::hot_reload_latency),
        ("crossfade", checks::crossfade_has_no_click),
        ("first-program", checks::first_program_starts_at_full_level),
        ("effect-fade-in", checks::effect_fades_in_from_passthrough),
        ("broken-edit", checks::broken_edit_keeps_playing),
        ("rename", checks::rename_keeps_slot),
        ("untouched-values", checks::untouched_knobs_follow_the_code),
        ("untouched-slots", checks::untouched_slots_are_released),
        ("persistence", checks::persistence),
        ("default-file", checks::default_program_file),
        ("lifecycle", checks::lifecycle),
    ];
    let mut failed = 0;
    for (name, check) in all
        .iter()
        .filter(|(n, _)| only.is_empty() || only.contains(n))
    {
        let started = Instant::now();
        let outcome = check(&context);
        let took = started.elapsed().as_secs_f64();
        match outcome {
            Ok(detail) => println!("PASS {name:<18} {took:>5.2}s  {detail}"),
            Err(detail) => {
                failed += 1;
                println!("FAIL {name:<18} {took:>5.2}s  {detail}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&home);
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        println!("{failed} check(s) failed");
        ExitCode::FAILURE
    }
}
