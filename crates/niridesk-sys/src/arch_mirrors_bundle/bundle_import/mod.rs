//! Tar-Slip-proof portable `.tar.gz` migration bundle validator, staged previewer,
//! and transactional importer (`niri validate -c` gated inside a `0o700` staging directory).
//!
//! - **`tar_guard`**: `O_NOFOLLOW` archive opening, gzip-bomb decompression ceiling,
//!   strict path normalization (rejecting `..`, `CurDir`, NUL, control chars), and
//!   recursive post-extraction tree verification.
//! - **`staged_apply`**: async staged extraction, manifest duplicate/SHA-256 verification,
//!   isolated `niri validate -c`, backup snapshots, and atomic apply with full rollback.

mod staged_apply;
mod tar_guard;

pub use staged_apply::{
    import_portable_bundle_transactional, import_portable_bundle_transactional_in,
    preview_portable_bundle, preview_portable_bundle_in,
};
#[cfg(test)]
pub(in crate::arch_mirrors_bundle) use tar_guard::normalize_bundle_entry_path;
pub use tar_guard::validate_tar_entry_specs;
