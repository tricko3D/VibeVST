use crate::render::{Source, note_events, render_events, render_request};
use vibe_compiler::testlib::white_noise;
use vibe_compiler::{CheckFailure, InputSpec, NoteSpec, RenderOutput, RenderRequest, TestHost};
use vibe_ir::{PluginKind, Program};

pub struct Host<'a> {
    pub program: &'a Program,
}

impl TestHost for Host<'_> {
    fn render(&mut self, request: &RenderRequest) -> Result<RenderOutput, String> {
        Ok(render_request(self.program, request, true))
    }
}

pub const SWEEP_RATE: f64 = 48000.0;
pub const RANDOM_CONFIGS: u64 = 32;

#[derive(Clone, Debug)]
pub enum Stimulus {
    Keyboard,
    Input(InputSpec),
}

#[derive(Clone, Debug)]
pub struct Case {
    pub index: usize,
    pub config: String,
    pub params: Vec<(usize, f64)>,
    pub stimulus: Stimulus,
    pub seconds: f64,
}

impl Case {
    pub fn describe(&self, program: &Program) -> String {
        let params: Vec<String> = self
            .params
            .iter()
            .map(|(index, value)| {
                format!(
                    "{}={}",
                    program.params[*index].name,
                    program.params[*index].format(*value)
                )
            })
            .collect();
        let stimulus = match &self.stimulus {
            Stimulus::Keyboard => "notes across the keyboard".to_string(),
            Stimulus::Input(spec) => spec.describe(),
        };
        if params.is_empty() {
            format!("{} parameters, {stimulus}", self.config)
        } else {
            format!(
                "{} parameters ({}), {stimulus}",
                self.config,
                params.join(", ")
            )
        }
    }
}

pub fn keyboard_notes() -> Vec<NoteSpec> {
    let pitches = [24.0, 36.0, 48.0, 60.0, 72.0, 84.0, 96.0, 108.0];
    let velocities = [0.2, 0.6, 1.0];
    let mut notes = Vec::new();
    for (i, pitch) in pitches.iter().enumerate() {
        for (j, velocity) in velocities.iter().enumerate() {
            let at = (i * velocities.len() + j) as f64 * 0.1;
            notes.push(NoteSpec {
                pitch: *pitch,
                at,
                length: 0.4,
                velocity: *velocity,
            });
        }
    }
    notes
}

pub fn sweep_cases(program: &Program) -> Vec<Case> {
    let count = program.params.len();
    let mut configs: Vec<(String, Vec<(usize, f64)>)> = vec![
        (
            "minimum".into(),
            (0..count)
                .map(|i| (i, program.params[i].denormalize(0.0)))
                .collect(),
        ),
        (
            "default".into(),
            (0..count).map(|i| (i, program.params[i].default)).collect(),
        ),
        (
            "maximum".into(),
            (0..count)
                .map(|i| (i, program.params[i].denormalize(1.0)))
                .collect(),
        ),
    ];
    for seed in 1..=RANDOM_CONFIGS {
        let values = (0..count)
            .map(|i| {
                (
                    i,
                    program.params[i].denormalize(0.5 * (white_noise(seed, i as u64) + 1.0)),
                )
            })
            .collect();
        configs.push((format!("random (seed {seed})"), values));
    }
    let stimuli: Vec<(Stimulus, f64)> = match program.kind {
        PluginKind::Instrument => vec![(Stimulus::Keyboard, 4.0)],
        PluginKind::Effect => vec![
            (Stimulus::Input(InputSpec::Silence), 1.0),
            (Stimulus::Input(InputSpec::Impulse), 1.0),
            (Stimulus::Input(InputSpec::Noise(7)), 1.0),
            (
                Stimulus::Input(InputSpec::Sweep {
                    from: 20.0,
                    to: 20000.0,
                }),
                1.0,
            ),
        ],
    };
    let mut cases = Vec::new();
    for (config, params) in configs {
        for (stimulus, seconds) in &stimuli {
            cases.push(Case {
                index: cases.len(),
                config: config.clone(),
                params: params.clone(),
                stimulus: stimulus.clone(),
                seconds: *seconds,
            });
        }
    }
    cases
}

pub fn run_case(program: &Program, case: &Case) -> RenderOutput {
    match &case.stimulus {
        Stimulus::Keyboard => {
            let events = note_events(&keyboard_notes());
            render_events(
                program,
                SWEEP_RATE,
                case.seconds,
                &case.params,
                &events,
                Source::Silence,
                true,
            )
        }
        Stimulus::Input(spec) => render_events(
            program,
            SWEEP_RATE,
            case.seconds,
            &case.params,
            &[],
            Source::Spec(spec),
            true,
        ),
    }
}

pub fn run_sweep(program: &Program, cases: &[Case]) -> Vec<Vec<CheckFailure>> {
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(cases.len().max(1));
    let mut results: Vec<Vec<CheckFailure>> = vec![Vec::new(); cases.len()];
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|worker| {
                scope.spawn(move || {
                    cases
                        .iter()
                        .skip(worker)
                        .step_by(workers)
                        .map(|case| (case.index, run_case(program, case).failures))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for handle in handles {
            for (index, failures) in handle.join().expect("sweep worker panicked") {
                results[index] = failures;
            }
        }
    });
    results
}
