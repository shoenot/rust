use crate::{fmt, io};
use vsys::SysError;

pub fn errno() -> io::RawOsError {
    -1
}

pub fn is_interrupted(code: io::RawOsError) -> bool {
    decode(code) == Some(SysError::Interrupted)
}

fn decode(code: io::RawOsError) -> Option<SysError> {
    let raw = usize::try_from(code).ok()?;
    let error = SysError::from_raw(raw);

    (error as usize == raw).then_some(error)
}

pub fn decode_error_kind(code: io::RawOsError) -> io::ErrorKind {
    use io::ErrorKind as K;
    use SysError as E;

    match decode(code) {
        Some(E::OutOfMemory | E::PoolExhausted) => K::OutOfMemory,
        Some(E::AccessDenied) => K::PermissionDenied,
        Some(E::InvalidArgument | E::InvalidHandle) => K::InvalidInput,
        Some(E::UnsupportedOperation | E::UnknownSyscall) => K::Unsupported,
        Some(E::WouldBlock) => K::WouldBlock,
        Some(E::NameTooLong) => K::InvalidFilename,
        Some(E::InvalidEncoding) => K::InvalidData,
        Some(E::NotFound) => K::NotFound,
        Some(E::NoSpace) => K::StorageFull,
        Some(E::BrokenPipe) => K::BrokenPipe,
        Some(E::IsDirectory) => K::IsADirectory,
        Some(E::DirectoryNotEmpty) => K::DirectoryNotEmpty,
        Some(E::NotDirectory) => K::NotADirectory,
        Some(E::SymlinkLoop) => K::FilesystemLoop,
        Some(E::CrossDeviceLink) => K::CrossesDevices,
        Some(E::TextBusy) => K::ExecutableFileBusy,
        Some(E::ResourceBusy) => K::ResourceBusy,
        Some(E::Interrupted) => K::Interrupted,
        Some(E::TimedOut) => K::TimedOut,
        Some(E::AlreadyExists) => K::AlreadyExists,
        _ => K::Uncategorized,
    }
}

pub fn format_error(code: io::RawOsError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    match decode(code) {
        Some(error) => write!(f, "{error}"),
        None if code == -1 => f.write_str("no last OS error available"),
        None => f.write_str("unknown Vespertine error"),
    }
}
