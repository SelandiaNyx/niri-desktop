//! Synthetic probes for the mock daemon only. Simulated input, notifications
//! and theme state never reach a login session or launch a desktop process.
use super::state::MockDaemonState;
use niridesk_ipc::{
    DaemonEvent, DaemonResponse, ErrorCode, MonkeyAction, ShellSurface, SurfaceAction,
};
use std::time::Instant;
use tokio::sync::broadcast;

pub(super) fn handle(
    guard: &mut MockDaemonState,
    events: &broadcast::Sender<DaemonEvent>,
    action: MonkeyAction,
    t0: Instant,
) -> DaemonResponse {
    match action {
        MonkeyAction::ProbeSession => {
            return DaemonResponse::ProbeSession {
                pid: std::process::id(),
                ephemeral: true,
            };
        }
        // The mock has no keyboard seat. An open panel alone cannot own real input.
        MonkeyAction::KeyboardFocus => {
            return DaemonResponse::KeyboardFocus { namespace: None };
        }
        MonkeyAction::InspectTree | MonkeyAction::HealthMetrics => {}
        MonkeyAction::RapidSurfaceToggle {
            surface,
            iterations,
        } => {
            for _ in 0..iterations {
                guard.set_surface_visibility(&surface, SurfaceAction::Toggle);
            }
        }
        MonkeyAction::SyntheticKey {
            surface, keyval, ..
        } => {
            // Escape (`0xff1b`) closes transient interactive surfaces cleanly.
            if keyval == 0xff1b {
                guard.set_surface_visibility(&surface, SurfaceAction::Close);
            } else if matches!(surface, ShellSurface::Notifications)
                && matches!(keyval, 0x0064 | 0x0044)
            {
                // `d` / `D` inside Notifications drawer toggles DND.
                guard.snapshot.dnd_enabled = !guard.snapshot.dnd_enabled;
            }
        }
        MonkeyAction::SyntheticPointer { .. } => {}
        MonkeyAction::NotificationFlood { count, urgency } => {
            let clamped_urgency = urgency.min(2);
            for i in 0..count {
                let id = guard.next_notification_id;
                guard.next_notification_id = guard.next_notification_id.wrapping_add(1).max(1);
                if guard.notifications.len() >= 200
                    && let Some(&oldest) = guard.notifications.keys().next()
                {
                    guard.notifications.remove(&oldest);
                }
                guard.notifications.insert(
                    id,
                    (
                        "monkey-flood".to_string(),
                        format!("Synthetic Flood #{i}"),
                        clamped_urgency,
                    ),
                );
            }
            guard.snapshot.unread_notifications = guard.notifications.len() as u32;
            if !guard.snapshot.dnd_enabled {
                guard.transient_toast_active = true;
                if guard.faults.steal_focus_on_osd {
                    guard.snapshot.focused_app_id = Some("niridesk-toast".to_string());
                }
            }
        }
        MonkeyAction::ClipboardInject { mime_type, payload } => {
            if let Some(item) = guard.ingest_clipboard(mime_type, payload) {
                let _ = events.send(DaemonEvent::ClipboardUpdated {
                    entry_id: guard.clipboard_ring.len() as i64,
                    mime_type: item.mime_type,
                    preview: item.preview,
                });
            }
        }
        MonkeyAction::ThemeCycleStep { preset_id, dark } => {
            if let Err(message) = guard.apply_theme_v2(
                Some(&preset_id),
                Some(dark),
                None,
                None,
                None,
                None,
                None,
                None,
            ) {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message,
                };
            }
        }
    }
    let elapsed_us = u64::try_from(t0.elapsed().as_micros()).unwrap_or(0);
    DaemonResponse::MonkeyReport(guard.build_report(elapsed_us))
}
