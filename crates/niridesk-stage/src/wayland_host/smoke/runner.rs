//! Isolated nested-compositor smoke runner (`--smoke-nested`) lifecycle and frame loop.
//!
//! - **Owns**: EGL/GLES 3.2 session bring-up, single background frame, active rail frame loop,
//!   presentation feedback drain, idle silence measurement, and strict reverse teardown order.
//! - **Safety**: Drops `pipeline`, `rail_surface`, `bg_surface`, and `egl` strictly BEFORE
//!   destroying Wayland proxies and closing `session.conn`.
//! - **Isolation**: Zero-GTK / Zero-`tokio`; does NOT touch the live daemon IPC loop.

use std::time::{Duration, Instant};

use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_protocol::stage::StageRole;
use wayland_client::Proxy;

use crate::cli::SmokeNestedOptions;
use crate::egl_device::StageEglContext;
use crate::ffi::image_io::{
    DecodedRgbaImage, generate_procedural_wallpaper_rgba, load_static_image_rgba,
};
use crate::gpu_pipeline::StageGpuPipeline;
use crate::layout::compute_rail_layout;
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};

use super::super::dispatch::SurfaceKind;
use super::super::surfaces::{
    StageSessionObjects, apply_rail_regions, destroy_session_objects, poll_wayland_once,
    setup_stage_session,
};
use super::proc_metrics::{
    process_cpu_time_ns, read_proc_dmabuf_metrics, read_proc_memory_metrics, read_proc_thread_count,
};
use super::report::{
    SmokeRunMetrics, StageSmokeReport, build_smoke_report, format_ready_event, write_report_atomic,
};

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
        .primary
        .rail
        .as_ref()
        .map(|r| r.surface.clone())
        .ok_or_else(|| "full stage session missing rail surface".to_string())?;

    // SAFETY: `bg_wl_surface` lives in `session` and outlives `bg_surface`.
    let bg_surface = unsafe {
        egl.create_window_surface(
            session.primary.bg.surface.id().as_ptr().cast(),
            bg_phys_w,
            bg_phys_h,
        )?
    };
    // SAFETY: `rail_wl_surface` shares ownership with `session` and outlives `rail_surface`.
    let mut rail_surface = unsafe {
        egl.create_window_surface(
            rail_wl_surface.id().as_ptr().cast(),
            rail_phys_w,
            rail_phys_h,
        )?
    };

    egl.make_current(&rail_surface)?;
    // SAFETY: `rail_surface` context is current on this thread.
    let mut pipeline = unsafe { StageGpuPipeline::new_for_role(StageRole::Full)? };

    let wallpaper_img = load_smoke_wallpaper(opts, bg_phys_w, bg_phys_h, &theme);
    pipeline.upload_wallpaper(wallpaper_img)?;
    pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

    // Render static background wallpaper surface once.
    egl.make_current(&bg_surface)?;
    if let Some(vp) = session.primary.bg.viewport.as_ref() {
        vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
    }
    pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
    egl.swap_buffers(&bg_surface)?;

    // Switch back to the single tight-edge Rail surface (enforces `eglSwapInterval(0)`).
    egl.make_current(&rail_surface)?;
    if let Some(vp) = session
        .primary
        .rail
        .as_ref()
        .and_then(|r| r.viewport.as_ref())
    {
        vp.set_destination(layout.surface_width, layout.surface_height);
    }
    let (mut blur_rect_count, mut input_rect_count) = apply_rail_regions(
        &session.state,
        &session.compositor,
        &session.qh,
        &rail_wl_surface,
        session.primary.rail.as_ref().and_then(|r| r.blur.as_ref()),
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
                session.primary.rail.as_ref().and_then(|r| r.blur.as_ref()),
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
        if let Some(vp) = session
            .primary
            .rail
            .as_ref()
            .and_then(|r| r.viewport.as_ref())
        {
            vp.set_destination(layout.surface_width, layout.surface_height);
        }

        let cursor_xy = if session.state.pointer_output.is_some() {
            [
                if session.state.cursor_x.is_finite() {
                    session.state.cursor_x as f32
                } else {
                    0.0
                },
                if session.state.cursor_y.is_finite() {
                    session.state.cursor_y as f32
                } else {
                    0.0
                },
            ]
        } else {
            let sweep =
                (frame_idx as f32 / opts.frames.max(1) as f32) * layout.surface_height as f32;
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
            let id = session
                .state
                .bound_output
                .ok_or("smoke rail output was removed")?;
            let view = session
                .state
                .rail_views
                .get_mut(&id)
                .ok_or("smoke rail was closed")?;
            view.frame = Some(rail_wl_surface.frame(&session.qh, SurfaceKind::Rail).into());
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
            let ready = format_ready_event(
                session.state.bg_logical_w,
                session.state.bg_logical_h,
                &layout,
                effective_ez,
            );
            eprintln!("STAGE_READY {ready}");
        }

        if req_frame_cb {
            wait_for_rail_frame_cb(&mut session, frame_idx)?;
        }
    }

    drain_pending_events(&mut session, &mut pipeline)?;
    let active_cpu_ms =
        (process_cpu_time_ns().saturating_sub(active_cpu_start)) as f64 / 1_000_000.0;

    let idle_cpu_pct = measure_idle_window(&mut session, opts.idle_ms)?;

    // Collect telemetry & /proc memory/FD metrics BEFORE teardown.
    let tel = pipeline.telemetry();
    let (dmabuf_fd_count, dmabuf_total_mib) = read_proc_dmabuf_metrics();
    let metrics = SmokeRunMetrics {
        effective_ez,
        blur_rect_count,
        input_rect_count,
        frames_submitted,
        idle_cpu_pct,
        active_cpu_ms,
        mem: read_proc_memory_metrics(),
        threads: read_proc_thread_count(),
        dmabuf_fd_count,
        dmabuf_total_mib,
        wl_display_error: u32::from(session.conn.protocol_error().is_some()),
    };
    let report = build_smoke_report(opts, &egl, &session.state, &layout, &tel, metrics);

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

fn load_smoke_wallpaper(
    opts: &SmokeNestedOptions,
    bg_phys_w: i32,
    bg_phys_h: i32,
    theme: &ResolvedTheme,
) -> DecodedRgbaImage {
    let fallback = || {
        generate_procedural_wallpaper_rgba(
            bg_phys_w.clamp(1, 1920) as u32,
            bg_phys_h.clamp(1, 1080) as u32,
            theme,
        )
    };
    match opts.wallpaper_path.as_deref() {
        Some(path) => match load_static_image_rgba(path) {
            Ok(img) => img,
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "wallpaper decode failed; using procedural fallback");
                fallback()
            }
        },
        None => fallback(),
    }
}

fn wait_for_rail_frame_cb(session: &mut StageSessionObjects, frame_idx: u32) -> Result<(), String> {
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
    Ok(())
}

/// Drain any in-flight `wp_presentation` feedback + final async PBO readback before measuring
/// the strict idle silence window.
fn drain_pending_events(
    session: &mut StageSessionObjects,
    pipeline: &mut StageGpuPipeline,
) -> Result<(), String> {
    let drain_deadline = Instant::now() + Duration::from_millis(250);
    while (session.state.presentation_pending > 0 || session.state.any_frame_pending())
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
    Ok(())
}

/// Idle settle window: zero `wl_surface::frame` requests; poll Wayland FD cleanly (also handles
/// virtual-pointer clicks during Run 3 click-through verification!).
fn measure_idle_window(session: &mut StageSessionObjects, idle_ms: u64) -> Result<f64, String> {
    session.state.in_idle_phase = true;
    session.state.stray_frame_cbs = 0;
    let idle_cpu_start = process_cpu_time_ns();
    let idle_wall_start = Instant::now();
    let idle_target = Duration::from_millis(idle_ms);
    while idle_wall_start.elapsed() < idle_target {
        let remaining = idle_target.saturating_sub(idle_wall_start.elapsed());
        let step = remaining.min(Duration::from_millis(100));
        poll_wayland_once(&session.conn, &mut session.eq, &mut session.state, step)?;
    }
    let idle_wall_ns = idle_wall_start.elapsed().as_nanos().max(1) as f64;
    let idle_cpu_ns = process_cpu_time_ns().saturating_sub(idle_cpu_start) as f64;
    Ok((idle_cpu_ns / idle_wall_ns) * 100.0)
}
