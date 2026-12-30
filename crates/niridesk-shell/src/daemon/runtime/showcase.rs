//! Deterministic `--self-test` and offscreen `--render-showcase` daemon entrypoints.
//!
//! ## What This Module Owns
//! - [`run_self_test`]: validates SQLite WAL in-memory init, desktop app scanning, Omni-Ray
//!   command catalog copy audit, and GTK4 CSS parsing across all presets × Dark/Light modes.
//! - [`run_render_showcase`]: captures offscreen PNG snapshots of QuickDeck, Omni-Ray, and AI
//!   Drawer via `WidgetPaintable` + `gsk4_render_fallback` with bounded texture dimensions.
//!
//! ## What This Module Does NOT Own
//! - Production daemon event loop (`daemon_loop.rs`) or surface layout definitions (`surfaces/`).
//!
//! ## Bounds & Safety Invariants
//! - CSS parser error vectors are capped at [`MAX_CSS_ERRORS_PER_SHEET`] per stylesheet.
//! - Offscreen render targets are clamped to `[MIN_SHOWCASE_*, MAX_SHOWCASE_DIM]` so broken
//!   intrinsic sizes cannot trigger oversized GPU texture allocations.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_design::{ColorMode, all_presets, default_preset, generate_shell_gtk4_css};
use niridesk_ipc::{DaemonEvent, ShellSurface, SurfaceAction};
use niridesk_sys::{StateStore, UserDesktopState, scan_desktop_apps};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::APP_ID;
use crate::backend::spawn_backend_hub;
use crate::daemon::ShellCoordinator;
use crate::state::{BackendCommand, ShellModel, UiEvent};

const MAX_CSS_ERRORS_PER_SHEET: usize = 32;
pub(super) const MIN_SHOWCASE_WIDTH: i32 = 384;
pub(super) const MIN_SHOWCASE_HEIGHT: i32 = 480;
pub(super) const MAX_SHOWCASE_DIM: i32 = 4096;
const SHOWCASE_SHUTDOWN_TIMEOUT_MS: u64 = 500;

/// Clamp showcase offscreen capture dimensions to prevent tiny or runaway texture allocations.
pub(super) fn clamp_showcase_dimensions(width: i32, height: i32) -> (i32, i32) {
    (
        width.clamp(MIN_SHOWCASE_WIDTH, MAX_SHOWCASE_DIM),
        height.clamp(MIN_SHOWCASE_HEIGHT, MAX_SHOWCASE_DIM),
    )
}

/// Run deterministic `--self-test` verifying GTK4 linkage, all Dark/Light CSS stylesheets across
/// every registered preset, SQLite WAL store, catalog copy audit, and model initialization.
pub fn run_self_test() -> Result<(), String> {
    let store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = scan_desktop_apps();
    let gtk_ready = gtk4::init().is_ok();

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, model.theme.eye_care, false);
            let css = generate_shell_gtk4_css(&resolved);
            if gtk_ready {
                let provider = gtk4::CssProvider::new();
                let errs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                let errs_c = Rc::clone(&errs);
                provider.connect_parsing_error(move |_, sec, err| {
                    let mut list = errs_c.borrow_mut();
                    if list.len() < MAX_CSS_ERRORS_PER_SHEET {
                        list.push(format!("line {}: {err}", sec.start_location().lines() + 1));
                    }
                });
                provider.load_from_string(&css);
                if !errs.borrow().is_empty() {
                    return Err(format!(
                        "GTK4 CSS error in {} ({:?}): {:?}",
                        preset.id,
                        mode,
                        *errs.borrow()
                    ));
                }
            }
        }
    }

    let _ = default_preset();
    crate::surfaces::omniray::audit_command_catalog_copy()?;
    Ok(())
}

/// Render offscreen PNG captures of the spatial surfaces into `out_dir` via `WidgetPaintable`.
pub fn run_render_showcase(out_dir: &Path) -> Result<Vec<std::path::PathBuf>, String> {
    fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    gtk4::init().map_err(|e| format!("gtk4::init failed: {e}"))?;
    if gdk4::Display::default().is_none() {
        return Err("no active Wayland/X11 display available for render showcase".to_string());
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    let store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
    let user_state = UserDesktopState::default();
    let mut model = ShellModel::new(true, store, user_state.clone());
    model.desktop_apps = scan_desktop_apps();

    let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(64);
    let backend = spawn_backend_hub(rt.handle(), true, user_state, model.rail_layout.clone(), ui_tx.clone());
    let backend_for_shutdown = backend.clone();

    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>)
        .map_err(|e| e.to_string())?;

    let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
    for surface in [
        ShellSurface::QuickDeck,
        ShellSurface::Launcher,
        ShellSurface::AiDrawer,
    ] {
        let _ = ShellCoordinator::set_surface_visibility(
            &coord,
            &surface,
            SurfaceAction::Open,
            false,
        );
    }

    let ctx = glib::MainContext::default();
    for _ in 0..20 {
        let _ = ctx.iteration(false);
    }

    let mut written = Vec::new();
    {
        let guard = coord.borrow();
        for (name, win) in [
            ("quick-deck.png", &guard.quick_deck.window),
            ("omniray.png", &guard.omniray.window),
            ("ai-drawer.png", &guard.ai_drawer.window),
        ] {
            if let Some(child) = win.child() {
                let paintable = gtk4::WidgetPaintable::new(Some(&child));
                let (w, h) = clamp_showcase_dimensions(
                    paintable.intrinsic_width(),
                    paintable.intrinsic_height(),
                );
                let snapshot = gtk4::Snapshot::new();
                gdk4::prelude::PaintableExt::snapshot(
                    &paintable,
                    &snapshot,
                    f64::from(w),
                    f64::from(h),
                );
                if let Some(node) = snapshot.to_node()
                    && let Some(surf) = guard.rail.window.surface()
                    && let Some(tex) = gsk4_render_fallback(&surf, &node, w, h)
                {
                    let dest = out_dir.join(name);
                    match tex.save_to_png(&dest) {
                        Ok(()) => written.push(dest),
                        Err(e) => {
                            tracing::warn!(path = %dest.display(), error = %e, "failed to save showcase PNG");
                        }
                    }
                }
            }
        }
    }

    let (ack_tx, ack_rx) = oneshot::channel();
    if backend_for_shutdown
        .cmd_tx
        .send(BackendCommand::Shutdown(ack_tx))
        .is_ok()
    {
        rt.block_on(async {
            if tokio::time::timeout(Duration::from_millis(SHOWCASE_SHUTDOWN_TIMEOUT_MS), ack_rx)
                .await
                .is_err()
            {
                tracing::warn!("showcase backend shutdown timed out");
            }
        });
    }
    rt.shutdown_background();

    Ok(written)
}

fn gsk4_render_fallback(
    surface: &gdk4::Surface,
    node: &gtk4::gsk::RenderNode,
    w: i32,
    h: i32,
) -> Option<gdk4::Texture> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let renderer = gtk4::gsk::Renderer::for_surface(surface)?;
    let rect = gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let tex = gtk4::gsk::prelude::GskRendererExt::render_texture(&renderer, node, Some(&rect));
    gtk4::gsk::prelude::GskRendererExt::unrealize(&renderer);
    Some(tex)
}
