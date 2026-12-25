//! Smoke report schema, JSON builder, `STAGE_READY` event formatter, and atomic report writer.
//!
//! - **Owns**: [`StageSmokeReport`], report assembly from collected runtime/telemetry snapshots,
//!   and `0o600` symlink-safe atomic file persistence (`O_NOFOLLOW` + `create_new` + `sync_all`).
//! - **Isolation**: Zero-GTK / Zero-`tokio`; explicitly does NOT open `/proc` or DRM nodes.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use crate::cli::SmokeNestedOptions;
use crate::egl_device::StageEglContext;
use crate::gpu_pipeline::PipelineTelemetry;
use crate::layout::StageSurfaceGeometry;

use super::super::dispatch::StageWaylandState;
use super::proc_metrics::ProcMemMetrics;

/// JSON report emitted by `niridesk-stage --smoke-nested`.
#[derive(Debug, Clone, Serialize)]
pub struct StageSmokeReport {
    pub main_device_dev_t: Option<u64>,
    pub main_device_render_node: Option<String>,
    pub bound_render_node: Option<String>,
    pub main_device_matches_bound: bool,
    pub gl_renderer: String,
    pub gl_version: String,
    pub egl_version: String,
    pub swap_interval: i32,
    pub gbm_probe_ok: bool,
    pub gbm_probe_detail: String,
    pub blur_capability_supported: bool,
    pub inherited_drm_fds: Vec<String>,
    pub self_opened_non_main_drm_fds: usize,
    pub self_opened_non_main_drm_fd_list: Vec<String>,
    pub edge: String,
    pub output_logical_size: [i32; 2],
    pub rail_surface_logical_size: [i32; 2],
    pub fractional_scale_120: u32,
    pub exclusive_zone: i32,
    pub squircle_blur_rect_count: usize,
    pub input_rect_count: usize,
    pub window_adjacent: bool,
    pub adaptive_fade_factor: f32,
    pub effective_refraction_px: f32,
    pub fresnel_strength: f32,
    pub edge_luma_p95: [f32; 4],
    pub mean_luma: f32,
    pub frames_requested: u32,
    pub frames_submitted: u32,
    pub frames_presented: u32,
    pub discarded: u32,
    pub pbo_readbacks_ok: u64,
    pub gl_finish_stalls: u64,
    pub stray_frame_cbs: u32,
    pub idle_ms: u64,
    pub idle_cpu_pct: f64,
    pub active_cpu_ms: f64,
    pub pointer_enters: u32,
    pub pill_clicks: u32,
    pub gap_clicks: u32,
    pub shadow_pad_clicks: u32,
    pub rss_mib: f64,
    pub pss_mib: f64,
    pub private_dirty_mib: f64,
    pub threads: u32,
    pub dmabuf_fd_count: usize,
    pub dmabuf_total_mib: f64,
    pub wl_display_error: u32,
}

/// Scalar metrics sampled around the active render loop, idle window, and `/proc/self` teardown.
pub(super) struct SmokeRunMetrics {
    pub(super) effective_ez: i32,
    pub(super) blur_rect_count: usize,
    pub(super) input_rect_count: usize,
    pub(super) frames_submitted: u32,
    pub(super) idle_cpu_pct: f64,
    pub(super) active_cpu_ms: f64,
    pub(super) mem: ProcMemMetrics,
    pub(super) threads: u32,
    pub(super) dmabuf_fd_count: usize,
    pub(super) dmabuf_total_mib: f64,
    pub(super) wl_display_error: u32,
}

/// Build the structured [`StageSmokeReport`] from live EGL, Wayland, pipeline, and proc metrics.
pub(super) fn build_smoke_report(
    opts: &SmokeNestedOptions,
    egl: &StageEglContext,
    state: &StageWaylandState,
    layout: &StageSurfaceGeometry,
    tel: &PipelineTelemetry,
    metrics: SmokeRunMetrics,
) -> StageSmokeReport {
    let self_non_main = egl.self_opened_non_main_drm_fds();
    StageSmokeReport {
        main_device_dev_t: state.main_device_dev_t,
        main_device_render_node: egl
            .main_device_info()
            .map(|i| i.render_node_path.to_string_lossy().into_owned()),
        bound_render_node: egl
            .bound_render_node()
            .map(|p| p.to_string_lossy().into_owned()),
        main_device_matches_bound: egl.main_device_matches_bound(),
        gl_renderer: egl.gl_renderer(),
        gl_version: egl.gl_version(),
        egl_version: egl.egl_version().to_string(),
        swap_interval: egl.swap_interval(),
        gbm_probe_ok: egl.gbm_probe().libgbm_available && egl.gbm_probe().egl_platform_gbm_supported,
        gbm_probe_detail: egl.gbm_probe().detail.clone(),
        blur_capability_supported: state.blur_supported,
        inherited_drm_fds: egl
            .inherited_drm_fds()
            .iter()
            .map(|(fd, p)| format!("fd={fd}:{}", p.display()))
            .collect(),
        self_opened_non_main_drm_fds: self_non_main.len(),
        self_opened_non_main_drm_fd_list: self_non_main
            .iter()
            .map(|(fd, p)| format!("fd={fd}:{}", p.display()))
            .collect(),
        edge: opts.edge.as_str().to_string(),
        output_logical_size: [state.bg_logical_w, state.bg_logical_h],
        rail_surface_logical_size: [layout.surface_width, layout.surface_height],
        fractional_scale_120: state.fractional_scale_120,
        exclusive_zone: metrics.effective_ez,
        squircle_blur_rect_count: metrics.blur_rect_count,
        input_rect_count: metrics.input_rect_count,
        window_adjacent: opts.window_adjacent,
        adaptive_fade_factor: tel.last_adaptive_fade,
        effective_refraction_px: tel.last_effective_refraction_px,
        fresnel_strength: tel.last_fresnel_strength,
        edge_luma_p95: tel.last_edge_luma_p95_ubo,
        mean_luma: tel.last_mean_luma,
        frames_requested: opts.frames,
        frames_submitted: metrics.frames_submitted,
        frames_presented: state.frames_presented,
        discarded: state.frames_discarded,
        pbo_readbacks_ok: tel.pbo_readbacks_ok,
        gl_finish_stalls: tel.gl_finish_stalls,
        stray_frame_cbs: state.stray_frame_cbs,
        idle_ms: opts.idle_ms,
        idle_cpu_pct: metrics.idle_cpu_pct,
        active_cpu_ms: metrics.active_cpu_ms,
        pointer_enters: state.pointer_enters,
        pill_clicks: state.pill_clicks,
        gap_clicks: state.gap_clicks,
        shadow_pad_clicks: state.shadow_pad_clicks,
        rss_mib: metrics.mem.rss_mib,
        pss_mib: metrics.mem.pss_mib,
        private_dirty_mib: metrics.mem.private_dirty_mib,
        threads: metrics.threads,
        dmabuf_fd_count: metrics.dmabuf_fd_count,
        dmabuf_total_mib: metrics.dmabuf_total_mib,
        wl_display_error: metrics.wl_display_error,
    }
}

/// Format the `STAGE_READY` handshake JSON payload emitted after the first rail frame swap.
pub(super) fn format_ready_event(
    output_logical_w: i32,
    output_logical_h: i32,
    layout: &StageSurfaceGeometry,
    effective_ez: i32,
) -> serde_json::Value {
    let pills_json: Vec<[i32; 4]> = layout
        .pills
        .iter()
        .map(|p| [p.rect.x, p.rect.y, p.rect.width, p.rect.height])
        .collect();
    serde_json::json!({
        "output_logical_w": output_logical_w,
        "output_logical_h": output_logical_h,
        "log_width": layout.surface_width,
        "log_height": layout.surface_height,
        "exclusive_zone": effective_ez,
        "pills": pills_json,
    })
}

/// Persist the serialized JSON report atomically using a `0o600`, `O_NOFOLLOW`, `create_new` temp file.
pub(super) fn write_report_atomic(path: &Path, json: &str) -> Result<(), String> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create '{}': {err}", parent.display()))?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write '{}': {err}", tmp.display()));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename '{}' -> '{}': {err}",
            tmp.display(),
            path.display()
        ));
    }
    Ok(())
}
