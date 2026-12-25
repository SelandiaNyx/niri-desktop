//! Non-opening GBM readiness probing and DRM render-node / FD hygiene helpers.
//!
//! # Responsibilities
//! - Probes `libgbm.so.1` and EGL client extensions on `EGL_NO_DISPLAY` without opening any
//!   `/dev/dri/*` node (`D3cold`-safe).
//! - Compares DRM render-node paths while tolerating the kernel `" (deleted)"` suffix without
//!   per-call heap allocations.
//! - Filters `/proc/self/fd` snapshots to isolate newly opened non-main DRM descriptors from
//!   inherited parent-launcher descriptors.
//!
//! # Non-Responsibilities
//! - Does NOT initialize any `EGLDisplay`, open DRM devices, or read sysfs directly (delegates
//!   `stat()`/sysfs `dev_t` resolution to `niridesk_wayland::dmabuf_device`).

use std::path::{Path, PathBuf};

use crate::ffi::cstr_to_string_opt;
use crate::ffi::egl::{EGL_EXTENSIONS, EGL_NO_DISPLAY, GbmLib, eglQueryString};

/// Cap on inherited `/dev/dri/*` descriptors printed in a single warning log line so a
/// pathological parent launcher cannot flood journald while full state stays intact for diffing.
pub(super) const MAX_LOGGED_INHERITED_DRM_FDS: usize = 32;

/// Non-opening readiness report for the explicit `EGL_PLATFORM_GBM_KHR` fallback path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GbmDeviceProbe {
    pub libgbm_available: bool,
    pub egl_platform_gbm_supported: bool,
    pub detail: String,
}

/// Inspect `libgbm.so.1` and EGL client extensions without opening any `/dev/dri/*` node.
pub fn probe_gbm_platform_availability() -> GbmDeviceProbe {
    let libgbm_res = GbmLib::load();
    let libgbm_available = libgbm_res.is_ok();
    drop(libgbm_res);

    // SAFETY: Querying `EGL_EXTENSIONS` on `EGL_NO_DISPLAY` returns client extensions without
    // initializing any GPU display or opening DRM device nodes.
    let client_exts = unsafe { cstr_to_string_opt(eglQueryString(EGL_NO_DISPLAY, EGL_EXTENSIONS)) }
        .unwrap_or_default();
    let egl_platform_gbm_supported = has_egl_gbm_platform_ext(&client_exts);
    let detail = classify_gbm_probe_detail(libgbm_available, egl_platform_gbm_supported);

    GbmDeviceProbe {
        libgbm_available,
        egl_platform_gbm_supported,
        detail,
    }
}

/// Check whether an EGL client extension string advertises GBM platform support.
pub(super) fn has_egl_gbm_platform_ext(client_exts: &str) -> bool {
    client_exts
        .split_ascii_whitespace()
        .any(|ext| ext == "EGL_KHR_platform_gbm" || ext == "EGL_MESA_platform_gbm")
}

/// Format a deterministic readiness summary for [`GbmDeviceProbe`].
pub(super) fn classify_gbm_probe_detail(
    libgbm_available: bool,
    egl_platform_gbm_supported: bool,
) -> String {
    match (libgbm_available, egl_platform_gbm_supported) {
        (true, true) => "libgbm.so.1 + EGL_PLATFORM_GBM_KHR ready (non-opening probe)".to_string(),
        (true, false) => "libgbm.so.1 present but EGL_KHR/MESA_platform_gbm missing".to_string(),
        (false, true) => "EGL_PLATFORM_GBM_KHR advertised but libgbm.so.1 unavailable".to_string(),
        (false, false) => "neither libgbm.so.1 nor EGL_PLATFORM_GBM_KHR available".to_string(),
    }
}

/// Compare two DRM render-node paths for exact equality, ignoring a trailing `" (deleted)"`
/// suffix emitted by `/proc/<pid>/fd` readlink after hotplug or unlinking.
pub(super) fn paths_match_ignoring_deleted(a: &Path, b: &Path) -> bool {
    let a_lossy = a.to_string_lossy();
    let b_lossy = b.to_string_lossy();
    let a_norm = a_lossy.strip_suffix(" (deleted)").unwrap_or(&a_lossy);
    let b_norm = b_lossy.strip_suffix(" (deleted)").unwrap_or(&b_lossy);
    a_norm == b_norm
}

/// Return descriptors in `current` that were NOT already present in `inherited` and do NOT
/// resolve to `allowed` (treating `allowed == None` conservatively as disallowing all self-opened
/// DRM nodes).
pub(super) fn filter_self_opened_non_main_drm_fds(
    current: Vec<(i32, PathBuf)>,
    inherited: &[(i32, PathBuf)],
    allowed: Option<&Path>,
) -> Vec<(i32, PathBuf)> {
    current
        .into_iter()
        .filter(|(fd, path)| !inherited.iter().any(|(ifd, ip)| ifd == fd && ip == path))
        .filter(|(_, path)| match allowed {
            Some(expected) => !paths_match_ignoring_deleted(path, expected),
            None => true,
        })
        .collect()
}
