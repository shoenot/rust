use crate::ffi::{CStr, OsStr, OsString};
use crate::path::{Path, PathBuf};
use crate::{fmt, io, iter, slice};

const PATH_SEPARATOR: u8 = b':';

fn is_separator(&byte: &u8) -> bool {
    byte == PATH_SEPARATOR
}

fn as_path(bytes: &[u8]) -> &Path {
    // SAFETY: OsStr is backed by arbitrary bytes on this target
    Path::new(unsafe { OsStr::from_encoded_bytes_unchecked(bytes) })
}

pub type SplitPaths<'a> = iter::Map<
    slice::Split<'a, u8, impl FnMut(&u8) -> bool + 'static>,
    impl FnMut(&[u8]) -> PathBuf + 'static,
>;

#[define_opaque(SplitPaths)]
pub fn split_paths(unparsed: &OsStr) -> SplitPaths<'_> {
    fn into_pathbuf(part: &[u8]) -> PathBuf {
        as_path(part).to_path_buf()
    }

    unparsed.as_encoded_bytes().split(is_separator).map(into_pathbuf)
}

pub type SplitPathsRef<'a> = iter::Map<
    slice::Split<'a, u8, impl FnMut(&u8) -> bool + 'static>,
    impl FnMut(&[u8]) -> &'_ Path + 'static,
>;

pub fn split_paths_ref(unparsed: &OsStr) -> Option<SplitPathsRef<'_>> {
    #[define_opaque(SplitPathsRef)]
    fn split(unparsed: &OsStr) -> SplitPathsRef<'_> {
        unparsed.as_encoded_bytes().split(is_separator).map(as_path)
    }

    Some(split(unparsed))
}

#[derive(Debug)]
pub struct JoinPathsError;

impl fmt::Display for JoinPathsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "path segment contains separator `{}`", char::from(PATH_SEPARATOR))
    }
}

impl crate::error::Error for JoinPathsError {}

pub fn join_paths<I, T>(paths: I) -> Result<OsString, JoinPathsError>
where
    I: Iterator<Item = T>,
    T: AsRef<OsStr>,
{
    let mut joined = OsString::new();
    for (i, path) in paths.enumerate() {
        let path = path.as_ref();
        if path.as_encoded_bytes().contains(&PATH_SEPARATOR) {
            return Err(JoinPathsError);
        }
        if i > 0 {
            joined.push(":");
        }
        joined.push(path);
    }
    Ok(joined)
}

pub fn current_exe() -> io::Result<PathBuf> {
    // SAFETY: vrt sets the package before main, and it lives as long as the process
    let path = unsafe { vrt::get_init_pkg().as_ref() }.map(|pkg| pkg.exec_path);
    match path {
        Some(path) if !path.is_null() => {
            // SAFETY: the kernel supplies a NUL-terminated string
            Ok(as_path(unsafe { CStr::from_ptr(path.cast()) }.to_bytes()).to_path_buf())
        }
        _ => Err(io::const_error!(io::ErrorKind::NotFound, "launched without an executable path")),
    }
}

pub fn temp_dir() -> PathBuf {
    crate::env::var_os("TMPDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/Temp"))
}

pub fn home_dir() -> Option<PathBuf> {
    crate::env::var_os("HOME").filter(|home| !home.is_empty()).map(PathBuf::from)
}

pub fn getcwd() -> io::Result<PathBuf> {
    // SAFETY: vrt sets the package before main, and it lives as long as the process
    match unsafe { vrt::get_init_pkg().as_ref() } {
        Some(pkg) => crate::sys::fs::view_path(pkg.cwd_handle),
        None => crate::sys::unsupported(),
    }
}
