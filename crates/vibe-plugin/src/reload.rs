use crate::layout::Layout;
use crate::saved::{FORMAT, LANGUAGE, SavedState};
use crate::shared::{Control, Loaded, Shared, kind_name};
use crate::status::{Health, SlotName, Status};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use vibe_compiler::{Compiled, ConditionStatus, DiagnosticReport, Options, Session};
use vibe_engine::Engine;
use vibe_ir::Param;
use vibe_ir::PluginKind;
use vst3::Steinberg::Vst::RestartFlags_::{kParamTitlesChanged, kParamValuesChanged};

pub struct Failure {
    pub message: String,
    pub diagnostics: Vec<DiagnosticReport>,
    pub rendered: String,
}

impl Failure {
    fn plain(message: String) -> Failure {
        Failure {
            rendered: message.clone(),
            message,
            diagnostics: Vec::new(),
        }
    }
}

pub struct Build {
    pub compiled: Compiled,
    pub warnings: Vec<DiagnosticReport>,
    pub rendered: String,
    pub took: Duration,
}

pub fn compile(kind: PluginKind, name: &str, source: &str) -> Result<Build, Failure> {
    let started = Instant::now();
    let session = Session::new(name, source);
    match session.compile(&Options { checks: false }) {
        Ok(compiled) if compiled.program.kind != kind => Err(Failure::plain(format!(
            "{name} defines an {}, but this is the VibeVST {} plugin; load it in VibeVST {} instead",
            kind_name(compiled.program.kind),
            title(kind),
            title(compiled.program.kind),
        ))),
        Ok(compiled) => Ok(Build {
            warnings: compiled
                .warnings
                .iter()
                .map(|w| w.report(session.sources()))
                .collect(),
            rendered: compiled
                .warnings
                .iter()
                .map(|w| w.render(session.sources()))
                .collect::<Vec<_>>()
                .join("\n"),
            compiled,
            took: started.elapsed(),
        }),
        Err(errors) => Err(Failure {
            message: format!(
                "{} error{} in {name}; the previous program keeps playing",
                errors.len(),
                if errors.len() == 1 { "" } else { "s" }
            ),
            diagnostics: errors.iter().map(|d| d.report(session.sources())).collect(),
            rendered: errors
                .iter()
                .map(|d| d.render(session.sources()))
                .collect::<Vec<_>>()
                .join("\n"),
        }),
    }
}

fn title(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::Instrument => "Instrument",
        PluginKind::Effect => "Effect",
    }
}

const UNMOVED: f64 = 1e-9;

fn moved_from_default(param: &Param, normalized: f64) -> bool {
    (normalized - param.normalize(param.default)).abs() > UNMOVED
}

fn remember_moved(shared: &Shared, control: &mut Control) {
    let layout = control.layout.clone();
    for (_, slot, param) in layout.slotted() {
        let normalized = shared.value(slot as u32);
        if moved_from_default(param, normalized) {
            control
                .remembered
                .insert(param.name.clone(), param.denormalize(normalized));
        } else {
            control.remembered.remove(&param.name);
        }
    }
}

pub fn install(shared: &Arc<Shared>, control: &mut Control, build: Build, source: String) {
    remember_moved(shared, control);
    let Build {
        compiled,
        warnings,
        rendered,
        took,
    } = build;
    let program = compiled.program;
    let mut table = control.slots.clone();
    table.release_unless(|name| {
        control.remembered.contains_key(name)
            || program
                .params
                .iter()
                .any(|p| p.name == name || p.previous_names.iter().any(|n| n == name))
    });
    let Some(slots) = table.assign(&program.params) else {
        reject(
            shared,
            control,
            Failure::plain(format!(
                "{} parameters do not fit the plugin's slots",
                program.params.len()
            )),
        );
        return;
    };
    control.slots = table;
    let initial: Vec<(usize, f64)> = program
        .params
        .iter()
        .enumerate()
        .map(|(index, param)| {
            let code = std::iter::once(&param.name)
                .chain(&param.previous_names)
                .find_map(|name| control.remembered.get(name))
                .map_or(param.default, |value| param.clamp(*value));
            shared.set_value(slots[index] as u32, param.normalize(code));
            (index, code)
        })
        .collect();
    let layout = Arc::new(Layout::new(program.params.clone(), slots));
    let name = program.name.clone();
    let mut engine = Engine::new(program, shared.rate(), false);
    engine.set_initial_params(&initial);
    drop(shared.incoming.put(Box::new(Loaded {
        engine,
        layout: layout.clone(),
    })));
    let status = Status {
        health: Health::Playing,
        message: format!("{name} is playing"),
        program: Some(name),
        compile_ms: Some(took.as_secs_f64() * 1000.0),
        diagnostics: warnings,
        rendered,
        params: layout
            .slotted()
            .map(|(_, slot, param)| SlotName {
                slot,
                name: param.name.clone(),
            })
            .collect(),
        proved: count(&compiled.sites, ConditionStatus::Proved),
        tested: count(&compiled.sites, ConditionStatus::Tested),
        ..base_status(shared, control)
    };
    control.layout = layout;
    control.playing_source = Some(source);
    control.status = status;
    shared.notify_host(kParamTitlesChanged | kParamValuesChanged);
}

fn count(sites: &[vibe_compiler::Site], wanted: ConditionStatus) -> usize {
    sites.iter().filter(|s| s.status() == wanted).count()
}

fn base_status(shared: &Shared, control: &Control) -> Status {
    Status {
        plugin: kind_name(shared.kind),
        entry: control.entry.clone(),
        silenced_samples: shared.silenced.load(Ordering::Relaxed),
        cpu_muted: shared.overloaded.load(Ordering::Relaxed),
        ..Status::default()
    }
}

pub fn reject(shared: &Shared, control: &mut Control, failure: Failure) {
    let previous = control.status.clone();
    control.status = Status {
        health: Health::Error,
        message: failure.message,
        diagnostics: failure.diagnostics,
        rendered: failure.rendered,
        ..playing_fields(shared, control, previous)
    };
}

fn playing_fields(shared: &Shared, control: &Control, previous: Status) -> Status {
    Status {
        program: previous.program,
        compile_ms: previous.compile_ms,
        params: previous.params,
        proved: previous.proved,
        tested: previous.tested,
        ..base_status(shared, control)
    }
}

pub fn restored_differs(shared: &Shared, control: &mut Control, on_disk: bool) {
    let previous = control.status.clone();
    let (health, message) = if on_disk {
        (
            Health::ChangedOnDisk,
            "the file changed on disk since this project was saved; the saved snapshot is playing; save the file again to load it",
        )
    } else {
        (
            Health::MissingFile,
            "the file is missing; the saved snapshot is playing",
        )
    };
    if previous.health == Health::Playing {
        control.status = Status {
            health,
            message: message.into(),
            ..playing_fields(shared, control, previous)
        };
    }
}

pub fn back_to_playing(shared: &Shared, control: &mut Control) {
    let previous = control.status.clone();
    if previous.program.is_some() && previous.health != Health::Playing {
        let message = format!(
            "{} is playing",
            previous.program.as_deref().unwrap_or_default()
        );
        control.status = Status {
            health: Health::Playing,
            message,
            ..playing_fields(shared, control, previous)
        };
    }
}

pub fn unreadable(shared: &Shared, control: &mut Control, path: &Path, error: &std::io::Error) {
    let previous = control.status.clone();
    let playing = previous.program.is_some();
    control.status = Status {
        health: Health::MissingFile,
        message: format!(
            "cannot read {}: {error}{}",
            path.display(),
            if playing {
                "; the last program keeps playing"
            } else {
                ""
            }
        ),
        ..playing_fields(shared, control, previous)
    };
}

pub fn no_file(shared: &Shared, control: &mut Control, message: String) {
    control.status = Status {
        health: Health::NoFile,
        message,
        ..base_status(shared, control)
    };
}

pub fn refresh_runtime(shared: &Shared, control: &mut Control) {
    control.status.entry = control.entry.clone();
    control.status.silenced_samples = shared.silenced.load(Ordering::Relaxed);
    let muted = shared.overloaded.load(Ordering::Relaxed);
    if muted && !control.status.cpu_muted {
        control.status.message =
            "muted: the program used more than 70% of the audio time for 8 blocks in a row; it resumes on the next reload".into();
    }
    control.status.cpu_muted = muted;
}

pub fn publish_status(control: &mut Control) {
    let Some(entry) = control.entry.clone() else {
        return;
    };
    if control.written.as_ref() == Some(&control.status) {
        return;
    }
    if control.status.write_beside(&entry).is_ok() {
        control.written = Some(control.status.clone());
    }
}

pub fn snapshot(shared: &Shared, control: &Control) -> SavedState {
    let mut values = control.remembered.clone();
    for (_, slot, param) in control.layout.slotted() {
        values.insert(
            param.name.clone(),
            param.denormalize(shared.value(slot as u32)),
        );
    }
    let source = control.playing_source.clone().or_else(|| {
        control
            .entry
            .as_deref()
            .and_then(|path| std::fs::read_to_string(path).ok())
    });
    SavedState {
        format: FORMAT,
        language: LANGUAGE.into(),
        plugin: kind_name(shared.kind).into(),
        entry: control.entry.clone(),
        source,
        slots: control.slots.to_map(),
        values,
    }
}
