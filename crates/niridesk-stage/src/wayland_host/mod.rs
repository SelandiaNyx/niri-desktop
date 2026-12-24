//! Pure Wayland client host, layer-shell orchestrator, smoke harness, and daemon event loop.
//!
//! # Responsibilities
//! - Binds `wl_compositor`, `wl_seat` (+ `wl_pointer` hit-testing), `zwlr_layer_shell_v1`,
//!   `ext_background_effect_manager_v1` (checking `CAPABILITY_BLUR`),
//!   `wp_fractional_scale_manager_v1`, `wp_viewporter`, `wp_presentation` (v<=2), and
//!   `zwp_linux_dmabuf_v1` (v<=5, capturing `main_device` `dev_t` BEFORE EGL initialization).
//! - Creates the static `Layer::Background` (`niridesk-wallpaper`, empty input region,
//!   `exclusive_zone = -1`) and single tight-edge `Layer::Top` (`niridesk-rail`,
//!   `exclusive_zone = rail_width_px + margin_px` excluding `shadow_pad_px`).
//! - Applies atomic per-frame stepped scanline squircle `ext_background_effect_surface_v1` blur
//!   regions and pill-only `wl_surface::set_input_region` masks for 100% click-through gaps.
//! - Drives rendering strictly via `wl_surface::frame` callbacks + `eglSwapInterval(0)` and stops
//!   requesting frames once settled so idle CPU stays near 0%.
//! - Collects live `wp_presentation`, `CLOCK_PROCESS_CPUTIME_ID`, `/proc/self/smaps_rollup`,
//!   `/proc/self/status`, and `/proc/self/fdinfo` DMA-BUF metrics for [`StageSmokeReport`].
//!
//! # Non-Responsibilities
//! - Does NOT spawn subprocesses, touch GTK/GDK/libmpv, or hardcode output names / PCI paths.
//!
//! # Safety & Invariants
//! - Drops [`StageGpuPipeline`], [`StageWindowSurface`] handles, and [`StageEglContext`] strictly
//!   BEFORE destroying Wayland proxies and disconnecting [`Connection`].


mod dispatch;
mod ipc_dispatch;
mod multi_output;
mod overlays;
mod smoke;
mod surfaces;

pub use smoke::{StageSmokeReport, run_smoke_nested};

use dispatch::{StageWaylandState, SurfaceKind};
use ipc_dispatch::{DaemonIpcCtx, dispatch_ipc_request};
use multi_output::SecondaryOutputHost;
use overlays::StageOverlayHost;
use surfaces::{apply_rail_regions, destroy_session_objects, setup_stage_session};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Instant;

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, ResolvedTheme, Rgb,
    default_preset, find_preset, parse_dynamic_preset_id, resolve_dynamic_theme,
};
use niridesk_ipc::stage::{StageEvent, StageRole, resolve_default_stage_socket_path};
use wayland_client::backend::WaylandError;
use wayland_client::{Connection, EventQueue, Proxy};

use crate::cli::StageDaemonOptions;
use crate::egl_device::StageEglContext;
use crate::ffi::image_io::{generate_procedural_wallpaper_rgba, load_static_image_rgba};
use crate::ffi::pipewire::PipewireMonitor;
use crate::ffi::text_atlas::{DEFAULT_MAX_ATLAS_ENTRIES, TextAtlas};
use crate::gpu_pipeline::StageGpuPipeline;
use crate::ipc_server::StageIpcServer;
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};
use crate::rail::{StageRailController, rail_cross_thickness_px, rail_edge_margin_px};

pub(super) const RAIL_SHADOW_PAD_PX: i32 = 14;

pub(super) const BTN_LEFT: u32 = 0x110;
pub(super) const SQUIRCLE_P: f32 = 4.0;
/// Dedicated Layer-Shell namespace for Stage's single tight-edge optical rail.
///
/// Intentionally distinct from GTK4's `^niridesk-rail(-[a-z]+)?$` fallback namespaces so Niri's
/// per-island `layer-rule` (`blur true` + rectangular `shadow`) never blurs or casts a box shadow
/// across the transparent click-through gaps between Stage's 5 squircle optical glass islands.
pub(super) const RAIL_NAMESPACE: &str = "niridesk-stage-rail";
pub(super) const WALLPAPER_NAMESPACE: &str = "niridesk-wallpaper";

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_PIPE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

struct SignalPipe {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl SignalPipe {
    fn create() -> Result<Self, String> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element stack array; `O_NONBLOCK | O_CLOEXEC` prevents leaks
        // and blocking inside signal handler or poll drain.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) };
        if rc != 0 {
            return Err(format!(
                "pipe2 for signal self-pipe failed: {}",
                io::Error::last_os_error()
            ));
        }
        SIGNAL_PIPE_WRITE_FD.store(fds[1], Ordering::Release);
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    fn read_fd(&self) -> RawFd {
        self.read_fd
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: `self.read_fd` is a valid non-blocking pipe read end owned by `self`.
            let n = unsafe { libc::read(self.read_fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }
}

impl Drop for SignalPipe {
    fn drop(&mut self) {
        SIGNAL_PIPE_WRITE_FD.store(-1, Ordering::Release);
        // SAFETY: `read_fd` and `write_fd` are owned exclusively by `self` and closed once.
        unsafe {
            libc::close(self.read_fd);
            libc::close(self.write_fd);
        }
    }
}

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::Release);
    let fd = SIGNAL_PIPE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: `write(2)` is async-signal-safe; ignoring short/EAGAIN result on full pipe.
        unsafe {
            let _ = libc::write(fd, (&raw const byte).cast(), 1);
        }
    }
}

fn install_shutdown_handlers() -> Result<SignalPipe, String> {
    SHUTDOWN_REQUESTED.store(false, Ordering::Release);
    let pipe = SignalPipe::create()?;
    // SAFETY: `handle_shutdown_signal` only performs atomic operations and async-signal-safe `write`.
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_shutdown_signal as *const () as usize;
        sa.sa_flags = 0;
        libc::sigemptyset(&mut sa.sa_mask);
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
    Ok(pipe)
}

/// Resolve a `StageRequest::SetTheme` payload against static presets or dynamic OKLCH seeds.
#[allow(clippy::too_many_arguments)]
fn resolve_stage_theme_request(
    preset_id: &str,
    dark: bool,
    eye_care: Option<&str>,
    corner_profile: Option<&str>,
    reduced_motion: bool,
    opacity_override: Option<f32>,
    optical_frost_ring: bool,
    dynamic_seed_hex: Option<&str>,
    dynamic_variant: Option<&str>,
    hue_nudge_deg: f32,
    chroma_scale: f32,
) -> Result<ResolvedTheme, String> {
    let mode = if dark {
        ColorMode::Dark
    } else {
        ColorMode::Light
    };
    let parsed_eye = match eye_care {
        Some(raw) => EyeCareMode::from_slug(raw)
            .ok_or_else(|| format!("invalid eye_care mode '{raw}'"))?,
        None => EyeCareMode::Comfort,
    };
    let parsed_corner = match corner_profile {
        Some(raw) => Some(
            CornerProfile::from_slug(raw)
                .ok_or_else(|| format!("invalid corner_profile '{raw}'"))?,
        ),
        None => None,
    };
    let parsed_variant = match dynamic_variant {
        Some(raw) => Some(
            DynamicVariant::from_slug(raw)
                .ok_or_else(|| format!("invalid dynamic_variant '{raw}'"))?,
        ),
        None => None,
    };
    let safe_nudge = if hue_nudge_deg.is_finite() {
        f64::from(hue_nudge_deg)
    } else {
        0.0
    };
    let safe_chroma = if chroma_scale.is_finite() {
        f64::from(chroma_scale)
    } else {
        1.0
    };
    let tuned = safe_nudge.abs() >= 1e-6 || (safe_chroma - 1.0).abs() >= 1e-6;

    if let Some(seed_hex) = dynamic_seed_hex {
        let seed = Rgb::from_hex(seed_hex)
            .map_err(|err| format!("invalid dynamic_seed_hex '{seed_hex}': {err}"))?;
        let variant = parsed_variant.unwrap_or(DynamicVariant::TonalSpot);
        let corner = parsed_corner.unwrap_or(CornerProfile::SoftTactile);
        if tuned {
            let mut t = niridesk_design::color_field::solve_dynamic_theme_tuned(
                seed,
                variant,
                mode,
                parsed_eye,
                corner,
                safe_nudge,
                safe_chroma,
                optical_frost_ring,
            );
            t.reduced_motion = reduced_motion;
            t.opacity_override = opacity_override;
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override,
            font_scale: None,
            optical_frost_ring,
        };
        return Ok(resolve_dynamic_theme(&req));
    }

    if let Some((variant, seed)) = parse_dynamic_preset_id(preset_id) {
        let eff_variant = parsed_variant.unwrap_or(variant);
        let corner = parsed_corner.unwrap_or(CornerProfile::SoftTactile);
        if tuned {
            let mut t = niridesk_design::color_field::solve_dynamic_theme_tuned(
                seed,
                eff_variant,
                mode,
                parsed_eye,
                corner,
                safe_nudge,
                safe_chroma,
                optical_frost_ring,
            );
            t.reduced_motion = reduced_motion;
            t.opacity_override = opacity_override;
            return Ok(t);
        }
        let req = DynamicThemeRequest {
            seed,
            variant: eff_variant,
            mode,
            eye_care: parsed_eye,
            corner_profile: corner,
            reduced_motion,
            opacity_override,
            font_scale: None,
            optical_frost_ring,
        };
        return Ok(resolve_dynamic_theme(&req));
    }

    let preset = find_preset(preset_id)
        .ok_or_else(|| format!("unknown theme preset '{preset_id}'"))?;
    let mut theme = preset.resolve_with_overrides(
        mode,
        parsed_eye,
        reduced_motion,
        opacity_override,
        None,
    );
    if let Some(cp) = parsed_corner {
        theme = theme.with_corner_profile(cp);
    }
    theme = theme.with_optical_frost_ring(optical_frost_ring);
    Ok(theme)
}

fn poll_daemon_once(
    conn: &Connection,
    eq: &mut EventQueue<StageWaylandState>,
    state: &mut StageWaylandState,
    signal_pipe: &SignalPipe,
    ipc_server: &mut StageIpcServer,
    timeout_ms: i32,
) -> Result<(), String> {
    conn.flush()
        .map_err(|err| format!("wayland flush failed: {err}"))?;
    ipc_server.flush_pending_writes();

    let Some(guard) = eq.prepare_read() else {
        eq.dispatch_pending(state)
            .map_err(|err| format!("wayland dispatch failed: {err}"))?;
        ipc_server.accept_pending();
        return Ok(());
    };

    let client_fds = ipc_server.client_fds();
    let mut pfds = Vec::with_capacity(3 + client_fds.len());
    pfds.push(libc::pollfd {
        fd: guard.connection_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    pfds.push(libc::pollfd {
        fd: signal_pipe.read_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    pfds.push(libc::pollfd {
        fd: ipc_server.listener_fd(),
        events: libc::POLLIN,
        revents: 0,
    });
    for (cfd, wants_out) in &client_fds {
        let mut events = libc::POLLIN;
        if *wants_out {
            events |= libc::POLLOUT;
        }
        pfds.push(libc::pollfd {
            fd: *cfd,
            events,
            revents: 0,
        });
    }

    // SAFETY: Every FD in `pfds` is valid for the duration of this call (`guard`, `signal_pipe`,
    // and `ipc_server` all outlive `libc::poll`).
    let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, timeout_ms) };
    if rc > 0 && (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("wayland read failed: {e}")),
        }
    } else {
        drop(guard);
    }

    if rc > 0 && (pfds[1].revents & libc::POLLIN) != 0 {
        signal_pipe.drain();
    }
    if rc > 0 && (pfds[2].revents & libc::POLLIN) != 0 {
        ipc_server.accept_pending();
    }
    if rc > 0 {
        ipc_server.flush_pending_writes();
    }

    eq.dispatch_pending(state)
        .map_err(|err| format!("wayland dispatch failed: {err}"))?;
    Ok(())
}

/// Run the long-lived zero-GTK `niridesk-stage` optical daemon until `SIGINT`/`SIGTERM` or
/// [`StageRequest::Shutdown`].
///
/// Uses a single `libc::poll()` loop watching the Wayland display FD, non-blocking NDJSON IPC
/// socket + client FDs, and signal self-pipe with ZERO `tokio` runtime threads. Blocks with
/// timeout `-1` when settled (`~0.00%` idle CPU, `0` stray `wl_surface::frame` callbacks).
pub fn run_daemon(opts: &StageDaemonOptions) -> Result<(), String> {
    let signal_pipe = install_shutdown_handlers()?;
    let socket_path = match opts.socket_path.clone() {
        Some(path) => path,
        None => resolve_default_stage_socket_path()
            .map_err(|err| format!("failed to resolve private stage IPC socket path: {err}"))?,
    };
    let mut ipc_server = StageIpcServer::bind(socket_path.clone())?;

    tracing::info!(
        role = opts.role.as_str(),
        socket = %socket_path.display(),
        residence = opts.residence_policy.as_str(),
        ui_renderer = opts.ui_renderer_pref.as_str(),
        edge = opts.edge.as_str(),
        ephemeral = opts.ephemeral,
        "starting niridesk-stage daemon"
    );

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let mut active_edge = opts.edge;
    let init_cross = rail_cross_thickness_px(&theme, active_edge);
    let init_margin = rail_edge_margin_px(&theme);
    let (mut session, mut layout, _ez) =
        setup_stage_session(opts.role, active_edge, init_cross, init_margin, RAIL_SHADOW_PAD_PX, None)?;

    let wl_display_ptr = session.conn.backend().display_ptr().cast();
    // SAFETY: `wl_display_ptr` stays alive inside `session.conn` until after EGL objects drop.
    let egl = unsafe { StageEglContext::new(wl_display_ptr, session.state.main_device_dev_t)? };

    let (bg_phys_w, bg_phys_h) = session
        .state
        .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
    // SAFETY: `bg_wl_surface` lives in `session` and outlives `bg_surface`.
    let mut bg_surface = unsafe {
        egl.create_window_surface(
            session.bg_wl_surface.id().as_ptr().cast(),
            bg_phys_w,
            bg_phys_h,
        )?
    };

    let mut rail_surface = if let Some(rail_wl) = session.rail_wl_surface.as_ref() {
        let (rail_phys_w, rail_phys_h) = session
            .state
            .phys_size(layout.surface_width, layout.surface_height);
        // SAFETY: `rail_wl` lives in `session` and outlives `rail_surface`.
        Some(unsafe {
            egl.create_window_surface(rail_wl.id().as_ptr().cast(), rail_phys_w, rail_phys_h)?
        })
    } else {
        None
    };

    if let Some(ref rs) = rail_surface {
        egl.make_current(rs)?;
    } else {
        egl.make_current(&bg_surface)?;
    }
    // SAFETY: A valid EGL surface/context is current on this thread.
    let mut pipeline = unsafe { StageGpuPipeline::new_for_role(opts.role)? };

    let mut active_wallpaper: Option<String> = None;
    let mut pending_color_field_path: Option<String> = None;
    let wallpaper_img = match opts.wallpaper_path.as_deref() {
        Some(path) => match load_static_image_rgba(path) {
            Ok(img) => {
                let p = path.to_string_lossy().into_owned();
                active_wallpaper = Some(p.clone());
                pending_color_field_path = Some(p);
                img
            }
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
    pipeline.reload_wallpaper(wallpaper_img, &pipeline.display_prefs().clone())?;
    pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

    // Paint initial static background wallpaper surface (no `wl_surface::frame` on static
    // `Layer::Background`: occluded wallpapers never receive `frame.done`, which would wedge redraws
    // and keep `pending_color_field_enqueue` spinning at 250 Hz!).
    egl.make_current(&bg_surface)?;
    if let Some(vp) = session.bg_viewport.as_ref() {
        vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
    } else if session.state.fractional_mgr.is_none() {
        session
            .bg_wl_surface
            .set_buffer_scale(session.state.integer_output_scale);
    }
    pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
    egl.swap_buffers(&bg_surface)?;

    if let (Some(rs), Some(rail_wl)) = (rail_surface.as_ref(), session.rail_wl_surface.as_ref()) {
        egl.make_current(rs)?;
        if let Some(vp) = session.rail_viewport.as_ref() {
            vp.set_destination(layout.surface_width, layout.surface_height);
        }
        apply_rail_regions(
            &session.state,
            &session.compositor,
            &session.qh,
            rail_wl,
            session.rail_blur_effect.as_ref(),
            &layout,
        );
    }

    // Start passive PipeWire FFT monitor ONLY in `Full` role (keeps `Wallpaper` ultra-lean).
    let mut fft_monitor = if opts.role == StageRole::Full {
        match PipewireMonitor::try_start() {
            Ok(mon) => Some(mon),
            Err(err) => {
                tracing::warn!(%err, "passive PipeWire FFT monitor unavailable; continuing without audio aura");
                None
            }
        }
    } else {
        None
    };

    let bound_render_node = egl
        .bound_render_node()
        .map(|p| p.to_string_lossy().into_owned());
    let main_device_matches = egl.main_device_matches_bound();
    let swap_interval = egl.swap_interval();

    let mut adaptive_ctrl = AdaptiveRefractionController::new(false);
    let mut window_adjacent = false;
    let mut fade_settling = false;
    let mut morph_spring = AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS);
    let mut rail_ctrl = StageRailController::new(active_edge, session.state.fractional_scale_120);
    let mut text_atlas = if opts.role == StageRole::Full {
        Some(TextAtlas::new(
            session.state.fractional_scale_120,
            DEFAULT_MAX_ATLAS_ENTRIES,
        ))
    } else {
        None
    };
    let mut wallpaper_visible = true;
    let mut rail_hidden_committed = false;
    let mut overlay_host = StageOverlayHost::new();
    let mut multi_output = SecondaryOutputHost::new();
    let mut last_tick = Instant::now();
    let mut bg_dirty = false;
    let mut rail_dirty = opts.role == StageRole::Full;
    let mut outputs_dirty = false;
    let mut shutdown_via_ipc = false;

    while !SHUTDOWN_REQUESTED.load(Ordering::Acquire)
        && !shutdown_via_ipc
        && !session.state.bg_closed
        && !(opts.role == StageRole::Full && session.state.rail_closed)
    {
        // 1. Drain and dispatch pending IPC requests from all connected clients.
        let requests = ipc_server.read_pending_requests();
        for (client_id, req) in requests {
            let mut ctx = DaemonIpcCtx {
                role: opts.role,
                bound_render_node: &bound_render_node,
                main_device_matches,
                swap_interval,
                session: &mut session,
                egl: &egl,
                bg_surface: &bg_surface,
                pipeline: &mut pipeline,
                theme: &mut theme,
                active_edge: &mut active_edge,
                layout: &mut layout,
                active_wallpaper: &mut active_wallpaper,
                pending_color_field_path: &mut pending_color_field_path,
                wallpaper_visible: &mut wallpaper_visible,
                rail_hidden_committed: &mut rail_hidden_committed,
                window_adjacent: &mut window_adjacent,
                adaptive_ctrl: &mut adaptive_ctrl,
                fade_settling: &mut fade_settling,
                rail_ctrl: &mut rail_ctrl,
                text_atlas: &mut text_atlas,
                overlay_host: &mut overlay_host,
                multi_output: &mut multi_output,
                bg_dirty: &mut bg_dirty,
                rail_dirty: &mut rail_dirty,
                outputs_dirty: &mut outputs_dirty,
                shutdown_via_ipc: &mut shutdown_via_ipc,
                ipc_server: &mut ipc_server,
            };
            dispatch_ipc_request(&mut ctx, client_id, req)?;
            if shutdown_via_ipc {
                break;
            }
        }
        if shutdown_via_ipc {
            break;
        }

        let now = Instant::now();
        let _ = overlay_host.expire_if_due(now);
        let elapsed = now.duration_since(last_tick);
        last_tick = now;
        let dt = elapsed.as_secs_f32().clamp(1.0 / 240.0, 0.25);

        // Handle HiDPI fractional scale changes cleanly (invalidates glyph & tray icon caches).
        if session.state.scale_changed {
            session.state.scale_changed = false;
            if let Some(atlas) = text_atlas.as_mut() {
                atlas.set_scale_120(session.state.fractional_scale_120);
            }
            if opts.role == StageRole::Full {
                let missing = rail_ctrl.set_scale_120(session.state.fractional_scale_120);
                for req_icon in missing {
                    ipc_server.broadcast_event(&StageEvent::NeedTrayIcon {
                        item_id: req_icon.item_id,
                        icon_hash: req_icon.icon_hash,
                        target_px: req_icon.target_px,
                    });
                }
                rail_ctrl.mark_dirty();
                rail_dirty = true;
            }
        }

        if session.state.outputs_changed {
            session.state.outputs_changed = false;
            let rail_w = rail_cross_thickness_px(&theme, active_edge);
            let margin = rail_edge_margin_px(&theme);
            let _ = multi_output.reconcile(
                &mut session.state,
                &session.compositor,
                &session.qh,
                &egl,
                active_edge,
                opts.role == StageRole::Full,
                rail_w,
                margin,
            );
            outputs_dirty = true;
            if opts.role == StageRole::Full {
                rail_ctrl.mark_dirty();
                rail_dirty = true;
            }
        }

        if session.state.bg_needs_redraw {
            session.state.bg_needs_redraw = false;
            if wallpaper_visible {
                bg_dirty = true;
            }
            if opts.role == StageRole::Full {
                rail_ctrl.mark_dirty();
                rail_dirty = true;
            }
        }

        // Dispatch pointer clicks & throttled wheel events to `niridesk-shell` via `StageEvent::RailAction`.
        if opts.role == StageRole::Full {
            let pending_btns = std::mem::take(&mut session.state.pending_pointer_buttons);
            let pending_scrolls = std::mem::take(&mut session.state.pending_pointer_scrolls);
            if let Some(scene) = rail_ctrl.last_scene().cloned() {
                if !pending_btns.is_empty() {
                    ipc_server.broadcast_event(&StageEvent::RailAction {
                        action: niridesk_ipc::stage::StageRailAction::HoverTargetChanged {
                            target: None,
                            anchor_x: 0,
                            anchor_y: 0,
                        },
                    });
                }
                for (btn, px, py) in pending_btns {
                    if let Some(action) = rail_ctrl.input.handle_button_press(&scene, btn, px, py) {
                        ipc_server.broadcast_event(&StageEvent::RailAction { action });
                        rail_dirty = true;
                    }
                }
                for (dy, px, py) in pending_scrolls {
                    if let Some(action) =
                        rail_ctrl.input.handle_wheel_scroll(&scene, dy, px, py, now)
                    {
                        ipc_server.broadcast_event(&StageEvent::RailAction { action });
                        rail_dirty = true;
                    }
                }
            }
        }

        // Advance AdaptiveRefractionController and broadcast exact settled fade once complete.
        if fade_settling {
            let _ = adaptive_ctrl.step(dt, theme.reduced_motion);
            if opts.role == StageRole::Full {
                rail_dirty = true;
            }
            if adaptive_ctrl.is_settled() {
                fade_settling = false;
                ipc_server.broadcast_event(&StageEvent::AdaptiveFadeChanged {
                    window_adjacent,
                    adaptive_fade: adaptive_ctrl.fade_factor(),
                });
            }
        }

        let fft32 = fft_monitor
            .as_mut()
            .map_or([0.0_f32; 32], |mon| mon.poll_fft32(elapsed));
        let audio_active = fft32.iter().any(|&v| v > 0.01);

        if session.state.needs_redraw && opts.role == StageRole::Full {
            session.state.needs_redraw = false;
            let prev_media_hover = matches!(
                rail_ctrl.input.hovered,
                Some(crate::rail::RailHitTarget::MediaCapsule)
            );
            let mut hover_anchor: Option<(String, i32, i32)> = None;
            let hover_changed = if session.state.pointer_on_rail {
                if let Some(scene) = rail_ctrl.last_scene().cloned() {
                    let changed = rail_ctrl.input.update_hover(
                        &scene,
                        session.state.cursor_x,
                        session.state.cursor_y,
                    );
                    if changed
                        && let Some(hb) =
                            scene.hit_box_at(session.state.cursor_x, session.state.cursor_y)
                    {
                        hover_anchor = Some((
                            hb.target.tooltip_key(),
                            hb.rect.x + hb.rect.width / 2,
                            hb.rect.y + hb.rect.height / 2,
                        ));
                    }
                    changed
                } else {
                    true
                }
            } else {
                rail_ctrl.input.clear_hover()
            };
            if hover_changed {
                let (target, anchor_x, anchor_y) = match hover_anchor {
                    Some((k, ax, ay)) => (Some(k), ax, ay),
                    None => (None, 0, 0),
                };
                ipc_server.broadcast_event(&StageEvent::RailAction {
                    action: niridesk_ipc::stage::StageRailAction::HoverTargetChanged {
                        target,
                        anchor_x,
                        anchor_y,
                    },
                });
            }
            let next_media_hover = matches!(
                rail_ctrl.input.hovered,
                Some(crate::rail::RailHitTarget::MediaCapsule)
            );
            if prev_media_hover != next_media_hover {
                ipc_server.broadcast_event(&StageEvent::RailAction {
                    action: niridesk_ipc::stage::StageRailAction::HoverMediaIsland {
                        entered: next_media_hover,
                    },
                });
            }
            morph_spring.set_target(if session.state.pointer_on_rail {
                0.08
            } else {
                0.0
            });
            // Only dirty the rail when pointer entered/left, hovered item changed, or Fresnel cursor moved on rail.
            if hover_changed || session.state.pointer_on_rail || !morph_spring.is_settled() {
                rail_dirty = true;
            }
        }

        let _morph = if opts.role == StageRole::Full {
            morph_spring.step(dt, theme.reduced_motion)
        } else {
            0.0
        };
        let ws_animating = if opts.role == StageRole::Full {
            rail_ctrl.step_animations(dt, theme.reduced_motion)
        } else {
            false
        };
        let rail_needs_continuous = opts.role == StageRole::Full
            && rail_ctrl.rail_visible()
            && (!morph_spring.is_settled()
                || fade_settling
                || ws_animating
                || (audio_active && !theme.reduced_motion));

        // 2. Render background wallpaper surface on demand when dirty (NO `wl_surface::frame`
        // callback so occluded static wallpapers never wedge blur/color-field updates or spin!).
        if wallpaper_visible && bg_dirty {
            bg_dirty = false;
            let (bw, bh) = session
                .state
                .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
            egl.make_current(&bg_surface)?;
            if bw != bg_surface.width() || bh != bg_surface.height() {
                egl.resize_window_surface(&mut bg_surface, bw, bh);
            }
            pipeline.ensure_blur_pyramid(bw, bh)?;
            if let Some(vp) = session.bg_viewport.as_ref() {
                vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
            } else if session.state.fractional_mgr.is_none() {
                session
                    .bg_wl_surface
                    .set_buffer_scale(session.state.integer_output_scale);
            }
            pipeline.render_background_surface(bw, bh, &theme);
            egl.swap_buffers(&bg_surface)?;
        }

        // 3. Poll non-blocking async `64×36` PBO readback fence (zero `glFinish()`!).
        if pipeline.has_pending_pbo_readback() {
            if let Some(frame) = pipeline.poll_color_field_ready() {
                if let Some(cf_path) = pending_color_field_path.take() {
                    let seeds_hex = frame.seeds.iter().map(|c| c.to_hex()).collect();
                    let edge_luma_p95_permille = pipeline.edge_luma_p95_ubo_permille();
                    let mean_luma_permille =
                        (frame.mean_luma.clamp(0.0, 1.0) * 1000.0).round() as u16;
                    let scene_cut = pipeline.last_color_field_scene_cut();
                    ipc_server.broadcast_event(&StageEvent::ColorFieldUpdated {
                        path: cf_path,
                        seeds_hex,
                        edge_luma_p95_permille,
                        mean_luma_permille,
                        scene_cut,
                    });
                }
                if opts.role == StageRole::Full && rail_ctrl.rail_visible() {
                    rail_dirty = true;
                }
            }
        } else {
            pending_color_field_path = None;
        }

        // 4. Render single tight-edge optical rail surface (`StageRole::Full` only, strict Idle 0 FPS).
        if let (Some(rs), Some(rail_wl)) =
            (rail_surface.as_mut(), session.rail_wl_surface.as_ref())
            && rail_ctrl.rail_visible()
            && !rail_hidden_committed
            && (rail_dirty || rail_needs_continuous)
            && !session.state.rail_frame_cb_pending
        {
            rail_dirty = false;
            egl.make_current(rs)?;
            let scene = rail_ctrl
                .rebuild_scene(
                    &theme,
                    active_edge,
                    session.state.bg_logical_w,
                    session.state.bg_logical_h,
                    rail_edge_margin_px(&theme),
                    RAIL_SHADOW_PAD_PX,
                )
                .clone();
            layout = scene.geometry.clone();
            session.state.layout = Some(layout.clone());
            let (cur_w, cur_h) = session
                .state
                .phys_size(layout.surface_width, layout.surface_height);
            if cur_w != rs.width() || cur_h != rs.height() {
                egl.resize_window_surface(rs, cur_w, cur_h);
            }
            if let Some(vp) = session.rail_viewport.as_ref() {
                vp.set_destination(layout.surface_width, layout.surface_height);
            } else if session.state.fractional_mgr.is_none() {
                rail_wl.set_buffer_scale(session.state.integer_output_scale);
            }
            apply_rail_regions(
                &session.state,
                &session.compositor,
                &session.qh,
                rail_wl,
                session.rail_blur_effect.as_ref(),
                &layout,
            );
            let cursor_xy = if session.state.pointer_on_rail {
                [session.state.cursor_x as f32, session.state.cursor_y as f32]
            } else {
                [
                    layout.rail_width_px as f32 * 0.5,
                    layout.surface_height as f32 * 0.5,
                ]
            };
            let _ = pipeline.render_rail_surface(
                rs.width(),
                rs.height(),
                &layout,
                &theme,
                adaptive_ctrl.fade_factor(),
                0.0,
                cursor_xy,
                &fft32,
            );
            if let Some(atlas) = text_atlas.as_mut() {
                pipeline.render_rail_ui_overlay(
                    rs.width(),
                    rs.height(),
                    &scene,
                    atlas,
                    &mut rail_ctrl.icons,
                );
            }
            // Strict Idle 0 FPS: only arm `wl_surface::frame` if another animation/FFT frame is genuinely needed.
            if rail_needs_continuous {
                let cb = rail_wl.frame(&session.qh, SurfaceKind::Rail);
                session.state.rail_frame_cb = Some(cb);
                session.state.rail_frame_cb_pending = true;
                session.state.rail_frame_cb_ready = false;
            }
            egl.swap_buffers(rs)?;
        }

        // 4b. Re-render secondary per-output surfaces when dirty (0 ops on single-output systems).
        if outputs_dirty {
            outputs_dirty = false;
            multi_output.render_backgrounds(
                &session.state,
                &egl,
                &pipeline,
                &theme,
                wallpaper_visible,
            );
            if opts.role == StageRole::Full
                && let Some(atlas) = text_atlas.as_mut()
            {
                multi_output.render_rails(
                    &session.state,
                    &session.compositor,
                    &session.qh,
                    &egl,
                    &mut pipeline,
                    &mut rail_ctrl,
                    atlas,
                    &theme,
                    active_edge,
                    adaptive_ctrl.fade_factor(),
                    &fft32,
                );
            }
        }

        // 5. Block cleanly inside `libc::poll()` with timeout `-1` when completely idle/settled.
        let active_pbo = pipeline.has_pending_pbo_readback();
        let base_timeout_ms = if active_pbo || fade_settling || rail_needs_continuous {
            4
        } else if fft_monitor.is_some() && rail_ctrl.rail_visible() && !theme.reduced_motion {
            250
        } else {
            -1
        };
        let timeout_ms = match overlay_host.next_poll_timeout_ms(Instant::now()) {
            Some(osd_ms) if base_timeout_ms < 0 => osd_ms,
            Some(osd_ms) => base_timeout_ms.min(osd_ms),
            None => base_timeout_ms,
        };

        poll_daemon_once(
            &session.conn,
            &mut session.eq,
            &mut session.state,
            &signal_pipe,
            &mut ipc_server,
            timeout_ms,
        )?;
    }

    // Strict teardown order: PipeWire -> overlay/secondary EGL -> GL pipeline -> primary EGL ->
    // EGL context -> overlay/secondary Wayland -> primary Wayland -> IPC -> pipe.
    drop(fft_monitor);
    overlay_host.destroy_egl_surfaces();
    multi_output.destroy_egl_surfaces();
    drop(pipeline);
    drop(rail_surface);
    drop(bg_surface);
    drop(egl);
    overlay_host.destroy_wayland_objects();
    multi_output.destroy_wayland_objects();
    destroy_session_objects(session);
    drop(ipc_server);
    drop(signal_pipe);
    Ok(())
}

