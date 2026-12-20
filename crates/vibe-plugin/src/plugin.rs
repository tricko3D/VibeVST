use crate::audio::{AudioSide, rebuild};
use crate::files::{create_default_entry, default_home};
use crate::layout::{
    EMPTY_TITLE, Layout, SLOTS, SUSTAIN_ID, SlotTable, code_from_plain, is_list, parse_code,
    plain_from_code, step_count,
};
use crate::reload;
use crate::saved::{FORMAT, SavedState};
use crate::shared::{FileStamp, Shared};
use crate::stream;
use crate::text::{read_utf16, write_utf16};
use crate::worker;
use std::ffi::c_char;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use vibe_engine::FlushDenormals;
use vibe_ir::PluginKind;
use vst3::Steinberg::Vst::BusDirections_::kInput;
use vst3::Steinberg::Vst::BusInfo_::BusFlags_::kDefaultActive;
use vst3::Steinberg::Vst::BusTypes_::kMain;
use vst3::Steinberg::Vst::ControllerNumbers_::kCtrlSustainOnOff;
use vst3::Steinberg::Vst::MediaTypes_::{kAudio, kEvent};
use vst3::Steinberg::Vst::ParameterInfo_::ParameterFlags_::{kCanAutomate, kIsHidden, kIsList};
use vst3::Steinberg::Vst::SymbolicSampleSizes_::{kSample32, kSample64};
use vst3::Steinberg::Vst::{
    BusDirection, BusInfo, CtrlNumber, IAudioProcessor, IAudioProcessorTrait, IComponent,
    IComponentHandler, IComponentTrait, IEditController, IEditControllerTrait, IMidiMapping,
    IMidiMappingTrait, IProcessContextRequirements, IProcessContextRequirementsTrait, IoMode,
    MediaType, ParamID, ParamValue, ParameterInfo, ProcessData, ProcessSetup, RoutingInfo,
    SpeakerArr, SpeakerArrangement, String128, TChar, kInfiniteTail, kRootUnitId,
};
use vst3::Steinberg::{
    FUnknown, IBStream, IPlugView, IPluginBaseTrait, TBool, TUID, int16, kInvalidArgument,
    kNotImplemented, kResultFalse, kResultOk, kResultTrue, tresult,
};
use vst3::{Class, ComRef};

const PARAM_TEXT_LIMIT: usize = 128;

pub struct VibePlugin {
    shared: Arc<Shared>,
    audio: Mutex<AudioSide>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Class for VibePlugin {
    type Interfaces = (
        IComponent,
        IAudioProcessor,
        IEditController,
        IMidiMapping,
        IProcessContextRequirements,
    );
}

impl VibePlugin {
    pub fn new(kind: PluginKind) -> VibePlugin {
        let shared = Shared::new(kind, default_home());
        let rate = shared.rate();
        VibePlugin {
            shared,
            audio: Mutex::new(AudioSide::new(kind, rate)),
            worker: Mutex::new(None),
        }
    }

    fn audio(&self) -> std::sync::MutexGuard<'_, AudioSide> {
        self.audio.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn is_instrument(&self) -> bool {
        self.shared.kind == PluginKind::Instrument
    }

    fn parameter_count(&self) -> u32 {
        if self.is_instrument() {
            SUSTAIN_ID + 1
        } else {
            SLOTS as u32
        }
    }

    fn start_worker(&self) {
        let mut worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner);
        if worker.is_none() {
            self.shared.lock().stopping = false;
            *worker = worker::spawn(Arc::clone(&self.shared)).ok();
        }
    }

    fn stop_worker(&self) {
        let handle = self
            .worker
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(handle) = handle {
            worker::stop(&self.shared, handle);
        }
    }

    fn ensure_entry(&self) {
        let mut control = self.shared.lock();
        if control.entry.is_some() {
            return;
        }
        match create_default_entry(&self.shared.home, self.shared.kind) {
            Ok(path) => {
                control.entry = Some(path);
                control.generation += 1;
                control.load_now = true;
                self.shared.wake.notify_all();
            }
            Err(error) => reload::no_file(
                &self.shared,
                &mut control,
                format!(
                    "cannot create a program file in {}: {error}",
                    self.shared.home.display()
                ),
            ),
        }
    }

    fn layout(&self) -> Arc<Layout> {
        Arc::clone(&self.shared.lock().layout)
    }

    fn bus_counts(&self, media: MediaType, direction: BusDirection) -> i32 {
        let input = direction == kInput as BusDirection;
        match i64::from(media) {
            m if m == i64::from(kAudio) => {
                if input {
                    i32::from(!self.is_instrument())
                } else {
                    1
                }
            }
            m if m == i64::from(kEvent) => i32::from(input && self.is_instrument()),
            _ => 0,
        }
    }

    fn restore(&self, saved: SavedState) {
        let mut control = self.shared.lock();
        control.generation += 1;
        control.entry = saved.entry.clone();
        control.slots = SlotTable::from_map(&saved.slots);
        control.remembered = saved.values;
        control.layout = Arc::new(Layout::empty());
        control.playing_source = None;
        control.watched = control.entry.as_deref().and_then(FileStamp::read);
        control.changed_at = None;
        control.load_now = false;
        control.written = None;
        match saved.source {
            Some(source) => {
                let on_disk = control
                    .entry
                    .as_deref()
                    .and_then(|path| std::fs::read_to_string(path).ok());
                let name = control
                    .entry
                    .as_deref()
                    .and_then(|path| path.file_name())
                    .map_or_else(
                        || "snapshot.vibe".into(),
                        |n| n.to_string_lossy().into_owned(),
                    );
                match reload::compile(self.shared.kind, &name, &source) {
                    Ok(build) => reload::install(&self.shared, &mut control, build, source.clone()),
                    Err(failure) => reload::reject(&self.shared, &mut control, failure),
                }
                if on_disk.as_ref() != Some(&source) {
                    reload::restored_differs(&self.shared, &mut control, on_disk.is_some());
                }
            }
            None => control.load_now = control.entry.is_some(),
        }
        self.shared.wake.notify_all();
    }
}

impl Drop for VibePlugin {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

impl IPluginBaseTrait for VibePlugin {
    unsafe fn initialize(&self, _context: *mut FUnknown) -> tresult {
        self.start_worker();
        kResultOk
    }

    unsafe fn terminate(&self) -> tresult {
        self.stop_worker();
        self.shared.set_handler(None);
        kResultOk
    }
}

impl IComponentTrait for VibePlugin {
    unsafe fn getControllerClassId(&self, _class_id: *mut TUID) -> tresult {
        kNotImplemented
    }

    unsafe fn setIoMode(&self, _mode: IoMode) -> tresult {
        kResultOk
    }

    unsafe fn getBusCount(&self, media: MediaType, direction: BusDirection) -> i32 {
        self.bus_counts(media, direction)
    }

    unsafe fn getBusInfo(
        &self,
        media: MediaType,
        direction: BusDirection,
        index: i32,
        bus: *mut BusInfo,
    ) -> tresult {
        let Some(bus) = (unsafe { bus.as_mut() }) else {
            return kInvalidArgument;
        };
        if index < 0 || index >= self.bus_counts(media, direction) {
            return kInvalidArgument;
        }
        let input = direction == kInput as BusDirection;
        let audio = i64::from(media) == i64::from(kAudio);
        bus.mediaType = media;
        bus.direction = direction;
        bus.channelCount = if audio { 2 } else { 16 };
        let name = match (audio, input) {
            (true, true) => "Input",
            (true, false) => "Output",
            (false, _) => "Notes",
        };
        write_utf16(name, &mut bus.name);
        bus.busType = kMain as i32;
        bus.flags = kDefaultActive;
        kResultOk
    }

    unsafe fn getRoutingInfo(
        &self,
        _input: *mut RoutingInfo,
        _output: *mut RoutingInfo,
    ) -> tresult {
        kNotImplemented
    }

    unsafe fn activateBus(
        &self,
        _media: MediaType,
        _direction: BusDirection,
        _index: i32,
        _state: TBool,
    ) -> tresult {
        kResultOk
    }

    unsafe fn setActive(&self, state: TBool) -> tresult {
        if state != 0 {
            self.ensure_entry();
            self.audio().restart(&self.shared);
        }
        kResultOk
    }

    unsafe fn setState(&self, state: *mut IBStream) -> tresult {
        let Some(bytes) = (unsafe { stream::read_all(state) }) else {
            return kInvalidArgument;
        };
        let Ok(saved) = serde_json::from_slice::<SavedState>(&bytes) else {
            return kResultFalse;
        };
        if saved.format > FORMAT {
            return kResultFalse;
        }
        self.restore(saved);
        kResultOk
    }

    unsafe fn getState(&self, state: *mut IBStream) -> tresult {
        self.ensure_entry();
        let saved = reload::snapshot(&self.shared, &self.shared.lock());
        let Ok(bytes) = serde_json::to_vec(&saved) else {
            return kResultFalse;
        };
        if unsafe { stream::write_all(state, &bytes) } {
            kResultOk
        } else {
            kResultFalse
        }
    }
}

impl IAudioProcessorTrait for VibePlugin {
    unsafe fn setBusArrangements(
        &self,
        inputs: *mut SpeakerArrangement,
        input_count: i32,
        outputs: *mut SpeakerArrangement,
        output_count: i32,
    ) -> tresult {
        let expected_inputs = self.bus_counts(kAudio as MediaType, kInput as BusDirection);
        if input_count != expected_inputs || output_count != 1 {
            return kResultFalse;
        }
        let stereo = |list: *mut SpeakerArrangement, count: i32| {
            (0..count as usize).all(|i| unsafe { *list.add(i) } == SpeakerArr::kStereo)
        };
        if (input_count > 0 && inputs.is_null()) || outputs.is_null() {
            return kInvalidArgument;
        }
        if stereo(inputs, input_count) && stereo(outputs, output_count) {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getBusArrangement(
        &self,
        direction: BusDirection,
        index: i32,
        arrangement: *mut SpeakerArrangement,
    ) -> tresult {
        let Some(arrangement) = (unsafe { arrangement.as_mut() }) else {
            return kInvalidArgument;
        };
        if index < 0 || index >= self.bus_counts(kAudio as MediaType, direction) {
            return kInvalidArgument;
        }
        *arrangement = SpeakerArr::kStereo;
        kResultOk
    }

    unsafe fn canProcessSampleSize(&self, size: i32) -> tresult {
        if size == kSample32 as i32 || size == kSample64 as i32 {
            kResultTrue
        } else {
            kResultFalse
        }
    }

    unsafe fn getLatencySamples(&self) -> u32 {
        0
    }

    unsafe fn setupProcessing(&self, setup: *mut ProcessSetup) -> tresult {
        let Some(setup) = (unsafe { setup.as_ref() }) else {
            return kInvalidArgument;
        };
        let rate = setup.sampleRate;
        if !(rate.is_finite() && rate > 0.0) {
            return kInvalidArgument;
        }
        {
            let _control = self.shared.lock();
            self.shared.set_rate(rate);
            if let Some(waiting) = self.shared.incoming.take() {
                drop(
                    self.shared
                        .incoming
                        .put(rebuild(&waiting, &self.shared, rate)),
                );
            }
        }
        self.audio().configure(&self.shared, rate);
        kResultOk
    }

    unsafe fn setProcessing(&self, _state: TBool) -> tresult {
        kResultOk
    }

    unsafe fn process(&self, data: *mut ProcessData) -> tresult {
        let Some(data) = (unsafe { data.as_mut() }) else {
            return kInvalidArgument;
        };
        let Ok(mut audio) = self.audio.try_lock() else {
            unsafe { crate::audio::silence(data) };
            return kResultOk;
        };
        let _flush = FlushDenormals::new();
        unsafe { audio.process(&self.shared, data) };
        kResultOk
    }

    unsafe fn getTailSamples(&self) -> u32 {
        kInfiniteTail
    }
}

impl IProcessContextRequirementsTrait for VibePlugin {
    unsafe fn getProcessContextRequirements(&self) -> u32 {
        0
    }
}

impl IEditControllerTrait for VibePlugin {
    unsafe fn setComponentState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn setState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getState(&self, _state: *mut IBStream) -> tresult {
        kResultOk
    }

    unsafe fn getParameterCount(&self) -> i32 {
        self.parameter_count() as i32
    }

    unsafe fn getParameterInfo(&self, index: i32, info: *mut ParameterInfo) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        if index < 0 || index as u32 >= self.parameter_count() {
            return kInvalidArgument;
        }
        let id = index as u32;
        info.id = id;
        info.unitId = kRootUnitId;
        write_utf16("", &mut info.units);
        if id == SUSTAIN_ID {
            write_utf16("Sustain pedal", &mut info.title);
            write_utf16("Sustain", &mut info.shortTitle);
            info.stepCount = 1;
            info.defaultNormalizedValue = 0.0;
            info.flags = kIsHidden;
            return kResultOk;
        }
        let layout = self.layout();
        match layout.in_slot(id) {
            Some((_, param)) => {
                write_utf16(&param.label, &mut info.title);
                write_utf16(&param.name, &mut info.shortTitle);
                info.stepCount = step_count(param);
                info.defaultNormalizedValue = param.normalize(param.default);
                info.flags = kCanAutomate | if is_list(param) { kIsList } else { 0 };
            }
            None => {
                write_utf16(EMPTY_TITLE, &mut info.title);
                write_utf16(EMPTY_TITLE, &mut info.shortTitle);
                info.stepCount = 0;
                info.defaultNormalizedValue = 0.0;
                info.flags = kCanAutomate;
            }
        }
        kResultOk
    }

    unsafe fn getParamStringByValue(
        &self,
        id: ParamID,
        value: ParamValue,
        string: *mut String128,
    ) -> tresult {
        let Some(string) = (unsafe { string.as_mut() }) else {
            return kInvalidArgument;
        };
        if !self.shared.has_value(id) {
            return kInvalidArgument;
        }
        let text = if id == SUSTAIN_ID {
            if value >= 0.5 { "down" } else { "up" }.to_string()
        } else {
            self.layout().in_slot(id).map_or_else(
                || EMPTY_TITLE.to_string(),
                |(_, p)| p.format(p.denormalize(value)),
            )
        };
        write_utf16(&text, string);
        kResultOk
    }

    unsafe fn getParamValueByString(
        &self,
        id: ParamID,
        string: *mut TChar,
        value: *mut ParamValue,
    ) -> tresult {
        let Some(value) = (unsafe { value.as_mut() }) else {
            return kInvalidArgument;
        };
        let text = unsafe { read_utf16(string, PARAM_TEXT_LIMIT) };
        let layout = self.layout();
        let Some((_, param)) = layout.in_slot(id) else {
            return kResultFalse;
        };
        match parse_code(param, &text) {
            Some(code) => {
                *value = param.normalize(code);
                kResultOk
            }
            None => kResultFalse,
        }
    }

    unsafe fn normalizedParamToPlain(&self, id: ParamID, value: ParamValue) -> ParamValue {
        self.layout()
            .in_slot(id)
            .map_or(value, |(_, p)| plain_from_code(p, p.denormalize(value)))
    }

    unsafe fn plainParamToNormalized(&self, id: ParamID, plain: ParamValue) -> ParamValue {
        self.layout()
            .in_slot(id)
            .map_or(plain, |(_, p)| p.normalize(code_from_plain(p, plain)))
    }

    unsafe fn getParamNormalized(&self, id: ParamID) -> ParamValue {
        self.shared.value(id)
    }

    unsafe fn setParamNormalized(&self, id: ParamID, value: ParamValue) -> tresult {
        if !self.shared.has_value(id) {
            return kInvalidArgument;
        }
        self.shared.set_value(id, value);
        kResultOk
    }

    unsafe fn setComponentHandler(&self, handler: *mut IComponentHandler) -> tresult {
        let handler = unsafe { ComRef::from_raw(handler) }.map(|h| h.to_com_ptr());
        self.shared.set_handler(handler);
        kResultOk
    }

    unsafe fn createView(&self, _name: *const c_char) -> *mut IPlugView {
        std::ptr::null_mut()
    }
}

impl IMidiMappingTrait for VibePlugin {
    unsafe fn getMidiControllerAssignment(
        &self,
        bus: i32,
        _channel: int16,
        controller: CtrlNumber,
        id: *mut ParamID,
    ) -> tresult {
        let Some(id) = (unsafe { id.as_mut() }) else {
            return kInvalidArgument;
        };
        if self.is_instrument() && bus == 0 && i32::from(controller) == kCtrlSustainOnOff as i32 {
            *id = SUSTAIN_ID;
            kResultTrue
        } else {
            kResultFalse
        }
    }
}
