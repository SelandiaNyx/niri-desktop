//! Pure-Rust bundle review. No unpack directory and no path-only import.
//! An opaque preview binds one archive identity to exact per-profile images.
//! Each commit rechecks the reviewed versions and owns its own undo history.

mod archive;
mod location;
mod prepare;
mod staged_apply;
mod tar_guard;
mod transaction;

pub(super) use staged_apply::export_from;
pub use staged_apply::{
    PortableBundleAction, PortableBundleItem, PortableBundlePreview, PortableBundleStatus,
    preview_portable_bundle, preview_portable_bundle_in, preview_portable_export,
    preview_portable_undo,
};
#[cfg(test)]
pub(in crate::arch_mirrors_bundle) use tar_guard::normalize_bundle_entry_path;
pub use tar_guard::validate_tar_entry_specs;
