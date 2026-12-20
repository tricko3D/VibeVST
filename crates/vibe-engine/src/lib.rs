mod denormals;

pub use denormals::FlushDenormals;
use std::collections::HashSet;
use vibe_ir::{
    Body, CONTROL_PERIOD, Input, Inst, Interpolation, NoteField, PluginKind, Program, Rate,
    StealPolicy,
};

const SILENCE: f64 = 3.162_277_660_168_379_5e-5;
const SILENCE_SECONDS: f64 = 0.02;

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub site: Option<u32>,
    pub message: String,
    pub time: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    NoteOn { pitch: f64, velocity: f64 },
    NoteOff { pitch: f64, velocity: f64 },
    Sustain(bool),
    Param { index: usize, value: f64 },
}

impl Event {
    pub fn rank_within_sample(&self) -> u8 {
        match self {
            Event::NoteOff { .. } => 0,
            Event::Sustain(_) | Event::Param { .. } => 1,
            Event::NoteOn { .. } => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimedEvent {
    pub offset: usize,
    pub event: Event,
}

struct Plan {
    body: Body,
    prepare: Vec<u32>,
    control: Vec<u32>,
    audio: Vec<u32>,
}

impl Plan {
    fn new(body: Body) -> Plan {
        let mut plan = Plan {
            prepare: Vec::new(),
            control: Vec::new(),
            audio: Vec::new(),
            body,
        };
        for (index, rate) in plan.body.rates.iter().enumerate() {
            let list = match rate {
                Rate::Const | Rate::Prepare => &mut plan.prepare,
                Rate::Control => &mut plan.control,
                Rate::Audio => &mut plan.audio,
            };
            list.push(index as u32);
        }
        plan
    }
}

#[derive(Clone, Debug, Default)]
struct DelayLine {
    samples: Vec<f64>,
    head: usize,
    longest: f64,
}

impl DelayLine {
    const MARGIN: usize = 4;

    fn new(seconds: f64, rate: f64) -> DelayLine {
        let longest = (seconds * rate).ceil().max(2.0);
        DelayLine {
            samples: vec![0.0; longest as usize + Self::MARGIN],
            head: 0,
            longest,
        }
    }

    fn ago(&self, samples: usize) -> f64 {
        let len = self.samples.len();
        self.samples[(self.head + len - samples) % len]
    }

    fn read(&self, delay: f64, interpolation: Interpolation) -> f64 {
        match interpolation {
            Interpolation::Linear => {
                let delay = finite_or(delay, 1.0).clamp(1.0, self.longest);
                let whole = delay.floor();
                let fraction = delay - whole;
                let near = self.ago(whole as usize);
                let far = self.ago(whole as usize + 1);
                near + (far - near) * fraction
            }
            Interpolation::Cubic => {
                let delay = finite_or(delay, 2.0).clamp(2.0, self.longest);
                let whole = delay.floor() as usize;
                let t = delay - delay.floor();
                let (y0, y1, y2, y3) = (
                    self.ago(whole - 1),
                    self.ago(whole),
                    self.ago(whole + 1),
                    self.ago(whole + 2),
                );
                let c1 = 0.5 * (y2 - y0);
                let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
                ((c3 * t + c2) * t + c1) * t + y1
            }
        }
    }

    fn write(&mut self, value: f64) {
        self.samples[self.head] = value;
    }

    fn advance(&mut self) {
        self.head = (self.head + 1) % self.samples.len();
        self.samples[self.head] = 0.0;
    }

    fn clear(&mut self) {
        self.samples.fill(0.0);
        self.head = 0;
    }
}

fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

#[derive(Clone, Debug, Default)]
struct Instance {
    values: Vec<f64>,
    state: Vec<f64>,
    noise: Vec<u64>,
    lines: Vec<DelayLine>,
}

impl Instance {
    fn new(plan: &Plan, rate: f64) -> Instance {
        Instance {
            values: vec![0.0; plan.body.insts.len()],
            state: vec![0.0; plan.body.state_init.len()],
            noise: vec![0; plan.body.noise_count as usize],
            lines: plan
                .body
                .delay_lines
                .iter()
                .map(|&seconds| DelayLine::new(seconds, rate))
                .collect(),
        }
    }

    fn reset(&mut self) {
        self.values.fill(0.0);
        self.state.fill(0.0);
        self.noise.fill(0);
        self.lines.iter_mut().for_each(DelayLine::clear);
    }

    fn advance_lines(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::advance);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct NoteState {
    pitch: f64,
    velocity: f64,
    release_velocity: f64,
    gate: bool,
    key_down: bool,
    pressure: f64,
    timbre: f64,
    started: u64,
    id: u64,
}

struct Voice {
    active: bool,
    instance: Instance,
    note: NoteState,
    silent: u32,
    level: f64,
}

#[derive(Clone, Copy, Debug)]
struct ParamState {
    current: f64,
    target: f64,
    step: f64,
    remaining: u32,
    pending: Option<f64>,
}

struct Frame<'a> {
    rate: f64,
    clock: u64,
    input: [f64; 2],
    voice_sum: [f64; 2],
    params: &'a [ParamState],
    note: &'a NoteState,
}

impl Frame<'_> {
    fn read(&self, input: Input) -> f64 {
        match input {
            Input::AudioIn(channel) => self.input[channel as usize & 1],
            Input::VoiceSum(channel) => self.voice_sum[channel as usize & 1],
            Input::Param(index) => self.params[index as usize].current,
            Input::SampleRate => self.rate,
            Input::Note(field) => match field {
                NoteField::Pitch => self.note.pitch,
                NoteField::Freq => 440.0 * ((self.note.pitch - 69.0) / 12.0).exp2(),
                NoteField::Velocity => self.note.velocity,
                NoteField::ReleaseVelocity => self.note.release_velocity,
                NoteField::Gate => vibe_ir::truth(self.note.gate),
                NoteField::KeyDown => vibe_ir::truth(self.note.key_down),
                NoteField::Pressure => self.note.pressure,
                NoteField::Timbre => self.note.timbre,
                NoteField::Age => self.clock.saturating_sub(self.note.started) as f64 / self.rate,
                NoteField::Id => self.note.id as f64,
            },
        }
    }
}

struct Checks<'a> {
    enabled: bool,
    failed: Vec<u32>,
    sites: &'a mut HashSet<u32>,
}

fn next_noise(seed: &mut u64) -> f64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    (*seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
}

fn seed_for(note_id: u64, slot: usize) -> u64 {
    let mixed = (note_id.wrapping_add(1)).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (slot as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03);
    mixed | 1
}

fn run(indices: &[u32], body: &Body, instance: &mut Instance, frame: &Frame, checks: &mut Checks) {
    let values = &mut instance.values;
    for &index in indices {
        let index = index as usize;
        let value = match body.insts[index] {
            Inst::Const(value) => value,
            Inst::Input(input) => frame.read(input),
            Inst::LoadState(slot) => instance.state[slot as usize],
            Inst::StoreState(slot, value) => {
                instance.state[slot as usize] = values[value.index()];
                0.0
            }
            Inst::Unary(op, a) => op.apply(values[a.index()]),
            Inst::Binary(op, a, b) => op.apply(values[a.index()], values[b.index()]),
            Inst::Select(cond, a, b) => {
                if values[cond.index()] != 0.0 {
                    values[a.index()]
                } else {
                    values[b.index()]
                }
            }
            Inst::Noise(slot) => next_noise(&mut instance.noise[slot as usize]),
            Inst::DelayRead(line, delay, interpolation) => {
                instance.lines[line as usize].read(values[delay.index()], interpolation)
            }
            Inst::DelayWrite(line, value) => {
                instance.lines[line as usize].write(values[value.index()]);
                0.0
            }
            Inst::Assert(cond, site) => {
                if checks.enabled && values[cond.index()] == 0.0 && checks.sites.insert(site) {
                    checks.failed.push(site);
                }
                0.0
            }
        };
        values[index] = value;
    }
}

pub struct Engine {
    program: Program,
    rate: f64,
    params: Vec<ParamState>,
    voice_plan: Option<Plan>,
    process_plan: Plan,
    voices: Vec<Voice>,
    process: Instance,
    clock: u64,
    next_note_id: u64,
    sustain: bool,
    checks: bool,
    failures: Vec<Failure>,
    failed_sites: HashSet<u32>,
    reported_non_finite: bool,
    silenced: u64,
}

impl Engine {
    pub fn new(program: Program, rate: f64, checks: bool) -> Engine {
        let params = program
            .params
            .iter()
            .map(|param| ParamState {
                current: param.default,
                target: param.default,
                step: 0.0,
                remaining: 0,
                pending: None,
            })
            .collect();
        let voice_plan = program.voice.clone().map(Plan::new);
        let process_plan = Plan::new(
            program
                .process
                .clone()
                .expect("validated programs have a process body"),
        );
        let voices = match &voice_plan {
            Some(plan) if program.kind == PluginKind::Instrument => (0..program.voices)
                .map(|_| Voice {
                    active: false,
                    instance: Instance::new(plan, rate),
                    note: NoteState::default(),
                    silent: 0,
                    level: 0.0,
                })
                .collect(),
            _ => Vec::new(),
        };
        let process = Instance::new(&process_plan, rate);
        let mut engine = Engine {
            program,
            rate,
            params,
            voice_plan,
            process_plan,
            voices,
            process,
            clock: 0,
            next_note_id: 0,
            sustain: false,
            checks,
            failures: Vec::new(),
            failed_sites: HashSet::new(),
            reported_non_finite: false,
            silenced: 0,
        };
        engine.start_process();
        engine
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    pub fn failures(&self) -> &[Failure] {
        &self.failures
    }

    pub fn silenced_samples(&self) -> u64 {
        self.silenced
    }

    pub fn active_voices(&self) -> usize {
        self.voices.iter().filter(|voice| voice.active).count()
    }

    pub fn clock(&self) -> u64 {
        self.clock
    }

    pub fn set_initial_params(&mut self, values: &[(usize, f64)]) {
        for &(index, value) in values {
            if let (Some(state), Some(param)) =
                (self.params.get_mut(index), self.program.params.get(index))
            {
                let value = param.clamp(value);
                *state = ParamState {
                    current: value,
                    target: value,
                    step: 0.0,
                    remaining: 0,
                    pending: None,
                };
            }
        }
        self.start_process();
    }

    pub fn handle(&mut self, event: Event) {
        match event {
            Event::NoteOn { pitch, velocity } => self.note_on(pitch, velocity),
            Event::NoteOff { pitch, velocity } => self.note_off(pitch, velocity),
            Event::Sustain(down) => {
                self.sustain = down;
                if !down {
                    for voice in self
                        .voices
                        .iter_mut()
                        .filter(|v| v.active && !v.note.key_down)
                    {
                        voice.note.gate = false;
                    }
                }
            }
            Event::Param { index, value } => {
                if let (Some(state), Some(param)) =
                    (self.params.get_mut(index), self.program.params.get(index))
                {
                    state.pending = Some(param.clamp(value));
                }
            }
        }
    }

    fn frame<'a>(&'a self, input: [f64; 2], voice_sum: [f64; 2], note: &'a NoteState) -> Frame<'a> {
        Frame {
            rate: self.rate,
            clock: self.clock,
            input,
            voice_sum,
            params: &self.params,
            note,
        }
    }

    fn start_process(&mut self) {
        let note = NoteState::default();
        let mut instance = std::mem::take(&mut self.process);
        instance.reset();
        let mut sites = std::mem::take(&mut self.failed_sites);
        let mut checks = Checks {
            enabled: self.checks,
            failed: Vec::new(),
            sites: &mut sites,
        };
        {
            let frame = self.frame([0.0; 2], [0.0; 2], &note);
            let plan = &self.process_plan;
            run(
                &plan.prepare,
                &plan.body,
                &mut instance,
                &frame,
                &mut checks,
            );
            run(
                &plan.control,
                &plan.body,
                &mut instance,
                &frame,
                &mut checks,
            );
            for (slot, init) in plan.body.state_init.iter().enumerate() {
                instance.state[slot] = instance.values[init.index()];
            }
        }
        let failed = std::mem::take(&mut checks.failed);
        self.failed_sites = sites;
        self.process = instance;
        self.record(failed);
    }

    fn record(&mut self, sites: Vec<u32>) {
        let time = self.clock as f64 / self.rate;
        for site in sites {
            let message = self
                .program
                .asserts
                .get(site as usize)
                .map(|s| format!("{} ({})", s.message, s.location))
                .unwrap_or_else(|| format!("condition {site}"));
            self.failures.push(Failure {
                site: Some(site),
                message,
                time,
            });
        }
    }

    fn report_non_finite(&mut self, what: &str) {
        if self.checks && !self.reported_non_finite {
            self.reported_non_finite = true;
            let time = self.clock as f64 / self.rate;
            self.failures.push(Failure {
                site: None,
                message: format!("{what} is not a finite number"),
                time,
            });
        }
    }

    fn note_on(&mut self, pitch: f64, velocity: f64) {
        if self.voice_plan.is_none() {
            return;
        }
        let slot = match self.voices.iter().position(|v| !v.active) {
            Some(free) => free,
            None => match self.steal_candidate() {
                Some(stolen) => stolen,
                None => return,
            },
        };
        let id = self.next_note_id;
        self.next_note_id += 1;
        let note = NoteState {
            pitch,
            velocity: velocity.clamp(0.0, 1.0),
            release_velocity: 0.0,
            gate: true,
            key_down: true,
            pressure: 0.0,
            timbre: 0.0,
            started: self.clock,
            id,
        };
        let plan = self.voice_plan.as_ref().expect("checked above");
        let mut instance = std::mem::take(&mut self.voices[slot].instance);
        instance.reset();
        for (slot, seed) in instance.noise.iter_mut().enumerate() {
            *seed = seed_for(id, slot);
        }
        let mut sites = std::mem::take(&mut self.failed_sites);
        let mut checks = Checks {
            enabled: self.checks,
            failed: Vec::new(),
            sites: &mut sites,
        };
        {
            let frame = self.frame([0.0; 2], [0.0; 2], &note);
            run(
                &plan.prepare,
                &plan.body,
                &mut instance,
                &frame,
                &mut checks,
            );
            run(
                &plan.control,
                &plan.body,
                &mut instance,
                &frame,
                &mut checks,
            );
            for (slot, init) in plan.body.state_init.iter().enumerate() {
                instance.state[slot] = instance.values[init.index()];
            }
        }
        let failed = std::mem::take(&mut checks.failed);
        self.failed_sites = sites;
        self.record(failed);
        self.voices[slot] = Voice {
            active: true,
            instance,
            note,
            silent: 0,
            level: 1.0,
        };
    }

    fn steal_candidate(&self) -> Option<usize> {
        let active = self.voices.iter().enumerate().filter(|(_, v)| v.active);
        let key = |voice: &Voice| -> f64 {
            match self.program.steal {
                StealPolicy::Oldest => voice.note.started as f64,
                StealPolicy::Quietest => voice.level,
                StealPolicy::Lowest => voice.note.pitch,
                StealPolicy::Highest => -voice.note.pitch,
                StealPolicy::Never => 0.0,
            }
        };
        if self.program.steal == StealPolicy::Never {
            return None;
        }
        let released = active
            .clone()
            .filter(|(_, v)| !v.note.gate)
            .min_by(|a, b| key(a.1).total_cmp(&key(b.1)));
        released
            .or_else(|| active.min_by(|a, b| key(a.1).total_cmp(&key(b.1))))
            .map(|(index, _)| index)
    }

    fn note_off(&mut self, pitch: f64, velocity: f64) {
        let sustain = self.sustain;
        let target = self
            .voices
            .iter_mut()
            .filter(|v| v.active && v.note.key_down && (v.note.pitch - pitch).abs() < 1e-9)
            .min_by_key(|v| v.note.started);
        if let Some(voice) = target {
            voice.note.key_down = false;
            voice.note.release_velocity = velocity.clamp(0.0, 1.0);
            if !sustain {
                voice.note.gate = false;
            }
        }
    }

    fn control_tick(&mut self) {
        for (state, param) in self.params.iter_mut().zip(&self.program.params) {
            if let Some(value) = state.pending.take() {
                state.target = value;
                match param.smooth_seconds {
                    Some(seconds) if seconds > 0.0 => {
                        let samples = (seconds * self.rate).round().max(1.0) as u32;
                        state.step = (state.target - state.current) / samples as f64;
                        state.remaining = samples;
                    }
                    _ => {
                        state.current = value;
                        state.remaining = 0;
                    }
                }
            }
        }
        let mut sites = std::mem::take(&mut self.failed_sites);
        let mut checks = Checks {
            enabled: self.checks,
            failed: Vec::new(),
            sites: &mut sites,
        };
        if let Some(plan) = &self.voice_plan {
            for voice in self.voices.iter_mut().filter(|v| v.active) {
                let frame = Frame {
                    rate: self.rate,
                    clock: self.clock,
                    input: [0.0; 2],
                    voice_sum: [0.0; 2],
                    params: &self.params,
                    note: &voice.note,
                };
                run(
                    &plan.control,
                    &plan.body,
                    &mut voice.instance,
                    &frame,
                    &mut checks,
                );
            }
        }
        let note = NoteState::default();
        let frame = Frame {
            rate: self.rate,
            clock: self.clock,
            input: [0.0; 2],
            voice_sum: [0.0; 2],
            params: &self.params,
            note: &note,
        };
        run(
            &self.process_plan.control,
            &self.process_plan.body,
            &mut self.process,
            &frame,
            &mut checks,
        );
        let failed = std::mem::take(&mut checks.failed);
        self.failed_sites = sites;
        self.record(failed);
    }

    pub fn tick(&mut self, input: [f64; 2]) -> [f64; 2] {
        if self.clock.is_multiple_of(CONTROL_PERIOD as u64) {
            self.control_tick();
        }
        for state in self.params.iter_mut() {
            if state.remaining > 0 {
                state.remaining -= 1;
                state.current = if state.remaining == 0 {
                    state.target
                } else {
                    state.current + state.step
                };
            }
        }
        let mut sites = std::mem::take(&mut self.failed_sites);
        let mut checks = Checks {
            enabled: self.checks,
            failed: Vec::new(),
            sites: &mut sites,
        };
        let mut sum = [0.0; 2];
        let mut bad_voice = false;
        let mut bad_voice_state = false;
        if let Some(plan) = &self.voice_plan {
            let silent_limit = (SILENCE_SECONDS * self.rate).round() as u32;
            let release = (-1.0 / (0.05 * self.rate)).exp();
            for voice in self.voices.iter_mut().filter(|v| v.active) {
                let frame = Frame {
                    rate: self.rate,
                    clock: self.clock,
                    input,
                    voice_sum: [0.0; 2],
                    params: &self.params,
                    note: &voice.note,
                };
                run(
                    &plan.audio,
                    &plan.body,
                    &mut voice.instance,
                    &frame,
                    &mut checks,
                );
                voice.instance.advance_lines();
                let out = plan.body.outputs.map(|o| voice.instance.values[o.index()]);
                if !out[0].is_finite() || !out[1].is_finite() {
                    bad_voice = true;
                    voice.active = false;
                    continue;
                }
                if self.checks && voice.instance.state.iter().any(|s| !s.is_finite()) {
                    bad_voice_state = true;
                }
                sum[0] += out[0];
                sum[1] += out[1];
                let loudness = out[0].abs().max(out[1].abs());
                voice.level = loudness.max(voice.level * release);
                if !voice.note.gate && loudness < SILENCE {
                    voice.silent += 1;
                } else {
                    voice.silent = 0;
                }
                let done = plan
                    .body
                    .done_when
                    .is_some_and(|d| voice.instance.values[d.index()] != 0.0);
                if done || voice.silent >= silent_limit {
                    voice.active = false;
                }
            }
        }
        let note = NoteState::default();
        let frame = Frame {
            rate: self.rate,
            clock: self.clock,
            input,
            voice_sum: sum,
            params: &self.params,
            note: &note,
        };
        run(
            &self.process_plan.audio,
            &self.process_plan.body,
            &mut self.process,
            &frame,
            &mut checks,
        );
        self.process.advance_lines();
        let outputs = self.process_plan.body.outputs;
        let mut out = outputs.map(|o| self.process.values[o.index()]);
        let failed = std::mem::take(&mut checks.failed);
        self.failed_sites = sites;
        self.record(failed);
        if bad_voice {
            self.report_non_finite("a voice's output");
        }
        if bad_voice_state {
            self.report_non_finite("a voice's state");
        }
        if !out[0].is_finite() || !out[1].is_finite() {
            self.report_non_finite("the plugin's output");
            out = [0.0; 2];
            self.silenced += 1;
            self.start_process();
        } else if self.checks && self.process.state.iter().any(|s| !s.is_finite()) {
            self.report_non_finite("the plugin's state");
        }
        self.clock += 1;
        out
    }

    pub fn process_block(
        &mut self,
        input: &[[f64; 2]],
        output: &mut [[f64; 2]],
        events: &[TimedEvent],
    ) {
        let mut pending = events.iter().peekable();
        for (offset, frame) in output.iter_mut().enumerate() {
            while let Some(event) = pending.next_if(|e| e.offset <= offset) {
                self.handle(event.event);
            }
            *frame = self.tick(input.get(offset).copied().unwrap_or([0.0; 2]));
        }
        for event in pending {
            self.handle(event.event);
        }
    }
}
