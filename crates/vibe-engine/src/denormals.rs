pub struct FlushDenormals {
    previous: Control,
}

impl FlushDenormals {
    pub fn new() -> FlushDenormals {
        let previous = read();
        write(previous | FLUSH);
        FlushDenormals { previous }
    }
}

impl Default for FlushDenormals {
    fn default() -> FlushDenormals {
        FlushDenormals::new()
    }
}

impl Drop for FlushDenormals {
    fn drop(&mut self) {
        write(self.previous);
    }
}

#[cfg(target_arch = "aarch64")]
type Control = u64;

#[cfg(target_arch = "aarch64")]
const FLUSH: Control = 1 << 24;

#[cfg(target_arch = "aarch64")]
fn read() -> Control {
    let value: Control;
    unsafe {
        std::arch::asm!("mrs {}, fpcr", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

#[cfg(target_arch = "aarch64")]
fn write(value: Control) {
    unsafe {
        std::arch::asm!("msr fpcr, {}", in(reg) value, options(nomem, nostack, preserves_flags));
    }
}

#[cfg(target_arch = "x86_64")]
type Control = u32;

#[cfg(target_arch = "x86_64")]
const FLUSH: Control = 0x8040;

#[cfg(target_arch = "x86_64")]
fn read() -> Control {
    let mut value: Control = 0;
    unsafe {
        std::arch::asm!("stmxcsr [{}]", in(reg) &mut value, options(nostack, preserves_flags));
    }
    value
}

#[cfg(target_arch = "x86_64")]
fn write(value: Control) {
    unsafe {
        std::arch::asm!("ldmxcsr [{}]", in(reg) &value, options(nostack, readonly, preserves_flags));
    }
}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
type Control = ();

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const FLUSH: Control = ();

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
fn read() -> Control {}

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
fn write(_: Control) {}

#[cfg(test)]
mod tests {
    use super::FlushDenormals;

    #[test]
    fn denormals_flush_to_zero_inside_the_guard() {
        let tiny = std::hint::black_box(f64::MIN_POSITIVE);
        assert!(std::hint::black_box(tiny / 4.0) > 0.0);
        {
            let _guard = FlushDenormals::new();
            assert_eq!(std::hint::black_box(tiny / 4.0), 0.0);
        }
        assert!(std::hint::black_box(tiny / 4.0) > 0.0);
    }
}
