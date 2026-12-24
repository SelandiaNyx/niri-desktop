//! Isolated nested-compositor smoke test harness (`--smoke-nested`) and `/proc/self` telemetry readers.
//!
//! - **Metrics**: `wp_presentation` feedback latency, `CLOCK_PROCESS_CPUTIME_ID`, RSS/PSS, thread count,
//!   and `/proc/self/fdinfo` DMA-BUF count/MiB.
//! - **Explicitly does NOT touch**: Live desktop daemon IPC loop (`mod.rs`).

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::stage::StageRole;
use serde::Serialize;

use wayland_client::Proxy;

use crate::cli::SmokeNestedOptions;
use crate::egl_device::StageEglContext;
use crate::ffi::image_io::{generate_procedural_wallpaper_rgba, load_static_image_rgba};
use crate::gpu_pipeline::StageGpuPipeline;
use crate::layout::compute_rail_layout;
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};

use super::dispatch::SurfaceKind;
use super::surfaces::{
    apply_rail_regions, destroy_session_objects, poll_wayland_once, setup_stage_session,
};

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


/// Run the isolated nested compositor smoke test and return a structured [`StageSmokeReport`].
pub fn run_smoke_nested(opts: &SmokeNestedOptions) -> Result<StageSmokeReport, String> {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

    let (mut session, mut layout, effective_ez) = setup_stage_session(
        StageRole::Full,
        opts.edge,
        opts.rail_width_px,
        opts.margin_px,
        opts.shadow_pad_px,
        opts.exclusive_zone_override,
    )?;

    let wl_display_ptr = session.conn.backend().display_ptr().cast();
    // SAFETY: `wl_display_ptr` lives inside `session.conn`, which stays alive until AFTER `egl`,
    // `bg_surface`, `rail_surface`, and `pipeline` are dropped explicitly below.
    let egl = unsafe { StageEglContext::new(wl_display_ptr, session.state.main_device_dev_t)? };

    let (bg_phys_w, bg_phys_h) = session
        .state
        .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
    let (rail_phys_w, rail_phys_h) = session
        .state
        .phys_size(layout.surface_width, layout.surface_height);

    let rail_wl_surface = session
        .rail_wl_surface
        .clone()
        .ok_or_else(|| "full stage session missing rail surface".to_string())?;

    // SAFETY: `wl_surface` handles live in `session` and outlive both EGL surfaces.
    let bg_surface = unsafe {
        egl.create_window_surface(
            session.bg_wl_surface.id().as_ptr().cast(),
            bg_phys_w,
            bg_phys_h,
        )?
    };
    let mut rail_surface = unsafe {
        egl.create_window_surface(rail_wl_surface.id().as_ptr().cast(), rail_phys_w, rail_phys_h)?
    };

    egl.make_current(&rail_surface)?;
    // SAFETY: `rail_surface` context is current on this thread.
    let mut pipeline = unsafe { StageGpuPipeline::new_for_role(StageRole::Full)? };

    let wallpaper_img = match opts.wallpaper_path.as_deref() {
        Some(path) => match load_static_image_rgba(path) {
            Ok(img) => img,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "wallpaper decode failed; using procedural fallback");
                generate_procedural_wallpaper_rgba(
                    bg_phys_w.min(1920) as u32,
                    bg_phys_h.min(1080) as u32,
                    &theme,
                )
            }
        },
        None => generate_procedural_wallpaper_rgba(
            bg_phys_w.min(1920) as u32,
            bg_phys_h.min(1080) as u32,
            &theme,
        ),
    };
    pipeline.upload_wallpaper(wallpaper_img)?;
    pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

    // Render static background wallpaper surface once.
    egl.make_current(&bg_surface)?;
    if let Some(vp) = session.bg_viewport.as_ref() {
        vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
    }
    pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
    egl.swap_buffers(&bg_surface)?;

    // Switch back to the single tight-edge Rail surface (enforces `eglSwapInterval(0)`).
    egl.make_current(&rail_surface)?;
    if let Some(vp) = session.rail_viewport.as_ref() {
        vp.set_destination(layout.surface_width, layout.surface_height);
    }
    let (mut blur_rect_count, mut input_rect_count) = apply_rail_regions(
        &session.state,
        &session.compositor,
        &session.qh,
        &rail_wl_surface,
        session.rail_blur_effect.as_ref(),
        &layout,
    );

    let mut adaptive_ctrl = AdaptiveRefractionController::new(opts.window_adjacent);
    adaptive_ctrl.snap_if_adjacent();
    let mut morph_spring = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    let animate_morph = opts.exclusive_zone_override.is_none();
    let fft_zero = [0.0_f32; 32];

    let active_cpu_start = process_cpu_time_ns();
    let mut frames_submitted: u32 = 0;
    let mut last_frame_at = Instant::now();
    let mut emitted_ready = false;

    for frame_idx in 0..opts.frames {
        let now = Instant::now();
        let dt = now
            .duration_since(last_frame_at)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.1);
        last_frame_at = now;

        // Exercise subtle morph animation only when NOT in click-through test mode so virtual
        // pointer coordinates match the emitted pill rectangles deterministically.
        if animate_morph {
            if frame_idx == 1 {
                morph_spring.set_target(0.22);
            } else if frame_idx == opts.frames / 2 {
                morph_spring.set_target(0.0);
            }
            let morph = morph_spring.step(dt, false);
            layout = compute_rail_layout(
                opts.edge,
                session.state.bg_logical_w,
                session.state.bg_logical_h,
                opts.rail_width_px,
                opts.margin_px,
                opts.shadow_pad_px,
                morph,
            );
            session.state.layout = Some(layout.clone());
            let (bc, ic) = apply_rail_regions(
                &session.state,
                &session.compositor,
                &session.qh,
                &rail_wl_surface,
                session.rail_blur_effect.as_ref(),
                &layout,
            );
            blur_rect_count = bc;
            input_rect_count = ic;
        }

        let fade = adaptive_ctrl.step(dt, false);
        pipeline.step_async_color_field(f64::from(dt), true);

        let (cur_rail_w, cur_rail_h) = session
            .state
            .phys_size(layout.surface_width, layout.surface_height);
        if cur_rail_w != rail_surface.width() || cur_rail_h != rail_surface.height() {
            egl.resize_window_surface(&mut rail_surface, cur_rail_w, cur_rail_h);
        }
        if let Some(vp) = session.rail_viewport.as_ref() {
            vp.set_destination(layout.surface_width, layout.surface_height);
        }

        let cursor_xy = if session.state.pointer_on_rail {
            [session.state.cursor_x as f32, session.state.cursor_y as f32]
        } else {
            let sweep = (frame_idx as f32 / opts.frames.max(1) as f32)
                * layout.surface_height as f32;
            [layout.rail_width_px as f32 * 0.5, sweep]
        };

        let _ = pipeline.render_rail_surface(
            rail_surface.width(),
            rail_surface.height(),
            &layout,
            &theme,
            fade,
            0.0,
            cursor_xy,
            &fft_zero,
        );

        // Request next `wl_surface::frame` callback ONLY for active frames (stop on last frame so
        // idle produces strictly 0 stray callbacks).
        let req_frame_cb = frame_idx + 1 < opts.frames;
        if req_frame_cb {
            let _cb = rail_wl_surface.frame(&session.qh, SurfaceKind::Rail);
            session.state.rail_frame_cb_pending = true;
            session.state.rail_frame_cb_ready = false;
        }

        if let Some(pres) = session.state.presentation.as_ref() {
            let _fb = pres.feedback(&rail_wl_surface, &session.qh, ());
            session.state.presentation_pending += 1;
        }

        egl.swap_buffers(&rail_surface)?;
        frames_submitted += 1;

        if !emitted_ready {
            emitted_ready = true;
            let pills_json: Vec<[i32; 4]> = layout
                .pills
                .iter()
                .map(|p| [p.rect.x, p.rect.y, p.rect.width, p.rect.height])
                .collect();
            let ready = serde_json::json!({
                "output_logical_w": session.state.bg_logical_w,
                "output_logical_h": session.state.bg_logical_h,
                "log_width": layout.surface_width,
                "log_height": layout.surface_height,
                "exclusive_zone": effective_ez,
                "pills": pills_json,
            });
            eprintln!("STAGE_READY {ready}");
        }

        if req_frame_cb {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !session.state.rail_frame_cb_ready && Instant::now() < deadline {
                poll_wayland_once(
                    &session.conn,
                    &mut session.eq,
                    &mut session.state,
                    Duration::from_millis(50),
                )?;
            }
            if !session.state.rail_frame_cb_ready {
                return Err(format!(
                    "timed out waiting for wl_surface::frame callback at frame {frame_idx}"
                ));
            }
        }
    }

    // Drain any in-flight `wp_presentation` feedback + final async PBO readback before measuring
    // the strict idle silence window.
    let drain_deadline = Instant::now() + Duration::from_millis(250);
    while (session.state.presentation_pending > 0 || session.state.rail_frame_cb_pending)
        && Instant::now() < drain_deadline
    {
        pipeline.step_async_color_field(0.016, false);
        poll_wayland_once(
            &session.conn,
            &mut session.eq,
            &mut session.state,
            Duration::from_millis(16),
        )?;
    }
    pipeline.step_async_color_field(0.016, false);

    let active_cpu_ms = (process_cpu_time_ns().saturating_sub(active_cpu_start)) as f64 / 1_000_000.0;

    // Idle settle window: zero `wl_surface::frame` requests; poll Wayland FD cleanly (also handles
    // virtual-pointer clicks during Run 3 click-through verification!).
    session.state.in_idle_phase = true;
    session.state.stray_frame_cbs = 0;
    let idle_cpu_start = process_cpu_time_ns();
    let idle_wall_start = Instant::now();
    let idle_target = Duration::from_millis(opts.idle_ms);
    while idle_wall_start.elapsed() < idle_target {
        let remaining = idle_target.saturating_sub(idle_wall_start.elapsed());
        let step = remaining.min(Duration::from_millis(100));
        poll_wayland_once(&session.conn, &mut session.eq, &mut session.state, step)?;
    }
    let idle_wall_ns = idle_wall_start.elapsed().as_nanos().max(1) as f64;
    let idle_cpu_ns = process_cpu_time_ns().saturating_sub(idle_cpu_start) as f64;
    let idle_cpu_pct = (idle_cpu_ns / idle_wall_ns) * 100.0;

    // Collect telemetry & /proc memory/FD metrics BEFORE teardown.
    let tel = pipeline.telemetry();
    let mem = read_proc_memory_metrics();
    let threads = read_proc_thread_count();
    let (dmabuf_fd_count, dmabuf_total_mib) = read_proc_dmabuf_metrics();
    let self_non_main = egl.self_opened_non_main_drm_fds();
    let wl_display_error = u32::from(session.conn.protocol_error().is_some());

    let report = StageSmokeReport {
        main_device_dev_t: session.state.main_device_dev_t,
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
        blur_capability_supported: session.state.blur_supported,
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
        output_logical_size: [session.state.bg_logical_w, session.state.bg_logical_h],
        rail_surface_logical_size: [layout.surface_width, layout.surface_height],
        fractional_scale_120: session.state.fractional_scale_120,
        exclusive_zone: effective_ez,
        squircle_blur_rect_count: blur_rect_count,
        input_rect_count,
        window_adjacent: opts.window_adjacent,
        adaptive_fade_factor: tel.last_adaptive_fade,
        effective_refraction_px: tel.last_effective_refraction_px,
        fresnel_strength: tel.last_fresnel_strength,
        edge_luma_p95: tel.last_edge_luma_p95_ubo,
        mean_luma: tel.last_mean_luma,
        frames_requested: opts.frames,
        frames_submitted,
        frames_presented: session.state.frames_presented,
        discarded: session.state.frames_discarded,
        pbo_readbacks_ok: tel.pbo_readbacks_ok,
        gl_finish_stalls: tel.gl_finish_stalls,
        stray_frame_cbs: session.state.stray_frame_cbs,
        idle_ms: opts.idle_ms,
        idle_cpu_pct,
        active_cpu_ms,
        pointer_enters: session.state.pointer_enters,
        pill_clicks: session.state.pill_clicks,
        gap_clicks: session.state.gap_clicks,
        shadow_pad_clicks: session.state.shadow_pad_clicks,
        rss_mib: mem.rss_mib,
        pss_mib: mem.pss_mib,
        private_dirty_mib: mem.private_dirty_mib,
        threads,
        dmabuf_fd_count,
        dmabuf_total_mib,
        wl_display_error,
    };

    // Strict teardown order: GL pipeline -> EGL surfaces -> EGL context -> Wayland proxies -> conn.
    drop(pipeline);
    drop(rail_surface);
    drop(bg_surface);
    drop(egl);
    destroy_session_objects(session);

    let json = serde_json::to_string_pretty(&report)
        .map_err(|err| format!("failed to serialize smoke report: {err}"))?;
    if let Some(path) = opts.report_path.as_deref() {
        write_report_atomic(path, &json)?;
    }
    println!("{json}");
    Ok(report)
}


pub(super) fn process_cpu_time_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `timespec` stack local.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } == 0 {
        (ts.tv_sec.max(0) as u64)
            .saturating_mul(1_000_000_000)
            .saturating_add(ts.tv_nsec.max(0) as u64)
    } else {
        0
    }
}

pub(super) struct ProcMemMetrics {
    rss_mib: f64,
    pss_mib: f64,
    private_dirty_mib: f64,
}

pub(super) fn read_proc_memory_metrics() -> ProcMemMetrics {
    let text = fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    let parse_kib = |key: &str| -> f64 {
        text.lines()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|num| num.parse::<f64>().ok())
            })
            .unwrap_or(0.0)
            / 1024.0
    };
    ProcMemMetrics {
        rss_mib: parse_kib("Rss:"),
        pss_mib: parse_kib("Pss:"),
        private_dirty_mib: parse_kib("Private_Dirty:"),
    }
}

fn read_proc_thread_count() -> u32 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines()
        .find_map(|line| {
            line.strip_prefix("Threads:")
                .and_then(|rest| rest.trim().parse::<u32>().ok())
        })
        .unwrap_or(1)
}

pub(super) fn read_proc_dmabuf_metrics() -> (usize, f64) {
    let Ok(entries) = fs::read_dir(Path::new("/proc/self/fd")) else {
        return (0, 0.0);
    };
    let mut count = 0usize;
    let mut total_bytes: u64 = 0;
    for entry in entries.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let target_str = target.to_string_lossy();
        if !target_str.starts_with("/dmabuf:") {
            continue;
        }
        count += 1;
        let fd_name = entry.file_name();
        let fdinfo_path = Path::new("/proc/self/fdinfo").join(fd_name);
        if let Ok(info) = fs::read_to_string(fdinfo_path)
            && let Some(sz) = info.lines().find_map(|line| {
                line.strip_prefix("size:")
                    .and_then(|rest| rest.trim().parse::<u64>().ok())
            })
        {
            total_bytes = total_bytes.saturating_add(sz);
        }
    }
    (count, total_bytes as f64 / (1024.0 * 1024.0))
}

fn write_report_atomic(path: &Path, json: &str) -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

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
