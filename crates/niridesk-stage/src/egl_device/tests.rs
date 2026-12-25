//! Unit tests for non-opening GBM probing, DRM path normalization, and FD hygiene filters.
//!
//! # Responsibilities
//! - Verifies [`probe_gbm_platform_availability`] opens zero `/dev/dri/*` descriptors.
//! - Verifies `" (deleted)"` suffix normalization avoids false mismatches and prefix collisions.
//! - Verifies self-opened DRM FD filtering excludes inherited descriptors and the active
//!   `main_device` while flagging secondary nodes and unknown-allowlist cases.

use std::path::{Path, PathBuf};

use niridesk_wayland::dmabuf_device::parse_open_drm_render_fds;

use super::probe::{
    classify_gbm_probe_detail, filter_self_opened_non_main_drm_fds, has_egl_gbm_platform_ext,
    paths_match_ignoring_deleted, probe_gbm_platform_availability,
};

#[test]
fn gbm_probe_runs_without_opening_any_drm_device_fds() {
    let before = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    let probe = probe_gbm_platform_availability();
    let after = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    assert_eq!(before, after, "GbmDeviceProbe must not open any /dev/dri/* FD");
    assert!(!probe.detail.is_empty());
}

#[test]
fn paths_match_strips_deleted_suffix() {
    assert!(paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD129 (deleted)"),
        Path::new("/dev/dri/renderD129")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128"),
        Path::new("/dev/dri/renderD129")
    ));
}

#[test]
fn filter_self_opened_fds_excludes_inherited_and_main_device() {
    let inherited = vec![(12, PathBuf::from("/dev/dri/renderD129"))];
    let current = vec![
        (12, PathBuf::from("/dev/dri/renderD129")),
        (14, PathBuf::from("/dev/dri/renderD128")),
        (15, PathBuf::from("/dev/dri/renderD128 (deleted)")),
        (16, PathBuf::from("/dev/dri/renderD129")),
        (17, PathBuf::from("/dev/dri/card1")),
    ];

    let leaked = filter_self_opened_non_main_drm_fds(
        current.clone(),
        &inherited,
        Some(Path::new("/dev/dri/renderD128")),
    );
    assert_eq!(
        leaked,
        vec![
            (16, PathBuf::from("/dev/dri/renderD129")),
            (17, PathBuf::from("/dev/dri/card1")),
        ]
    );

    let unknown_allowed = filter_self_opened_non_main_drm_fds(current, &inherited, None);
    assert_eq!(unknown_allowed.len(), 4);
}

#[test]
fn gbm_ext_matching_and_detail_matrix_handle_edge_cases() {
    assert!(has_egl_gbm_platform_ext("EGL_EXT_platform_base EGL_KHR_platform_gbm"));
    assert!(has_egl_gbm_platform_ext("EGL_MESA_platform_gbm\nEGL_KHR_client_get_all_proc_addresses"));
    assert!(!has_egl_gbm_platform_ext("EGL_KHR_platform_gbm_extra EGL_EXT_device_query"));
    assert!(!has_egl_gbm_platform_ext(""));

    assert_eq!(
        classify_gbm_probe_detail(true, true),
        "libgbm.so.1 + EGL_PLATFORM_GBM_KHR ready (non-opening probe)"
    );
    assert_eq!(
        classify_gbm_probe_detail(true, false),
        "libgbm.so.1 present but EGL_KHR/MESA_platform_gbm missing"
    );
    assert_eq!(
        classify_gbm_probe_detail(false, true),
        "EGL_PLATFORM_GBM_KHR advertised but libgbm.so.1 unavailable"
    );
    assert_eq!(
        classify_gbm_probe_detail(false, false),
        "neither libgbm.so.1 nor EGL_PLATFORM_GBM_KHR available"
    );
}
