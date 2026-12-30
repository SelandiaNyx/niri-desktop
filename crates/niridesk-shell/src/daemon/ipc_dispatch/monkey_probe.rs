//! Live GTK4 `MonkeyProbe` introspection & chaos stress action executor.
//!
//! ## What This Module Owns
//! - `execute_monkey_probe`: handles `InspectTree`, `HealthMetrics` (with frame-clock-safe deferred
//!   unmap & idle transient OSD/Toast GL reclaim), `RapidSurfaceToggle`, `SyntheticKey`,
//!   `SyntheticPointer`, `NotificationFlood`, `ClipboardInject`, and `ThemeCycleStep`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gtk4::prelude::*;
use niridesk_ipc::{
    DaemonResponse, ErrorCode, MonkeyAction, ShellSurface, SurfaceAction, UiLocale,
};

use crate::daemon::ShellCoordinator;
use crate::daemon::surfaces_lifecycle::schedule_coalesced_ui_flush;
use crate::daemon::theme_engine::schedule_deferred_theme_housekeeping;
use crate::notifications_dbus::IncomingDbusNotification;

/// Execute all `MonkeyAction` introspection & stress actions against REAL GTK4 windows,
/// `GtkCssProvider` hot-swaps, SQLite WAL stores, and `/proc/self` `ProcessHealth`.
pub(super) fn execute_monkey_probe(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: MonkeyAction,
    started: Instant,
) -> DaemonResponse {
    // Query first, before any flush, warm-up, toggle or clipboard write.
    // The color picker still uses the bounded clipboard ingestion path.
    let ephemeral = rc_coord.borrow().model.ephemeral;
    if !ephemeral
        && matches!(
            &action,
            MonkeyAction::RapidSurfaceToggle { .. }
                | MonkeyAction::SyntheticKey { .. }
                | MonkeyAction::SyntheticPointer { .. }
                | MonkeyAction::NotificationFlood { .. }
                | MonkeyAction::ThemeCycleStep { .. }
        )
    {
        return DaemonResponse::Error {
            code: ErrorCode::UnsupportedOperation,
            message: niridesk_design::tr(
                rc_coord.borrow().model.locale(),
                "压测只能在临时会话中运行。",
                "Stress testing requires a temporary session.",
            )
            .to_owned(),
        };
    }
    match action {
        MonkeyAction::ProbeSession => {
            return DaemonResponse::ProbeSession {
                pid: std::process::id(),
                ephemeral,
            };
        }
        MonkeyAction::KeyboardFocus => {
            // SurfaceAction::Open is acknowledged before Wayland grants focus.
            // Read current GTK state without flushing, presenting or synthesizing
            // focus. An input probe must never fix the bug it is measuring.
            let guard = rc_coord.borrow();
            let namespace = [
                ("niridesk-omniray", &guard.omniray.window),
                ("niridesk-ai", &guard.ai_drawer.window),
                ("niridesk-notifications", &guard.notif_drawer.window),
                ("niridesk-power", &guard.power.window),
                ("niridesk-deck", &guard.quick_deck.window),
                ("niridesk-island", &guard.dynamic_island.window),
            ]
            .into_iter()
            .find_map(|(key, window)| {
                (guard.open_interactive.contains(key)
                    && !guard.pending_kb_modes.contains_key(key)
                    && window.is_mapped()
                    && window.is_active())
                .then(|| key.to_owned())
            });
            return DaemonResponse::KeyboardFocus { namespace };
        }
        MonkeyAction::InspectTree => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
        }
        // Diagnostics on the real desktop must not retire a visible
        // surface or flush pending changes as a side effect.
        MonkeyAction::HealthMetrics if !ephemeral => {}
        MonkeyAction::HealthMetrics => {
            let mut deferred_unmaps: Vec<(&'static str, u64, gtk4::ApplicationWindow)> = Vec::new();
            {
                let mut guard = rc_coord.borrow_mut();
                if guard.open_interactive.is_empty() {
                    let candidates: [(&'static str, gtk4::ApplicationWindow); 8] = [
                        ("niridesk-deck", guard.quick_deck.window.clone()),
                        ("niridesk-island", guard.dynamic_island.window.clone()),
                        ("niridesk-omniray", guard.omniray.window.clone()),
                        ("niridesk-notifications", guard.notif_drawer.window.clone()),
                        ("niridesk-ai", guard.ai_drawer.window.clone()),
                        ("niridesk-power", guard.power.window.clone()),
                        ("niridesk-polkit", guard.polkit.window.clone()),
                        ("niridesk-passkey", guard.passkey.window.clone()),
                    ];
                    for (key, win) in candidates {
                        // Never force `win.set_visible(false)` mid-frame (`GDK_FRAME_PREPARING` /
                        // incomplete frame timings). If a deferred unmap is already scheduled for
                        // this closed window, preserve it; otherwise retire through the shared
                        // frame-clock-safe deferred unmap pipeline.
                        if win.is_visible() && !guard.has_pending_unmap(key) {
                            let seq = guard.prepare_retire_layer_surface(key, &win);
                            deferred_unmaps.push((key, seq, win));
                        }
                    }
                    if guard.has_pending_theme_housekeeping() {
                        crate::daemon::remove_source_if_live(&mut guard.css_apply_timer);
                        guard.flush_deferred_theme_housekeeping_sync();
                    }
                    crate::daemon::cancel_and_flush_allocator_trim();
                    // Also reclaim inactive, already-unmapped OSD/Toast surfaces so transient
                    // `DesktopMode` or notification bursts never pin DMA-BUFs across health probes.
                    let idle_transient_wins = [
                        (!guard.osd.is_active(), guard.osd.window.clone()),
                        (!guard.toast.is_active(), guard.toast.window.clone()),
                    ];
                    let mut reclaimed_any_gl = false;
                    for (inactive, win) in idle_transient_wins {
                        if inactive && !win.is_visible() && !win.is_mapped() && win.is_realized() {
                            if let Some(ref mut mgr) = guard.blur_mgr {
                                mgr.release_window_blur(win.upcast_ref());
                            }
                            if crate::wayland_bridge::window_uses_gl_renderer(&win) {
                                reclaimed_any_gl = true;
                            }
                            WidgetExt::unrealize(&win);
                        }
                    }
                    if reclaimed_any_gl {
                        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                    }
                }
            }
            if !deferred_unmaps.is_empty() {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                for (key, seq, win) in deferred_unmaps {
                    ShellCoordinator::schedule_deferred_unmap_with_delay(
                        rc_coord,
                        key,
                        seq,
                        win,
                        std::time::Duration::from_millis(16),
                    );
                }
            }
        }
        MonkeyAction::RapidSurfaceToggle {
            surface,
            iterations,
        } => {
            for _ in 0..iterations {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Toggle,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticKey {
            surface,
            keyval,
            modifiers,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            let mut should_close = keyval == 0xff1b;
            {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard if guard.is_omniray_open() => {
                        should_close =
                            guard
                                .omniray
                                .handle_synthetic_key(keyval, modifiers, &guard.model);
                    }
                    ShellSurface::Notifications if guard.is_notif_drawer_open() => {
                        should_close = guard.notif_drawer.handle_synthetic_key(keyval);
                    }
                    ShellSurface::QuickDeck if guard.is_quick_deck_open() => {
                        should_close = guard.quick_deck.handle_synthetic_key(keyval);
                    }
                    ShellSurface::DynamicIsland if guard.is_dynamic_island_open() => {
                        should_close = guard.dynamic_island.handle_synthetic_key(keyval);
                    }
                    ShellSurface::AiDrawer if guard.is_ai_drawer_open() => {
                        should_close = guard.ai_drawer.handle_synthetic_key(keyval, &guard.model);
                    }
                    ShellSurface::PowerMenu if guard.is_power_open() => {
                        should_close = guard.power.handle_synthetic_key(keyval);
                    }
                    _ => {}
                }
            }
            if should_close {
                let _ = ShellCoordinator::set_surface_visibility(
                    rc_coord,
                    &surface,
                    SurfaceAction::Close,
                    false,
                );
            }
        }
        MonkeyAction::SyntheticPointer {
            surface,
            x: _,
            y: _,
            button: _,
            scroll_dy,
        } => {
            rc_coord.borrow_mut().flush_pending_ui_refreshes();
            if let Some(dy) = scroll_dy {
                let guard = rc_coord.borrow();
                match surface {
                    ShellSurface::Launcher | ShellSurface::Clipboard => {
                        guard.omniray.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::Notifications => {
                        guard.notif_drawer.handle_synthetic_scroll(dy);
                    }
                    ShellSurface::AiDrawer => {
                        guard.ai_drawer.handle_synthetic_scroll(dy);
                    }
                    _ => {}
                }
            }
        }
        MonkeyAction::NotificationFlood { count, urgency } => {
            let norm_urgency = if urgency <= 2 { urgency } else { 1 };
            {
                let mut guard = rc_coord.borrow_mut();
                let loc = guard.model.locale();
                let capped = count.min(200);
                for i in 0..capped {
                    let ext_id = guard.model.next_notif_external_id;
                    guard.model.next_notif_external_id =
                        guard.model.next_notif_external_id.wrapping_add(1).max(1);
                    let show_toast_for_last = i + 1 == capped;
                    let (summary, body) = match loc {
                        UiLocale::ZhCn => (
                            format!("压力验证通知 #{i}"),
                            "非抢占焦点通知队列验证".to_string(),
                        ),
                        UiLocale::EnUs => (
                            format!("Flood probe notification #{i}"),
                            "Non-focus-stealing notification queue verification".to_string(),
                        ),
                    };
                    guard.ingest_notification(
                        IncomingDbusNotification {
                            app_name: "NiriDesk".to_string(),
                            replaces_id: 0,
                            sync_tag: None,
                            app_icon: "dialog-information-symbolic".to_string(),
                            summary,
                            body,
                            category: "test".to_string(),
                            desktop_entry: String::new(),
                            urgency: norm_urgency,
                            actions: Vec::new(),
                            expire_timeout_ms: 2500,
                        },
                        ext_id,
                        show_toast_for_last,
                    );
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ClipboardInject { mime_type, payload } => {
            rc_coord
                .borrow_mut()
                .ingest_clipboard_bytes(mime_type, payload);
            schedule_coalesced_ui_flush(rc_coord);
        }
        MonkeyAction::ThemeCycleStep { preset_id, dark } => {
            if let Err(message) = rc_coord
                .borrow_mut()
                .apply_theme_live(Some(&preset_id), Some(dark))
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                };
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
    }

    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(0);
    let report = rc_coord.borrow_mut().build_monkey_report(elapsed_us);
    DaemonResponse::MonkeyReport(report)
}
