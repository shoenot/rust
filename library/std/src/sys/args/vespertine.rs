pub use super::common::Args;
use crate::ffi::{CStr, OsString};

pub fn args() -> Args {
    // SAFETY: vrt sets the package before main, and it lives as long as the process
    let Some(pkg) = (unsafe { vrt::get_init_pkg().as_ref() }) else {
        return Args::new(Vec::new());
    };

    let args = (0..pkg.argc)
        .map(|i| {
            // SAFETY: the kernel supplies argc valid, NUL-terminated strings
            let arg = unsafe { CStr::from_ptr((*pkg.argv.add(i)).cast()) };
            // SAFETY: OsString is backed by arbitrary bytes on this target
            unsafe { OsString::from_encoded_bytes_unchecked(arg.to_bytes().to_vec()) }
        })
        .collect();
    Args::new(args)
}
