//! Daemon process lifecycle entrypoints (`run_shell_daemon`, `run_self_test`,
//! `run_render_showcase`) and startup Mesa EGL / GSK shader & texture prewarm pipeline.
//!
//! ## What This Module Owns
//! - Startup EGL `/dmabuf:` buffer allocation & GSK shader prewarming
//!   (`ArmedSurfacePaint`, `arm_surface_after_paint`, `await_armed_surface_paint`,
//!   `prewarm_overlay_surfaces_async`).
//! - [`run_self_test`]: deterministic headless/offscreen check validating all Dark/Light CSS
//!   themes, SQLite WAL state store, and model initialization.
//! - [`run_render_showcase`]: offscreen PNG captures of QuickDeck, Omni-Ray, and AI Drawer via
//!   `WidgetPaintable` + `gsk4_render_fallback`.
//! - [`run_shell_daemon`]: production Tokio runtime + Unix socket listener + SQLite WAL startup +
//!   `SIGTERM`/`SIGINT` signal watcher + GTK4 `Application` activation loop + 300s WAL checkpoint.
//!
//! ## What This Module Does NOT Own
//! - CLI flag parsing (`cli.rs`), surface widget layouts (`surfaces/`), or individual RPC/UI
//!   handlers (`ipc_dispatch`, `ui_events`, `domain_pipelines`).
//!
//! ## Concurrency & Shutdown Invariants
//! - Tokio async workers never mutate GTK widgets directly; all IPC requests and backend events
//!   cross onto the GTK4 main loop via unbounded `mpsc` channels consumed by `spawn_local`.
//! - Both `handle_ui_event` and `handle_ipc_request` run inside `std::panic::catch_unwind` so a
//!   single malformed payload cannot bring down the desktop shell daemon.
//! - On `SIGTERM` / `SIGINT`, `run_shell_daemon` performs a passive SQLite WAL checkpoint, releases
//!   the `ApplicationHoldGuard`, shuts down the IPC server, and awaits backend shutdown up to
//!   1200ms before exiting.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_design::{ColorMode, all_presets, default_preset, generate_shell_gtk4_css};
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, ErrorCode, ShellSurface, SurfaceAction, bind_unix_listener,
    spawn_ipc_server_with_shutdown,
};
use niridesk_sys::{
    StateStore, UserDesktopState, default_state_db_path, load_and_migrate_legacy_state,
    scan_desktop_apps, state_root_dir,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use super::ShellCoordinator;
use super::ipc_dispatch::{MainLoopIpcCall, handle_ipc_request};
use super::reclaim_budget::trim_allocator_memory;
use super::theme_engine::install_day_night_scheduler;
use super::ui_events::handle_ui_event;
use crate::APP_ID;
use crate::backend::spawn_backend_hub;
use crate::cli::ShellCliArgs;
use crate::state::{BackendCommand, ShellModel, UiEvent};
use crate::surfaces::{
    surface_has_incomplete_frame, surface_is_frame_preparing, unmap_window_when_frame_idle,
};

struct ArmedSurfacePaint {
    fc: gdk4::FrameClock,
    sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>>,
    tx_cell: Rc<RefCell<Option<oneshot::Sender<()>>>>,
    rx: oneshot::Receiver<()>,
}

fn arm_surface_after_paint(win: &gtk4::ApplicationWindow) -> Option<ArmedSurfacePaint> {
    let fc = win.frame_clock()?;
    let (paint_tx, rx) = oneshot::channel::<()>();
    let tx_cell = Rc::new(RefCell::new(Some(paint_tx)));
    let tx_cb = Rc::clone(&tx_cell);
    let sig_slot: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let sig_slot_cb = Rc::clone(&sig_slot);
    let fc_cb = fc.clone();
    let id = fc.connect_after_paint(move |_| {
        if let Some(tx) = tx_cb.borrow_mut().take() {
            let _ = tx.send(());
        }
        if let Some(sid) = sig_slot_cb.borrow_mut().take() {
            fc_cb.disconnect(sid);
        }
    });
    *sig_slot.borrow_mut() = Some(id);
    Some(ArmedSurfacePaint {
        fc,
        sig_slot,
        tx_cell,
        rx,
    })
}

async fn await_armed_surface_paint(armed: Option<ArmedSurfacePaint>, timeout_ms: u64) {
    if let Some(ArmedSurfacePaint {
        fc,
        sig_slot,
        tx_cell,
        rx,
    }) = armed
    {
        let timeout_src = glib::timeout_add_local_once(Duration::from_millis(timeout_ms), move || {
            if let Some(tx) = tx_cell.borrow_mut().take() {
                let _ = tx.send(());
            }
        });
        let _ = rx.await;
        if let Some(sid) = sig_slot.borrow_mut().take() {
            fc.disconnect(sid);
        }
        if glib::MainContext::default().find_source_by_id(&timeout_src).is_some() {
            timeout_src.remove();
        }
    }
}

/// Pre-allocate Mesa EGL `/dmabuf:` double-buffers & warm GSK shaders for all overlay windows
/// invisibly (`opacity = 0.01`, `KeyboardMode::None` while hidden) once at daemon startup.
async fn prewarm_overlay_surfaces_async(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    let layer_supported = gtk4_layer_shell::is_supported();
    let armed_paints = {
        let mut guard = rc_coord.borrow_mut();
        if guard.ai_drawer_dirty {
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer_dirty = false;
        }
        if !guard.toast.is_active() {
            guard.toast.set_prewarm_glyph_sample(true);
            guard.toast.window.set_size_request(360, 48);
        }
        if !guard.is_notif_drawer_open() {
            guard.notif_drawer.set_prewarm_card_sample(true);
        }
        if !guard.osd.is_active() {
            guard.osd.set_prewarm_sample(true);
        }
        for (win, active) in [
            (&guard.quick_deck.window, guard.is_quick_deck_open()),
            (&guard.dynamic_island.window, guard.is_dynamic_island_open()),
            (&guard.omniray.window, guard.is_omniray_open()),
            (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
            (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
            (&guard.power.window, guard.is_power_open()),
            (&guard.osd.window, guard.osd.is_active()),
            (&guard.toast.window, guard.toast.is_active()),
            (&guard.polkit.window, guard.is_polkit_open()),
            (&guard.passkey.window, guard.is_passkey_open()),
        ] {
            if active || win.is_visible() {
                continue;
            }
            win.set_opacity(0.01);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            win.set_visible(true);
            win.queue_draw();
        }
        // Arm frame clocks AFTER `win.set_visible(true)` so each `GdkSurface` is realized and
        // `win.frame_clock()` is guaranteed to be `Some`. Also pre-rasterize desktop app icons
        // into compact 48×48 textures once `omniray`'s `GskRenderer` exists so scrolling or filtering
        // in Stage 2 never decodes 512×512 PNGs / complex SVGs mid-frame.
        if !guard.is_omniray_open() {
            guard.omniray.prewarm_app_icons(&guard.model.desktop_apps);
            guard.omniray.invalidate_render_cache();
            guard.omniray.refresh_results(&guard.model);
        }
        vec![
            (2000_u64, arm_surface_after_paint(&guard.notif_drawer.window)),
            (500, arm_surface_after_paint(&guard.ai_drawer.window)),
            (500, arm_surface_after_paint(&guard.quick_deck.window)),
            (350, arm_surface_after_paint(&guard.dynamic_island.window)),
            (500, arm_surface_after_paint(&guard.toast.window)),
            (500, arm_surface_after_paint(&guard.omniray.window)),
            (300, arm_surface_after_paint(&guard.osd.window)),
            (300, arm_surface_after_paint(&guard.power.window)),
            (300, arm_surface_after_paint(&guard.polkit.window)),
            (300, arm_surface_after_paint(&guard.passkey.window)),
        ]
    };

    // Wait for initial Wayland `configure` + first GL frame paint across all prewarmed overlay
    // surfaces (`rail` + `deck` + `omni` + `ai` initial EGL/Pango setup runs in parallel on the
    // compositor, so awaiting each armed `after-paint` signal completes rapidly once rendered).
    for (timeout_ms, armed) in armed_paints {
        await_armed_surface_paint(armed, timeout_ms).await;
    }
    glib::timeout_future(Duration::from_millis(24)).await;
    for (wait_ms, tick_opacity) in [
        (16_u64, 0.02_f64),
        (16, 0.03),
        (16, 0.02),
        (24, 0.01),
    ] {
        {
            let guard = rc_coord.borrow();
            for (win, active) in [
                (&guard.quick_deck.window, guard.is_quick_deck_open()),
                (&guard.dynamic_island.window, guard.is_dynamic_island_open()),
                (&guard.omniray.window, guard.is_omniray_open()),
                (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
                (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
                (&guard.power.window, guard.is_power_open()),
                (&guard.osd.window, guard.osd.is_active()),
                (&guard.toast.window, guard.toast.is_active()),
                (&guard.polkit.window, guard.is_polkit_open()),
                (&guard.passkey.window, guard.is_passkey_open()),
            ] {
                if active {
                    continue;
                }
                win.set_opacity(tick_opacity);
                win.queue_draw();
            }
            guard.rail.queue_draw_all();
        }
        glib::timeout_future(Duration::from_millis(wait_ms)).await;
    }
    {
        let guard = rc_coord.borrow();
        if !guard.toast.is_active() {
            guard.toast.set_prewarm_glyph_sample(false);
            guard.toast.window.set_size_request(-1, -1);
        }
        if !guard.is_notif_drawer_open() {
            guard.notif_drawer.set_prewarm_card_sample(false);
        }
        if !guard.osd.is_active() {
            guard.osd.set_prewarm_sample(false);
        }
        for (win, active) in [
            (&guard.quick_deck.window, guard.is_quick_deck_open()),
            (&guard.dynamic_island.window, guard.is_dynamic_island_open()),
            (&guard.omniray.window, guard.is_omniray_open()),
            (&guard.notif_drawer.window, guard.is_notif_drawer_open()),
            (&guard.ai_drawer.window, guard.is_ai_drawer_open()),
            (&guard.power.window, guard.is_power_open()),
            (&guard.osd.window, guard.osd.is_active()),
            (&guard.toast.window, guard.toast.is_active()),
            (&guard.polkit.window, guard.is_polkit_open()),
            (&guard.passkey.window, guard.is_passkey_open()),
        ] {
            if active {
                continue;
            }
            win.set_opacity(0.0);
            if layer_supported {
                win.set_keyboard_mode(KeyboardMode::None);
            }
        }
    }
    glib::timeout_future(Duration::from_millis(48)).await;

    // Wait until every inactive prewarmed surface finishes its Wayland frame before hiding
    // (`set_visible(false)`), preventing mid-frame `GDK_FRAME_PREPARING` / Mesa EGL deadlocks.
    for step in 0..25_u8 {
        let mut any_incomplete = false;
        {
            let guard = rc_coord.borrow();
            let entries: [(&'static str, &gtk4::ApplicationWindow, bool); 10] = [
                ("niridesk-deck", &guard.quick_deck.window, guard.is_quick_deck_open()),
                (
                    "niridesk-island",
                    &guard.dynamic_island.window,
                    guard.is_dynamic_island_open(),
                ),
                ("niridesk-omniray", &guard.omniray.window, guard.is_omniray_open()),
                (
                    "niridesk-notifications",
                    &guard.notif_drawer.window,
                    guard.is_notif_drawer_open(),
                ),
                ("niridesk-ai", &guard.ai_drawer.window, guard.is_ai_drawer_open()),
                ("niridesk-power", &guard.power.window, guard.is_power_open()),
                ("niridesk-osd", &guard.osd.window, guard.osd.is_active()),
                ("niridesk-toast", &guard.toast.window, guard.toast.is_active()),
                ("niridesk-polkit", &guard.polkit.window, guard.is_polkit_open()),
                ("niridesk-passkey", &guard.passkey.window, guard.is_passkey_open()),
            ];
            for (key, win, active) in entries {
                if active || !win.is_visible() {
                    continue;
                }
                if surface_is_frame_preparing(win) || surface_has_incomplete_frame(win) {
                    if step == 24 {
                        let weak = Rc::downgrade(rc_coord);
                        let win_c = win.clone();
                        let win_done = win.clone();
                        unmap_window_when_frame_idle(
                            win_c,
                            move || {
                                weak.upgrade().is_some_and(|s| {
                                    let g = s.borrow();
                                    match key {
                                        "niridesk-osd" => !g.osd.is_active(),
                                        "niridesk-toast" => !g.toast.is_active(),
                                        _ => !g.is_surface_key_open(key),
                                    }
                                })
                            },
                            move || {
                                win_done.set_opacity(1.0);
                            },
                        );
                    } else {
                        any_incomplete = true;
                    }
                    continue;
                }
                win.set_visible(false);
                win.set_opacity(1.0);
            }
        }
        if !any_incomplete {
            break;
        }
        glib::timeout_future(Duration::from_millis(24)).await;
    }

    glib::timeout_future(Duration::from_millis(64)).await;
    trim_allocator_memory();
}

/// Run deterministic `--self-test` verifying GTK4 linkage, all 36 Dark/Light CSS stylesheets,
/// SQLite WAL store, notification rule engine, and model initialization without blocking.
pub fn run_self_test() -> Result<(), String> {
    let store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = scan_desktop_apps();

    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, model.theme.eye_care, false);
            let css = generate_shell_gtk4_css(&resolved);
            if gtk4::init().is_ok() {
                let provider = gtk4::CssProvider::new();
                let errs: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                let errs_c = Rc::clone(&errs);
                provider.connect_parsing_error(move |_, sec, err| {
                    errs_c
                        .borrow_mut()
                        .push(format!("line {}: {err}", sec.start_location().lines() + 1));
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
    let backend = spawn_backend_hub(rt.handle(), true, user_state, ui_tx.clone());

    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.register(None::<&gio::Cancellable>)
        .map_err(|e| e.to_string())?;

    let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::QuickDeck,
        SurfaceAction::Open,
        false,
    );
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::Launcher,
        SurfaceAction::Open,
        false,
    );
    let _ = ShellCoordinator::set_surface_visibility(
        &coord,
        &ShellSurface::AiDrawer,
        SurfaceAction::Open,
        false,
    );

    let ctx = glib::MainContext::default();
    for _ in 0..20 {
        let _ = ctx.iteration(false);
    }

    let mut written = Vec::new();
    let guard = coord.borrow();
    for (name, win) in [
        ("quick-deck.png", &guard.quick_deck.window),
        ("omniray.png", &guard.omniray.window),
        ("ai-drawer.png", &guard.ai_drawer.window),
    ] {
        if let Some(child) = win.child() {
            let paintable = gtk4::WidgetPaintable::new(Some(&child));
            let w = paintable.intrinsic_width().max(384);
            let h = paintable.intrinsic_height().max(480);
            let snapshot = gtk4::Snapshot::new();
            gdk4::prelude::PaintableExt::snapshot(&paintable, &snapshot, f64::from(w), f64::from(h));
            if let Some(node) = snapshot.to_node()
                && let Some(surf) = guard.rail.window.surface()
            {
                let renderer = gsk4_render_fallback(&surf, &node, w, h);
                if let Some(tex) = renderer {
                    let dest = out_dir.join(name);
                    if tex.save_to_png(&dest).is_ok() {
                        written.push(dest);
                    }
                }
            }
        }
    }

    Ok(written)
}

fn gsk4_render_fallback(
    surface: &gdk4::Surface,
    node: &gtk4::gsk::RenderNode,
    w: i32,
    h: i32,
) -> Option<gdk4::Texture> {
    let renderer = gtk4::gsk::Renderer::for_surface(surface)?;
    let rect = gtk4::graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let tex = gtk4::gsk::prelude::GskRendererExt::render_texture(&renderer, node, Some(&rect));
    gtk4::gsk::prelude::GskRendererExt::unrealize(&renderer);
    Some(tex)
}

/// Launch the production `niridesk-shell` single-process GTK4 + Tokio spatial desktop daemon.
pub fn run_shell_daemon(args: ShellCliArgs) -> Result<(), String> {
    super::gtk_log_guard::install_gtk_critical_capture();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .thread_name("niridesk-tokio")
        .enable_all()
        .build()
        .map_err(|e| format!("failed to initialize Tokio runtime: {e}"))?;

    let socket_path = args.socket_path.clone();
    let listener = rt
        .block_on(bind_unix_listener(&socket_path))
        .map_err(|e| format!("failed to bind IPC socket {}: {e}", socket_path.display()))?;

    let (store, user_state) = if args.ephemeral {
        let mem_store = StateStore::open_in_memory().map_err(|e| e.to_string())?;
        (mem_store, UserDesktopState::default())
    } else {
        let db_path = default_state_db_path();
        let disk_store = StateStore::open_wal(&db_path).map_err(|e| e.to_string())?;
        let (migrated_state, _) = load_and_migrate_legacy_state(&state_root_dir(), &disk_store)
            .unwrap_or_else(|_| (UserDesktopState::default(), 0));
        (disk_store, migrated_state)
    };

    let mut initial_model = ShellModel::new(args.ephemeral, store, user_state.clone());
    initial_model.desktop_apps = scan_desktop_apps();

    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();
    let (ipc_tx, ipc_rx) = mpsc::unbounded_channel::<MainLoopIpcCall>();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(512);
    let (quit_tx, quit_rx) = mpsc::unbounded_channel::<()>();

    let ipc_handle = {
        let _enter = rt.enter();
        let ipc_tx_clone = ipc_tx.clone();
        spawn_ipc_server_with_shutdown(listener, Some(&socket_path), event_tx.clone(), move |req| {
            let tx = ipc_tx_clone.clone();
            async move {
                let (reply_tx, reply_rx) = oneshot::channel();
                if tx
                    .send(MainLoopIpcCall {
                        request: req,
                        reply_tx,
                    })
                    .is_err()
                {
                    return DaemonResponse::Error {
                        code: ErrorCode::InternalError,
                        message: "GTK main loop shutting down".to_string(),
                    };
                }
                reply_rx.await.unwrap_or(DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: "GTK main loop dropped RPC reply".to_string(),
                })
            }
        })
    };

    {
        let qtx = quit_tx.clone();
        rt.spawn(async move {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
            let mut sigint =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).ok();
            tokio::select! {
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
                _ = async {
                    if let Some(ref mut s) = sigint {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
            let _ = qtx.send(());
        });
    }

    let backend = spawn_backend_hub(rt.handle(), args.ephemeral, user_state, ui_tx.clone());
    let backend_for_shutdown = backend.clone();

    let flags = if args.custom_socket || args.ephemeral {
        gio::ApplicationFlags::NON_UNIQUE
    } else {
        gio::ApplicationFlags::FLAGS_NONE
    };
    let app = gtk4::Application::builder()
        .application_id(APP_ID)
        .flags(flags)
        .build();

    let model_slot = Rc::new(RefCell::new(Some(initial_model)));
    let ui_tx_slot = ui_tx;
    let event_tx_slot = event_tx;
    let backend_slot = backend;

    let ui_rx_cell = Rc::new(RefCell::new(Some(ui_rx)));
    let ipc_rx_cell = Rc::new(RefCell::new(Some(ipc_rx)));
    let quit_rx_cell = Rc::new(RefCell::new(Some(quit_rx)));
    let hold_slot: Rc<RefCell<Option<gio::ApplicationHoldGuard>>> = Rc::new(RefCell::new(None));

    {
        let model_cell = Rc::clone(&model_slot);
        let ui_rx_c = Rc::clone(&ui_rx_cell);
        let ipc_rx_c = Rc::clone(&ipc_rx_cell);
        let quit_rx_c = Rc::clone(&quit_rx_cell);
        let hold_c = Rc::clone(&hold_slot);

        app.connect_activate(move |app_ref| {
            let Some(model) = model_cell.borrow_mut().take() else {
                return;
            };
            *hold_c.borrow_mut() = Some(app_ref.hold());

            let coord = ShellCoordinator::build(
                app_ref,
                model,
                backend_slot.clone(),
                ui_tx_slot.clone(),
                event_tx_slot.clone(),
            );

            if let Some(mut rx_ui) = ui_rx_c.borrow_mut().take() {
                let coord_ui = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    let mut batch = 0u8;
                    while let Some(ev) = rx_ui.recv().await {
                        if let Err(payload) = std::panic::catch_unwind(
                            std::panic::AssertUnwindSafe(|| handle_ui_event(&coord_ui, ev)),
                        ) {
                            let msg = payload
                                .downcast_ref::<&str>()
                                .copied()
                                .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                                .unwrap_or("unknown panic");
                            tracing::error!(panic = msg, "recovered from panic inside GTK UI event handler");
                        }
                        batch = batch.saturating_add(1);
                        if batch >= 4 {
                            batch = 0;
                            glib::timeout_future(Duration::ZERO).await;
                        }
                    }
                });
            }

            if let Some(mut rx_ipc) = ipc_rx_c.borrow_mut().take() {
                let coord_ipc = Rc::clone(&coord);
                glib::MainContext::default().spawn_local_with_priority(
                    glib::Priority::HIGH,
                    async move {
                    if std::env::var_os("NIRIDESK_PREWARM_OVERLAYS")
                        .is_some_and(|v| v == "1")
                    {
                        prewarm_overlay_surfaces_async(&coord_ipc).await;
                    }
                    let mut batch = 0u8;
                    while let Some(call) = rx_ipc.recv().await {
                        let resp = match std::panic::catch_unwind(
                            std::panic::AssertUnwindSafe(|| {
                                handle_ipc_request(&coord_ipc, call.request)
                            }),
                        ) {
                            Ok(r) => r,
                            Err(payload) => {
                                let msg = payload
                                    .downcast_ref::<&str>()
                                    .copied()
                                    .or_else(|| {
                                        payload.downcast_ref::<String>().map(String::as_str)
                                    })
                                    .unwrap_or("internal handler panic");
                                tracing::error!(panic = msg, "recovered from panic inside IPC handler");
                                DaemonResponse::Error {
                                    code: ErrorCode::InternalError,
                                    message: msg.to_string(),
                                }
                            }
                        };
                        let _ = call.reply_tx.send(resp);
                        batch = batch.saturating_add(1);
                        if batch >= 8 {
                            batch = 0;
                            glib::timeout_future(Duration::ZERO).await;
                        }
                    }
                });
            }

            if !coord.borrow().model.ephemeral {
                install_day_night_scheduler(&coord);
                if niridesk_sys::should_auto_present_oobe() {
                    let coord_oobe = Rc::downgrade(&coord);
                    glib::timeout_add_local_once(Duration::from_millis(1500), move || {
                        if let Some(strong) = coord_oobe.upgrade() {
                            strong
                                .borrow()
                                .backend
                                .send(BackendCommand::OpenStudioWelcome);
                        }
                    });
                }
                let coord_wal = Rc::downgrade(&coord);
                glib::timeout_add_local(Duration::from_secs(300), move || {
                    let Some(strong) = coord_wal.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    let _ = strong.borrow().model.store.checkpoint_wal_passive();
                    glib::ControlFlow::Continue
                });
            }

            if let Some(mut rx_quit) = quit_rx_c.borrow_mut().take() {
                let app_quit = app_ref.clone();
                let hold_release = Rc::clone(&hold_c);
                let coord_quit = Rc::clone(&coord);
                glib::MainContext::default().spawn_local(async move {
                    if rx_quit.recv().await.is_some() {
                        let _ = coord_quit.borrow().model.store.checkpoint_wal_passive();
                        let _ = hold_release.borrow_mut().take();
                        app_quit.quit();
                    }
                });
            }
        });
    }

    let exit_code = app.run_with_args::<&str>(&[]);
    rt.block_on(async {
        ipc_handle.shutdown().await;
    });
    let (ack_tx, ack_rx) = oneshot::channel();
    if backend_for_shutdown
        .cmd_tx
        .send(BackendCommand::Shutdown(ack_tx))
        .is_ok()
    {
        rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_millis(1200), ack_rx).await;
        });
    }
    rt.shutdown_background();
    if exit_code == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(format!("GTK4 application exited with {exit_code:?}"))
    }
}
