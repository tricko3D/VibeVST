use crate::layout::{Layout, SLOTS, SlotTable};
use crate::mailbox::Mailbox;
use crate::main_thread;
use crate::status::Status;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Instant, SystemTime};
use vibe_engine::Engine;
use vibe_ir::PluginKind;
use vst3::ComPtr;
use vst3::Steinberg::Vst::{IComponentHandler, IComponentHandlerTrait};

pub const DEFAULT_RATE: f64 = 48000.0;

pub struct Loaded {
    pub engine: Engine,
    pub layout: Arc<Layout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    pub fn read(path: &Path) -> Option<FileStamp> {
        let metadata = std::fs::metadata(path).ok()?;
        Some(FileStamp {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })
    }
}

pub struct Control {
    pub entry: Option<PathBuf>,
    pub generation: u64,
    pub playing_source: Option<String>,
    pub watched: Option<FileStamp>,
    pub changed_at: Option<Instant>,
    pub load_now: bool,
    pub slots: SlotTable,
    pub layout: Arc<Layout>,
    pub remembered: BTreeMap<String, f64>,
    pub status: Status,
    pub written: Option<Status>,
    pub stopping: bool,
}

pub struct Shared {
    pub kind: PluginKind,
    pub home: PathBuf,
    values: Vec<AtomicU64>,
    sample_rate: AtomicU64,
    pub incoming: Mailbox<Loaded>,
    pub retired: Mailbox<Loaded>,
    control: Mutex<Control>,
    pub wake: Condvar,
    pub silenced: AtomicU64,
    pub overloaded: AtomicBool,
    handler: Mutex<Option<ComPtr<IComponentHandler>>>,
}

pub fn kind_name(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::Instrument => "instrument",
        PluginKind::Effect => "effect",
    }
}

impl Shared {
    pub fn new(kind: PluginKind, home: PathBuf) -> Arc<Shared> {
        let status = Status {
            plugin: kind_name(kind),
            ..Status::default()
        };
        Arc::new(Shared {
            kind,
            home,
            values: (0..=SLOTS).map(|_| AtomicU64::new(0)).collect(),
            sample_rate: AtomicU64::new(DEFAULT_RATE.to_bits()),
            incoming: Mailbox::new(),
            retired: Mailbox::new(),
            control: Mutex::new(Control {
                entry: None,
                generation: 0,
                playing_source: None,
                watched: None,
                changed_at: None,
                load_now: false,
                slots: SlotTable::default(),
                layout: Arc::new(Layout::empty()),
                remembered: BTreeMap::new(),
                status,
                written: None,
                stopping: false,
            }),
            wake: Condvar::new(),
            silenced: AtomicU64::new(0),
            overloaded: AtomicBool::new(false),
            handler: Mutex::new(None),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn has_value(&self, id: u32) -> bool {
        (id as usize) < self.values.len()
    }

    pub fn value(&self, id: u32) -> f64 {
        self.values
            .get(id as usize)
            .map_or(0.0, |v| f64::from_bits(v.load(Ordering::Relaxed)))
    }

    pub fn set_value(&self, id: u32, value: f64) {
        if let Some(slot) = self.values.get(id as usize) {
            slot.store(value.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }

    pub fn rate(&self) -> f64 {
        f64::from_bits(self.sample_rate.load(Ordering::Relaxed))
    }

    pub fn set_rate(&self, rate: f64) {
        self.sample_rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    pub fn set_handler(&self, handler: Option<ComPtr<IComponentHandler>>) {
        *self.handler.lock().unwrap_or_else(PoisonError::into_inner) = handler;
    }

    pub fn notify_host(self: &Arc<Shared>, flags: i32) {
        let weak = Arc::downgrade(self);
        main_thread::run(Box::new(move || {
            let Some(shared) = weak.upgrade() else {
                return;
            };
            let handler = shared
                .handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(handler) = handler {
                unsafe { handler.restartComponent(flags) };
            }
        }));
    }
}
