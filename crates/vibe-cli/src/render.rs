use vibe_compiler::{CheckFailure, InputSpec, NoteSpec, RenderOutput, RenderRequest, Signal};
use vibe_engine::{Engine, Event, FlushDenormals};
use vibe_ir::Program;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledEvent {
    pub time: f64,
    pub event: Event,
}

pub enum Source<'a> {
    Spec(&'a InputSpec),
    Samples(&'a [[f64; 2]]),
    Silence,
}

pub fn note_events(notes: &[NoteSpec]) -> Vec<ScheduledEvent> {
    let mut events = Vec::new();
    for note in notes {
        events.push(ScheduledEvent {
            time: note.at,
            event: Event::NoteOn {
                pitch: note.pitch,
                velocity: note.velocity,
            },
        });
        events.push(ScheduledEvent {
            time: note.at + note.length,
            event: Event::NoteOff {
                pitch: note.pitch,
                velocity: 0.0,
            },
        });
    }
    events
}

pub fn render_events(
    program: &Program,
    rate: f64,
    seconds: f64,
    params: &[(usize, f64)],
    events: &[ScheduledEvent],
    source: Source,
    checks: bool,
) -> RenderOutput {
    let _flush = FlushDenormals::new();
    let mut engine = Engine::new(program.clone(), rate, checks);
    engine.set_initial_params(params);
    let length = (seconds * rate).round().max(0.0) as usize;
    let mut timed: Vec<(usize, u8, Event)> = events
        .iter()
        .map(|e| {
            (
                (e.time * rate).round().max(0.0) as usize,
                e.event.rank_within_sample(),
                e.event,
            )
        })
        .collect();
    timed.sort_by_key(|(at, order, _)| (*at, *order));
    let mut pending = timed.into_iter().peekable();
    let mut left = Vec::with_capacity(length);
    let mut right = Vec::with_capacity(length);
    for index in 0..length {
        while let Some((_, _, event)) = pending.next_if(|(at, _, _)| *at <= index) {
            engine.handle(event);
        }
        let input = match &source {
            Source::Spec(spec) => {
                let x = spec.sample(index, rate, length);
                [x, x]
            }
            Source::Samples(samples) => samples.get(index).copied().unwrap_or([0.0; 2]),
            Source::Silence => [0.0; 2],
        };
        let [l, r] = engine.tick(input);
        left.push(l);
        right.push(r);
    }
    let failures = engine
        .failures()
        .iter()
        .map(|f| CheckFailure {
            site: f.site,
            message: f.message.clone(),
            time: f.time,
        })
        .collect();
    RenderOutput {
        signal: Signal { rate, left, right },
        failures,
    }
}

pub fn render_request(program: &Program, request: &RenderRequest, checks: bool) -> RenderOutput {
    let events = note_events(&request.notes);
    let source = match &request.input {
        Some(spec) => Source::Spec(spec),
        None => Source::Silence,
    };
    render_events(
        program,
        request.rate,
        request.seconds,
        &request.params,
        &events,
        source,
        checks,
    )
}
