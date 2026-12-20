mod audio;
mod files;
mod layout;
mod mailbox;
mod main_thread;
mod plugin;
mod reload;
mod saved;
mod shared;
mod status;
mod stream;
mod text;
mod worker;

pub use files::{EFFECT_TEMPLATE, INSTRUMENT_TEMPLATE};
pub use layout::{EMPTY_TITLE, SLOTS, SUSTAIN_ID};
pub use saved::SavedState;
pub use status::status_path;

use plugin::VibePlugin;
use std::ffi::c_void;
use text::{write_ascii, write_utf16};
use vibe_ir::PluginKind;
use vst3::Steinberg::PClassInfo_::ClassCardinality_::kManyInstances;
use vst3::Steinberg::PFactoryInfo_::FactoryFlags_::kUnicode;
use vst3::Steinberg::Vst::PlugType;
use vst3::Steinberg::{
    FIDString, FUnknown, IPluginFactory, IPluginFactory2Trait, IPluginFactory3,
    IPluginFactory3Trait, IPluginFactoryTrait, PClassInfo, PClassInfo2, PClassInfoW, PFactoryInfo,
    TUID, kInvalidArgument, kResultOk, tresult,
};
use vst3::{Class, ComWrapper, uid};

pub const VENDOR: &str = "VibeVST";
const AUDIO_MODULE_CLASS: &str = "Audio Module Class";
const SDK_VERSION: &str = "VST 3.8.0";

pub struct Flavor {
    pub cid: TUID,
    pub name: &'static str,
    pub kind: PluginKind,
    subcategories: *const std::ffi::c_char,
}

unsafe impl Sync for Flavor {}

pub const INSTRUMENT_CID: TUID = uid(0x5A1B7E31, 0x2C9D4F60, 0x8E3A71B2, 0x4D6C0F95);
pub const EFFECT_CID: TUID = uid(0x7C42D9A8, 0x1E5B4A07, 0x9F2C63E1, 0xB08D5A44);

pub static FLAVORS: [Flavor; 2] = [
    Flavor {
        cid: INSTRUMENT_CID,
        name: "VibeVST Instrument",
        kind: PluginKind::Instrument,
        subcategories: PlugType::kInstrumentSynth,
    },
    Flavor {
        cid: EFFECT_CID,
        name: "VibeVST Effect",
        kind: PluginKind::Effect,
        subcategories: PlugType::kFx,
    },
];

impl Flavor {
    fn subcategories(&self) -> &'static str {
        unsafe { std::ffi::CStr::from_ptr(self.subcategories) }
            .to_str()
            .unwrap_or_default()
    }
}

fn flavor(index: i32) -> Option<&'static Flavor> {
    usize::try_from(index).ok().and_then(|i| FLAVORS.get(i))
}

struct Factory;

impl Class for Factory {
    type Interfaces = (IPluginFactory3,);
}

impl IPluginFactoryTrait for Factory {
    unsafe fn getFactoryInfo(&self, info: *mut PFactoryInfo) -> tresult {
        let Some(info) = (unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        write_ascii(VENDOR, &mut info.vendor);
        write_ascii("", &mut info.url);
        write_ascii("", &mut info.email);
        info.flags = kUnicode as i32;
        kResultOk
    }

    unsafe fn countClasses(&self) -> i32 {
        FLAVORS.len() as i32
    }

    unsafe fn getClassInfo(&self, index: i32, info: *mut PClassInfo) -> tresult {
        let (Some(flavor), Some(info)) = (flavor(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = flavor.cid;
        info.cardinality = kManyInstances as i32;
        write_ascii(AUDIO_MODULE_CLASS, &mut info.category);
        write_ascii(flavor.name, &mut info.name);
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: FIDString,
        iid: FIDString,
        object: *mut *mut c_void,
    ) -> tresult {
        if cid.is_null() || iid.is_null() || object.is_null() {
            return kInvalidArgument;
        }
        let wanted = unsafe { *(cid as *const TUID) };
        let Some(flavor) = FLAVORS.iter().find(|f| f.cid == wanted) else {
            return kInvalidArgument;
        };
        let Some(instance) = ComWrapper::new(VibePlugin::new(flavor.kind)).to_com_ptr::<FUnknown>()
        else {
            return kInvalidArgument;
        };
        let raw = instance.as_ptr();
        unsafe { ((*(*raw).vtbl).queryInterface)(raw, iid as *const TUID, object) }
    }
}

impl IPluginFactory2Trait for Factory {
    unsafe fn getClassInfo2(&self, index: i32, info: *mut PClassInfo2) -> tresult {
        let (Some(flavor), Some(info)) = (flavor(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = flavor.cid;
        info.cardinality = kManyInstances as i32;
        write_ascii(AUDIO_MODULE_CLASS, &mut info.category);
        write_ascii(flavor.name, &mut info.name);
        info.classFlags = 0;
        write_ascii(flavor.subcategories(), &mut info.subCategories);
        write_ascii(VENDOR, &mut info.vendor);
        write_ascii(env!("CARGO_PKG_VERSION"), &mut info.version);
        write_ascii(SDK_VERSION, &mut info.sdkVersion);
        kResultOk
    }
}

impl IPluginFactory3Trait for Factory {
    unsafe fn getClassInfoUnicode(&self, index: i32, info: *mut PClassInfoW) -> tresult {
        let (Some(flavor), Some(info)) = (flavor(index), unsafe { info.as_mut() }) else {
            return kInvalidArgument;
        };
        info.cid = flavor.cid;
        info.cardinality = kManyInstances as i32;
        write_ascii(AUDIO_MODULE_CLASS, &mut info.category);
        write_utf16(flavor.name, &mut info.name);
        info.classFlags = 0;
        write_ascii(flavor.subcategories(), &mut info.subCategories);
        write_utf16(VENDOR, &mut info.vendor);
        write_utf16(env!("CARGO_PKG_VERSION"), &mut info.version);
        write_utf16(SDK_VERSION, &mut info.sdkVersion);
        kResultOk
    }

    unsafe fn setHostContext(&self, _context: *mut FUnknown) -> tresult {
        kResultOk
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn keep_module_loaded() {
    use std::ffi::{c_char, c_int};

    #[repr(C)]
    struct SymbolInfo {
        file: *const c_char,
        base: *mut c_void,
        symbol: *const c_char,
        address: *mut c_void,
    }

    unsafe extern "C" {
        fn dladdr(address: *const c_void, info: *mut SymbolInfo) -> c_int;
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    }

    const NOW: c_int = 2;
    #[cfg(target_os = "macos")]
    const NO_DELETE: c_int = 0x80;
    #[cfg(target_os = "linux")]
    const NO_DELETE: c_int = 0x1000;

    let mut info = SymbolInfo {
        file: std::ptr::null(),
        base: std::ptr::null_mut(),
        symbol: std::ptr::null(),
        address: std::ptr::null_mut(),
    };
    let here = keep_module_loaded as *const c_void;
    if unsafe { dladdr(here, &mut info) } != 0 && !info.file.is_null() {
        unsafe { dlopen(info.file, NOW | NO_DELETE) };
    }
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleEntry(_bundle: *mut c_void) -> bool {
    keep_module_loaded();
    true
}

#[cfg(target_os = "macos")]
#[unsafe(no_mangle)]
extern "system" fn bundleExit() -> bool {
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleEntry(_library: *mut c_void) -> bool {
    keep_module_loaded();
    true
}

#[cfg(target_os = "linux")]
#[unsafe(no_mangle)]
extern "system" fn ModuleExit() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn InitDll() -> bool {
    true
}

#[cfg(target_os = "windows")]
#[unsafe(no_mangle)]
extern "system" fn ExitDll() -> bool {
    true
}

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut IPluginFactory {
    ComWrapper::new(Factory)
        .to_com_ptr::<IPluginFactory>()
        .map_or(std::ptr::null_mut(), |factory| factory.into_raw())
}
