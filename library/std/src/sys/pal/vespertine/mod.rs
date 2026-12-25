#[path = "../unsupported/common.rs"]
mod common;

pub use common::{cleanup, init, unsupported, unsupported_err};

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
