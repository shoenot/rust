#[path = "../unsupported/common.rs"]
mod common;

pub use common::{cleanup, unsupported, unsupported_err};

use crate::time::Duration;

/// called once by std's runtime before main
pub unsafe fn init(_argc: isize, _argv: *const *const u8, _sigpipe: u8) {
    crate::sys::thread::set_name(c"main");
}

pub fn monotonic_ns() -> u64 {
    vsys::sys_get_monotonic_time().unwrap_or_else(|_| vrt::abort()) as u64
}

/// absolute uptime deadline, capped just below NO_DEADLINE.
pub fn deadline_after(dur: Duration) -> u64 {
    let deadline = monotonic_ns() as u128 + dur.as_nanos();
    deadline.min((vsys::NO_DEADLINE - 1) as u128) as u64
}

pub fn abort_internal() -> ! {
    vrt::abort()
}

pub(crate) unsafe fn finish_thread() {
    unsafe { crate::sys::thread_local::destructors::run() };
    crate::rt::thread_cleanup();
}

#[cfg(not(test))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __vespertine_std_main(argc: i32, argv: *const *const u8) -> i32 {
    unsafe extern "C" {
        fn main(argc: i32, argv: *const *const u8) -> i32;
    }

    let code = unsafe { main(argc, argv) };
    unsafe { finish_thread() };
    code
}
