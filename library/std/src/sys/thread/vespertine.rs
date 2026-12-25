use vsys::SysError;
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

pub fn yield_now() { vsys::sys_yield() }

pub fn sleep(dur: Duration) {
    let deadline = crate::sys::deadline_after(dur);
    loop {
        match vsys::sys_wait_many_until(&mut [], 0, deadline) {
            Ok(_) => return,
            Err(SysError::Interrupted) => {}
            Err(_) => vrt::abort(),
        }
    }
}

pub fn available_parallelism() -> io::Result<NonZero<usize>> {
    let count = vsys::sys_get_cpu_count().map_err(|e| io::Error::from_raw_os_error(e as i32))?;
    NonZero::new(count).ok_or(io::Error::UNKNOWN_THREAD_COUNT)
}

pub fn current_os_id() -> Option<u64> {
    vsys::sys_get_thread_id().ok().map(|id| id as u64)
}

pub fn set_name(name: &CStr) {
    let Ok(name) = name.to_str() else { return };
    let end = name.floor_char_boundary(vsys::THREAD_NAME_LEN_MAX);
    // Names are only diagnostic, so failure is harmless.
    let _ = vsys::sys_set_thread_name(&name[..end]);
}
