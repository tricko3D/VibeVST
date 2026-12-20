use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Mutex;
use vst3::Steinberg::IBStream_::IStreamSeekMode_::{kIBSeekCur, kIBSeekEnd, kIBSeekSet};
use vst3::Steinberg::Vst::{
    Event, IComponentHandler, IComponentHandlerTrait, IEventList, IEventListTrait,
    IHostApplication, IHostApplicationTrait, IParamValueQueue, IParamValueQueueTrait,
    IParameterChanges, IParameterChangesTrait, ParamID, ParamValue, String128,
};
use vst3::Steinberg::{
    IBStream, IBStreamTrait, TUID, int32, int64, kInvalidArgument, kResultFalse, kResultOk, tresult,
};
use vst3::{Class, ComPtr, ComWrapper};

pub struct HostApplication;

impl Class for HostApplication {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        let Some(name) = (unsafe { name.as_mut() }) else {
            return kInvalidArgument;
        };
        for (slot, unit) in name.iter_mut().zip("vibe-host".encode_utf16().chain([0])) {
            *slot = unit;
        }
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        _cid: *mut TUID,
        _iid: *mut TUID,
        _object: *mut *mut c_void,
    ) -> tresult {
        kResultFalse
    }
}

#[derive(Default)]
pub struct Handler {
    pub restarts: Mutex<Vec<i32>>,
}

impl Class for Handler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for Handler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, _id: ParamID, _value: ParamValue) -> tresult {
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.restarts.lock().expect("unpoisoned").push(flags);
        kResultOk
    }
}

pub struct EventList {
    pub events: Vec<Event>,
}

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        self.events.len() as int32
    }

    unsafe fn getEvent(&self, index: int32, event: *mut Event) -> tresult {
        match (
            usize::try_from(index).ok().and_then(|i| self.events.get(i)),
            unsafe { event.as_mut() },
        ) {
            (Some(found), Some(target)) => {
                *target = *found;
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn addEvent(&self, _event: *mut Event) -> tresult {
        kResultFalse
    }
}

pub struct ParamQueue {
    pub id: ParamID,
    pub points: Vec<(i32, f64)>,
}

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        self.id
    }

    unsafe fn getPointCount(&self) -> int32 {
        self.points.len() as int32
    }

    unsafe fn getPoint(&self, index: int32, offset: *mut int32, value: *mut ParamValue) -> tresult {
        let Some((at, v)) = usize::try_from(index).ok().and_then(|i| self.points.get(i)) else {
            return kInvalidArgument;
        };
        unsafe {
            *offset = *at;
            *value = *v;
        }
        kResultOk
    }

    unsafe fn addPoint(&self, _offset: int32, _value: ParamValue, _index: *mut int32) -> tresult {
        kResultFalse
    }
}

pub struct ParamChanges {
    pub queues: Vec<ComPtr<IParamValueQueue>>,
}

impl ParamChanges {
    pub fn new(changes: &[(ParamID, i32, f64)]) -> ParamChanges {
        let mut ids: Vec<ParamID> = changes.iter().map(|c| c.0).collect();
        ids.sort_unstable();
        ids.dedup();
        let queues = ids
            .into_iter()
            .map(|id| {
                let mut points: Vec<(i32, f64)> = changes
                    .iter()
                    .filter(|c| c.0 == id)
                    .map(|c| (c.1, c.2))
                    .collect();
                points.sort_by_key(|p| p.0);
                ComWrapper::new(ParamQueue { id, points })
                    .to_com_ptr::<IParamValueQueue>()
                    .expect("queue interface")
            })
            .collect();
        ParamChanges { queues }
    }
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        self.queues.len() as int32
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.queues.get(i))
            .map_or(std::ptr::null_mut(), |q| q.as_ptr())
    }

    unsafe fn addParameterData(
        &self,
        _id: *const ParamID,
        _index: *mut int32,
    ) -> *mut IParamValueQueue {
        std::ptr::null_mut()
    }
}

#[derive(Default)]
pub struct MemoryStream {
    pub data: RefCell<Vec<u8>>,
    position: Cell<usize>,
}

impl MemoryStream {
    pub fn with(bytes: &[u8]) -> MemoryStream {
        MemoryStream {
            data: RefCell::new(bytes.to_vec()),
            position: Cell::new(0),
        }
    }
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, count: int32, read: *mut int32) -> tresult {
        let data = self.data.borrow();
        let start = self.position.get().min(data.len());
        let amount = (count.max(0) as usize).min(data.len() - start);
        unsafe { std::ptr::copy_nonoverlapping(data[start..].as_ptr(), buffer as *mut u8, amount) };
        self.position.set(start + amount);
        if let Some(read) = unsafe { read.as_mut() } {
            *read = amount as int32;
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, count: int32, written: *mut int32) -> tresult {
        let amount = count.max(0) as usize;
        let bytes = unsafe { std::slice::from_raw_parts(buffer as *const u8, amount) };
        let mut data = self.data.borrow_mut();
        let start = self.position.get();
        if data.len() < start + amount {
            data.resize(start + amount, 0);
        }
        data[start..start + amount].copy_from_slice(bytes);
        self.position.set(start + amount);
        if let Some(written) = unsafe { written.as_mut() } {
            *written = amount as int32;
        }
        kResultOk
    }

    unsafe fn seek(&self, position: int64, mode: int32, result: *mut int64) -> tresult {
        let length = self.data.borrow().len() as i64;
        let base = match i64::from(mode) {
            m if m == i64::from(kIBSeekSet) => 0,
            m if m == i64::from(kIBSeekCur) => self.position.get() as i64,
            m if m == i64::from(kIBSeekEnd) => length,
            _ => return kInvalidArgument,
        };
        let target = (base + position).clamp(0, length);
        self.position.set(target as usize);
        if let Some(result) = unsafe { result.as_mut() } {
            *result = target;
        }
        kResultOk
    }

    unsafe fn tell(&self, position: *mut int64) -> tresult {
        if let Some(position) = unsafe { position.as_mut() } {
            *position = self.position.get() as i64;
        }
        kResultOk
    }
}
