//! GTK4 main-loop `UiEvent` router dispatching surface toggles, hardware/compositor controls,
//! SNI system tray forwarding, Polkit/Power actions, and incoming backend state updates.
//!
//! - `surfaces_and_niri`: surface navigation, rail layout/edge/locale, workspaces, casts, Studio jumps.
//! - `media_audio_display`: volume/audio sinks, MPRIS, Dynamic Island, brightness, Night Light, OSD.
//! - `system_and_tray`: Wi-Fi/BT/battery, perf/modes, theme/DND/idle, calendar, SNI tray, power/Polkit.
//! - `backend_updates`: incoming backend snapshots, passkey/Polkit completion, Stage bridge & reloads.
//!
//! ## Concurrency & Safety Invariants
//! - Every `RefCell` borrow of `rc_coord` MUST be dropped before calling
//!   `set_surface_visibility`, `schedule_keyboard_mode_flush`, `schedule_deferred_unmap`,
//!   `sync_deck_telemetry_timer`, `schedule_coalesced_ui_flush`, or `schedule_deferred_theme_housekeeping`.

mod backend_updates;
mod media_audio_display;
mod surfaces_and_niri;
mod system_and_tray;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::{DaemonEvent, PerfMode, UiLocale};

use super::stage_rail_bridge::schedule_or_cancel_eco_idle_trim;
use super::ShellCoordinator;
use crate::state::{BackendCommand, OmniMode, UiEvent};

pub(super) fn open_or_switch_omniray(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    mode: OmniMode,
    was_open: bool,
) -> Vec<(&'static str, u64, gtk4::ApplicationWindow)> {
    let mut guard = rc_coord.borrow_mut();
    let unmaps = guard.close_sibling_overlays("niridesk-omniray");
    let win = guard.omniray.window.clone();
    guard.open_interactive.insert("niridesk-omniray".to_string());
    guard.omniray.set_mode_and_reset_query(mode, !was_open);
    guard.omniray.refresh_results(&guard.model);
    guard.omniray_locale_dirty = false;
    guard.present_layer_surface("niridesk-omniray", &win, KeyboardMode::Exclusive);
    guard.omniray.grab_initial_focus();
    guard.sync_snapshot_surfaces();
    guard.sync_compositor_blur_all();
    if !was_open {
        let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
            surface: "niridesk-omniray".to_string(),
            visible: true,
        });
    }
    unmaps
}

pub(super) fn finish_omniray_sibling_unmaps(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sibling_unmaps: Vec<(&'static str, u64, gtk4::ApplicationWindow)>,
) {
    ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
    for (sib_key, sib_seq, sib_win) in sibling_unmaps {
        ShellCoordinator::schedule_deferred_unmap(rc_coord, sib_key, sib_seq, sib_win);
    }
    schedule_or_cancel_eco_idle_trim(rc_coord);
}

pub(super) fn apply_perf_state_change(
    guard: &mut ShellCoordinator,
    next_mode: Option<PerfMode>,
    next_auto: Option<bool>,
) {
    if let Some(m) = next_mode {
        guard.model.snapshot.perf_mode = m;
    }
    if let Some(a) = next_auto {
        guard.model.snapshot.perf_auto = a;
    }
    let mode = guard.model.snapshot.perf_mode;
    let auto_enabled = guard.model.snapshot.perf_auto;
    let osd_p = guard.model.format_osds_for_perf();
    guard.rail.sync_from_model(&guard.model);
    guard.sync_stage_rail_if_changed();
    if guard.is_quick_deck_open() {
        guard.quick_deck.sync_from_model(&guard.model);
    } else {
        guard.quick_deck_dirty = true;
    }
    if !super::ipc_dispatch::is_sub_osd_suppressed() {
        guard.present_osd(&osd_p);
    }
    let _ = guard
        .event_tx
        .send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
    guard
        .backend
        .send(BackendCommand::ApplyPerfMode { mode, auto_enabled });
}

pub(super) fn persist_night_light_json<T: serde::Serialize>(nl: &T) {
    let path = niridesk_sys::state_root_dir().join("night-light.json");
    if let Ok(mut json) = serde_json::to_string_pretty(nl) {
        json.push('\n');
        let _ = niridesk_sys::fs_safe::atomic_write_bytes_strict(&path, json.as_bytes(), 0o600, true);
    }
}

pub(super) fn retire_polkit_locked(guard: &mut ShellCoordinator) -> (u64, gtk4::ApplicationWindow) {
    let _ = guard.polkit.clear_prompt_state();
    guard.open_interactive.remove("niridesk-polkit");
    let win = guard.polkit.window.clone();
    let seq = guard.prepare_retire_layer_surface("niridesk-polkit", &win);
    guard.sync_snapshot_surfaces();
    guard.sync_compositor_blur_all();
    (seq, win)
}

/// Exhaustive GTK4 main-thread dispatcher for [`UiEvent`].
pub(super) fn handle_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::ClipboardUnavailable => rc_coord.borrow().storage_warning(
            "无法更新系统剪贴板。", "Could not update the system clipboard."
        ),
        UiEvent::AutoPasteSkipped => rc_coord.borrow().storage_warning(
            "未自动粘贴，请检查剪贴板和当前窗口。", "Auto-paste skipped. Check the clipboard and focused window."
        ),
        UiEvent::StorageReady => crate::state::storage::Port::dispatch(rc_coord),
        ev @ (UiEvent::Surface { .. }
        | UiEvent::OpenOmni(_)
        | UiEvent::SetOmniMode(_)
        | UiEvent::OpenQuickDeck(_)
        | UiEvent::SyncCompositorBlur
        | UiEvent::BarToggle
        | UiEvent::SetDockEdge(_)
        | UiEvent::SetRailStyle { .. }
        | UiEvent::SetLocale(_)
        | UiEvent::OpenStudioCard { .. }
        | UiEvent::OpenStudioWelcome
        | UiEvent::FocusWorkspaceId(_)
        | UiEvent::FocusWorkspaceIndex(_)
        | UiEvent::StepWorkspace(_)
        | UiEvent::FocusWindow(_)
        | UiEvent::CloseWindow(_)
        | UiEvent::ToggleOverview
        | UiEvent::OpenCastMenu
        | UiEvent::NiriCastsSynced(_)
        | UiEvent::CastSetWindow(_)
        | UiEvent::CastSetMonitor(_)
        | UiEvent::CastClearTarget
        | UiEvent::CastStop(_)
        | UiEvent::CastStopAll
        | UiEvent::WorkspaceRename { .. }
        | UiEvent::WorkspaceClearName { .. }) => {
            surfaces_and_niri::handle_surface_and_niri_event(rc_coord, ev);
        }
        ev @ (UiEvent::SetVolumePercent(_)
        | UiEvent::StepVolume(_)
        | UiEvent::ToggleMute
        | UiEvent::ToggleMicMute
        | UiEvent::SetOveramp(_)
        | UiEvent::SelectSink(_)
        | UiEvent::SetSinkInputVolume { .. }
        | UiEvent::SetSinkInputMute { .. }
        | UiEvent::MoveSinkInput { .. }
        | UiEvent::RefreshMprisPlayers
        | UiEvent::SelectMprisPlayer(_)
        | UiEvent::MprisSeek { .. }
        | UiEvent::MprisSeekRelative { .. }
        | UiEvent::MprisPlayerControl { .. }
        | UiEvent::DynamicIslandRailClick
        | UiEvent::DynamicIslandRailHover(_)
        | UiEvent::DynamicIslandSurfaceHover(_)
        | UiEvent::DynamicIslandPromotePin
        | UiEvent::SetBrightnessPercent(_)
        | UiEvent::StepBrightness(_)
        | UiEvent::BrightnessUpdated(_)
        | UiEvent::ToggleNightLight
        | UiEvent::SetNightLight { .. }
        | UiEvent::ShowOsd(_)) => {
            media_audio_display::handle_media_audio_display_event(rc_coord, ev);
        }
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
        | UiEvent::ReloadTheme { .. }
        | UiEvent::CycleWallpaper
        | UiEvent::SetWallpaper(_)
        | UiEvent::WallpaperReloadDisplay
        | UiEvent::WallpaperDisplayUpdated(_)
        | UiEvent::WallpaperBackdropUpdated { .. }
        | UiEvent::WallpaperColorFieldReady { .. }
        | UiEvent::MediaControl(_)
        | UiEvent::ToggleScreenRecord
        | UiEvent::TriggerOcrCapture
        | UiEvent::TriggerColorPick
        | UiEvent::ScreenRecordingChanged { .. }
        | UiEvent::OcrCaptureFinished(_)
        | UiEvent::ColorPickFinished(_)
        | UiEvent::LaunchDesktopApp { .. }
        | UiEvent::ActivateClipboardRow { .. }
        | UiEvent::LoadClipboardPreview(_)
        | UiEvent::ExpandSnippet { .. }
        | UiEvent::EditSnippet(_)
        | UiEvent::TogglePinClipboard { .. }
        | UiEvent::DeleteClipboardRow(_)
        | UiEvent::ClearClipboardHistory
        | UiEvent::CopyTextAndClose { .. }
        | UiEvent::CopyPlainText { .. }
        | UiEvent::DismissNotification { .. }
        | UiEvent::InvokeNotificationAction { .. }
        | UiEvent::MarkNotificationRead(_)
        | UiEvent::MarkAllNotificationsRead
        | UiEvent::ClearAllNotifications
        | UiEvent::DbusNotificationArrived { .. }
        | UiEvent::DbusNotificationCloseRequested(_)
        | UiEvent::AddCalendarReminder { .. }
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
        | UiEvent::TrayMenuFetched { .. }
        | UiEvent::AiNewConversation
        | UiEvent::AiSelectConversation(_)
        | UiEvent::AiDeleteConversation(_)
        | UiEvent::AiCancelStream
        | UiEvent::AiSaveWorkspaceConfig(_)
        | UiEvent::AiSubmitPrompt { .. }
        | UiEvent::AiStreamBatch { .. }
        | UiEvent::AiPage { .. }
        | UiEvent::StudioProcessExited { .. }
        | UiEvent::ExecutePowerAction(_)
        | UiEvent::SubmitPolkitAuth { .. }
        | UiEvent::CancelPolkitPrompt { .. }) => {
            system_and_tray::handle_system_and_tray_event(rc_coord, ev);
        }
        ev @ (UiEvent::NiriUpdated(_)
        | UiEvent::AudioUpdated(_)
        | UiEvent::NetworkUpdated { .. }
        | UiEvent::BluetoothUpdated(_)
        | UiEvent::WirelessBatteriesUpdated(_)
        | UiEvent::MprisUpdated(_)
        | UiEvent::MprisPlayersUpdated(_)
        | UiEvent::HardwareSampled(_)
        | UiEvent::WaylandClipboardCaptured { .. }
        | UiEvent::TextPublished { .. }
        | UiEvent::ClipboardInvalidated(_)
        | UiEvent::PolkitPromptRequested(_)
        | UiEvent::PolkitPromptCancelled(_)
        | UiEvent::PolkitAuthFinished { .. }
        | UiEvent::PasskeyPromptRequested(_)
        | UiEvent::PasskeyPromptCancelled(_)
        | UiEvent::SubmitPasskeyAuth { .. }
        | UiEvent::CancelPasskeyPrompt { .. }
        | UiEvent::PasskeyAuthFinished { .. }
        | UiEvent::PerfOutcomeApplied { .. }
        | UiEvent::DesktopAppsUpdated(_)
        | UiEvent::MonitorsChanged
        | UiEvent::StageRailStateChanged { .. }
        | UiEvent::StageRailAction(_)
        | UiEvent::StageNeedTrayIcon { .. }
        | UiEvent::StageTooltipPush(_)
        | UiEvent::SetStageUiResidencePolicy(_)
        | UiEvent::ReloadNotificationRules
        | UiEvent::ReloadRailLayout
        | UiEvent::RailCapsulesEvaluated(_)
        | UiEvent::NiriConfigReloadFailed(_)) => {
            backend_updates::handle_backend_update_event(rc_coord, ev);
        }
    }
}

/// Mirror active Niri 26.04 screencast and Overview states onto `ShellStateSnapshot`.
pub(super) fn sync_niri_cast_snapshot(model: &mut crate::state::ShellModel) {
    let count = model.niri.casts.values().filter(|c| c.is_active).count();
    let is_dyn = model
        .niri
        .casts
        .values()
        .any(|c| c.is_active && c.is_dynamic_target);
    model.snapshot.active_cast_count = u32::try_from(count).unwrap_or(u32::MAX);
    model.snapshot.active_cast_dynamic = is_dyn;
    model.snapshot.overview_open = model.niri.overview_open;
    model.snapshot.active_cast_summary = if count == 0 {
        None
    } else if is_dyn {
        Some(match model.locale() {
            UiLocale::ZhCn => format!("动态投屏 {count} 路"),
            UiLocale::EnUs => format!("{count} dynamic cast(s)"),
        })
    } else {
        Some(match model.locale() {
            UiLocale::ZhCn => format!("投屏 {count} 路"),
            UiLocale::EnUs => format!("{count} cast(s)"),
        })
    };
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gio::prelude::*;
    use gtk4::prelude::WidgetExt;
    use niridesk_ipc::DaemonEvent;
    use niridesk_sys::{BrightnessBackend, BrightnessController, StateStore, UserDesktopState};
    use tokio::sync::{broadcast, mpsc};

    use super::*;
    use crate::backend::BackendHandle;
    use crate::state::ShellModel;

    #[test]
    fn apply_desktop_mode_ui_event_routes_through_ipc_without_refcell_panic() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let _enter = rt.enter();

            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OmniRayApplyDesktopModeTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();

            let store = StateStore::open_in_memory().unwrap();
            let mut model = ShellModel::new(true, store, UserDesktopState::default());
            model.snapshot.dnd_enabled = false;
            model.snapshot.idle_inhibited = false;
            model.snapshot.rail_visible = true;
            model.snapshot.rail_show_telemetry = true;
            model.night_light_enabled = false;

            let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<BackendCommand>();
            let (notif_sig_tx, _notif_sig_rx) = mpsc::unbounded_channel();
            let backend = BackendHandle {
                launch_runtime: None,
                cmd_tx,
                notif_sig_tx,
                brightness: BrightnessController::spawn_with_backend(
                    BrightnessBackend::Unavailable,
                    Duration::ZERO,
                ),
            };
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();
            let (event_tx, _) = broadcast::channel::<DaemonEvent>(16);

            let coord = ShellCoordinator::build(&app, model, backend, ui_tx, event_tx);
            coord.borrow().wallpaper.window.set_visible(false);

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("focus".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(g.model.night_light_enabled);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Balanced);
                assert!(!g.model.snapshot.rail_show_telemetry);
            }

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("gaming".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(!g.model.night_light_enabled);
                assert!(g.model.snapshot.idle_inhibited);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Gaming);
                assert!(!g.model.snapshot.rail_visible);
            }

            handle_ui_event(
                &coord,
                UiEvent::ApplyDesktopMode("presentation".to_string()),
            );
            {
                let g = coord.borrow();
                assert!(g.model.snapshot.dnd_enabled);
                assert!(!g.model.night_light_enabled);
                assert!(g.model.snapshot.idle_inhibited);
                assert!(g.model.snapshot.rail_visible);
                assert!(!g.model.snapshot.rail_show_telemetry);
            }

            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("eco".to_string()));
            {
                let g = coord.borrow();
                assert!(g.model.night_light_enabled);
                assert!(!g.model.snapshot.idle_inhibited);
                assert_eq!(g.model.snapshot.perf_mode, PerfMode::Eco);
            }

            // Ephemeral undo is a safe disk-free no-op that must never panic or double-borrow.
            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("undo".to_string()));
            // Invalid action slug must degrade cleanly as IPC InvalidArgument without panicking.
            handle_ui_event(&coord, UiEvent::ApplyDesktopMode("not-a-mode".to_string()));
        });
    }

    #[test]
    fn sync_niri_cast_snapshot_ignores_inactive_casts() {
        use niridesk_sys::{NiriCast, NiriCastKind, NiriCastTarget};

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.niri.casts.insert(
            1,
            NiriCast {
                stream_id: 1,
                session_id: 1,
                kind: NiriCastKind::PipeWire,
                target: NiriCastTarget::Nothing {},
                is_dynamic_target: true,
                is_active: false,
                pid: None,
                pw_node_id: None,
            },
        );
        sync_niri_cast_snapshot(&mut model);
        assert_eq!(model.snapshot.active_cast_count, 0);
        assert!(!model.snapshot.active_cast_dynamic);
        assert_eq!(model.snapshot.active_cast_summary, None);
    }
}
