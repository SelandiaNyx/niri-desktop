//! Arch Linux `/etc/pacman.d/mirrorlist` parser & bounded `curl` latency benchmarker,
//! isolated `environment.d/61-niridesk-user-env.conf` session environment manager, and
//! tar-slip-proof portable `.tar.gz` migration bundle exporter/importer.
//!
//! Safety invariant: never touches `60-niridesk-proxy.conf`, refuses saving 0 enabled mirrors,
//! excludes machine-local hardware KDL & secrets from bundles, and validates via `niri validate -c`.

use std::path::Path;
use std::time::Duration;

use crate::system_ops::SystemOpsError;

mod bundle_export;
mod bundle_import;
mod mirrorlist;
mod speedtest;
mod user_env_dropin;

#[cfg(test)]
mod tests;

pub use bundle_export::{
    PORTABLE_BUNDLE_ALLOWLIST, PortableBundleExportOutcome, PortableBundleFileMeta,
    PortableBundleImportOutcome, PortableBundleManifest, PortableBundlePreview,
    PortableBundlePreviewEntry, PortableBundleRoots, PortableFileCategory,
    default_bundle_export_path, export_portable_bundle, export_portable_bundle_from,
    is_portable_bundle_allowlisted,
};
pub use bundle_import::{
    import_portable_bundle_transactional, import_portable_bundle_transactional_in,
    preview_portable_bundle, preview_portable_bundle_in, validate_tar_entry_specs,
};
pub use mirrorlist::{
    ArchMirrorEntry, ArchMirrorlistDocument, MirrorProbeOutcome, MirrorProbeStatus,
    build_mirror_probe_urls, build_mirrorlist_polkit_args, parse_mirrorlist,
    prepare_mirrorlist_save_in, probe_pacman_mirrorlist, probe_pacman_mirrorlist_at,
    render_mirrorlist, save_mirrorlist_via_polkit, sort_mirrors_fastest_first,
    validate_mirror_url,
};
pub use speedtest::{benchmark_mirrors, probe_mirror_latency};
pub use user_env_dropin::{
    UserEnvEntry, UserEnvPreset, curated_user_env_presets, default_user_env_dropin_path,
    default_xdg_config_dir, load_user_env_vars, load_user_env_vars_at, parse_user_env_conf,
    render_user_env_conf, save_user_env_vars, save_user_env_vars_at, validate_env_value,
    validate_posix_env_key,
};

pub const PACMAN_MIRRORLIST_PATH: &str = "/etc/pacman.d/mirrorlist";
pub const USER_ENV_DROPIN_REL_PATH: &str = "environment.d/61-niridesk-user-env.conf";
pub const BUNDLE_MANIFEST_FILENAME: &str = "niridesk-bundle.json";
pub const BUNDLE_FORMAT_VERSION: u32 = 1;

pub(super) const MIRROR_PROBE_TIMEOUT_SECS: u64 = 3;
pub(super) const MIRROR_SUBPROCESS_GUARD_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const MIRROR_MAX_CONCURRENCY: usize = 8;
pub(super) const MAX_USER_ENV_VARS: usize = 128;
pub(super) const MAX_USER_ENV_VALUE_BYTES: usize = 2048;

pub(super) const TAR_OP_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const MAX_TAR_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_BUNDLE_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_BUNDLE_SINGLE_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const MAX_BUNDLE_TOTAL_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024;
pub(super) const MAX_BUNDLE_ENTRIES: usize = 256;

/// Ensure a filesystem path handed to `tar` cannot be misinterpreted as an option (`-flag`).
pub(super) fn safe_tar_path_arg(path: &Path) -> Result<String, SystemOpsError> {
    let s = path.to_string_lossy();
    if s.is_empty() || s.starts_with('-') || s.contains('\0') {
        return Err(SystemOpsError::Validation(format!(
            "unsafe archive path rejected for tar: {s}"
        )));
    }
    Ok(s.into_owned())
}
