#[path = "../unsupported/common.rs"]
mod common;

use vespertine_abi::HandleID;
use vespertine_base::Error as NativeError;
use vespertine_base::fs::PathBase;
use vespertine_base::net::protocol::Failure;
use vpacket::io::IoError;
use vsys::SysError;

use crate::io;
use crate::time::Duration;
pub use common::{cleanup, unsupported, unsupported_err};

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

/// where paths are resolved from
pub fn base() -> PathBase {
    // SAFETY: vrt sets the package before main, and it lives as long as the process
    match unsafe { vrt::get_init_pkg().as_ref() } {
        Some(pkg) => PathBase { root: pkg.root_handle, cwd: pkg.cwd_handle },
        None => PathBase { root: HandleID::NONE, cwd: HandleID::NONE },
    }
}

pub fn os_error(error: SysError) -> io::Error {
    io::Error::from_raw_os_error(error as i32)
}

pub fn native_error(error: NativeError) -> io::Error {
    use io::ErrorKind as K;

    match error {
        NativeError::Sys(error) => os_error(error),
        NativeError::Packet(error) => io::Error::new(K::InvalidData, error.message),
        NativeError::Stream(IoError::InvalidUtf8 { .. }) => K::InvalidData.into(),
        NativeError::Stream(IoError::UnexpectedEof { .. }) => K::UnexpectedEof.into(),
        NativeError::Stream(IoError::WriteZero { .. }) => K::WriteZero.into(),
        NativeError::Network(failure) => io::Error::new(failure_kind(failure), failure.to_string()),
        NativeError::Disconnected => {
            io::const_error!(K::NetworkDown, "the network service disconnected")
        }
    }
}

fn failure_kind(failure: Failure) -> io::ErrorKind {
    use io::ErrorKind as K;

    match failure {
        Failure::Internal => K::Other,
        Failure::InvalidRequest => K::InvalidInput,
        Failure::VersionMismatch => K::Unsupported,
        Failure::TooManyConnections => K::QuotaExceeded,
        Failure::HostNotFound => K::NotFound,
        Failure::Unreachable => K::NetworkUnreachable,
        Failure::Refused => K::ConnectionRefused,
        Failure::Reset => K::ConnectionReset,
        Failure::TimedOut => K::TimedOut,
        Failure::ResourceExhausted => K::OutOfMemory,
    }
}
