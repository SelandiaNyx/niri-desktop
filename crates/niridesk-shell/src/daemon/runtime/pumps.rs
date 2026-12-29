//! Cooperative GTK4 main-loop pumps and Unix termination-signal watcher for `run_shell_daemon`.
//!
//! ## What This Module Owns
//! - [`await_termination_signal`]: awaits `SIGTERM` or `SIGINT`, logging registration errors
//!   explicitly rather than silently ignoring them.
//! - [`spawn_ui_event_pump`] & [`spawn_ipc_call_pump`]: `catch_unwind`-isolated `spawn_local`
//!   loops forwarding `UiEvent` and `MainLoopIpcCall` queues with bounded batch yields and
//!   sanitized panic diagnostics.
//!
//! ## What This Module Does NOT Own
//! - Runtime/socket/SQLite initialization or `Application` shutdown orchestration (`daemon_loop.rs`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use niridesk_ipc::{DaemonResponse, ErrorCode};
use tokio::sync::mpsc;

use super::prewarm::prewarm_overlay_surfaces_async;
use super::sanitize::extract_panic_message;
use crate::daemon::ShellCoordinator;
use crate::daemon::ipc_dispatch::{MainLoopIpcCall, handle_ipc_call};
use crate::daemon::ui_events::handle_ui_event;
use crate::state::UiEvent;

const UI_EVENT_BATCH_LIMIT: u8 = 4;
const IPC_CALL_BATCH_LIMIT: u8 = 8;
/// Run the IPC RPC pump at `HIGH` priority so replies stay well under the 16ms budget even
/// during Cairo software repaints, while yielding every 8 calls (`IPC_CALL_BATCH_LIMIT`) so
/// GDK's Wayland socket read/flush source runs cleanly between surface bursts.
const IPC_CALL_PRIORITY: glib::Priority = glib::Priority::HIGH;

/// Wait for either `SIGTERM` or `SIGINT`, logging registration errors explicitly.
pub(super) async fn await_termination_signal() {
    let mut sigterm = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(error = %e, "failed to register SIGTERM handler");
            None
        }
    };
    let mut sigint = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
    {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::warn!(error = %e, "failed to register SIGINT handler");
            None
        }
    };
    if sigterm.is_none() && sigint.is_none() {
        tracing::error!("neither SIGTERM nor SIGINT handler could be registered");
    }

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
}

/// Spawn the `UiEvent` consumer on the default GLib `MainContext` with panic isolation.
pub(super) fn spawn_ui_event_pump(
    coord: &Rc<RefCell<ShellCoordinator>>,
    mut rx_ui: mpsc::UnboundedReceiver<UiEvent>,
) {
    let coord_ui = Rc::clone(coord);
    glib::MainContext::default().spawn_local(async move {
        let mut batch = 0u8;
        while let Some(ev) = rx_ui.recv().await {
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_ui_event(&coord_ui, ev)
            })) {
                let msg = extract_panic_message(payload.as_ref(), "unknown panic");
                tracing::error!(panic = %msg, "recovered from panic inside GTK UI event handler");
            }
            batch = batch.saturating_add(1);
            if batch >= UI_EVENT_BATCH_LIMIT {
                batch = 0;
                glib::timeout_future(Duration::ZERO).await;
            }
        }
    });
}

/// Spawn the high-priority IPC RPC consumer on the default GLib `MainContext` with optional
/// startup overlay prewarming and panic isolation.
pub(super) fn spawn_ipc_call_pump(
    coord: &Rc<RefCell<ShellCoordinator>>,
    mut rx_ipc: mpsc::UnboundedReceiver<MainLoopIpcCall>,
) {
    let coord_ipc = Rc::clone(coord);
    glib::MainContext::default().spawn_local_with_priority(IPC_CALL_PRIORITY, async move {
        if std::env::var_os("NIRIDESK_PREWARM_OVERLAYS").is_some_and(|v| v == "1") {
            prewarm_overlay_surfaces_async(&coord_ipc).await;
        }
        let mut batch = 0u8;
        while let Some(call) = rx_ipc.recv().await {
            let mut reply = Some(call.reply_tx);
            let resp = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle_ipc_call(&coord_ipc, call.request, &mut reply)
            })) {
                Ok(r) => r,
                Err(payload) => {
                    let msg = extract_panic_message(payload.as_ref(), "internal handler panic");
                    tracing::error!(panic = %msg, "recovered from panic inside IPC handler");
                    Some(DaemonResponse::Error {
                        code: ErrorCode::InternalError,
                        message: msg,
                    })
                }
            };
            if let (Some(tx), Some(resp)) = (reply, resp)
                && tx.send(resp).is_err() {
                tracing::trace!("IPC client dropped before receiving main-loop RPC reply");
            }
            batch = batch.saturating_add(1);
            if batch >= IPC_CALL_BATCH_LIMIT {
                batch = 0;
                glib::timeout_future(Duration::ZERO).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{IPC_CALL_BATCH_LIMIT, IPC_CALL_PRIORITY, UI_EVENT_BATCH_LIMIT};

    #[test]
    fn ipc_call_pump_keeps_high_priority_with_bounded_batch_yield() {
        assert_eq!(IPC_CALL_PRIORITY, glib::Priority::HIGH);
        assert_eq!(IPC_CALL_BATCH_LIMIT, 8);
        assert_eq!(UI_EVENT_BATCH_LIMIT, 4);
    }
}
