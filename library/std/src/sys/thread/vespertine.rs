use crate::thread::ThreadInit;
use crate::{
    ffi::CStr,
    io,
    num::NonZero,
    ptr,
    time::Duration,
};

pub const DEFAULT_MIN_STACK_SIZE: usize = 2 * 1024 * 1024;

pub struct Thread(vrt::thread::JoinHandle);

impl Thread {
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        extern "sysv64" fn start(arg: usize) -> ! {
            // SAFETY: ownership of the ThreadInit allocation is
            // transferred to this thread on successful creation
            let init = unsafe {
                Box::from_raw(ptr::with_exposed_provenance_mut::<ThreadInit>(arg))
            };

            let run = init.init();
            run();
            unsafe { crate::sys::finish_thread() };
            vsys::sys_terminate(0)
        }

        let arg = Box::into_raw(init);

        match unsafe { vrt::thread::spawn_raw(stack.max(16 * 1024), start, arg.expose_provenance()) } {
            Ok(handle) => Ok(Self(handle)),
            Err(e) => {
                // thread creation failed, so we retain ownership
                drop(unsafe { Box::from_raw(arg) });
                Err(io::Error::from_raw_os_error(e as i32))
            }
        }
    }

    pub fn join(self) {
        if !matches!(self.0.join(), Ok(0)) { vrt::abort() }
    }
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    Err(io::Error::UNKNOWN_THREAD_COUNT)
}

pub fn current_os_id() -> Option<u64> { None }

pub fn set_name(_name: &CStr) {}

pub fn yield_now() { vsys::sys_yield() }

pub fn sleep(dur: Duration) {
    let now = || {
        vsys::sys_get_monotonic_time().unwrap_or_else(|_| vrt::abort())
    };

    let start = now();
    let mut left = dur.as_nanos();

    while left != 0 {
        let ns = left.min(1_000_000_000) as usize;
        if vsys::sys_sleep(ns).is_err() { vrt::abort() }
        left = dur.as_nanos().saturating_sub(now().saturating_sub(start) as u128);
    }
}
