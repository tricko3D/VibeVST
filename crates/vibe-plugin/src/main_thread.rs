pub type Job = Box<dyn FnOnce() + Send>;

#[cfg(target_os = "macos")]
pub fn run(job: Job) {
    use std::ffi::c_void;

    #[repr(C)]
    struct DispatchQueue {
        opaque: [u8; 0],
    }

    unsafe extern "C" {
        static _dispatch_main_q: DispatchQueue;
        fn dispatch_async_f(
            queue: *const DispatchQueue,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    extern "C" fn trampoline(context: *mut c_void) {
        let job = unsafe { Box::from_raw(context as *mut Job) };
        job();
    }

    let context = Box::into_raw(Box::new(job)) as *mut c_void;
    unsafe { dispatch_async_f(&raw const _dispatch_main_q, context, trampoline) };
}

#[cfg(not(target_os = "macos"))]
pub fn run(job: Job) {
    drop(job);
}
