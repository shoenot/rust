//! Owned and borrowed kernel handles.

use vespertine_abi::{AccessRights, HandleID};
use vespertine_base::Handle;

use crate::marker::PhantomData;
use crate::mem::ManuallyDrop;
use crate::sys::{AsInner, FromInner, IntoInner};
use crate::{fmt, fs, io};

/// A `HandleID` as an integer.
pub type RawHandle = usize;

/// The bits of an `AccessRights`.
pub type RawRights = u8;

/// A handle that is closed on drop.
pub struct OwnedHandle(Handle);

/// A handle that stays open for at least `'a`.
#[derive(Copy, Clone)]
pub struct BorrowedHandle<'a> {
    raw: RawHandle,
    _owner: PhantomData<&'a OwnedHandle>,
}

pub trait AsRawHandle {
    fn as_raw_handle(&self) -> RawHandle;
}

pub trait FromRawHandle {
    /// # Safety
    ///
    /// `handle` must be open, of the right kind, and not owned by anything else.
    unsafe fn from_raw_handle(handle: RawHandle) -> Self;
}

pub trait IntoRawHandle {
    /// Gives up ownership without closing the handle.
    fn into_raw_handle(self) -> RawHandle;
}

pub trait AsHandle {
    fn as_handle(&self) -> BorrowedHandle<'_>;
}

fn os_error(error: vsys::SysError) -> io::Error {
    io::Error::from_raw_os_error(error as i32)
}

impl OwnedHandle {
    /// A second handle to the same object, with the same rights.
    pub fn try_clone(&self) -> io::Result<Self> {
        self.as_handle().try_clone_to_owned()
    }
}

impl BorrowedHandle<'_> {
    /// # Safety
    ///
    /// `handle` must stay open for the whole lifetime.
    pub const unsafe fn borrow_raw(handle: RawHandle) -> Self {
        Self { raw: handle, _owner: PhantomData }
    }

    /// A new handle to the same object, with the same rights.
    pub fn try_clone_to_owned(&self) -> io::Result<OwnedHandle> {
        let id = vsys::sys_duplicate_same(HandleID(self.raw)).map_err(os_error)?;
        Ok(OwnedHandle(Handle::from_id(id)))
    }

    /// A new handle to the same object, with exactly these rights on it and on what is below it.
    /// Fails if this handle does not hold them all.
    pub fn try_clone_with_rights(
        &self,
        rights: RawRights,
        descendant_rights: RawRights,
    ) -> io::Result<OwnedHandle> {
        let (rights, descendants) = (AccessRights(rights), AccessRights(descendant_rights));
        let id = vsys::sys_duplicate(HandleID(self.raw), rights, descendants).map_err(os_error)?;
        Ok(OwnedHandle(Handle::from_id(id)))
    }
}

impl fmt::Debug for OwnedHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnedHandle").field("handle", &self.as_raw_handle()).finish()
    }
}

impl fmt::Debug for BorrowedHandle<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BorrowedHandle").field("handle", &self.raw).finish()
    }
}

impl<T: AsHandle + ?Sized> AsHandle for &T {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        T::as_handle(self)
    }
}

impl AsHandle for BorrowedHandle<'_> {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        *self
    }
}

impl AsRawHandle for BorrowedHandle<'_> {
    fn as_raw_handle(&self) -> RawHandle {
        self.raw
    }
}

impl AsHandle for OwnedHandle {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        BorrowedHandle { raw: self.as_raw_handle(), _owner: PhantomData }
    }
}

impl AsRawHandle for OwnedHandle {
    fn as_raw_handle(&self) -> RawHandle {
        self.0.id().0
    }
}

impl FromRawHandle for OwnedHandle {
    unsafe fn from_raw_handle(handle: RawHandle) -> Self {
        Self(Handle::from_id(HandleID(handle)))
    }
}

impl IntoRawHandle for OwnedHandle {
    fn into_raw_handle(self) -> RawHandle {
        ManuallyDrop::new(self).as_raw_handle()
    }
}

impl AsRawHandle for fs::File {
    fn as_raw_handle(&self) -> RawHandle {
        self.as_inner().as_inner().id().0
    }
}

impl AsHandle for fs::File {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        BorrowedHandle { raw: self.as_raw_handle(), _owner: PhantomData }
    }
}

impl FromRawHandle for fs::File {
    unsafe fn from_raw_handle(handle: RawHandle) -> Self {
        // SAFETY: passed on to the caller
        unsafe { OwnedHandle::from_raw_handle(handle) }.into()
    }
}

impl IntoRawHandle for fs::File {
    fn into_raw_handle(self) -> RawHandle {
        OwnedHandle::from(self).into_raw_handle()
    }
}

impl From<OwnedHandle> for fs::File {
    fn from(handle: OwnedHandle) -> Self {
        Self::from_inner(FromInner::from_inner(handle.0))
    }
}

impl From<fs::File> for OwnedHandle {
    fn from(file: fs::File) -> Self {
        Self(file.into_inner().into_inner())
    }
}

impl AsRawHandle for fs::Dir {
    fn as_raw_handle(&self) -> RawHandle {
        self.as_inner().as_inner().id().0
    }
}

impl AsHandle for fs::Dir {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        BorrowedHandle { raw: self.as_raw_handle(), _owner: PhantomData }
    }
}

impl FromRawHandle for fs::Dir {
    unsafe fn from_raw_handle(handle: RawHandle) -> Self {
        // SAFETY: passed on to the caller
        unsafe { OwnedHandle::from_raw_handle(handle) }.into()
    }
}

impl IntoRawHandle for fs::Dir {
    fn into_raw_handle(self) -> RawHandle {
        OwnedHandle::from(self).into_raw_handle()
    }
}

impl From<OwnedHandle> for fs::Dir {
    fn from(handle: OwnedHandle) -> Self {
        Self::from_inner(FromInner::from_inner(handle.0))
    }
}

impl From<fs::Dir> for OwnedHandle {
    fn from(dir: fs::Dir) -> Self {
        Self(dir.into_inner().into_inner())
    }
}

// The process's own channels, or `HandleID::NONE` where it has none. Without a report channel,
// stderr is written to the sink, but its handle here is still `NONE`.
macro_rules! channel {
    ($($channel:ty => $field:ident),* $(,)?) => {$(
        impl AsRawHandle for $channel {
            fn as_raw_handle(&self) -> RawHandle {
                // SAFETY: vrt sets the package before main, and it lives as long as the process
                let package = unsafe { vrt::get_init_pkg().as_ref() };
                package.map_or(HandleID::NONE, |package| package.$field).0
            }
        }

        impl AsHandle for $channel {
            fn as_handle(&self) -> BorrowedHandle<'_> {
                BorrowedHandle { raw: self.as_raw_handle(), _owner: PhantomData }
            }
        }
    )*};
}

channel! {
    io::Stdin => source_handle,
    io::StdinLock<'_> => source_handle,
    io::Stdout => sink_handle,
    io::StdoutLock<'_> => sink_handle,
    io::Stderr => report_handle,
    io::StderrLock<'_> => report_handle,
}
