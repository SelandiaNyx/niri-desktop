//! Pure Wayland client host, layer-shell orchestrator, smoke harness, and daemon event loop.
//!
//! # Responsibilities
//! - Binds `wl_compositor`, `wl_seat` (+ `wl_pointer` hit-testing), `zwlr_layer_shell_v1`,
//!   `ext_background_effect_manager_v1` (checking `CAPABILITY_BLUR`),
//!   `wp_fractional_scale_manager_v1`, `wp_viewporter`, `wp_presentation` (v<=2), and
//!   `zwp_linux_dmabuf_v1` (v<=5, capturing `main_device` `dev_t` BEFORE EGL initialization).
//! - Creates the static `Layer::Background` (`niridesk-wallpaper`, empty input region,
//!   `exclusive_zone = -1`) and single tight-edge `Layer::Top` (`niridesk-stage-rail`,
//!   `exclusive_zone = rail_width_px + margin_px` excluding `shadow_pad_px`).
//! - Applies atomic per-frame stepped scanline squircle `ext_background_effect_surface_v1` blur
//!   regions and pill-only `wl_surface::set_input_region` masks for 100% click-through gaps.
//! - Drives rendering strictly via `wl_surface::frame` callbacks + `eglSwapInterval(0)` and stops
//!   requesting frames once settled so idle CPU stays near 0%.
//! - Collects live `wp_presentation`, `CLOCK_PROCESS_CPUTIME_ID`, `/proc/self/smaps_rollup`,
//!   `/proc/self/status`, and `/proc/self/fdinfo` DMA-BUF metrics for [`StageSmokeReport`].
//!
//! # Submodules
//! - `daemon_init`: [`DaemonRuntime`] initialization and strict reverse-dependency teardown.
//! - `daemon_events`: IPC dispatch, Wayland state reactions, pointer input, and animation steps.
//! - `daemon_render`: On-demand surface rendering, PBO polling, and idle `libc::poll()` wait.
//! - `dispatch` / `multi_output` / `ipc_dispatch` / `overlays` / `signal_and_poll` / `smoke` /
//!   `surfaces` / `theme_resolve`: Protocol handlers and feature helpers.
//!
//! # Non-Responsibilities
//! - Does NOT spawn subprocesses, touch GTK/GDK/libmpv, or hardcode output names / PCI paths.
//!
//! # Safety & Invariants
//! - Drops `StageGpuPipeline`, `StageWindowSurface` handles, and `StageEglContext` strictly
//!   BEFORE destroying Wayland proxies and disconnecting `Connection`.

mod daemon_events;
mod daemon_init;
mod daemon_render;
mod dispatch;
mod ipc_dispatch;
mod multi_output;
mod overlays;
mod placement;
mod primary;
mod signal_and_poll;
mod smoke;
mod surfaces;
mod theme_resolve;

pub use smoke::{StageSmokeReport, run_smoke_nested};

use daemon_init::DaemonRuntime;

use crate::cli::StageDaemonOptions;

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

/// Guarantee the same resource teardown on an error or unwind as on clean shutdown.
struct RuntimeGuard(Option<DaemonRuntime>);

impl Drop for RuntimeGuard {
    fn drop(&mut self) {
        if let Some(rt) = self.0.take() {
            rt.teardown();
        }
    }
}

/// Run the long-lived zero-GTK `niridesk-stage` optical daemon until `SIGINT`/`SIGTERM` or
/// `StageRequest::Shutdown`.
///
/// Uses a single `libc::poll()` loop watching the Wayland display FD, non-blocking NDJSON IPC
/// socket + client FDs, PipeWire eventfd and signal self-pipe with ZERO `tokio` runtime threads. Blocks with
/// timeout `-1` when settled (`~0.00%` idle CPU, `0` stray `wl_surface::frame` callbacks).
pub fn run_daemon(opts: &StageDaemonOptions) -> Result<(), String> {
    let mut guard = RuntimeGuard(Some(DaemonRuntime::init(opts)?));
    let loop_res = match guard.0.as_mut() {
        Some(rt) => run_daemon_loop(rt),
        None => Ok(()),
    };
    drop(guard);
    loop_res
}

fn run_daemon_loop(rt: &mut DaemonRuntime) -> Result<(), String> {
    while rt.should_continue() {
        if rt.dispatch_pending_ipc()? {
            break;
        }
        let tick = rt.process_events_and_animations()?;
        rt.render_dirty_surfaces(&tick)?;
        rt.poll_once(tick.rail_needs_continuous)?;
    }
    Ok(())
}
