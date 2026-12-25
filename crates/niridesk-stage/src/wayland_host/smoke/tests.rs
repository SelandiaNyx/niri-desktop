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
