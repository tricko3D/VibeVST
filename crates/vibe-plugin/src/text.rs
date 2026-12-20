use vst3::Steinberg::{char8, char16};

pub fn write_ascii(text: &str, target: &mut [char8]) {
    let Some(last) = target.len().checked_sub(1) else {
        return;
    };
    let mut count = 0;
    for (slot, byte) in target[..last].iter_mut().zip(text.bytes()) {
        *slot = byte as char8;
        count += 1;
    }
    target[count] = 0;
}

pub fn write_utf16(text: &str, target: &mut [char16]) {
    let Some(last) = target.len().checked_sub(1) else {
        return;
    };
    let mut count = 0;
    for (slot, unit) in target[..last].iter_mut().zip(text.encode_utf16()) {
        *slot = unit as char16;
        count += 1;
    }
    target[count] = 0;
}

pub unsafe fn read_utf16(text: *const char16, limit: usize) -> String {
    if text.is_null() {
        return String::new();
    }
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = unsafe { *text.add(index) };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16_lossy(&units)
}
