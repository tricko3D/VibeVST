use crate::render::ScheduledEvent;
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use vibe_engine::Event;

pub fn read_midi(bytes: &[u8]) -> Result<Vec<ScheduledEvent>, String> {
    let smf = Smf::parse(bytes).map_err(|e| format!("not a readable MIDI file: {e}"))?;
    let mut raw: Vec<(u64, usize, TrackEventKind)> = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0u64;
        for event in track {
            tick += u64::from(event.delta.as_int());
            raw.push((tick, raw.len(), event.kind));
        }
    }
    raw.sort_by_key(|(tick, order, _)| (*tick, *order));
    let seconds_per_tick_at = |tempo: u32| -> f64 {
        match smf.header.timing {
            Timing::Metrical(per_quarter) => {
                tempo as f64 / 1_000_000.0 / per_quarter.as_int() as f64
            }
            Timing::Timecode(fps, sub) => 1.0 / (fps.as_f32() as f64 * sub as f64),
        }
    };
    let mut tempo = 500_000u32;
    let mut last_tick = 0u64;
    let mut time = 0.0;
    let mut events = Vec::new();
    for (tick, _, kind) in raw {
        time += (tick - last_tick) as f64 * seconds_per_tick_at(tempo);
        last_tick = tick;
        match kind {
            TrackEventKind::Meta(MetaMessage::Tempo(value)) => tempo = value.as_int(),
            TrackEventKind::Midi { message, .. } => {
                let event = match message {
                    MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => Event::NoteOn {
                        pitch: key.as_int() as f64,
                        velocity: vel.as_int() as f64 / 127.0,
                    },
                    MidiMessage::NoteOn { key, .. } => Event::NoteOff {
                        pitch: key.as_int() as f64,
                        velocity: 0.0,
                    },
                    MidiMessage::NoteOff { key, vel } => Event::NoteOff {
                        pitch: key.as_int() as f64,
                        velocity: vel.as_int() as f64 / 127.0,
                    },
                    MidiMessage::Controller { controller, value } if controller.as_int() == 64 => {
                        Event::Sustain(value.as_int() >= 64)
                    }
                    _ => continue,
                };
                events.push(ScheduledEvent { time, event });
            }
            _ => {}
        }
    }
    Ok(events)
}
