//! Vespertine-specific extensions to primitives in the standard library.

#![unstable(feature = "vespertine_ext", issue = "none")]

/// The `ProcessInitPackage` this process was started with.
pub fn init_package() -> *const () {
    vrt::get_init_pkg().cast()
}
