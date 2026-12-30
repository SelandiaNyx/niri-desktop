//! Production `niridesk-shell` daemon event loop, background timers, and graceful shutdown.
//!
//! ## What This Module Owns
//! - [`run_shell_daemon`]: initializes the Tokio multi-thread runtime, binds the Unix IPC socket,
//!   opens the SQLite WAL store (with legacy migration error logging), spawns signal/IPC/UI pumps,
//!   drives the GTK4 `Application` main loop, and orchestrates graceful shutdown.
//! - Periodic 300s passive WAL checkpoint timer (weak-ref guarded and removed on shutdown).
//!
//! ## What This Module Does NOT Own
//! - Signal waiting and panic-isolated main-loop pumps (`pumps.rs`), overlay EGL/GSK prewarming
//!   (`prewarm.rs`), `--self-test`/`--render-showcase` (`showcase.rs`), or RPC/UI handlers.
//!
//! ## Concurrency & Shutdown Invariants
//! - Tokio worker threads never touch GTK widgets; every cross-thread event crosses via `mpsc`.
//! - On shutdown, the day/night scheduler, wallpaper handoff timer, 15s startup clock/reminder
//!   timer, and periodic WAL/OOBE
//!   timers are removed safely before a final passive checkpoint runs,
//!   `ApplicationHoldGuard` is released, `ipc_handle.shutdown()` completes, and backend shutdown
//!   is awaited up to 1200ms before `rt.shutdown_background()`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, ErrorCode, bind_unix_listener, spawn_ipc_server_with_shutdown,
};
use niridesk_sys::{
    StateStore, UserDesktopState, default_state_db_path, load_and_migrate_legacy_state,
    scan_desktop_apps, state_root_dir,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use super::pumps::{await_termination_signal, spawn_ipc_call_pump, spawn_ui_event_pump};
use crate::APP_ID;
use crate::backend::spawn_backend_hub;
use crate::cli::ShellCliArgs;
use crate::daemon::ShellCoordinator;
use crate::daemon::ipc_dispatch::MainLoopIpcCall;
use crate::daemon::remove_source_if_live;
use crate::daemon::theme_engine::install_day_night_scheduler;
use crate::state::{BackendCommand, ShellModel, UiEvent};

const TOKIO_WORKER_THREADS: usize = 3;
const EVENT_BROADCAST_CAP: usize = 512;
const OOBE_PRESENT_DELAY_MS: u64 = 1500;
const WAL_CHECKPOINT_INTERVAL_SECS: u64 = 300;
const BACKEND_SHUTDOWN_TIMEOUT_MS: u64 = 1200;

type TimerSlot = Rc<RefCell<Option<glib::SourceId>>>;

/// Install persistent-mode background schedulers into `(wal_slot, oobe_slot)`.
fn install_background_timers(
    coord: &Rc<RefCell<ShellCoordinator>>,
    wal_slot: &TimerSlot,
    oobe_slot: &TimerSlot,
) {
    if coord.borrow().model.ephemeral {
        return;
    }
    install_day_night_scheduler(coord);
    if niridesk_sys::should_auto_present_oobe() {
        let coord_oobe = Rc::downgrade(coord);
        let oobe_slot_cb = Rc::downgrade(oobe_slot);
        let sid = glib::timeout_add_local_once(
            Duration::from_millis(OOBE_PRESENT_DELAY_MS),
            move || {
                if let Some(slot) = oobe_slot_cb.upgrade() {
                    let _ = slot.borrow_mut().take();
                }
                if let Some(strong) = coord_oobe.upgrade() {
                    strong
                        .borrow()
                        .backend
                        .send(BackendCommand::OpenStudioWelcome);
                }
            },
        );
        *oobe_slot.borrow_mut() = Some(sid);
    }
    let coord_wal = Rc::downgrade(coord);
    let wal_slot_cb = Rc::downgrade(wal_slot);
    let wal_sid = glib::timeout_add_local(
        Duration::from_secs(WAL_CHECKPOINT_INTERVAL_SECS),
        move || {
            let Some(strong) = coord_wal.upgrade() else {
                if let Some(slot) = wal_slot_cb.upgrade() {
                    let _ = slot.borrow_mut().take();
                }
                return glib::ControlFlow::Break;
            };
            strong.borrow().model.store.port.checkpoint();
            glib::ControlFlow::Continue
        },
    );
    *wal_slot.borrow_mut() = Some(wal_sid);
}

/// Launch the production `niridesk-shell` single-process GTK4 + Tokio spatial desktop daemon.
pub fn run_shell_daemon(args: ShellCliArgs) -> Result<(), String> {
    crate::daemon::gtk_log_guard::install_gtk_diagnostic_capture();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(TOKIO_WORKER_THREADS)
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
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "legacy state migration failed; falling back to defaults");
                (UserDesktopState::default(), 0)
            });
        (disk_store, migrated_state)
    };

    let mut initial_model = ShellModel::prepare(args.ephemeral, &store, user_state.clone());
    initial_model.desktop_apps = scan_desktop_apps();

    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiEvent>();
    let (port, storage) = crate::state::storage::Service::start(store, ui_tx.clone())
        .map_err(|err| format!("cannot start shell storage worker: {err}"))?;
    initial_model.store.port = port;
    let (ipc_tx, ipc_rx) = mpsc::unbounded_channel::<MainLoopIpcCall>();
    let (event_tx, _) = broadcast::channel::<DaemonEvent>(EVENT_BROADCAST_CAP);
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
            await_termination_signal().await;
            let _ = qtx.send(());
        });
    }

    let backend = spawn_backend_hub(rt.handle(), args.ephemeral, user_state, initial_model.rail_layout.clone(), ui_tx.clone());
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
    let wal_timer_slot: TimerSlot = Rc::new(RefCell::new(None));
    let oobe_timer_slot: TimerSlot = Rc::new(RefCell::new(None));

    {
        let model_cell = Rc::clone(&model_slot);
        let ui_rx_c = Rc::clone(&ui_rx_cell);
        let ipc_rx_c = Rc::clone(&ipc_rx_cell);
        let quit_rx_c = Rc::clone(&quit_rx_cell);
        let hold_c = Rc::clone(&hold_slot);
        let wal_timer_activate = Rc::clone(&wal_timer_slot);
        let oobe_timer_activate = Rc::clone(&oobe_timer_slot);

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

            if let Some(rx_ui) = ui_rx_c.borrow_mut().take() {
                spawn_ui_event_pump(&coord, rx_ui);
            }
            if let Some(rx_ipc) = ipc_rx_c.borrow_mut().take() {
                spawn_ipc_call_pump(&coord, rx_ipc);
            }
            install_background_timers(&coord, &wal_timer_activate, &oobe_timer_activate);

            if let Some(mut rx_quit) = quit_rx_c.borrow_mut().take() {
                let app_quit = app_ref.clone();
                let hold_release = Rc::clone(&hold_c);
                let coord_quit = Rc::clone(&coord);
                let wal_timer_quit = Rc::clone(&wal_timer_activate);
                let oobe_timer_quit = Rc::clone(&oobe_timer_activate);
                glib::MainContext::default().spawn_local(async move {
                    if rx_quit.recv().await.is_some() {
                        crate::daemon::theme_engine::cancel_day_night_scheduler();
                        crate::daemon::domain_pipelines::cancel_wallpaper_hide_timer();
                        crate::daemon::cancel_pending_allocator_trim();
                        match coord_quit.try_borrow_mut() {
                            Ok(mut guard) => {
                                remove_source_if_live(&mut guard.startup_clock_timer);
                            }
                            Err(_) => {
                                tracing::warn!(
                                    "ShellCoordinator busy during shutdown; deferring startup clock timer removal to Drop"
                                );
                            }
                        }
                        for slot in [wal_timer_quit, oobe_timer_quit] {
                            let mut sid = slot.borrow_mut().take();
                            remove_source_if_live(&mut sid);
                        }
                        let _ = hold_release.borrow_mut().take();
                        app_quit.quit();
                    }
                });
            }
        });
    }

    let exit_code = app.run_with_args::<&str>(&[]);
    crate::daemon::theme_engine::cancel_day_night_scheduler();
    crate::daemon::domain_pipelines::cancel_wallpaper_hide_timer();
    crate::daemon::cancel_pending_allocator_trim();
    for slot in [&wal_timer_slot, &oobe_timer_slot] {
        let mut sid = slot.borrow_mut().take();
        remove_source_if_live(&mut sid);
    }
    rt.block_on(async {
        ipc_handle.shutdown().await;
    });
    // Only a real in-flight recording may extend the desktop's usual
    // shutdown deadline. Ask before Shutdown so no new launch can slip in.
    let (record_tx, record_rx) = oneshot::channel();
    let _ = backend_for_shutdown.cmd_tx.send(BackendCommand::PrepareRecordingShutdown(record_tx));
    let (ack_tx, ack_rx) = oneshot::channel();
    if backend_for_shutdown
        .cmd_tx
        .send(BackendCommand::Shutdown(ack_tx))
        .is_ok()
    {
        rt.block_on(async {
            let normal = tokio::time::Instant::now() + Duration::from_millis(BACKEND_SHUTDOWN_TIMEOUT_MS);
            let deadline = match tokio::time::timeout_at(normal, record_rx).await {
                Ok(Ok(true)) => tokio::time::Instant::now() + Duration::from_secs(25),
                _ => normal,
            };
            if tokio::time::timeout_at(deadline, ack_rx).await.is_err()
            {
                tracing::warn!("backend hub shutdown acknowledgement timed out");
            }
        });
    }
    rt.shutdown_background();
    storage.shutdown().map_err(str::to_owned)?;
    if exit_code == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(format!("GTK4 application exited with {exit_code:?}"))
    }
}
