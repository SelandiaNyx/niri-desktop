//! Unit tests for non-opening GBM probing, DRM path normalization, FD hygiene filters,
//! EGL config/context guards, and empty-surface teardown invariants.
//!
//! # Responsibilities
//! - Verifies [`probe_gbm_platform_availability`] opens zero `/dev/dri/*` descriptors and matches
//!   [`classify_gbm_probe_detail`].
//! - Verifies `" (deleted)"` suffix normalization avoids false mismatches, prefix collisions,
//!   and asymmetry bugs.
//! - Verifies self-opened DRM FD filtering excludes inherited descriptors (even beyond the log
//!   cap) and the active `main_device` while flagging secondary nodes, FD reuse, and
//!   unknown-allowlist cases.
//! - Verifies null-pointer guards and `EGL_NO_DISPLAY` / `EGL_NO_SURFACE` teardown paths without
//!   requiring a GPU or Wayland display.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use niridesk_wayland::dmabuf_device::parse_open_drm_render_fds;

use crate::ffi::egl::{
    EGL_CONTEXT_MAJOR_VERSION, EGL_CONTEXT_MINOR_VERSION, EGL_DEVICE_EXT,
    EGL_DRM_RENDER_NODE_FILE_EXT, EGL_FALSE, EGL_NO_CONTEXT, EGL_NO_DISPLAY, EGL_NO_SURFACE,
    EGL_OPENGL_ES3_BIT, EGL_PLATFORM_GBM_KHR, EGL_PLATFORM_WAYLAND_KHR, EGL_SUCCESS, EGL_TRUE,
    EGL_WINDOW_BIT,
};

use super::config::{egl_err, terminate_display_if_valid};
use super::context::StageEglContext;
use super::probe::{
    GbmDeviceProbe, MAX_LOGGED_INHERITED_DRM_FDS, classify_gbm_probe_detail,
    filter_self_opened_non_main_drm_fds, has_egl_gbm_platform_ext, paths_match_ignoring_deleted,
    probe_gbm_platform_availability,
};
use super::surface::{
    EglCore, StageWindowSurface, create_window_surface_on, resize_window_surface_on,
};

type FdEntry = (i32, PathBuf);
type FdList = Vec<FdEntry>;

fn entry(fd: i32, path: &str) -> FdEntry {
    (fd, PathBuf::from(path))
}

fn empty_core() -> Rc<EglCore> {
    Rc::new(EglCore {
        dpy: EGL_NO_DISPLAY,
        ctx: EGL_NO_CONTEXT,
        config: std::ptr::null_mut(),
        active_surface: Cell::new(EGL_NO_SURFACE),
    })
}

#[test]
fn egl_device_compile_time_invariants() {
    const { assert!(MAX_LOGGED_INHERITED_DRM_FDS > 0 && MAX_LOGGED_INHERITED_DRM_FDS <= 256) };
    const { assert!(EGL_FALSE == 0 && EGL_TRUE == 1) };
    const { assert!(EGL_PLATFORM_GBM_KHR == 0x31D7) };
    const { assert!(EGL_PLATFORM_WAYLAND_KHR == 0x31D8) };
    const { assert!(EGL_PLATFORM_GBM_KHR != EGL_PLATFORM_WAYLAND_KHR) };
    const { assert!(EGL_DEVICE_EXT == 0x322C) };
    const { assert!(EGL_DRM_RENDER_NODE_FILE_EXT == 0x3377) };
    const { assert!(EGL_CONTEXT_MAJOR_VERSION != EGL_CONTEXT_MINOR_VERSION) };
    const { assert!(EGL_WINDOW_BIT == 0x0004 && EGL_OPENGL_ES3_BIT == 0x0040) };
    const { assert!(std::mem::size_of::<GbmDeviceProbe>() > 0) };
    const { assert!(std::mem::size_of::<StageEglContext>() > 0) };
    const { assert!(std::mem::size_of::<StageWindowSurface>() > 0) };
}

#[test]
fn gbm_probe_runs_without_opening_any_drm_device_fds() {
    let before = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    let probe = probe_gbm_platform_availability();
    let after = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    assert_eq!(before, after, "GbmDeviceProbe must not open any /dev/dri/* FD");
    assert!(!probe.detail.is_empty());
}

#[test]
fn gbm_probe_detail_matches_flags_and_is_deterministic() {
    let first = probe_gbm_platform_availability();
    let second = probe_gbm_platform_availability();
    assert_eq!(first, second);
    assert_eq!(
        first.detail,
        classify_gbm_probe_detail(first.libgbm_available, first.egl_platform_gbm_supported)
    );
    let cloned = first.clone();
    assert_eq!(first, cloned);
    assert!(format!("{cloned:?}").contains("GbmDeviceProbe"));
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
fn paths_match_ignoring_deleted_edge_cases() {
    // Reversed argument order and both deleted.
    assert!(paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128"),
        Path::new("/dev/dri/renderD128 (deleted)")
    ));
    assert!(paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128 (deleted)"),
        Path::new("/dev/dri/renderD128 (deleted)")
    ));

    // No prefix collision, case sensitivity, missing/extra whitespace, or inner segment stripping.
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD1280"),
        Path::new("/dev/dri/renderD128")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128(deleted)"),
        Path::new("/dev/dri/renderD128")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128 (DELETED)"),
        Path::new("/dev/dri/renderD128")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128 "),
        Path::new("/dev/dri/renderD128")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri (deleted)/renderD128"),
        Path::new("/dev/dri/renderD128")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/card0"),
        Path::new("/dev/dri/renderD128")
    ));

    // Only a single trailing " (deleted)" suffix is stripped from each argument.
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128 (deleted) (deleted)"),
        Path::new("/dev/dri/renderD128 (deleted)")
    ));
    assert!(!paths_match_ignoring_deleted(
        Path::new("/dev/dri/renderD128 (deleted) (deleted)"),
        Path::new("/dev/dri/renderD128")
    ));

    // Degenerate empty path vs bare suffix.
    assert!(paths_match_ignoring_deleted(
        Path::new(""),
        Path::new(" (deleted)")
    ));
    assert!(paths_match_ignoring_deleted(Path::new(""), Path::new("")));
}

#[test]
fn paths_match_ignoring_deleted_is_reflexive_and_symmetric() {
    let samples = [
        "/dev/dri/renderD128",
        "/dev/dri/renderD128 (deleted)",
        "/dev/dri/renderD129",
        "/dev/dri/renderD1280",
        "/dev/dri/card0",
        "/dev/dri/renderD128 (DELETED)",
        " (deleted)",
        "",
    ];
    for a in samples {
        let pa = Path::new(a);
        assert!(paths_match_ignoring_deleted(pa, pa));
        for b in samples {
            let pb = Path::new(b);
            assert_eq!(
                paths_match_ignoring_deleted(pa, pb),
                paths_match_ignoring_deleted(pb, pa),
                "asymmetry for {a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn filter_self_opened_fds_excludes_inherited_and_main_device() {
    let inherited: FdList = vec![entry(12, "/dev/dri/renderD129")];
    let current: FdList = vec![
        entry(12, "/dev/dri/renderD129"),
        entry(14, "/dev/dri/renderD128"),
        entry(15, "/dev/dri/renderD128 (deleted)"),
        entry(16, "/dev/dri/renderD129"),
        entry(17, "/dev/dri/card1"),
    ];

    let leaked = filter_self_opened_non_main_drm_fds(
        current.clone(),
        &inherited,
        Some(Path::new("/dev/dri/renderD128")),
    );
    assert_eq!(
        leaked,
        vec![entry(16, "/dev/dri/renderD129"), entry(17, "/dev/dri/card1")]
    );

    let unknown_allowed = filter_self_opened_non_main_drm_fds(current, &inherited, None);
    assert_eq!(unknown_allowed.len(), 4);
}

#[test]
fn filter_self_opened_fds_handles_empty_inputs_and_none_allowlist() {
    assert!(filter_self_opened_non_main_drm_fds(Vec::new(), &[], None).is_empty());
    assert!(
        filter_self_opened_non_main_drm_fds(
            Vec::new(),
            &[entry(3, "/dev/dri/renderD128")],
            Some(Path::new("/dev/dri/renderD128"))
        )
        .is_empty()
    );

    let current: FdList = vec![
        entry(4, "/dev/dri/renderD128"),
        entry(5, "/dev/dri/renderD129"),
    ];
    let all_disallowed = filter_self_opened_non_main_drm_fds(current.clone(), &[], None);
    assert_eq!(all_disallowed, current);

    let only_secondary = filter_self_opened_non_main_drm_fds(
        current,
        &[],
        Some(Path::new("/dev/dri/renderD128")),
    );
    assert_eq!(only_secondary, vec![entry(5, "/dev/dri/renderD129")]);
}

#[test]
fn filter_self_opened_fds_flags_fd_reuse_and_new_fd_same_path() {
    let inherited: FdList = vec![entry(12, "/dev/dri/renderD129")];
    let current: FdList = vec![
        // Same FD reused for a different render node -> must be flagged.
        entry(12, "/dev/dri/renderD130"),
        // Same path opened on a different FD -> must be flagged.
        entry(20, "/dev/dri/renderD129"),
        // Exact match -> excluded.
        entry(12, "/dev/dri/renderD129"),
    ];
    let leaked = filter_self_opened_non_main_drm_fds(
        current,
        &inherited,
        Some(Path::new("/dev/dri/renderD128")),
    );
    assert_eq!(
        leaked,
        vec![
            entry(12, "/dev/dri/renderD130"),
            entry(20, "/dev/dri/renderD129"),
        ]
    );
}

#[test]
fn filter_self_opened_fds_ignores_deleted_suffix_on_inherited_fd() {
    let inherited: FdList = vec![
        entry(12, "/dev/dri/renderD129"),
        entry(13, "/dev/dri/renderD130 (deleted)"),
    ];
    let current: FdList = vec![
        // Inherited FD hot-unplugged after spawn -> must be excluded.
        entry(12, "/dev/dri/renderD129 (deleted)"),
        // Symmetric case -> must be excluded.
        entry(13, "/dev/dri/renderD130"),
        // Same FD reused for a different deleted node -> must be flagged.
        entry(12, "/dev/dri/renderD131 (deleted)"),
        // Different FD pointing to a deleted inherited node -> must be flagged.
        entry(20, "/dev/dri/renderD129 (deleted)"),
    ];
    let expected = vec![
        entry(12, "/dev/dri/renderD131 (deleted)"),
        entry(20, "/dev/dri/renderD129 (deleted)"),
    ];

    assert_eq!(
        filter_self_opened_non_main_drm_fds(
            current.clone(),
            &inherited,
            Some(Path::new("/dev/dri/renderD128")),
        ),
        expected
    );
    assert_eq!(
        filter_self_opened_non_main_drm_fds(current, &inherited, None),
        expected
    );
}

#[cfg(unix)]
#[test]
fn paths_match_and_filter_distinguish_invalid_utf8_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let p_ff = PathBuf::from(OsStr::from_bytes(b"/dev/dri/render\xff"));
    let p_fe = PathBuf::from(OsStr::from_bytes(b"/dev/dri/render\xfe"));
    let p_ff_del = PathBuf::from(OsStr::from_bytes(b"/dev/dri/render\xff (deleted)"));
    let p_fe_del = PathBuf::from(OsStr::from_bytes(b"/dev/dri/render\xfe (deleted)"));

    assert!(!paths_match_ignoring_deleted(&p_ff, &p_fe));
    assert!(!paths_match_ignoring_deleted(&p_ff_del, &p_fe));
    assert!(!paths_match_ignoring_deleted(&p_ff_del, &p_fe_del));
    assert!(paths_match_ignoring_deleted(&p_ff_del, &p_ff));
    assert!(paths_match_ignoring_deleted(&p_ff, &p_ff_del));
    assert!(paths_match_ignoring_deleted(&p_fe_del, &p_fe));

    let inherited = vec![(12, p_ff.clone())];
    let current = vec![
        (12, p_ff_del.clone()),
        (12, p_fe.clone()),
        (14, p_fe_del.clone()),
    ];
    let expected = vec![(12, p_fe.clone()), (14, p_fe_del.clone())];

    // Inherited check matches `p_ff_del` against `p_ff`, never `p_fe` / `p_fe_del`.
    assert_eq!(
        filter_self_opened_non_main_drm_fds(current.clone(), &inherited, None),
        expected
    );
    // Allowlist check matches `p_ff_del` against `p_ff`, never `p_fe` / `p_fe_del`.
    assert_eq!(
        filter_self_opened_non_main_drm_fds(current, &[], Some(&p_ff)),
        vec![(12, p_fe), (14, p_fe_del)]
    );
}

#[test]
fn filter_self_opened_fds_matches_deleted_allowlist_and_preserves_duplicates() {
    let current: FdList = vec![
        entry(0, "/dev/dri/card0"),
        entry(9, "/dev/dri/renderD128"),
        entry(65535, "/dev/dri/card0"),
        entry(7, "/dev/dri/renderD129"),
        entry(7, "/dev/dri/renderD129"),
    ];
    let leaked = filter_self_opened_non_main_drm_fds(
        current,
        &[],
        Some(Path::new("/dev/dri/renderD128 (deleted)")),
    );
    assert_eq!(
        leaked,
        vec![
            entry(0, "/dev/dri/card0"),
            entry(65535, "/dev/dri/card0"),
            entry(7, "/dev/dri/renderD129"),
            entry(7, "/dev/dri/renderD129"),
        ]
    );
}

#[test]
fn filter_self_opened_fds_excludes_inherited_beyond_log_cap() {
    let total_inherited = MAX_LOGGED_INHERITED_DRM_FDS + 10;
    let inherited: FdList = (0..total_inherited)
        .map(|i| entry(100 + i as i32, &format!("/dev/dri/card{}", i % 4)))
        .collect();
    let mut current = inherited.clone();
    current.push(entry(500, "/dev/dri/renderD128"));
    current.push(entry(501, "/dev/dri/renderD129"));
    current.push(entry(502, "/dev/dri/renderD130"));

    let leaked = filter_self_opened_non_main_drm_fds(
        current,
        &inherited,
        Some(Path::new("/dev/dri/renderD128")),
    );
    assert_eq!(
        leaked,
        vec![
            entry(501, "/dev/dri/renderD129"),
            entry(502, "/dev/dri/renderD130"),
        ]
    );
}

#[test]
fn gbm_ext_matching_and_detail_matrix_handle_edge_cases() {
    assert!(has_egl_gbm_platform_ext(
        "EGL_EXT_platform_base EGL_KHR_platform_gbm"
    ));
    assert!(has_egl_gbm_platform_ext(
        "EGL_MESA_platform_gbm\nEGL_KHR_client_get_all_proc_addresses"
    ));
    assert!(!has_egl_gbm_platform_ext(
        "EGL_KHR_platform_gbm_extra EGL_EXT_device_query"
    ));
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

#[test]
fn has_egl_gbm_platform_ext_whitespace_case_and_boundary_cases() {
    // Exact single tokens and ASCII whitespace delimiters.
    assert!(has_egl_gbm_platform_ext("EGL_KHR_platform_gbm"));
    assert!(has_egl_gbm_platform_ext("EGL_MESA_platform_gbm"));
    assert!(has_egl_gbm_platform_ext(
        "  \t\r\n\x0c EGL_KHR_platform_gbm \t\n"
    ));
    assert!(has_egl_gbm_platform_ext(
        "EGL_EXT_a\tEGL_MESA_platform_gbm\r\nEGL_EXT_b"
    ));
    assert!(has_egl_gbm_platform_ext(
        "EGL_KHR_platform_gbm EGL_KHR_platform_gbm"
    ));

    // Long prefix before target token.
    let mut long_list = String::new();
    for i in 0..64 {
        long_list.push_str(&format!("EGL_EXT_dummy_{i} "));
    }
    long_list.push_str("EGL_MESA_platform_gbm");
    assert!(has_egl_gbm_platform_ext(&long_list));

    // Non-ASCII whitespace must not split EGL tokens.
    assert!(!has_egl_gbm_platform_ext("FOO\u{00A0}EGL_KHR_platform_gbm"));
    assert!(!has_egl_gbm_platform_ext("EGL_MESA_platform_gbm\u{2003}BAR"));

    // Case sensitivity and punctuation/affix traps.
    assert!(!has_egl_gbm_platform_ext("   \t\r\n  "));
    assert!(!has_egl_gbm_platform_ext("egl_khr_platform_gbm"));
    assert!(!has_egl_gbm_platform_ext("EGL_mesa_platform_gbm"));
    assert!(!has_egl_gbm_platform_ext("X_EGL_KHR_platform_gbm"));
    assert!(!has_egl_gbm_platform_ext("EGL_KHR_platform_gbm,"));
    assert!(!has_egl_gbm_platform_ext("EGL_MESA_platform_gbm_v2"));
}

#[test]
fn classify_gbm_probe_detail_produces_four_distinct_summaries() {
    let cases = [(true, true), (true, false), (false, true), (false, false)];
    let mut unique = HashSet::new();
    for (libgbm, ext) in cases {
        let detail = classify_gbm_probe_detail(libgbm, ext);
        assert!(!detail.is_empty());
        assert!(detail.is_ascii());
        assert!(unique.insert(detail));
    }
    assert_eq!(unique.len(), 4);
}

#[test]
fn config_helpers_terminate_no_display_and_egl_err_are_safe() {
    terminate_display_if_valid(EGL_NO_DISPLAY);
    terminate_display_if_valid(EGL_NO_DISPLAY);
    // First call drains any stale thread-local error; second call must report EGL_SUCCESS.
    let _ = egl_err();
    assert_eq!(egl_err(), EGL_SUCCESS);
}

#[test]
fn stage_egl_context_new_rejects_null_wl_display_without_opening_drm_fds() {
    let before = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    for dev_t in [None, Some(0), Some(u64::MAX)] {
        // SAFETY: Passing a null `wl_display_ptr` intentionally exercises the early guard
        // before any FFI or `/dev/dri/*` access occurs.
        let res = unsafe { StageEglContext::new(std::ptr::null_mut(), dev_t) };
        match res {
            Ok(_) => panic!("expected Err for null wl_display with dev_t={dev_t:?}"),
            Err(err) => assert_eq!(err, "wl_display pointer is null"),
        }
    }
    let after = parse_open_drm_render_fds(Path::new("/proc/self/fd"));
    assert_eq!(before, after);
}

#[test]
fn surface_helpers_reject_null_wl_surface_and_noop_empty_drop_and_resize() {
    let core = empty_core();
    for (w, h) in [(0, -1), (1, 1), (1920, 1080)] {
        // SAFETY: Passing a null `wl_surface_ptr` intentionally exercises the early guard
        // before any `wl_egl_window_create` or EGL call occurs.
        let res = unsafe { create_window_surface_on(&core, std::ptr::null_mut(), w, h) };
        match res {
            Ok(_) => panic!("expected Err for null wl_surface ({w}x{h})"),
            Err(err) => assert_eq!(err, "wl_surface pointer is null"),
        }
    }

    let mut empty_surface = StageWindowSurface {
        core: Rc::clone(&core),
        egl_window: std::ptr::null_mut(),
        egl_surface: EGL_NO_SURFACE,
        width: 1,
        height: 1,
    };
    assert_eq!(Rc::strong_count(&core), 2);
    assert_eq!(empty_surface.width(), 1);
    assert_eq!(empty_surface.height(), 1);
    assert_eq!(empty_surface.raw_surface(), EGL_NO_SURFACE);

    // Clamped dimensions equal current (1, 1), so resize must early-return without FFI.
    resize_window_surface_on(&mut empty_surface, 0, -5);
    resize_window_surface_on(&mut empty_surface, i32::MIN, 1);
    assert_eq!((empty_surface.width(), empty_surface.height()), (1, 1));

    drop(empty_surface);
    assert_eq!(Rc::strong_count(&core), 1);
    drop(core);
}
