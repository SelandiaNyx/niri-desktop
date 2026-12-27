//! Focused unit tests for `wayland_host::smoke` `/proc` parsers, report serialization, and atomic writes.
//!
//! - **Isolation**: Uses private `0o700` temp directories with automatic drop cleanup; no live
//!   compositor, DRM device, or host config files are touched.

use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::cli::StageEdge;
use crate::layout::compute_rail_layout;

use super::proc_metrics::{
    bytes_to_mib, is_dmabuf_target, parse_fdinfo_size, parse_smaps_rollup, parse_status_threads,
    process_cpu_time_ns, read_proc_dmabuf_metrics, read_proc_memory_metrics, read_proc_thread_count,
    timespec_to_ns,
};
use super::report::{StageSmokeReport, format_ready_event, write_report_atomic};

struct PrivateTempDir(PathBuf);

impl PrivateTempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = base.join(format!(
            "niridesk-stage-smoke-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .unwrap_or_else(|e| panic!("failed to create test dir '{}': {e}", path.display()));
        Self(path)
    }
}

impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn parses_smaps_rollup_status_threads_and_fdinfo_sizes() {
    let smaps = "\
555555554000-7ffffffff000 ---p 00000000 00:00 0 [rollup]
Rss:                8192 kB
Pss:                4096 kB
Private_Dirty:      2048 kB
";
    let mem = parse_smaps_rollup(smaps);
    assert!((mem.rss_mib - 8.0).abs() < 1e-9);
    assert!((mem.pss_mib - 4.0).abs() < 1e-9);
    assert!((mem.private_dirty_mib - 2.0).abs() < 1e-9);

    let empty = parse_smaps_rollup("Rss: not_a_number kB\n");
    assert_eq!(empty.rss_mib, 0.0);
    assert_eq!(empty.pss_mib, 0.0);
    assert_eq!(empty.private_dirty_mib, 0.0);

    assert_eq!(parse_status_threads("Name:\tniridesk-stage\nThreads:\t7\n"), 7);
    assert_eq!(parse_status_threads("Threads:   12\n"), 12);
    assert_eq!(parse_status_threads("Name:\tno-threads\n"), 1);
    assert_eq!(parse_status_threads("Threads:\tbad\n"), 1);

    assert_eq!(
        parse_fdinfo_size("pos:\t0\nflags:\t02000002\nsize:\t8294400\n"),
        Some(8_294_400)
    );
    assert_eq!(parse_fdinfo_size("pos:\t0\nsize:\tnotanint\n"), None);
    assert_eq!(parse_fdinfo_size("flags:\t0\n"), None);
    assert_eq!(parse_fdinfo_size("size_extra:\t42\n"), None);

    assert!(is_dmabuf_target("/dmabuf:inode-123"));
    assert!(!is_dmabuf_target("/dev/dri/renderD128"));
    assert!(!is_dmabuf_target("socket:[1234]"));
    assert!((bytes_to_mib(2 * 1024 * 1024) - 2.0).abs() < 1e-9);
}

#[test]
fn converts_timespec_saturating_and_clamping_negatives() {
    let normal = libc::timespec {
        tv_sec: 3,
        tv_nsec: 250_000_000,
    };
    assert_eq!(timespec_to_ns(&normal), 3_250_000_000);

    let neg = libc::timespec {
        tv_sec: -5,
        tv_nsec: -10,
    };
    assert_eq!(timespec_to_ns(&neg), 0);

    let huge = libc::timespec {
        tv_sec: i64::MAX,
        tv_nsec: 999,
    };
    assert_eq!(timespec_to_ns(&huge), u64::MAX);
}

#[test]
fn live_proc_readers_return_sane_values() {
    let _cpu_ns = process_cpu_time_ns();
    let mem = read_proc_memory_metrics();
    assert!(mem.rss_mib.is_finite() && mem.rss_mib >= 0.0);
    assert!(mem.pss_mib.is_finite() && mem.pss_mib >= 0.0);
    assert!(mem.private_dirty_mib.is_finite() && mem.private_dirty_mib >= 0.0);
    assert!(read_proc_thread_count() >= 1);
    let (_count, mib) = read_proc_dmabuf_metrics();
    assert!(mib.is_finite() && mib >= 0.0);
}

#[test]
fn formats_stage_ready_event_with_layout_geometry() {
    let layout = compute_rail_layout(StageEdge::Left, 1920, 1080, 56, 8, 14, 0.0);
    let ready = format_ready_event(1920, 1080, &layout, 64);
    assert_eq!(ready["output_logical_w"], 1920);
    assert_eq!(ready["output_logical_h"], 1080);
    assert_eq!(ready["log_width"], layout.surface_width);
    assert_eq!(ready["log_height"], layout.surface_height);
    assert_eq!(ready["exclusive_zone"], 64);
    assert_eq!(
        ready["pills"].as_array().map(Vec::len),
        Some(layout.pills.len())
    );
}

#[test]
fn write_report_atomic_creates_0600_file_overwrites_cleanly_and_leaves_no_tmp() {
    let dir = PrivateTempDir::new("atomic-report");
    let report_path = dir.0.join("nested").join("report.json");

    let first = "{\"step\":1}\n";
    assert!(write_report_atomic(&report_path, first).is_ok());
    assert_eq!(fs::read_to_string(&report_path).ok().as_deref(), Some(first));
    let mode = fs::metadata(&report_path)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0);
    assert_eq!(mode, 0o600);

    let second = "{\"step\":2,\"ok\":true}\n";
    assert!(write_report_atomic(&report_path, second).is_ok());
    assert_eq!(
        fs::read_to_string(&report_path).ok().as_deref(),
        Some(second)
    );

    let entries: Vec<String> = fs::read_dir(dir.0.join("nested"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(entries, vec!["report.json".to_string()]);
}

#[test]
fn smoke_report_serializes_expected_json_keys() {
    let report = StageSmokeReport {
        main_device_dev_t: Some(226 * 256 + 128),
        main_device_render_node: Some("/dev/dri/renderD128".to_string()),
        bound_render_node: Some("/dev/dri/renderD128".to_string()),
        main_device_matches_bound: true,
        gl_renderer: "test-renderer".to_string(),
        gl_version: "OpenGL ES 3.2".to_string(),
        egl_version: "1.5".to_string(),
        swap_interval: 0,
        gbm_probe_ok: true,
        gbm_probe_detail: "ok".to_string(),
        blur_capability_supported: true,
        inherited_drm_fds: vec![],
        self_opened_non_main_drm_fds: 0,
        self_opened_non_main_drm_fd_list: vec![],
        edge: "left".to_string(),
        output_logical_size: [1920, 1080],
        rail_surface_logical_size: [86, 1080],
        fractional_scale_120: 120,
        exclusive_zone: 64,
        squircle_blur_rect_count: 10,
        input_rect_count: 5,
        window_adjacent: false,
        adaptive_fade_factor: 1.0,
        effective_refraction_px: 6.0,
        fresnel_strength: 0.4,
        edge_luma_p95: [0.1, 0.2, 0.3, 0.4],
        mean_luma: 0.25,
        frames_requested: 10,
        frames_submitted: 10,
        frames_presented: 10,
        discarded: 0,
        pbo_readbacks_ok: 2,
        gl_finish_stalls: 0,
        stray_frame_cbs: 0,
        idle_ms: 500,
        idle_cpu_pct: 0.0,
        active_cpu_ms: 1.2,
        pointer_enters: 0,
        pill_clicks: 0,
        gap_clicks: 0,
        shadow_pad_clicks: 0,
        rss_mib: 16.0,
        pss_mib: 12.0,
        private_dirty_mib: 4.0,
        threads: 1,
        dmabuf_fd_count: 2,
        dmabuf_total_mib: 8.0,
        wl_display_error: 0,
    };
    let val = serde_json::to_value(&report).unwrap_or_default();
    assert_eq!(val["main_device_matches_bound"], true);
    assert_eq!(val["output_logical_size"], serde_json::json!([1920, 1080]));
    assert_eq!(val["frames_submitted"], 10);
    assert_eq!(val["wl_display_error"], 0);
}

#[test]
fn parse_smaps_rollup_handles_unicode_ws_duplicates_overflow_and_controls() {
    let mut input = String::new();
    // 18 non-control Unicode whitespace chars between key and value.
    let unicode_ws: [char; 18] = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    for ch in unicode_ws {
        let line = format!("Rss:{ch}1024 kB\n");
        let parsed = parse_smaps_rollup(&line);
        // U+2028 (LS) and U+2029 (PS) are handled by `split_whitespace`, not `str::lines`.
        assert!((parsed.rss_mib - 1.0).abs() < 1e-9, "failed for U+{:04X}", ch as u32);
    }

    // All 17 Bidi/invisible format chars prefixed to numeric field must reject cleanly.
    let bidi_chars: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    for ch in bidi_chars {
        let line = format!("Rss: {ch}2048 kB\n");
        assert_eq!(parse_smaps_rollup(&line).rss_mib, 0.0, "bidi U+{:04X} must not parse", ch as u32);
    }

    // Prefix collision, duplicates (first wins), huge overflow (`inf`), negative, and NaN.
    input.push_str("Rss_Anon:\t99999 kB\n");
    input.push_str("Rss:\t4096 kB\n");
    input.push_str("Rss:\t8192 kB\n");
    input.push_str("Pss:\t1e309 kB\n");
    input.push_str("Private_Dirty:\t-128 kB\n");
    let mem = parse_smaps_rollup(&input);
    assert!((mem.rss_mib - 4.0).abs() < 1e-9);
    assert_eq!(mem.pss_mib, 0.0);
    assert_eq!(mem.private_dirty_mib, 0.0);

    // Control characters inside value field (except whitespace controls) fail to parse.
    for code in (0x00u8..=0x1F).chain(0x7F..=0x9F) {
        let ch = code as char;
        if ch.is_whitespace() {
            continue;
        }
        let line = format!("Rss: 1024{ch} kB\n");
        assert_eq!(parse_smaps_rollup(&line).rss_mib, 0.0, "ctrl 0x{code:02X} must fail");
    }
    assert_eq!(parse_smaps_rollup("").rss_mib, 0.0);
    assert!((parse_smaps_rollup("Rss: 0 kB\n").rss_mib).abs() < 1e-9);
}

#[test]
fn parse_status_threads_boundaries_overflow_bidi_and_controls() {
    assert_eq!(parse_status_threads(""), 1);
    // `0` threads is impossible for a live process; clamped to `1` and first parseable line wins.
    assert_eq!(parse_status_threads("Threads:\t0\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t0\nThreads:\t9\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t1\n"), 1);
    assert_eq!(
        parse_status_threads(&format!("Threads:\t{}\n", u32::MAX)),
        u32::MAX
    );
    assert_eq!(
        parse_status_threads(&format!("Threads:\t{}\n", u64::from(u32::MAX) + 1)),
        1
    );
    assert_eq!(parse_status_threads("Threads:\t-1\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t12 extra\n"), 1);
    assert_eq!(parse_status_threads("Threads_Extra:\t99\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t\u{202E}5\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t5\u{200B}\n"), 1);
    assert_eq!(parse_status_threads("Threads:\t5\r\n"), 5);
    assert_eq!(parse_status_threads("Threads:\u{00A0}9\u{3000}\n"), 9);
    for code in (0x00u8..=0x1F).chain(0x7F..=0x9F) {
        let ch = code as char;
        if ch.is_whitespace() {
            continue;
        }
        let s = format!("Threads:\t{ch}4\n");
        assert_eq!(parse_status_threads(&s), 1, "ctrl 0x{code:02X} must fall back");
    }
}

#[test]
fn parse_fdinfo_size_and_dmabuf_target_handle_extremes_and_hostile_inputs() {
    assert_eq!(parse_fdinfo_size(""), None);
    assert_eq!(parse_fdinfo_size("size:\t0\n"), Some(0));
    assert_eq!(
        parse_fdinfo_size(&format!("size:\t{}\n", u64::MAX)),
        Some(u64::MAX)
    );
    assert_eq!(
        parse_fdinfo_size(&format!("size:\t{}\n", u128::from(u64::MAX) + 1)),
        None
    );
    assert_eq!(parse_fdinfo_size("size:\t-1\n"), None);
    assert_eq!(parse_fdinfo_size("size:\t4096 bytes\n"), None);
    assert_eq!(parse_fdinfo_size("size:\t4096\r\n"), Some(4096));
    assert_eq!(parse_fdinfo_size("size:\u{00A0}2048\u{3000}\n"), Some(2048));
    assert_eq!(parse_fdinfo_size("size:\t\u{200B}1024\n"), None);
    assert_eq!(parse_fdinfo_size("size:\t\u{202E}1024\n"), None);
    assert_eq!(parse_fdinfo_size("size:\t1024\0\n"), None);
    assert_eq!(parse_fdinfo_size("size:\t\n"), None);

    assert!(is_dmabuf_target("/dmabuf:"));
    assert!(is_dmabuf_target("/dmabuf:1 (deleted)"));
    assert!(!is_dmabuf_target(""));
    assert!(!is_dmabuf_target("/dmabuf"));
    assert!(!is_dmabuf_target(" /dmabuf:1"));
    assert!(!is_dmabuf_target("/DMABUF:1"));
    assert!(!is_dmabuf_target("\u{202E}/dmabuf:1"));
    assert!(!is_dmabuf_target("\0/dmabuf:1"));
    assert!(!is_dmabuf_target("anon_inode:dmabuf"));
}

#[test]
fn timespec_to_ns_and_bytes_to_mib_cover_exact_overflow_boundaries() {
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        }),
        0
    );
    // Negative components clamp independently to zero.
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: -1,
            tv_nsec: 500,
        }),
        500
    );
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: 1,
            tv_nsec: -500,
        }),
        1_000_000_000
    );
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: i64::MIN,
            tv_nsec: i64::MIN,
        }),
        0
    );
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: i64::MAX,
            tv_nsec: i64::MAX,
        }),
        u64::MAX
    );
    // Exact u64::MAX boundary: 18_446_744_073 * 1e9 + 709_551_615 == u64::MAX.
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: 18_446_744_073,
            tv_nsec: 709_551_615,
        }),
        u64::MAX
    );
    assert_eq!(
        timespec_to_ns(&libc::timespec {
            tv_sec: 18_446_744_073,
            tv_nsec: 709_551_616,
        }),
        u64::MAX
    );

    assert_eq!(bytes_to_mib(0), 0.0);
    assert!((bytes_to_mib(1024 * 1024) - 1.0).abs() < 1e-12);
    let max_mib = bytes_to_mib(u64::MAX);
    assert!(max_mib.is_finite() && max_mib > 0.0);
}

#[test]
fn formats_stage_ready_event_for_all_edges_and_negative_ez() {
    for edge in [
        StageEdge::Left,
        StageEdge::Right,
        StageEdge::Top,
        StageEdge::Bottom,
    ] {
        let layout = compute_rail_layout(edge, 1920, 1080, 56, 8, 14, 0.0);
        let ready = format_ready_event(1920, 1080, &layout, -1);
        assert_eq!(ready["output_logical_w"], 1920);
        assert_eq!(ready["output_logical_h"], 1080);
        assert_eq!(ready["log_width"], layout.surface_width);
        assert_eq!(ready["log_height"], layout.surface_height);
        assert_eq!(ready["exclusive_zone"], -1);
        let pills = ready["pills"].as_array().expect("pills array");
        assert_eq!(pills.len(), layout.pills.len());
        for (pill_json, pill) in pills.iter().zip(layout.pills.iter()) {
            assert_eq!(
                pill_json,
                &serde_json::json!([pill.rect.x, pill.rect.y, pill.rect.width, pill.rect.height])
            );
        }
    }
}

#[test]
fn write_report_atomic_handles_empty_unicode_special_paths_symlink_and_dir_error() {
    let dir = PrivateTempDir::new("atomic-edges");

    // Empty payload writes cleanly with 0o600 permissions.
    let empty_path = dir.0.join("empty");
    assert!(write_report_atomic(&empty_path, "").is_ok());
    assert_eq!(fs::read_to_string(&empty_path).ok().as_deref(), Some(""));
    assert_eq!(
        fs::metadata(&empty_path)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0),
        0o600
    );

    // Path containing spaces, quotes, '$', '&', '%' and payload containing Bidi/Unicode/controls.
    let special_dir = dir.0.join("dir 'with' $pec & 100%");
    let special_path = special_dir.join("out.json");
    let tricky_json = "{\"t\":\"\u{202E}a\u{0007}\n\u{3000}中文\"}\n";
    assert!(write_report_atomic(&special_path, tricky_json).is_ok());
    assert_eq!(
        fs::read_to_string(&special_path).ok().as_deref(),
        Some(tricky_json)
    );

    // Renaming over an existing symlink replaces the symlink itself, never modifying its target.
    let victim = dir.0.join("victim.txt");
    let link = dir.0.join("report.link");
    assert!(fs::write(&victim, "keep-me").is_ok());
    assert!(std::os::unix::fs::symlink(&victim, &link).is_ok());
    assert!(write_report_atomic(&link, "{\"replaced\":true}\n").is_ok());
    assert_eq!(fs::read_to_string(&victim).ok().as_deref(), Some("keep-me"));
    assert!(
        !fs::symlink_metadata(&link)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true)
    );

    // Writing onto an existing directory must fail and clean up its temp file.
    let target_dir = dir.0.join("existing-dir");
    assert!(fs::create_dir(&target_dir).is_ok());
    let err = write_report_atomic(&target_dir, "{\"fail\":true}\n");
    assert!(err.is_err());
    let leftovers: Vec<String> = fs::read_dir(&dir.0)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.contains(".tmp."))
                .collect()
        })
        .unwrap_or_default();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

#[test]
fn smoke_report_serializes_none_and_non_finite_floats_as_json_null() {
    let report = StageSmokeReport {
        main_device_dev_t: None,
        main_device_render_node: None,
        bound_render_node: None,
        main_device_matches_bound: false,
        gl_renderer: "\u{202E}r".to_string(),
        gl_version: String::new(),
        egl_version: String::new(),
        swap_interval: 0,
        gbm_probe_ok: false,
        gbm_probe_detail: String::new(),
        blur_capability_supported: false,
        inherited_drm_fds: vec![],
        self_opened_non_main_drm_fds: 0,
        self_opened_non_main_drm_fd_list: vec![],
        edge: "bottom".to_string(),
        output_logical_size: [0, 0],
        rail_surface_logical_size: [0, 0],
        fractional_scale_120: 0,
        exclusive_zone: 0,
        squircle_blur_rect_count: 0,
        input_rect_count: 0,
        window_adjacent: true,
        adaptive_fade_factor: f32::NAN,
        effective_refraction_px: f32::INFINITY,
        fresnel_strength: f32::NEG_INFINITY,
        edge_luma_p95: [0.0; 4],
        mean_luma: 0.0,
        frames_requested: 0,
        frames_submitted: 0,
        frames_presented: 0,
        discarded: 0,
        pbo_readbacks_ok: 0,
        gl_finish_stalls: 0,
        stray_frame_cbs: 0,
        idle_ms: 0,
        idle_cpu_pct: f64::NAN,
        active_cpu_ms: 0.0,
        pointer_enters: 0,
        pill_clicks: 0,
        gap_clicks: 0,
        shadow_pad_clicks: 0,
        rss_mib: 0.0,
        pss_mib: 0.0,
        private_dirty_mib: 0.0,
        threads: 0,
        dmabuf_fd_count: 0,
        dmabuf_total_mib: 0.0,
        wl_display_error: 0,
    };
    let val = serde_json::to_value(&report).expect("serialize smoke report");
    assert!(val["main_device_dev_t"].is_null());
    assert!(val["main_device_render_node"].is_null());
    assert!(val["bound_render_node"].is_null());
    assert!(val["adaptive_fade_factor"].is_null());
    assert!(val["effective_refraction_px"].is_null());
    assert!(val["fresnel_strength"].is_null());
    assert!(val["idle_cpu_pct"].is_null());
    assert_eq!(val["main_device_matches_bound"], false);
}
