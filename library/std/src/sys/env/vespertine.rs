pub use super::common::Env;
use crate::collections::BTreeMap;
use crate::ffi::{CStr, OsStr, OsString};
use crate::io;
use crate::sync::Mutex;

type Variables = BTreeMap<OsString, OsString>;

/// filled from the launch package on first use
static ENV: Mutex<Option<Variables>> = Mutex::new(None);

fn os_string(bytes: &[u8]) -> OsString {
    // SAFETY: OsString is backed by arbitrary bytes on this target
    unsafe { OsString::from_encoded_bytes_unchecked(bytes.to_vec()) }
}

fn from_package() -> Variables {
    let mut vars = Variables::new();
    // SAFETY: vrt sets the package before main, and it lives as long as the process
    let Some(pkg) = (unsafe { vrt::get_init_pkg().as_ref() }) else { return vars };
    let mut next = pkg.envp;
    if next.is_null() {
        return vars;
    }

    // SAFETY: the kernel supplies a null-terminated array of NUL-terminated strings
    while let Some(entry) = unsafe { (*next).as_ref() } {
        let entry = unsafe { CStr::from_ptr(crate::ptr::from_ref(entry).cast()) }.to_bytes();
        next = unsafe { next.add(1) };

        // skip entries without a name or '='
        if let Some(at) = entry.iter().position(|&byte| byte == b'=').filter(|&at| at != 0) {
            // the first duplicate wins, as with getenv in C
            vars.entry(os_string(&entry[..at])).or_insert_with(|| os_string(&entry[at + 1..]));
        }
    }
    vars
}

fn with_env<T>(f: impl FnOnce(&mut Variables) -> T) -> T {
    f(ENV.lock().unwrap().get_or_insert_with(from_package))
}

fn check_name(name: &OsStr) -> io::Result<()> {
    let name = name.as_encoded_bytes();
    if name.is_empty() || name.contains(&b'=') || name.contains(&0) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid environment variable name"));
    }
    Ok(())
}

pub fn env() -> Env {
    Env::new(with_env(|vars| vars.iter().map(|(k, v)| (k.clone(), v.clone())).collect()))
}

pub fn getenv(name: &OsStr) -> Option<OsString> {
    with_env(|vars| vars.get(name).cloned())
}

pub unsafe fn setenv(name: &OsStr, value: &OsStr) -> io::Result<()> {
    check_name(name)?;
    if value.as_encoded_bytes().contains(&0) {
        return Err(io::const_error!(io::ErrorKind::InvalidInput, "environment variable value contains NUL"));
    }
    with_env(|vars| vars.insert(name.to_owned(), value.to_owned()));
    Ok(())
}

pub unsafe fn unsetenv(name: &OsStr) -> io::Result<()> {
    check_name(name)?;
    with_env(|vars| vars.remove(name));
    Ok(())
}
