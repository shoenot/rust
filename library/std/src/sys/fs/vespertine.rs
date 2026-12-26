use vespertine_abi::{ACCEPT_DIRECTORY, AccessRights, FileStat, HandleID, LinkPolicy, ObjectType, TIME_OMIT, UserID};
use vespertine_base::fs::{self as native, EntryKind, OpenRequest, PathBase};
use vespertine_base::Handle;
use vsys::{SysError, SyscallResult};

use crate::ffi::OsString;
use crate::fmt;
use crate::fs::TryLockError;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut, SeekFrom};
use crate::path::{Path, PathBuf};
use crate::sync::Arc;
use crate::sys::fs::common::NOT_FILE_ERROR;
pub use crate::sys::fs::common::{ExtraHomeDirs, ExtraMediaDirs};
use crate::sys::helpers::ignore_notfound;
use crate::sys::time::{SystemTime, UNIX_EPOCH};
use crate::sys::{AsInner, FromInner, IntoInner, unsupported, unsupported_err, base, native_error, os_error};
use crate::time::Duration;

/// reads and writes at this offset use the file's own cursor
const CURSOR: usize = usize::MAX;
const PATH_MAX: usize = 4096;
const WRITE_BITS: u32 = 0o222;

pub struct File(Handle);

#[derive(Clone)]
pub struct FileAttr(FileStat);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum FileType {
    File,
    Directory,
    Symlink,
    Object,
}

/// Unix mode bits. They are a label and don't really mean anything, access is decided by rights
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FilePermissions {
    mode: u32,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct FileTimes {
    accessed: Option<SystemTime>,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
pub struct OpenOptions {
    read: bool,
    write: bool,
    append: bool,
    truncate: bool,
    create: bool,
    create_new: bool,
    exact: Option<AccessRights>,
    optional: Option<AccessRights>,
    pub(super) nofollow: bool,
}

#[derive(Debug)]
pub struct DirBuilder {}

/// An open directory. If it gets moved, operations relative to it fail with `NotFound`.
pub struct Dir {
    handle: Handle,
    /// what it was opened as, for the paths of its entries
    path: PathBuf,
}

pub struct ReadDir {
    entries: native::ReadDir,
    dir: Arc<Dir>,
}

pub struct DirEntry {
    dir: Arc<Dir>,
    entry: native::DirEntry,
}

fn with_path<'a, T>(path: &'a Path, f: impl FnOnce(&'a str) -> SyscallResult<T>) -> io::Result<T> {
    match path.to_str() {
        Some("") => Err(io::ErrorKind::NotFound.into()),
        Some(path) => f(path).map_err(os_error),
        None => Err(io::ErrorKind::InvalidFilename.into()),
    }
}

fn with_paths<T>(a: &Path, b: &Path, f: impl FnOnce(&str, &str) -> SyscallResult<T>) -> io::Result<T> {
    let b = with_path(b, |b| Ok(b))?;
    with_path(a, |a| f(a, b))
}

fn open(path: &Path, request: OpenRequest) -> io::Result<Handle> {
    with_path(path, |path| base().open(path, request.links(LinkPolicy::Follow)))
}

fn open_dir(base: PathBase, path: &Path, rights: AccessRights) -> io::Result<Handle> {
    open_dir_with(base, path, rights, LinkPolicy::Follow)
}

fn open_dir_with(base: PathBase, path: &Path, rights: AccessRights, links: LinkPolicy) -> io::Result<Handle> {
    with_path(path, |path| {
        base.open(path, OpenRequest::directory(rights, AccessRights::new()).links(links)).map_err(|error| {
            if error == SysError::TypeMismatch { SysError::NotDirectory } else { error }
        })
    })
}

pub(crate) fn view_path(dir: HandleID) -> io::Result<PathBuf> {
    let mut buffer = vec![0; PATH_MAX];
    let len = vsys::sys_view_path(dir, &mut buffer).map_err(os_error)?;
    buffer.truncate(len);
    String::from_utf8(buffer).map(PathBuf::from).map_err(|_| io::ErrorKind::InvalidData.into())
}

fn try_lock(file: &Handle, exclusive: bool) -> Result<(), TryLockError> {
    vsys::sys_file_lock(file.id(), exclusive, false).map_err(|error| match error {
        SysError::WouldBlock => TryLockError::WouldBlock,
        error => TryLockError::Error(os_error(error)),
    })
}

/// anything past i64::MAX is refused
fn position(offset: u64) -> io::Result<usize> {
    i64::try_from(offset).map(|offset| offset as usize).map_err(|_| io::ErrorKind::InvalidInput.into())
}

impl File {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<File> {
        Self::open_from(base(), path, opts)
    }

    fn open_from(base: PathBase, path: &Path, opts: &OpenOptions) -> io::Result<File> {
        let rights = opts.rights()?;
        let file = File(with_path(path, |path| opts.open(base, path, rights))?);

        if opts.truncate && !opts.create_new {
            file.truncate(0)?;
        }
        if opts.append {
            file.set_append(true)?;
        }
        Ok(file)
    }

    pub fn file_attr(&self) -> io::Result<FileAttr> {
        vsys::sys_describe(self.0.id()).map(FileAttr).map_err(os_error)
    }

    pub fn fsync(&self) -> io::Result<()> {
        vsys::sys_file_sync(self.0.id()).map_err(os_error)
    }

    pub fn datasync(&self) -> io::Result<()> {
        self.fsync()
    }

    pub fn lock(&self) -> io::Result<()> {
        vsys::sys_file_lock(self.0.id(), true, true).map_err(os_error)
    }

    pub fn lock_shared(&self) -> io::Result<()> {
        vsys::sys_file_lock(self.0.id(), false, true).map_err(os_error)
    }

    pub fn try_lock(&self) -> Result<(), TryLockError> {
        try_lock(&self.0, true)
    }

    pub fn try_lock_shared(&self) -> Result<(), TryLockError> {
        try_lock(&self.0, false)
    }

    pub fn unlock(&self) -> io::Result<()> {
        vsys::sys_file_unlock(self.0.id()).map_err(os_error)
    }

    pub fn truncate(&self, size: u64) -> io::Result<()> {
        vsys::sys_set_size(self.0.id(), size as usize).map_err(os_error)
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        vsys::sys_read(self.0.id(), buf.as_mut_ptr(), buf.len(), CURSOR).map_err(os_error)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_, u8>) -> io::Result<()> {
        io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        vsys::sys_write(self.0.id(), buf.as_ptr(), buf.len(), CURSOR).map_err(os_error)
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn flush(&self) -> io::Result<()> {
        Ok(())
    }

    pub fn seek(&self, pos: SeekFrom) -> io::Result<u64> {
        let (offset, whence) = match pos {
            SeekFrom::Start(offset) => {
                (i64::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?, 0)
            }
            SeekFrom::Current(offset) => (offset, 1),
            SeekFrom::End(offset) => (offset, 2),
        };
        vsys::sys_seek(self.0.id(), offset, whence).map(|pos| pos as u64).map_err(os_error)
    }

    pub fn size(&self) -> Option<io::Result<u64>> {
        None
    }

    pub fn tell(&self) -> io::Result<u64> {
        self.seek(SeekFrom::Current(0))
    }

    /// The new handle shares the cursor with this one.
    pub fn duplicate(&self) -> io::Result<File> {
        let id = vsys::sys_duplicate_same(self.0.id()).map_err(os_error)?;
        Ok(File(Handle::from_id(id)))
    }

    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let offset = position(offset)?;
        vsys::sys_read(self.0.id(), buf.as_mut_ptr(), buf.len(), offset).map_err(os_error)
    }

    pub fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        let offset = position(offset)?;
        vsys::sys_write(self.0.id(), buf.as_ptr(), buf.len(), offset).map_err(os_error)
    }

    pub fn set_append(&self, append: bool) -> io::Result<()> {
        vsys::sys_set_append(self.0.id(), append).map_err(os_error)
    }

    pub fn set_owner(&self, user: u16) -> io::Result<()> {
        vsys::sys_change_owner(self.0.id(), UserID(user)).map_err(os_error)
    }

    pub fn set_permissions(&self, perm: FilePermissions) -> io::Result<()> {
        set_mode(&self.0, perm)
    }

    pub fn set_times(&self, times: FileTimes) -> io::Result<()> {
        times.apply(&self.0)
    }
}

impl AsInner<Handle> for File {
    fn as_inner(&self) -> &Handle {
        &self.0
    }
}

impl IntoInner<Handle> for File {
    fn into_inner(self) -> Handle {
        self.0
    }
}

impl FromInner<Handle> for File {
    fn from_inner(handle: Handle) -> File {
        File(handle)
    }
}

impl fmt::Debug for File {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("File").field("handle", &self.0.id().0).finish()
    }
}

impl OpenOptions {
    pub fn new() -> OpenOptions {
        OpenOptions {
            read: false,
            write: false,
            append: false,
            truncate: false,
            create: false,
            create_new: false,
            nofollow: false,
            exact: None,
            optional: None,
        }
    }

    pub fn read(&mut self, read: bool) {
        self.read = read;
    }

    pub fn write(&mut self, write: bool) {
        self.write = write;
    }

    pub fn append(&mut self, append: bool) {
        self.append = append;
    }

    pub fn truncate(&mut self, truncate: bool) {
        self.truncate = truncate;
    }

    pub fn create(&mut self, create: bool) {
        self.create = create;
    }

    pub fn create_new(&mut self, create_new: bool) {
        self.create_new = create_new;
    }

    pub fn nofollow(&mut self, nofollow: bool) {
        self.nofollow = nofollow;
    }

    pub fn access_rights(&mut self, rights: u8) {
        self.exact = Some(AccessRights(rights));
    }

    pub fn optional_rights(&mut self, rights: u8) {
        self.optional = Some(AccessRights(rights));
    }

    /// The rights to ask for, or an error if the options contradict each other
    fn rights(&self) -> io::Result<AccessRights> {
        let creates = self.create || self.create_new;
        let valid = if self.exact.is_some() && !(self.append || self.truncate || creates) {
            true
        } else if self.append {
            !self.truncate || self.create_new
        } else {
            self.write || (self.read && !self.truncate && !creates)
        };
        if !valid {
            return Err(io::const_error!(io::ErrorKind::InvalidInput, "invalid open options"));
        }

        if let Some(rights) = self.exact {
            return Ok(rights);
        }
        let mut rights = AccessRights::new();
        if self.read {
            rights = rights | AccessRights::READ;
        }
        if self.write || self.append {
            rights = rights | AccessRights::WRITE;
        }
        Ok(rights)
    }

    fn open(&self, base: PathBase, path: &str, rights: AccessRights) -> SyscallResult<Handle> {
        if self.create_new {
            return base.create_file(path);
        }

        match self.open_existing(base, path, rights) {
            Err(SysError::NotFound) if self.create => {}
            result => return result,
        }
        let created = if self.nofollow { base.create_file(path) } else { base.create_target(path) };
        match created {
            // someone else created it in between, so open theirs
            Err(SysError::AlreadyExists) => self.open_existing(base, path, rights),
            result => result,
        }
    }

    fn open_existing(&self, base: PathBase, path: &str, rights: AccessRights) -> SyscallResult<Handle> {
        let mut request = OpenRequest::any(rights);
        request.links = if self.nofollow { LinkPolicy::NoFollow } else { LinkPolicy::Follow };
        let writes = self.exact.is_none() && (self.write || self.append);
        // changing times and permissions through the file needs MUTATE
        let default = if writes { AccessRights::MUTATE } else { AccessRights::new() };
        request.optional = self.optional.unwrap_or(default);
        // a directory opened for reading is only good for its metadata
        request.directory_rights = self.exact.unwrap_or(AccessRights::new());
        if !self.write && !self.append {
            return base.open(path, request);
        }

        request.accept &= !ACCEPT_DIRECTORY;
        base.open(path, request).map_err(|error| {
            if error == SysError::TypeMismatch { SysError::IsDirectory } else { error }
        })
    }
}

impl FileAttr {
    pub fn size(&self) -> u64 {
        self.0.size
    }

    pub fn perm(&self) -> FilePermissions {
        FilePermissions { mode: self.0.mode & 0o777 }
    }

    pub fn file_type(&self) -> FileType {
        match self.0.object_type {
            kind if kind == ObjectType::File as u32 => FileType::File,
            kind if kind == ObjectType::Directory as u32 => FileType::Directory,
            kind if kind == ObjectType::Symlink as u32 => FileType::Symlink,
            _ => FileType::Object,
        }
    }

    pub fn modified(&self) -> io::Result<SystemTime> {
        system_time(self.0.mtime_sec, self.0.mtime_nsec)
    }

    pub fn accessed(&self) -> io::Result<SystemTime> {
        system_time(self.0.atime_sec, self.0.atime_nsec)
    }

    pub fn created(&self) -> io::Result<SystemTime> {
        Err(io::const_error!(io::ErrorKind::Unsupported, "creation time is not recorded"))
    }

    pub fn stat(&self) -> &FileStat {
        &self.0
    }

    pub fn changed(&self) -> io::Result<SystemTime> {
        system_time(self.0.ctime_sec, self.0.ctime_nsec)
    }
}

fn system_time(secs: i64, nanos: i64) -> io::Result<SystemTime> {
    let since_epoch = match (u64::try_from(secs), u32::try_from(nanos)) {
        (Ok(secs), Ok(nanos)) if nanos < 1_000_000_000 => Duration::new(secs, nanos),
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    UNIX_EPOCH.checked_add_duration(&since_epoch).ok_or(io::ErrorKind::InvalidData.into())
}

impl FileType {
    pub fn is_dir(&self) -> bool {
        *self == FileType::Directory
    }

    pub fn is_file(&self) -> bool {
        *self == FileType::File
    }

    pub fn is_symlink(&self) -> bool {
        *self == FileType::Symlink
    }

    pub fn is_object(&self) -> bool {
        *self == FileType::Object
    }
}

impl FilePermissions {
    pub fn readonly(&self) -> bool {
        self.mode & WRITE_BITS == 0
    }

    pub fn set_readonly(&mut self, readonly: bool) {
        if readonly {
            self.mode &= !WRITE_BITS;
        } else {
            self.mode |= WRITE_BITS;
        }
    }

    pub fn mode(&self) -> u32 {
        self.mode
    }
}

impl FromInner<u32> for FilePermissions {
    fn from_inner(mode: u32) -> FilePermissions {
        FilePermissions { mode: mode & 0o777 }
    }
}

fn set_mode(handle: &Handle, perm: FilePermissions) -> io::Result<()> {
    // there is no group to label
    vsys::sys_change_permissions(handle.id(), (perm.mode & 0o707) as u16).map_err(os_error)
}

impl FileTimes {
    pub fn set_accessed(&mut self, t: SystemTime) {
        self.accessed = Some(t);
    }

    pub fn set_modified(&mut self, t: SystemTime) {
        self.modified = Some(t);
    }

    fn apply(&self, handle: &Handle) -> io::Result<()> {
        let to_native = |time: Option<SystemTime>| {
            let Some(time) = time else { return Ok((0, TIME_OMIT)) };
            // SystemTime cannot be before the epoch here
            let since_epoch = time.sub_time(&UNIX_EPOCH).unwrap_or_default();
            match i64::try_from(since_epoch.as_secs()) {
                Ok(secs) => Ok((secs, since_epoch.subsec_nanos().into())),
                Err(_) => Err(io::Error::from(io::ErrorKind::InvalidInput)),
            }
        };
        vsys::sys_set_times(handle.id(), to_native(self.accessed)?, to_native(self.modified)?)
            .map_err(os_error)
    }
}

impl DirBuilder {
    pub fn new() -> DirBuilder {
        DirBuilder {}
    }

    pub fn mkdir(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| base().create_dir(path)).map(drop)
    }
}

impl Dir {
    pub fn open(path: &Path, opts: &OpenOptions) -> io::Result<Dir> {
        Self::open_from(base(), path, path.to_path_buf(), opts)
    }

    pub fn open_for_traversal(path: &Path) -> io::Result<Dir> {
        let handle = open_dir(base(), path, AccessRights::TRAVERSE)?;
        Ok(Dir { handle, path: path.to_path_buf() })
    }

    fn open_from(
        base: PathBase,
        path: &Path,
        shown: PathBuf,
        opts: &OpenOptions,
    ) -> io::Result<Dir> {
        let rights = opts.exact.unwrap_or(AccessRights::LIST | AccessRights::TRAVERSE);
        let links = if opts.nofollow { LinkPolicy::NoFollow } else { LinkPolicy::Follow };
        Ok(Dir { handle: open_dir_with(base, path, rights, links)?, path: shown })
    }

    /// Relative paths start at this directory.
    fn base(&self) -> PathBase {
        PathBase { cwd: self.handle.id(), ..base() }
    }

    pub fn duplicate(&self) -> io::Result<Dir> {
        let id = vsys::sys_duplicate_same(self.handle.id()).map_err(os_error)?;
        Ok(Dir { handle: Handle::from_id(id), path: self.path.clone() })
    }

    pub fn read_dir(&self) -> io::Result<ReadDir> {
        self.duplicate()?.into_entries()
    }

    fn into_entries(self) -> io::Result<ReadDir> {
        let entries = native::read_dir(self.handle.id()).map_err(native_error)?;
        Ok(ReadDir { entries, dir: Arc::new(self) })
    }

    pub fn open_file(&self, path: &Path, opts: &OpenOptions) -> io::Result<File> {
        File::open_from(self.base(), path, opts)
    }

    pub fn open_dir(&self, path: &Path, opts: &OpenOptions) -> io::Result<Dir> {
        Self::open_from(self.base(), path, self.path.join(path), opts)
    }

    pub fn create_dir(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| self.base().create_dir(path)).map(drop)
    }

    pub fn remove_file(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| self.base().remove_file(path))
    }

    pub fn remove_dir(&self, path: &Path) -> io::Result<()> {
        with_path(path, |path| self.base().remove_dir(path))
    }

    pub fn rename(&self, from: &Path, to_dir: &Dir, to: &Path) -> io::Result<()> {
        if self.handle.id() == to_dir.handle.id() {
            return rename_from(self.base(), from, to);
        }
        // the kernel resolves both paths from one directory
        rename_from(self.base(), from, &view_path(to_dir.handle.id())?.join(to))
    }

    pub fn self_metadata(&self) -> io::Result<FileAttr> {
        vsys::sys_describe(self.handle.id()).map(FileAttr).map_err(os_error)
    }

    pub fn metadata(&self, path: &Path) -> io::Result<FileAttr> {
        stat_from(self.base(), path)
    }

    pub fn symlink_metadata(&self, path: &Path) -> io::Result<FileAttr> {
        inspect(self.base(), path)
    }
}

impl AsInner<Handle> for Dir {
    fn as_inner(&self) -> &Handle {
        &self.handle
    }
}

impl IntoInner<Handle> for Dir {
    fn into_inner(self) -> Handle {
        self.handle
    }
}

impl FromInner<Handle> for Dir {
    fn from_inner(handle: Handle) -> Dir {
        let path = view_path(handle.id()).unwrap_or_default();
        Dir { handle, path }
    }
}

impl fmt::Debug for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dir")
            .field("handle", &self.handle.id().0)
            .field("path", &self.path)
            .finish()
    }
}

impl ReadDir {
    pub fn dir(&self) -> io::Result<Dir> {
        self.dir.duplicate()
    }
}

impl Iterator for ReadDir {
    type Item = io::Result<DirEntry>;

    fn next(&mut self) -> Option<io::Result<DirEntry>> {
        let entry = self.entries.next()?;
        Some(entry.map(|entry| DirEntry { dir: self.dir.clone(), entry }).map_err(native_error))
    }
}

impl fmt::Debug for ReadDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.dir.path, f)
    }
}

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.dir.path.join(&self.entry.name)
    }

    pub fn file_name(&self) -> OsString {
        self.entry.name.clone().into()
    }

    pub fn metadata(&self) -> io::Result<FileAttr> {
        self.dir.symlink_metadata(Path::new(&self.entry.name))
    }

    pub fn file_type(&self) -> io::Result<FileType> {
        Ok(match self.entry.kind {
            EntryKind::File => FileType::File,
            EntryKind::Directory => FileType::Directory,
            EntryKind::Symlink => FileType::Symlink,
            EntryKind::Object => FileType::Object,
        })
    }
}

pub fn readdir(path: &Path) -> io::Result<ReadDir> {
    let handle = open_dir(base(), path, AccessRights::LIST | AccessRights::TRAVERSE)?;
    Dir { handle, path: path.to_path_buf() }.into_entries()
}

pub fn remove_dir_all(path: &Path) -> io::Result<()> {
    let rights = AccessRights::LIST | AccessRights::TRAVERSE;
    let handle = match open_dir_with(base(), path, rights, LinkPolicy::NoFollow) {
        Err(error) if error.kind() == io::ErrorKind::FilesystemLoop => return unlink(path),
        result => result?,
    };
    remove_contents(Dir { handle, path: path.to_path_buf() }.into_entries()?)?;
    ignore_notfound(rmdir(path))
}

fn remove_contents(entries: ReadDir) -> io::Result<()> {
    let dir = entries.dir.clone();
    for entry in entries {
        let entry = entry?;
        let name = Path::new(&entry.entry.name);
        let removed = match entry.entry.kind {
            EntryKind::Directory => open_dir_with(dir.base(), name, AccessRights::LIST | AccessRights::TRAVERSE, LinkPolicy::Reject)
                .and_then(|handle| Dir { handle, path: entry.path() }.into_entries())
                .and_then(remove_contents)
                .and_then(|()| dir.remove_dir(name)),
            _ => dir.remove_file(name),
        };
        // someone else may be removing the same things
        ignore_notfound(removed)?;
    }
    Ok(())
}

pub fn unlink(path: &Path) -> io::Result<()> {
    with_path(path, |path| base().remove_file(path))
}

pub fn rmdir(path: &Path) -> io::Result<()> {
    with_path(path, |path| base().remove_dir(path))
}

pub fn rename(old: &Path, new: &Path) -> io::Result<()> {
    rename_from(base(), old, new)
}

fn rename_from(base: PathBase, old: &Path, new: &Path) -> io::Result<()> {
    with_paths(old, new, |old, new| base.rename(old, new))
}

pub fn rename_noreplace(old: &Path, new: &Path) -> io::Result<()> {
    with_paths(old, new, |old, new| base().rename_new(old, new))
}

pub fn link(original: &Path, link: &Path) -> io::Result<()> {
    with_paths(original, link, |original, link| base().hard_link(original, link))
}

pub fn set_perm(path: &Path, perm: FilePermissions) -> io::Result<()> {
    set_mode(&open(path, OpenRequest::any(AccessRights::MUTATE))?, perm)
}

fn open_nofollow(path: &Path) -> io::Result<Handle> {
    let request = OpenRequest::any(AccessRights::MUTATE).links(LinkPolicy::Inspect);
    with_path(path, |path| base().open(path, request))
}

pub fn set_perm_nofollow(path: &Path, perm: FilePermissions) -> io::Result<()> {
    set_mode(&open_nofollow(path)?, perm)
}

pub fn set_times(path: &Path, times: FileTimes) -> io::Result<()> {
    times.apply(&open(path, OpenRequest::any(AccessRights::MUTATE))?)
}

pub fn set_times_nofollow(path: &Path, times: FileTimes) -> io::Result<()> {
    times.apply(&open_nofollow(path)?)
}

pub fn exists(path: &Path) -> io::Result<bool> {
    match open(path, OpenRequest::any(AccessRights::new())) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn stat(path: &Path) -> io::Result<FileAttr> {
    stat_from(base(), path)
}

fn stat_from(base: PathBase, path: &Path) -> io::Result<FileAttr> {
    let handle = with_path(path, |path| base.open(path, OpenRequest::any(AccessRights::new()).links(LinkPolicy::Follow)))?;
    vsys::sys_describe(handle.id()).map(FileAttr).map_err(os_error)
}

fn inspect(base: PathBase, path: &Path) -> io::Result<FileAttr> {
    let request = OpenRequest::any(AccessRights::new()).links(LinkPolicy::Inspect);
    let handle = with_path(path, |path| base.open(path, request))?;
    vsys::sys_describe(handle.id()).map(FileAttr).map_err(os_error)
}

pub fn lstat(path: &Path) -> io::Result<FileAttr> {
    inspect(base(), path)
}

pub fn readlink(path: &Path) -> io::Result<PathBuf> {
    let request = OpenRequest::typed(ObjectType::Symlink, AccessRights::READ).links(LinkPolicy::Inspect);
    let handle = with_path(path, |path| {
        base().open(path, request).map_err(|error| match error {
            SysError::TypeMismatch => SysError::InvalidArgument,
            other => other,
        })
    })?;
    let mut buffer = vec![0; PATH_MAX];
    let len = vsys::sys_read(handle.id(), buffer.as_mut_ptr(), buffer.len(), 0).map_err(os_error)?;
    buffer.truncate(len);
    String::from_utf8(buffer).map(PathBuf::from).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    with_paths(original, link, |target, path| base().symlink(target, path))
}

pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let mut buffer = vec![0; PATH_MAX];
    let len = with_path(path, |path| base().canonicalize(path, &mut buffer))?;
    buffer.truncate(len);
    String::from_utf8(buffer).map(PathBuf::from).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut reader = crate::fs::File::open(from)?;
    let metadata = reader.metadata()?;
    if !metadata.is_file() {
        return Err(NOT_FILE_ERROR);
    }

    let mut writer = crate::fs::File::create(to)?;
    let copied = io::copy(&mut reader, &mut writer)?;
    // only a label, and setting it needs MUTATE, which the directory may not grant
    let _ = writer.set_permissions(metadata.permissions());
    Ok(copied)
}
