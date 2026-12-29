//! Thin dispatcher for Wi-Fi, BlueZ, wireless batteries, performance/desktop modes,
//! theme/DND/idle, calendar CRUD, SNI tray forwarding, power, Polkit, and delegated
//! domain pipelines.
//!
//! ## What This Module Owns
//! - [`handle_system_and_tray_event`]: preserves exact `UiEvent` routing parity with
//!   `ui_events::handle_ui_event` while isolating handlers into cohesive submodules:
//!   - `radio_and_modes`: Wi-Fi, BlueZ, wireless batteries, perf/desktop modes, DND, idle, theme.
//!   - `tray_and_calendar`: SQLite calendar CRUD, stage rail hover pill, SNI tray/DBusMenu.
//!   - `power_and_polkit`: Studio exit sync, power actions, Polkit submit/cancel.
//! - Direct delegation to `domain_pipelines` for wallpaper, media/capture, app/clipboard,
//!   notification, and AI drawer events.
//!
//! ## What This Module Does NOT Own
//! - Surface navigation, audio/display, or incoming backend snapshot updates (sibling modules).
//!
//! ## Concurrency & Safety Invariants
//! - Every `RefCell` borrow on `rc_coord` MUST be dropped before calling `handle_ipc_request`,
//!   `schedule_deferred_theme_housekeeping`, `schedule_coalesced_ui_flush`,
//!   `schedule_keyboard_mode_flush`, or `schedule_deferred_unmap`.

mod power_and_polkit;
mod radio_and_modes;
mod tray_and_calendar;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use crate::daemon::ShellCoordinator;
use crate::daemon::domain_pipelines::{
    handle_ai_ui_event, handle_app_or_clipboard_event, handle_media_or_capture_event,
    handle_notification_ui_event, handle_wallpaper_ui_event,
};
use crate::state::UiEvent;

/// Dispatch system, tray, calendar, power, Polkit, and domain-pipeline [`UiEvent`] variants.
pub(super) fn handle_system_and_tray_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        ev @ (UiEvent::WifiConnectNeedsAuth(_)
        | UiEvent::ToggleWifiRadio
        | UiEvent::RefreshWifiScan
        | UiEvent::ConnectWifiSsid(_)
        | UiEvent::DisconnectWifi
        | UiEvent::ToggleBluetoothPower
        | UiEvent::RefreshBluetooth
        | UiEvent::ToggleBluetoothDevice { .. }
        | UiEvent::RefreshWirelessBatteries
        | UiEvent::CyclePerfMode
        | UiEvent::SetPerfMode(_)
        | UiEvent::SetPerfModeAndAuto { .. }
        | UiEvent::TogglePerfAuto
        | UiEvent::SetPerfAuto(_)
        | UiEvent::ApplyDesktopMode(_)
        | UiEvent::ToggleDnd
        | UiEvent::ToggleIdleInhibit
        | UiEvent::CycleArchetypeTheme
        | UiEvent::ToggleDarkLight
        | UiEvent::ReloadTheme { .. }) => {
            radio_and_modes::handle_radio_or_mode_event(rc_coord, ev);
        }
        ev @ (UiEvent::CycleWallpaper
        | UiEvent::SetWallpaper(_)
        | UiEvent::WallpaperReloadDisplay
        | UiEvent::WallpaperDisplayUpdated(_)
        | UiEvent::WallpaperBackdropUpdated { .. }
        | UiEvent::WallpaperColorFieldReady { .. }) => {
            handle_wallpaper_ui_event(rc_coord, ev);
        }
        ev @ (UiEvent::MediaControl(_)
        | UiEvent::ToggleScreenRecord
        | UiEvent::TriggerOcrCapture
        | UiEvent::TriggerColorPick
        | UiEvent::ScreenRecordingChanged { .. }
        | UiEvent::OcrCaptureFinished(_)
        | UiEvent::ColorPickFinished(_)) => {
            handle_media_or_capture_event(rc_coord, ev);
        }
        ev @ (UiEvent::LaunchDesktopApp { .. }
        | UiEvent::ActivateClipboardRow { .. }
        | UiEvent::LoadClipboardPreview(_)
        | UiEvent::ExpandSnippet { .. }
        | UiEvent::EditSnippet(_)
        | UiEvent::TogglePinClipboard { .. }
        | UiEvent::DeleteClipboardRow(_)
        | UiEvent::ClearClipboardHistory
        | UiEvent::CopyTextAndClose { .. }
        | UiEvent::CopyPlainText { .. }) => {
            handle_app_or_clipboard_event(rc_coord, ev);
        }
        ev @ (UiEvent::DismissNotification { .. }
        | UiEvent::InvokeNotificationAction { .. }
        | UiEvent::MarkNotificationRead(_)
        | UiEvent::MarkAllNotificationsRead
        | UiEvent::ClearAllNotifications
        | UiEvent::DbusNotificationArrived { .. }
        | UiEvent::DbusNotificationCloseRequested(_)) => {
            handle_notification_ui_event(rc_coord, ev);
        }
        ev @ (UiEvent::AddCalendarReminder { .. }
        | UiEvent::ToggleCalendarReminder(_)
        | UiEvent::DeleteCalendarReminder(_)
        | UiEvent::RefreshCalendarReminders
        | UiEvent::StageRailHoverChanged { .. }
        | UiEvent::TrayActivate { .. }
        | UiEvent::TraySecondaryActivate { .. }
        | UiEvent::TrayContextMenu { .. }
        | UiEvent::TrayScroll { .. }
        | UiEvent::TrayFetchMenu { .. }
        | UiEvent::TrayMenuClick { .. }
        | UiEvent::TrayItemsUpdated(_)
        | UiEvent::TrayMenuFetched { .. }) => {
            tray_and_calendar::handle_tray_or_calendar_event(rc_coord, ev);
        }
        ev @ (UiEvent::AiNewConversation
        | UiEvent::AiSelectConversation(_)
        | UiEvent::AiDeleteConversation(_)
        | UiEvent::AiCancelStream
        | UiEvent::AiSaveWorkspaceConfig(_)
        | UiEvent::AiSubmitPrompt { .. }
        | UiEvent::AiStreamBatch { .. }
        | UiEvent::AiPage { .. }) => {
            handle_ai_ui_event(rc_coord, ev);
        }
        ev @ (UiEvent::StudioProcessExited { .. }
        | UiEvent::ExecutePowerAction(_)
        | UiEvent::SubmitPolkitAuth { .. }
        | UiEvent::CancelPolkitPrompt { .. }) => {
            power_and_polkit::handle_power_or_polkit_event(rc_coord, ev);
        }
        _ => {}
    }
}
