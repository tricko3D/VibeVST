use crate::com::{EventList, Handler, HostApplication, MemoryStream, ParamChanges};
use std::ffi::{CString, c_char, c_int, c_void};
use std::path::Path;
use vst3::Steinberg::Vst::Event_::EventTypes_::{kNoteOffEvent, kNoteOnEvent};
use vst3::Steinberg::Vst::ProcessModes_::{kOffline, kRealtime};
use vst3::Steinberg::Vst::SymbolicSampleSizes_::{kSample32, kSample64};
use vst3::Steinberg::Vst::{
    AudioBusBuffers, AudioBusBuffers__type0, Event, IAudioProcessor, IAudioProcessorTrait,
    IComponent, IComponentHandler, IComponentTrait, IEditController, IEditControllerTrait,
    IEventList, IParameterChanges, ParameterInfo, ProcessData, ProcessSetup,
};
use vst3::Steinberg::{
    FUnknown, IBStream, IPluginBaseTrait, IPluginFactory, IPluginFactory2, IPluginFactory2Trait,
    IPluginFactoryTrait, PClassInfo2, TUID, kResultOk,
};
use vst3::{ComPtr, ComWrapper, Interface};

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

pub struct Module {
    factory: ComPtr<IPluginFactory>,
}

pub struct ClassInfo {
    pub cid: TUID,
    pub name: String,
    pub category: String,
    pub subcategories: String,
}

fn text(chars: &[c_char]) -> String {
    let bytes: Vec<u8> = chars
        .iter()
        .take_while(|c| **c != 0)
        .map(|c| *c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Module {
    pub fn load(bundle: &Path) -> Result<Module, String> {
        let binary = bundle.join("Contents").join("MacOS").join("VibeVST");
        let path = CString::new(binary.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let handle = unsafe { dlopen(path.as_ptr(), 2) };
        if handle.is_null() {
            return Err(format!("cannot load {}", binary.display()));
        }
        let symbol = |name: &str| {
            let name = CString::new(name).expect("symbol name");
            unsafe { dlsym(handle, name.as_ptr()) }
        };
        let entry = symbol("bundleEntry");
        let exit = symbol("bundleExit");
        let get_factory = symbol("GetPluginFactory");
        if entry.is_null() || exit.is_null() || get_factory.is_null() {
            return Err(
                "the bundle must export bundleEntry, bundleExit and GetPluginFactory".into(),
            );
        }
        let entry: extern "system" fn(*mut c_void) -> bool = unsafe { std::mem::transmute(entry) };
        if !entry(std::ptr::null_mut()) {
            return Err("bundleEntry returned false".into());
        }
        let get_factory: extern "system" fn() -> *mut IPluginFactory =
            unsafe { std::mem::transmute(get_factory) };
        let factory =
            unsafe { ComPtr::from_raw(get_factory()) }.ok_or("GetPluginFactory returned null")?;
        Ok(Module { factory })
    }

    pub fn classes(&self) -> Vec<ClassInfo> {
        let factory2 = self.factory.cast::<IPluginFactory2>();
        let count = unsafe { self.factory.countClasses() };
        (0..count)
            .filter_map(|index| {
                let factory2 = factory2.as_ref()?;
                let mut info: PClassInfo2 = unsafe { std::mem::zeroed() };
                (unsafe { factory2.getClassInfo2(index, &mut info) } == kResultOk).then(|| {
                    ClassInfo {
                        cid: info.cid,
                        name: text(&info.name),
                        category: text(&info.category),
                        subcategories: text(&info.subCategories),
                    }
                })
            })
            .collect()
    }

    pub fn instantiate(&self, cid: &TUID) -> Result<Instance, String> {
        let mut object: *mut c_void = std::ptr::null_mut();
        let result = unsafe {
            self.factory.createInstance(
                cid.as_ptr(),
                IComponent::IID.as_ptr() as *const c_char,
                &mut object,
            )
        };
        if result != kResultOk {
            return Err(format!("createInstance failed with {result}"));
        }
        let component = unsafe { ComPtr::from_raw(object as *mut IComponent) }
            .ok_or("createInstance returned null")?;
        let host = ComWrapper::new(HostApplication);
        let context = host.to_com_ptr::<FUnknown>().expect("host interface");
        if unsafe { component.initialize(context.as_ptr()) } != kResultOk {
            return Err("initialize failed".into());
        }
        let processor = component
            .cast::<IAudioProcessor>()
            .ok_or("no IAudioProcessor")?;
        let controller = component
            .cast::<IEditController>()
            .ok_or("no IEditController on the component")?;
        let handler = ComWrapper::new(Handler::default());
        let handler_ptr = handler
            .to_com_ptr::<IComponentHandler>()
            .expect("handler interface");
        unsafe { controller.setComponentHandler(handler_ptr.as_ptr()) };
        Ok(Instance {
            component,
            processor,
            controller,
            handler,
            wide: true,
            realtime: false,
            active: false,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Note {
    pub offset: i32,
    pub pitch: i16,
    pub velocity: f32,
    pub on: bool,
}

#[derive(Default)]
pub struct Block<'a> {
    pub frames: usize,
    pub input: Option<[&'a [f64]; 2]>,
    pub notes: Vec<Note>,
    pub params: Vec<(u32, i32, f64)>,
}

pub struct Instance {
    pub component: ComPtr<IComponent>,
    pub processor: ComPtr<IAudioProcessor>,
    pub controller: ComPtr<IEditController>,
    pub handler: ComWrapper<Handler>,
    wide: bool,
    realtime: bool,
    active: bool,
}

impl Instance {
    pub fn set_state(&self, bytes: &[u8]) -> bool {
        let stream = ComWrapper::new(MemoryStream::with(bytes));
        let pointer = stream.to_com_ptr::<IBStream>().expect("stream interface");
        unsafe { self.component.setState(pointer.as_ptr()) == kResultOk }
    }

    pub fn state(&self) -> Vec<u8> {
        let stream = ComWrapper::new(MemoryStream::default());
        let pointer = stream.to_com_ptr::<IBStream>().expect("stream interface");
        let result = unsafe { self.component.getState(pointer.as_ptr()) };
        assert_eq!(result, kResultOk, "getState failed");
        stream.data.borrow().clone()
    }

    pub fn start(
        &mut self,
        rate: f64,
        max_block: usize,
        wide: bool,
        realtime: bool,
    ) -> Result<(), String> {
        self.wide = wide;
        self.realtime = realtime;
        let mut setup = ProcessSetup {
            processMode: if realtime { kRealtime } else { kOffline } as i32,
            symbolicSampleSize: if wide { kSample64 } else { kSample32 } as i32,
            maxSamplesPerBlock: max_block as i32,
            sampleRate: rate,
        };
        unsafe {
            if self
                .processor
                .canProcessSampleSize(setup.symbolicSampleSize)
                != kResultOk
            {
                return Err("sample size refused".into());
            }
            if self.processor.setupProcessing(&mut setup) != kResultOk {
                return Err("setupProcessing failed".into());
            }
            if self.component.setActive(1) != kResultOk {
                return Err("setActive failed".into());
            }
            self.processor.setProcessing(1);
        }
        self.active = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        if self.active {
            unsafe {
                self.processor.setProcessing(0);
                self.component.setActive(0);
            }
            self.active = false;
        }
    }

    pub fn restarts(&self) -> Vec<i32> {
        self.handler.restarts.lock().expect("unpoisoned").clone()
    }

    pub fn parameter_count(&self) -> i32 {
        unsafe { self.controller.getParameterCount() }
    }

    pub fn parameter(&self, index: i32) -> Option<(u32, String, i32)> {
        let mut info: ParameterInfo = unsafe { std::mem::zeroed() };
        if unsafe { self.controller.getParameterInfo(index, &mut info) } != kResultOk {
            return None;
        }
        let units: Vec<u16> = info
            .title
            .iter()
            .take_while(|u| **u != 0)
            .copied()
            .collect();
        Some((info.id, String::from_utf16_lossy(&units), info.flags))
    }

    pub fn value(&self, id: u32) -> f64 {
        unsafe { self.controller.getParamNormalized(id) }
    }

    pub fn process(&self, block: &Block) -> [Vec<f64>; 2] {
        let frames = block.frames;
        let mut input64: [Vec<f64>; 2] = match block.input {
            Some([l, r]) => [l.to_vec(), r.to_vec()],
            None => [vec![0.0; frames], vec![0.0; frames]],
        };
        let mut input32: [Vec<f32>; 2] = [
            input64[0].iter().map(|v| *v as f32).collect(),
            input64[1].iter().map(|v| *v as f32).collect(),
        ];
        let mut output64 = [vec![0.0f64; frames], vec![0.0f64; frames]];
        let mut output32 = [vec![0.0f32; frames], vec![0.0f32; frames]];
        let mut in64 = [input64[0].as_mut_ptr(), input64[1].as_mut_ptr()];
        let mut in32 = [input32[0].as_mut_ptr(), input32[1].as_mut_ptr()];
        let mut out64 = [output64[0].as_mut_ptr(), output64[1].as_mut_ptr()];
        let mut out32 = [output32[0].as_mut_ptr(), output32[1].as_mut_ptr()];
        let channels = |wide: bool, p64: *mut *mut f64, p32: *mut *mut f32| AudioBusBuffers {
            numChannels: 2,
            silenceFlags: 0,
            __field0: if wide {
                AudioBusBuffers__type0 {
                    channelBuffers64: p64,
                }
            } else {
                AudioBusBuffers__type0 {
                    channelBuffers32: p32,
                }
            },
        };
        let mut inputs = channels(self.wide, in64.as_mut_ptr(), in32.as_mut_ptr());
        let mut outputs = channels(self.wide, out64.as_mut_ptr(), out32.as_mut_ptr());
        let events = ComWrapper::new(EventList {
            events: block.notes.iter().map(|n| note_event(*n)).collect(),
        });
        let events = events.to_com_ptr::<IEventList>().expect("event list");
        let changes = ComWrapper::new(ParamChanges::new(&block.params));
        let changes = changes.to_com_ptr::<IParameterChanges>().expect("changes");
        let mut data = ProcessData {
            processMode: if self.realtime { kRealtime } else { kOffline } as i32,
            symbolicSampleSize: if self.wide { kSample64 } else { kSample32 } as i32,
            numSamples: frames as i32,
            numInputs: 1,
            numOutputs: 1,
            inputs: &mut inputs,
            outputs: &mut outputs,
            inputParameterChanges: changes.as_ptr(),
            outputParameterChanges: std::ptr::null_mut(),
            inputEvents: events.as_ptr(),
            outputEvents: std::ptr::null_mut(),
            processContext: std::ptr::null_mut(),
        };
        let result = unsafe { self.processor.process(&mut data) };
        assert_eq!(result, kResultOk, "process failed");
        if self.wide {
            output64
        } else {
            [
                output32[0].iter().map(|v| f64::from(*v)).collect(),
                output32[1].iter().map(|v| f64::from(*v)).collect(),
            ]
        }
    }

    pub fn process_flush(&self, params: &[(u32, i32, f64)]) {
        let changes = ComWrapper::new(ParamChanges::new(params));
        let changes = changes.to_com_ptr::<IParameterChanges>().expect("changes");
        let mut data: ProcessData = unsafe { std::mem::zeroed() };
        data.symbolicSampleSize = if self.wide { kSample64 } else { kSample32 } as i32;
        data.inputParameterChanges = changes.as_ptr();
        let result = unsafe { self.processor.process(&mut data) };
        assert_eq!(result, kResultOk, "flush failed");
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop();
        unsafe { self.component.terminate() };
    }
}

fn note_event(note: Note) -> Event {
    let mut event: Event = unsafe { std::mem::zeroed() };
    event.sampleOffset = note.offset;
    if note.on {
        event.r#type = kNoteOnEvent as u16;
        event.__field0.noteOn.pitch = note.pitch;
        event.__field0.noteOn.velocity = note.velocity;
        event.__field0.noteOn.noteId = -1;
    } else {
        event.r#type = kNoteOffEvent as u16;
        event.__field0.noteOff.pitch = note.pitch;
        event.__field0.noteOff.velocity = note.velocity;
        event.__field0.noteOff.noteId = -1;
    }
    event
}

#[cfg(target_os = "macos")]
pub fn pump(seconds: f64) {
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFRunLoopDefaultMode: *const c_void;
        fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: u8) -> i32;
    }
    unsafe { CFRunLoopRunInMode(kCFRunLoopDefaultMode, seconds, 0) };
}
