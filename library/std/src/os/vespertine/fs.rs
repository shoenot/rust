//! Native additions to `std::fs`.

use super::io::RawRights;
use crate::ffi::OsString;
use crate::fs::{self, Dir, File, FileType, Metadata, OpenOptions, Permissions};
use crate::{fmt, io};
use crate::path::{Path, PathBuf};
use crate::sys::{AsInner, AsInnerMut, FromInner, fs as fs_imp};
use crate::time::SystemTime;

pub fn symlink<P: AsRef<Path>, Q: AsRef<Path>>(original: P, link: Q) -> io::Result<()> {
    fs_imp::symlink(original.as_ref(), link.as_ref())
}

pub trait FileExt {
    /// Reads at `offset` without using or moving the cursor.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// Writes at `offset` without using or moving the cursor, even in append mode.
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize>;

    /// Turns append mode on or off. Handles cloned from this one share it.
    fn set_append(&self, append: bool) -> io::Result<()>;

    /// Changes the user this file is labelled with.
    fn set_owner(&self, user: u16) -> io::Result<()>;

    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
                Ok(0) => return Err(io::Error::READ_EXACT_EOF),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(error) if error.is_interrupted() => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn write_all_at(&self, mut buf: &[u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.write_at(buf, offset) {
                Ok(0) => return Err(io::Error::WRITE_ALL_EOF),
                Ok(n) => {
                    buf = &buf[n..];
                    offset += n as u64;
                }
                Err(error) if error.is_interrupted() => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

/// The entries of an open directory, from [`DirExt::read_dir`].
#[derive(Debug)]
pub struct Entries(fs_imp::ReadDir);

/// Like `fs::DirEntry`, for an open directory.
pub struct Entry(fs_imp::DirEntry);

pub trait DirExt {
    /// Lists this directory, even if its path now leads somewhere else.
    fn read_dir(&self) -> io::Result<Entries>;
}

pub trait OpenOptionsExt {
    /// Asks for exactly these rights instead of the ones `read`, `write` and `append` imply.
    /// With this set, neither of those is needed, and a directory can be opened too.
    /// A file that gets created still comes with the rights its directory gives it.
    fn access_rights(&mut self, rights: RawRights) -> &mut Self;

    /// Rights to add where they are available. By default that is `MUTATE` for files opened with
    /// `write` or `append`, and nothing otherwise.
    fn optional_rights(&mut self, rights: RawRights) -> &mut Self;
}

pub trait MetadataExt {
    /// An `ObjectType` as an integer.
    fn object_type(&self) -> u32;
    /// The file type and permissions as Unix mode bits.
    fn mode(&self) -> u32;
    fn user(&self) -> u16;
    fn inode(&self) -> u64;
    fn device(&self) -> u64;
    fn links(&self) -> u32;
    fn block_size(&self) -> u32;
    fn blocks(&self) -> u64;
    /// When the metadata last changed.
    fn changed(&self) -> io::Result<SystemTime>;
}

pub trait FileTypeExt {
    /// A service, device or other kernel object, so neither a file nor a directory.
    fn is_object(&self) -> bool;
}

pub trait PermissionsExt {
    /// Unix permission bits. The group bits cannot be changed.
    fn mode(&self) -> u32;
    fn set_mode(&mut self, mode: u32);
    fn from_mode(mode: u32) -> Self;
}

/// Changes the user the file or directory at `path` is labelled with.
pub fn set_owner<P: AsRef<Path>>(path: P, user: u16) -> io::Result<()> {
    let rights = vespertine_abi::AccessRights::MUTATE.bits();
    OpenOptions::new().access_rights(rights).open(path)?.set_owner(user)
}

impl FileExt for File {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.as_inner().read_at(buf, offset)
    }

    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<usize> {
        self.as_inner().write_at(buf, offset)
    }

    fn set_append(&self, append: bool) -> io::Result<()> {
        self.as_inner().set_append(append)
    }

    fn set_owner(&self, user: u16) -> io::Result<()> {
        self.as_inner().set_owner(user)
    }
}

impl DirExt for Dir {
    fn read_dir(&self) -> io::Result<Entries> {
        self.as_inner().read_dir().map(Entries)
    }
}

impl Iterator for Entries {
    type Item = io::Result<Entry>;

    fn next(&mut self) -> Option<io::Result<Entry>> {
        self.0.next().map(|entry| entry.map(Entry))
    }
}

impl Entry {
    /// The path the directory was opened with, joined with the file name.
    pub fn path(&self) -> PathBuf {
        self.0.path()
    }

    pub fn file_name(&self) -> OsString {
        self.0.file_name()
    }

    /// Looked up in the open directory, not through `path`.
    pub fn metadata(&self) -> io::Result<Metadata> {
        self.0.metadata().map(Metadata::from_inner)
    }

    pub fn is_file(&self) -> io::Result<bool> {
        self.0.file_type().map(|kind| kind.is_file())
    }

    pub fn is_symlink(&self) -> io::Result<bool> {
        self.0.file_type().map(|kind| kind.is_symlink())
    }

    pub fn is_dir(&self) -> io::Result<bool> {
        self.0.file_type().map(|kind| kind.is_dir())
    }
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Entry").field(&self.path()).finish()
    }
}

impl OpenOptionsExt for OpenOptions {
    fn access_rights(&mut self, rights: RawRights) -> &mut Self {
        self.as_inner_mut().access_rights(rights);
        self
    }

    fn optional_rights(&mut self, rights: RawRights) -> &mut Self {
        self.as_inner_mut().optional_rights(rights);
        self
    }
}

impl MetadataExt for Metadata {
    fn object_type(&self) -> u32 {
        self.as_inner().stat().object_type
    }

    fn mode(&self) -> u32 {
        self.as_inner().stat().mode
    }

    fn user(&self) -> u16 {
        self.as_inner().stat().user
    }

    fn inode(&self) -> u64 {
        self.as_inner().stat().inode
    }

    fn device(&self) -> u64 {
        self.as_inner().stat().device
    }

    fn links(&self) -> u32 {
        self.as_inner().stat().nlink
    }

    fn block_size(&self) -> u32 {
        self.as_inner().stat().block_size
    }

    fn blocks(&self) -> u64 {
        self.as_inner().stat().blocks
    }

    fn changed(&self) -> io::Result<SystemTime> {
        self.as_inner().changed().map(FromInner::from_inner)
    }
}

impl FileTypeExt for FileType {
    fn is_object(&self) -> bool {
        self.as_inner().is_object()
    }
}

impl PermissionsExt for Permissions {
    fn mode(&self) -> u32 {
        self.as_inner().mode()
    }

    fn set_mode(&mut self, mode: u32) {
        *self = Self::from_mode(mode);
    }

    fn from_mode(mode: u32) -> Self {
        fs::Permissions::from_inner(FromInner::from_inner(mode))
    }
}
