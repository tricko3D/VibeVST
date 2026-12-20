use std::ffi::c_void;
use vst3::ComRef;
use vst3::Steinberg::{IBStream, IBStreamTrait, kResultOk};

const CHUNK: usize = 64 * 1024;

pub unsafe fn read_all(stream: *mut IBStream) -> Option<Vec<u8>> {
    let stream = unsafe { ComRef::from_raw(stream) }?;
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let mut read = 0;
        let result =
            unsafe { stream.read(chunk.as_mut_ptr() as *mut c_void, CHUNK as i32, &mut read) };
        if result != kResultOk || read <= 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read as usize]);
    }
    Some(bytes)
}

pub unsafe fn write_all(stream: *mut IBStream, bytes: &[u8]) -> bool {
    let Some(stream) = (unsafe { ComRef::from_raw(stream) }) else {
        return false;
    };
    let mut written_total = 0;
    while written_total < bytes.len() {
        let remaining = &bytes[written_total..];
        let count = remaining.len().min(i32::MAX as usize) as i32;
        let mut written = 0;
        let result =
            unsafe { stream.write(remaining.as_ptr() as *mut c_void, count, &mut written) };
        if result != kResultOk || written <= 0 {
            return false;
        }
        written_total += written as usize;
    }
    true
}
