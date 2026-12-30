//! Daemon runtime state, EGL/Wayland initialization, and strict teardown ordering.
//!
//! # Responsibilities
//! - Owns [`DaemonRuntime`], holding all live handles for `niridesk-stage`'s long-lived daemon.
//! - Initializes signal self-pipe, private NDJSON IPC server, Wayland layer-shell session,
//!   EGL 1.5 context (`main_device` validated before creation), primary background/rail surfaces,
//!   GL pipeline, initial wallpaper, and optional passive PipeWire FFT monitor (`Full` role only).
//! - Enforces strict reverse-dependency teardown via [`DaemonRuntime::teardown`] so EGL surfaces
//!   and GPU pipelines drop strictly BEFORE Wayland proxies and IPC/signal resources.
//!
//! # Non-Responsibilities
//! - Does NOT run the poll loop, dispatch IPC requests, or paint subsequent frames.
//!
//! # Safety & Invariants
//! - Zero GTK/GDK/tokio dependencies.
//! - Initial static `Layer::Background` paint never arms `wl_surface::frame` so occluded
//!   wallpapers cannot wedge redraws or spin CPU.

use std::path::Path;
use std::time::Instant;

use niridesk_design::{ColorMode, EyeCareMode, ResolvedTheme, default_preset};
use niridesk_fs::sockets::resolve_default_stage_socket_path;
use niridesk_protocol::stage::StageRole;
use wayland_client::Proxy;

use crate::cli::{StageDaemonOptions, StageEdge};
use crate::egl_device::{StageEglContext, StageWindowSurface};
use crate::ffi::image_io::{
    DecodedRgbaImage, generate_procedural_wallpaper_rgba, load_static_image_rgba,
};
use crate::ffi::pipewire::PipewireMonitor;
use crate::ffi::text_atlas::{DEFAULT_MAX_ATLAS_ENTRIES, TextAtlas};
use crate::gpu_pipeline::StageGpuPipeline;
use crate::ipc_server::StageIpcServer;
use crate::layout::StageSurfaceGeometry;
use crate::physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};
use crate::rail::{StageRailController, rail_cross_thickness_px, rail_edge_margin_px};

use super::RAIL_SHADOW_PAD_PX;
use super::multi_output::SecondaryOutputHost;
use super::overlays::StageOverlayHost;
use super::signal_and_poll::{SignalPipe, install_shutdown_handlers, shutdown_requested};
use super::surfaces::{
    StageSessionObjects, apply_rail_regions, destroy_session_objects, setup_stage_session,
};

/// Live ownership container for the `niridesk-stage` daemon event loop.
///
/// Field declaration order matches strict reverse-dependency teardown (children before parents:
/// FFT/GL/surfaces/EGL/overlays/multi-output before `session`/`wl_display_ptr`, IPC and signal
/// pipe last) so even an unexpected unwind cannot trigger a Mesa Wayland-EGL UAF.
pub(super) struct DaemonRuntime {
    pub(super) role: StageRole,
    pub(super) bound_render_node: Option<String>,
    pub(super) main_device_matches: bool,
    pub(super) swap_interval: i32,
    pub(super) fft_monitor: Option<PipewireMonitor>,
    pub(super) text_atlas: Option<TextAtlas>,
    pub(super) pipeline: StageGpuPipeline,
    pub(super) overlay_host: StageOverlayHost,
    pub(super) multi_output: SecondaryOutputHost,
    pub(super) rail_surface: Option<StageWindowSurface>,
    pub(super) bg_surface: StageWindowSurface,
    pub(super) egl: StageEglContext,
    pub(super) session: StageSessionObjects,
    pub(super) ipc_server: StageIpcServer,
    pub(super) signal_pipe: SignalPipe,
    pub(super) theme: ResolvedTheme,
    pub(super) active_edge: StageEdge,
    pub(super) layout: StageSurfaceGeometry,
    pub(super) active_wallpaper: Option<String>,
    pub(super) pending_color_field_path: Option<String>,
    pub(super) adaptive_ctrl: AdaptiveRefractionController,
    pub(super) window_adjacent: bool,
    pub(super) fade_settling: bool,
    pub(super) morph_spring: AnalyticalSpring,
    pub(super) rail_ctrl: StageRailController,
    pub(super) wallpaper_visible: bool,
    pub(super) last_tick: Instant,
    pub(super) bg_dirty: bool,
    pub(super) rail_dirty: bool,
    pub(super) outputs_dirty: bool,
    pub(super) shutdown_via_ipc: bool,
}

fn load_initial_wallpaper(
    wallpaper_path: Option<&Path>,
    bg_phys_w: i32,
    bg_phys_h: i32,
    theme: &ResolvedTheme,
) -> (DecodedRgbaImage, Option<String>, Option<String>) {
    let fallback = || {
        generate_procedural_wallpaper_rgba(
            bg_phys_w.min(1920) as u32,
            bg_phys_h.min(1080) as u32,
            theme,
        )
    };
    match wallpaper_path {
        Some(path) => match load_static_image_rgba(path) {
            Ok(img) => {
                let p = path.to_string_lossy().into_owned();
                (img, Some(p.clone()), Some(p))
            }
            Err(err) => {
                tracing::warn!(%err, path = %path.display(), "wallpaper decode failed; using procedural fallback");
                (fallback(), None, None)
            }
        },
        None => (fallback(), None, None),
    }
}

impl DaemonRuntime {
    /// Initialize all daemon subsystems and paint the initial static wallpaper frame.
    pub(super) fn init(opts: &StageDaemonOptions) -> Result<Self, String> {
        let signal_pipe = install_shutdown_handlers()?;
        let socket_path = match opts.socket_path.clone() {
            Some(path) => path,
            None => resolve_default_stage_socket_path()
                .map_err(|err| format!("failed to resolve private stage IPC socket path: {err}"))?,
        };
        let ipc_server = StageIpcServer::bind(socket_path.clone())?;

        tracing::info!(
            role = opts.role.as_str(),
            socket = %socket_path.display(),
            residence = opts.residence_policy.as_str(),
            ui_renderer = opts.ui_renderer_pref.as_str(),
            edge = opts.edge.as_str(),
            ephemeral = opts.ephemeral,
            "starting niridesk-stage daemon"
        );

        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let active_edge = opts.edge;
        let init_cross = rail_cross_thickness_px(&theme, active_edge);
        let init_margin = rail_edge_margin_px(&theme);
        let (session, layout, _ez) = setup_stage_session(
            opts.role,
            active_edge,
            init_cross,
            init_margin,
            RAIL_SHADOW_PAD_PX,
            None,
        )?;

        let wl_display_ptr = session.conn.backend().display_ptr().cast();
        // SAFETY: `wl_display_ptr` stays alive inside `session.conn` until after EGL objects drop.
        let egl = unsafe { StageEglContext::new(wl_display_ptr, session.state.main_device_dev_t)? };

        let (bg_phys_w, bg_phys_h) = session
            .state
            .phys_size(session.state.bg_logical_w, session.state.bg_logical_h);
        // SAFETY: `bg_wl_surface` lives in `session` and outlives `bg_surface`.
        let bg_surface = unsafe {
            egl.create_window_surface(
                session.primary.bg.surface.id().as_ptr().cast(),
                bg_phys_w,
                bg_phys_h,
            )?
        };

        let rail_surface = if let Some(rail_wl) = session.primary.rail.as_ref().map(|r| &r.surface)
        {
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

        let (wallpaper_img, active_wallpaper, pending_color_field_path) =
            load_initial_wallpaper(opts.wallpaper_path.as_deref(), bg_phys_w, bg_phys_h, &theme);
        pipeline.reload_wallpaper(wallpaper_img, &pipeline.display_prefs().clone())?;
        pipeline.ensure_blur_pyramid(bg_phys_w, bg_phys_h)?;

        // Paint initial static background wallpaper surface (no `wl_surface::frame` on static
        // `Layer::Background`: occluded wallpapers never receive `frame.done`, which would wedge redraws
        // and keep `pending_color_field_enqueue` spinning at 250 Hz!).
        egl.make_current(&bg_surface)?;
        if let Some(vp) = session.primary.bg.viewport.as_ref() {
            vp.set_destination(session.state.bg_logical_w, session.state.bg_logical_h);
        } else if session.state.fractional_mgr.is_none() {
            session
                .primary
                .bg
                .surface
                .set_buffer_scale(session.state.integer_output_scale);
        }
        pipeline.render_background_surface(bg_phys_w, bg_phys_h, &theme);
        egl.swap_buffers(&bg_surface)?;

        if let (Some(rs), Some(rail_wl)) = (
            rail_surface.as_ref(),
            session.primary.rail.as_ref().map(|r| &r.surface),
        ) {
            egl.make_current(rs)?;
            if let Some(vp) = session
                .primary
                .rail
                .as_ref()
                .and_then(|r| r.viewport.as_ref())
            {
                vp.set_destination(layout.surface_width, layout.surface_height);
            }
            apply_rail_regions(
                &session.state,
                &session.compositor,
                &session.qh,
                rail_wl,
                session.primary.rail.as_ref().and_then(|r| r.blur.as_ref()),
                &layout,
            );
        }

        // Start passive PipeWire FFT monitor ONLY in `Full` role (keeps `Wallpaper` ultra-lean).
        let fft_monitor = if opts.role == StageRole::Full {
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

        let text_atlas = if opts.role == StageRole::Full {
            Some(TextAtlas::new(
                session.state.fractional_scale_120,
                DEFAULT_MAX_ATLAS_ENTRIES,
            ))
        } else {
            None
        };

        Ok(Self {
            role: opts.role,
            signal_pipe,
            ipc_server,
            bound_render_node,
            main_device_matches,
            swap_interval,
            rail_ctrl: StageRailController::new(active_edge, session.state.fractional_scale_120),
            session,
            egl,
            bg_surface,
            rail_surface,
            pipeline,
            theme,
            active_edge,
            layout,
            active_wallpaper,
            pending_color_field_path,
            fft_monitor,
            adaptive_ctrl: AdaptiveRefractionController::new(false),
            window_adjacent: false,
            fade_settling: false,
            morph_spring: AnalyticalSpring::new(0.0, SpringParams::SPATIAL_GLASS),
            text_atlas,
            wallpaper_visible: true,
            overlay_host: StageOverlayHost::new(),
            multi_output: SecondaryOutputHost::new(),
            last_tick: Instant::now(),
            bg_dirty: false,
            rail_dirty: opts.role == StageRole::Full,
            outputs_dirty: false,
            shutdown_via_ipc: false,
        })
    }

    /// Return whether the daemon loop should keep running.
    pub(super) fn should_continue(&self) -> bool {
        !shutdown_requested() && !self.shutdown_via_ipc
    }

    /// Destroy all daemon resources in strict reverse-dependency order.
    pub(super) fn teardown(mut self) {
        // Strict teardown order: PipeWire -> overlay/secondary EGL -> GL pipeline -> primary EGL ->
        // EGL context -> overlay/secondary Wayland -> primary Wayland -> IPC -> pipe.
        drop(self.fft_monitor);
        // The last submitted frame may belong to any window. If the
        // context still works, pin it to the last surviving EGL surface.
        if let Err(error) = self.egl.make_current(&self.bg_surface) {
            tracing::warn!(%error,"unable to restore current context on shutdown");
        }
        self.overlay_host.destroy_egl_surfaces();
        self.multi_output.destroy_egl_surfaces();
        drop(self.pipeline);
        drop(self.rail_surface);
        drop(self.bg_surface);
        drop(self.egl);
        self.overlay_host.destroy_wayland_objects();
        self.multi_output.destroy_wayland_objects();
        destroy_session_objects(self.session);
        drop(self.ipc_server);
        drop(self.signal_pipe);
    }
}
