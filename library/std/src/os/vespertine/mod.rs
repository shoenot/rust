//! Vespertine-specific extensions to primitives in the standard library.

#![unstable(feature = "vespertine_ext", issue = "none")]

pub mod io;
pub mod fs;

/// The `ProcessInitPackage` this process was started with.
pub fn init_package() -> *const () {
    vrt::get_init_pkg().cast()
}

/// The usual extension traits, for glob imports.
pub mod prelude {
    pub use super::fs::{DirExt, FileExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    pub use super::io::{
        AsHandle, AsRawHandle, BorrowedHandle, FromRawHandle, IntoRawHandle, OwnedHandle, RawHandle,
    };
}
