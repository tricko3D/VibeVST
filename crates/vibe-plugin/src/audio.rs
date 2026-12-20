use crate::layout::SUSTAIN_ID;
use crate::shared::{Loaded, Shared};
use std::f64::consts::PI;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;
use vibe_engine::{Engine, Event};
use vibe_ir::PluginKind;
use vst3::ComRef;
use vst3::Steinberg::Vst::Event_::EventTypes_::{kNoteOffEvent, kNoteOnEvent};
use vst3::Steinberg::Vst::ProcessModes_::kRealtime;
use vst3::Steinberg::Vst::SymbolicSampleSizes_::kSample64;
use vst3::Steinberg::Vst::{
    AudioBusBuffers, Event as HostEvent, IEventList, IEventListTrait, IParamValueQueueTrait,
    IParameterChanges, IParameterChangesTrait, ProcessData,
};
use vst3::Steinberg::kResultOk;

const FADE_SECONDS: f64 = 0.02;
const EVENT_CAPACITY: usize = 4096;
const OVERLOAD_SHARE: f64 = 0.7;
const OVERLOAD_BLOCKS: u32 = 8;
const KEYS: usize = 128;

#[derive(Clone, Copy)]
struct Queued {
    offset: usize,
    rank: u8,
    sequence: u32,
    event: Event,
}

enum Outgoing {
    Engine(Box<Loaded>),
    Fallback,
}

struct Fade {
    outgoing: Outgoing,
    position: usize,
    length: usize,
}

#[derive(Clone, Copy, Default)]
struct Held {
    count: u16,
    velocity: f64,
}

pub struct AudioSide {
    kind: PluginKind,
    rate: f64,
    current: Option<Box<Loaded>>,
    fade: Option<Fade>,
    parked: Option<Box<Loaded>>,
    events: Vec<Queued>,
    outgoing_events: Vec<Queued>,
    held: [Held; KEYS],
    sustain: bool,
    sequence: u32,
    overloaded_blocks: u32,
    muted: bool,
    silenced_seen: u64,
    fallback_audible: bool,
}

pub fn rebuild(loaded: &Loaded, shared: &Shared, rate: f64) -> Box<Loaded> {
    let mut engine = Engine::new(loaded.engine.program().clone(), rate, false);
    let initial: Vec<(usize, f64)> = loaded
        .layout
        .slotted()
        .map(|(index, slot, param)| (index, param.denormalize(shared.value(slot as u32))))
        .collect();
    engine.set_initial_params(&initial);
    Box::new(Loaded {
        engine,
        layout: Arc::clone(&loaded.layout),
    })
}

impl AudioSide {
    pub fn new(kind: PluginKind, rate: f64) -> AudioSide {
        AudioSide {
            kind,
            rate,
            current: None,
            fade: None,
            parked: None,
            events: Vec::with_capacity(EVENT_CAPACITY),
            outgoing_events: Vec::with_capacity(EVENT_CAPACITY),
            held: [Held::default(); KEYS],
            sustain: false,
            sequence: 0,
            overloaded_blocks: 0,
            muted: false,
            silenced_seen: 0,
            fallback_audible: false,
        }
    }

    pub fn configure(&mut self, shared: &Shared, rate: f64) {
        if rate != self.rate {
            self.rate = rate;
            self.restart(shared);
        }
    }

    pub fn restart(&mut self, shared: &Shared) {
        self.fade = None;
        self.parked = None;
        self.current = match shared.incoming.take() {
            Some(waiting) => Some(waiting),
            None => self
                .current
                .take()
                .map(|loaded| rebuild(&loaded, shared, self.rate)),
        };
        self.held = [Held::default(); KEYS];
        self.sustain = false;
        self.overloaded_blocks = 0;
        self.muted = false;
        self.silenced_seen = 0;
        self.fallback_audible = false;
    }

    pub unsafe fn process(&mut self, shared: &Shared, data: &mut ProcessData) {
        let started = Instant::now();
        let frames = data.numSamples.max(0) as usize;
        self.release_parked(shared);
        self.accept(shared);
        self.events.clear();
        self.outgoing_events.clear();
        self.sequence = 0;
        unsafe { self.collect_parameters(shared, data.inputParameterChanges, frames) };
        if self.kind == PluginKind::Instrument {
            unsafe { self.collect_notes(data.inputEvents, frames) };
        }
        let order = |q: &Queued| (q.offset, q.rank, q.sequence);
        self.events.sort_unstable_by_key(order);
        self.outgoing_events.sort_unstable_by_key(order);
        let wide = data.symbolicSampleSize == kSample64 as i32;
        let input = unsafe { Bus::new(data.inputs, data.numInputs, wide) };
        let output = unsafe { Bus::new(data.outputs, data.numOutputs, wide) };
        self.render(frames, input, output);
        self.fallback_audible |=
            self.current.is_none() && self.kind == PluginKind::Effect && frames > 0;
        if output.is_some() {
            unsafe { (*data.outputs).silenceFlags = 0 };
        }
        self.finish_fade(shared);
        self.report(shared);
        self.watch_load(shared, started, frames, data.processMode);
    }

    fn release_parked(&mut self, shared: &Shared) {
        if let Some(parked) = self.parked.take()
            && let Err(parked) = shared.retired.put_if_empty(parked)
        {
            self.parked = Some(parked);
        }
    }

    fn accept(&mut self, shared: &Shared) {
        if self.fade.is_some() || self.parked.is_some() || !shared.retired.is_empty() {
            return;
        }
        let Some(mut next) = shared.incoming.take() else {
            return;
        };
        let Loaded { engine, layout } = &mut *next;
        for (index, slot, param) in layout.slotted() {
            let value = param.denormalize(shared.value(slot as u32));
            engine.handle(Event::Param { index, value });
        }
        if self.sustain {
            engine.handle(Event::Sustain(true));
        }
        for (pitch, held) in self.held.iter().enumerate() {
            for _ in 0..held.count {
                engine.handle(Event::NoteOn {
                    pitch: pitch as f64,
                    velocity: held.velocity,
                });
            }
        }
        let outgoing = match self.current.replace(next) {
            Some(previous) => Some(Outgoing::Engine(previous)),
            None if self.fallback_audible => Some(Outgoing::Fallback),
            None => None,
        };
        let length = ((FADE_SECONDS * self.rate).round() as usize).max(1);
        self.fade = outgoing.map(|outgoing| Fade {
            outgoing,
            position: 0,
            length,
        });
        self.muted = false;
        self.overloaded_blocks = 0;
        self.silenced_seen = 0;
        shared.overloaded.store(false, Ordering::Relaxed);
    }

    fn queue(&mut self, offset: usize, event: Event, outgoing_too: bool) {
        let queued = Queued {
            offset,
            rank: event.rank_within_sample(),
            sequence: self.sequence,
            event,
        };
        self.sequence = self.sequence.wrapping_add(1);
        if self.events.len() < EVENT_CAPACITY {
            self.events.push(queued);
        }
        if outgoing_too && self.outgoing_events.len() < EVENT_CAPACITY {
            self.outgoing_events.push(queued);
        }
    }

    unsafe fn collect_parameters(
        &mut self,
        shared: &Shared,
        changes: *mut IParameterChanges,
        frames: usize,
    ) {
        let Some(changes) = (unsafe { ComRef::from_raw(changes) }) else {
            return;
        };
        for queue_index in 0..unsafe { changes.getParameterCount() } {
            let Some(queue) = (unsafe { ComRef::from_raw(changes.getParameterData(queue_index)) })
            else {
                continue;
            };
            let id = unsafe { queue.getParameterId() };
            for point in 0..unsafe { queue.getPointCount() } {
                let mut offset = 0;
                let mut value = 0.0;
                if unsafe { queue.getPoint(point, &mut offset, &mut value) } != kResultOk {
                    continue;
                }
                let offset = clamp_offset(offset, frames);
                let value = value.clamp(0.0, 1.0);
                shared.set_value(id, value);
                if id == SUSTAIN_ID {
                    self.sustain = value >= 0.5;
                    self.queue(offset, Event::Sustain(self.sustain), true);
                    continue;
                }
                let event = self
                    .current
                    .as_ref()
                    .and_then(|loaded| loaded.layout.in_slot(id))
                    .map(|(index, param)| Event::Param {
                        index,
                        value: param.denormalize(value),
                    });
                if let Some(event) = event {
                    self.queue(offset, event, false);
                }
            }
        }
    }

    unsafe fn collect_notes(&mut self, list: *mut IEventList, frames: usize) {
        let Some(list) = (unsafe { ComRef::from_raw(list) }) else {
            return;
        };
        for index in 0..unsafe { list.getEventCount() } {
            let mut event: HostEvent = unsafe { std::mem::zeroed() };
            if unsafe { list.getEvent(index, &mut event) } != kResultOk {
                continue;
            }
            let offset = clamp_offset(event.sampleOffset, frames);
            let kind = i64::from(event.r#type);
            if kind == i64::from(kNoteOnEvent) {
                let on = unsafe { event.__field0.noteOn };
                if on.velocity > 0.0 {
                    self.note_on(offset, on.pitch, f64::from(on.velocity));
                } else {
                    self.note_off(offset, on.pitch, 0.0);
                }
            } else if kind == i64::from(kNoteOffEvent) {
                let off = unsafe { event.__field0.noteOff };
                self.note_off(offset, off.pitch, f64::from(off.velocity));
            }
        }
    }

    fn note_on(&mut self, offset: usize, pitch: i16, velocity: f64) {
        let Some(held) = self.held.get_mut(pitch as usize).filter(|_| pitch >= 0) else {
            return;
        };
        held.count = held.count.saturating_add(1);
        held.velocity = velocity;
        self.queue(
            offset,
            Event::NoteOn {
                pitch: f64::from(pitch),
                velocity,
            },
            false,
        );
    }

    fn note_off(&mut self, offset: usize, pitch: i16, velocity: f64) {
        let Some(held) = self.held.get_mut(pitch as usize).filter(|_| pitch >= 0) else {
            return;
        };
        held.count = held.count.saturating_sub(1);
        self.queue(
            offset,
            Event::NoteOff {
                pitch: f64::from(pitch),
                velocity,
            },
            true,
        );
    }

    fn render(&mut self, frames: usize, input: Option<Bus>, output: Option<Bus>) {
        let AudioSide {
            kind,
            current,
            fade,
            events,
            outgoing_events,
            muted,
            ..
        } = self;
        let passthrough = *kind == PluginKind::Effect;
        let mut next = 0;
        let mut next_outgoing = 0;
        if *muted {
            for offset in 0..frames {
                if let Some(bus) = output {
                    unsafe { bus.write(offset, [0.0; 2]) };
                }
            }
            if let Some(loaded) = current.as_mut() {
                deliver(&mut loaded.engine, events, &mut next, usize::MAX);
            }
            return;
        }
        for offset in 0..frames {
            let frame_in = input.map_or([0.0; 2], |bus| unsafe { bus.read(offset) });
            let fallback = if passthrough { frame_in } else { [0.0; 2] };
            let mut frame_out = match current.as_mut() {
                Some(loaded) => {
                    deliver(&mut loaded.engine, events, &mut next, offset);
                    loaded.engine.tick(frame_in)
                }
                None => fallback,
            };
            if let Some(active) = fade.as_mut().filter(|f| f.position < f.length) {
                let old = match &mut active.outgoing {
                    Outgoing::Engine(loaded) => {
                        deliver(
                            &mut loaded.engine,
                            outgoing_events,
                            &mut next_outgoing,
                            offset,
                        );
                        loaded.engine.tick(frame_in)
                    }
                    Outgoing::Fallback => fallback,
                };
                let gain = 0.5 - 0.5 * (PI * active.position as f64 / active.length as f64).cos();
                frame_out = [
                    old[0] + (frame_out[0] - old[0]) * gain,
                    old[1] + (frame_out[1] - old[1]) * gain,
                ];
                active.position += 1;
            }
            if let Some(bus) = output {
                unsafe { bus.write(offset, frame_out) };
            }
        }
        if let Some(loaded) = current.as_mut() {
            deliver(&mut loaded.engine, events, &mut next, usize::MAX);
        }
        if let Some(Fade {
            outgoing: Outgoing::Engine(loaded),
            position,
            length,
        }) = fade.as_mut()
            && position < length
        {
            deliver(
                &mut loaded.engine,
                outgoing_events,
                &mut next_outgoing,
                usize::MAX,
            );
        }
    }

    fn finish_fade(&mut self, shared: &Shared) {
        if !self.fade.as_ref().is_some_and(|f| f.position >= f.length) {
            return;
        }
        if let Some(Fade {
            outgoing: Outgoing::Engine(loaded),
            ..
        }) = self.fade.take()
            && let Err(loaded) = shared.retired.put_if_empty(loaded)
        {
            self.parked = Some(loaded);
        }
    }

    fn report(&mut self, shared: &Shared) {
        if let Some(loaded) = &self.current {
            let silenced = loaded.engine.silenced_samples();
            if silenced > self.silenced_seen {
                shared
                    .silenced
                    .fetch_add(silenced - self.silenced_seen, Ordering::Relaxed);
                self.silenced_seen = silenced;
            }
        }
    }

    fn watch_load(&mut self, shared: &Shared, started: Instant, frames: usize, mode: i32) {
        if mode != kRealtime as i32 || frames == 0 || self.current.is_none() || self.muted {
            return;
        }
        let budget = frames as f64 / self.rate;
        if started.elapsed().as_secs_f64() > OVERLOAD_SHARE * budget {
            self.overloaded_blocks += 1;
        } else {
            self.overloaded_blocks = 0;
        }
        if self.overloaded_blocks >= OVERLOAD_BLOCKS {
            self.muted = true;
            shared.overloaded.store(true, Ordering::Relaxed);
        }
    }
}

pub unsafe fn silence(data: &mut ProcessData) {
    let wide = data.symbolicSampleSize == kSample64 as i32;
    if let Some(bus) = unsafe { Bus::new(data.outputs, data.numOutputs, wide) } {
        for offset in 0..data.numSamples.max(0) as usize {
            unsafe { bus.write(offset, [0.0; 2]) };
        }
    }
}

fn deliver(engine: &mut Engine, events: &[Queued], next: &mut usize, offset: usize) {
    while let Some(queued) = events.get(*next).filter(|q| q.offset <= offset) {
        engine.handle(queued.event);
        *next += 1;
    }
}

fn clamp_offset(offset: i32, frames: usize) -> usize {
    (offset.max(0) as usize).min(frames.saturating_sub(1))
}

#[derive(Clone, Copy)]
struct Bus {
    left: *mut c_void,
    right: *mut c_void,
    wide: bool,
    mono: bool,
}

impl Bus {
    unsafe fn new(buses: *mut AudioBusBuffers, count: i32, wide: bool) -> Option<Bus> {
        if buses.is_null() || count < 1 {
            return None;
        }
        let bus = unsafe { &*buses };
        if bus.numChannels < 1 {
            return None;
        }
        let channels: *mut *mut c_void = unsafe {
            if wide {
                bus.__field0.channelBuffers64.cast()
            } else {
                bus.__field0.channelBuffers32.cast()
            }
        };
        if channels.is_null() {
            return None;
        }
        let left = unsafe { *channels };
        let right = if bus.numChannels > 1 {
            unsafe { *channels.add(1) }
        } else {
            left
        };
        if left.is_null() || right.is_null() {
            return None;
        }
        Some(Bus {
            left,
            right,
            wide,
            mono: bus.numChannels == 1,
        })
    }

    unsafe fn read(self, offset: usize) -> [f64; 2] {
        unsafe {
            if self.wide {
                [
                    *self.left.cast::<f64>().add(offset),
                    *self.right.cast::<f64>().add(offset),
                ]
            } else {
                [
                    f64::from(*self.left.cast::<f32>().add(offset)),
                    f64::from(*self.right.cast::<f32>().add(offset)),
                ]
            }
        }
    }

    unsafe fn write(self, offset: usize, frame: [f64; 2]) {
        let frame = if self.mono {
            let mid = 0.5 * (frame[0] + frame[1]);
            [mid, mid]
        } else {
            frame
        };
        unsafe {
            if self.wide {
                *self.left.cast::<f64>().add(offset) = frame[0];
                *self.right.cast::<f64>().add(offset) = frame[1];
            } else {
                *self.left.cast::<f32>().add(offset) = frame[0] as f32;
                *self.right.cast::<f32>().add(offset) = frame[1] as f32;
            }
        }
    }
}
