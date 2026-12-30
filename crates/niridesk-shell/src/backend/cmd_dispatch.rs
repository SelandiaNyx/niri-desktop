//! Exhaustive `BackendCommand` dispatcher invoked by `worker::run_backend_worker`.
//!
//! Routes commands from the GTK4 main loop to the owning subsystem inside [`BackendRuntime`].
//! Does NOT own event-loop polling, ticker scheduling, or resource teardown: on
//! `BackendCommand::Shutdown(ack_tx)` it returns `Some(ack_tx)` so `worker` runs ordered
//! shutdown and acknowledges completion.
//!
//! ## Safety & Isolation Boundaries
//! - Honors `rt.ephemeral` guards on host-mutating operations (wireless battery probes, Niri
//!   config reloads, power timers, perf policy reloads, desktop-app refreshes, wallpaper display
//!   reloads, and rail capsule workers).
//! - Validates `card_id` via `niridesk_ipc::is_valid_studio_card_id` before opening Studio cards.

use std::time::Duration;

use niridesk_ipc::is_valid_studio_card_id;
use tokio::sync::oneshot;

use crate::state::BackendCommand;

use super::launchers::{spawn_color_pick, spawn_screen_ocr, start_ai_stream};
use super::rail_capsule::spawn_or_stop_rail_capsule_worker;
use super::worker::BackendRuntime;

/// Execute a single [`BackendCommand`] against `rt`.
///
/// Returns `Some(ack_tx)` exclusively for [`BackendCommand::Shutdown`], signaling the caller
/// to tear down backend subsystems, send the acknowledgement, and exit the worker loop.
pub(super) async fn dispatch_backend_command(
    rt: &mut BackendRuntime,
    cmd: BackendCommand,
) -> Option<oneshot::Sender<()>> {
    match cmd {
        BackendCommand::FocusWorkspaceId(id) => rt.telemetry.focus_workspace_id(id).await,
        BackendCommand::FocusWorkspaceIndex(idx) => rt.telemetry.focus_workspace_index(idx).await,
        BackendCommand::StepWorkspace(dir) => rt.telemetry.step_workspace(dir).await,
        BackendCommand::FocusWindow(win_id) => {
            if rt.telemetry.is_studio_window(win_id) {
                rt.studio
                    .wait_pending_forward(Duration::from_millis(600))
                    .await;
            }
            rt.telemetry.focus_window(win_id).await;
        }
        BackendCommand::CloseWindow(win_id) => rt.telemetry.close_window(win_id).await,
        BackendCommand::ToggleOverview => rt.telemetry.toggle_overview().await,
        BackendCommand::WorkspaceRename { name, workspace } => {
            rt.telemetry.workspace_rename(name, workspace).await;
        }
        BackendCommand::WorkspaceClearName { workspace } => {
            rt.telemetry.workspace_clear_name(workspace).await;
        }
        BackendCommand::ApplyAudio(change) => rt.audio_disp.apply_audio(change),
        BackendCommand::SetOveramp(enabled) => rt.audio_disp.set_overamp(enabled).await,
        BackendCommand::SetNightLight { enabled, kelvin } => {
            rt.audio_disp.set_night_light(enabled, kelvin);
        }
        BackendCommand::RequestWifiScan(revision) => rt.dbus.request_wifi_scan(revision),
        BackendCommand::RefreshNetwork => rt.dbus.refresh_network(),
        BackendCommand::RefreshBluetooth => rt.dbus.refresh_bluetooth().await,
        BackendCommand::RefreshWirelessBatteries => {
            if !rt.ephemeral {
                rt.wireless_prober.trigger(rt.dbus.latest_bt_rx());
            }
        }
        BackendCommand::Performance(request) => rt.telemetry.request_performance(request),
        BackendCommand::ReviewIdle { change, reply } => {
            if !reply.is_closed() {
                let owner = rt.telemetry.idle_owner();
                let actual = if rt.ephemeral {
                    None
                } else {
                    rt.dbus.review_idle(owner, change).await
                };
                // A lost logind pipe must not silently keep timers disabled.
                rt.telemetry
                    .publish_idle_owner(actual.unwrap_or(niridesk_ipc::SceneAwake::Available));
                let _ = reply.send(actual);
            }
        }
        BackendCommand::MediaControl(command) => rt.dbus.media_control(command).await,
        BackendCommand::RefreshMpris => rt.dbus.refresh_mpris().await,
        BackendCommand::RefreshMprisPlayers => rt.audio_disp.refresh_mpris_players().await,
        BackendCommand::SelectMprisPlayer(bus_name) => {
            rt.audio_disp.select_mpris_player(bus_name).await;
        }
        BackendCommand::MprisSeek {
            bus_name,
            position_us,
        } => {
            rt.audio_disp
                .seek_mpris_position(bus_name, position_us)
                .await;
        }
        BackendCommand::MprisSeekRelative {
            bus_name,
            offset_us,
        } => {
            rt.audio_disp.seek_mpris_relative(bus_name, offset_us).await;
        }
        BackendCommand::MprisPlayerControl { bus_name, command } => {
            rt.audio_disp
                .dispatch_mpris_command(bus_name, command)
                .await;
        }
        BackendCommand::SampleHardwareOnce => rt.telemetry.sample_hardware_once(),
        BackendCommand::PublishClipboard {
            mime_type,
            packet,
            intent,
        } => {
            rt.telemetry.publish_clipboard(mime_type, packet, intent);
        }
        BackendCommand::ClearWaylandClipboard => rt.telemetry.clear_clipboard(),
        BackendCommand::ReloadNiriConfig => {
            if !rt.ephemeral {
                rt.telemetry.reload_niri_config().await;
            }
        }
        BackendCommand::ReloadPowerTimers => {
            if !rt.ephemeral {
                rt.telemetry.reload_power_timers();
            }
        }
        BackendCommand::ReloadPerformancePolicy => rt.telemetry.reload_performance_policy(),
        BackendCommand::ReloadRailLayout(generation, cfg) => {
            spawn_or_stop_rail_capsule_worker(
                generation,
                &cfg,
                rt.ephemeral,
                &rt.ui_tx,
                &mut rt.rail_capsule_task,
            );
        }
        BackendCommand::RefreshDesktopApps => {
            if !rt.ephemeral {
                rt.telemetry.refresh_desktop_apps_now().await;
            }
        }
        BackendCommand::OpenStudio(tab_opt) => {
            rt.studio
                .open(tab_opt, None, rt.telemetry.has_studio_window());
        }
        BackendCommand::OpenStudioCard { tab, card_id } => {
            if is_valid_studio_card_id(&card_id) {
                rt.studio
                    .open(Some(tab), Some(&card_id), rt.telemetry.has_studio_window());
            }
        }
        BackendCommand::OpenStudioWelcome => {
            rt.studio.open_welcome(rt.telemetry.has_studio_window());
        }
        BackendCommand::CloseStudio => rt.studio.close(),
        BackendCommand::WallpaperReviewed { revision, intent, reply } => {
            if rt.ephemeral || reply.is_closed() { return None; }
            rt.telemetry.refresh_wallpaper_outputs().await;
            rt.telemetry.reload_performance_policy();
            let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
            rt.wallpaper.reviewed(revision, intent, reply, &env).await;
        }
        BackendCommand::WallpaperSelect { choice, request, reply } => {
            let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
            rt.wallpaper.select(choice, request, reply, &env).await;
        }
        BackendCommand::WallpaperReloadDisplay { reply } => {
            if !rt.ephemeral && !reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
                rt.telemetry.refresh_wallpaper_outputs().await;
                rt.telemetry.reload_performance_policy();
                let env = rt.telemetry.wallpaper_env(rt.audio_disp.audio(), rt.audio_disp.latest_snap());
                let result = rt.wallpaper.reload_display(&env).await;
                if let Some(tx) = reply { let _ = tx.send(result); }
            }
        }
        BackendCommand::StageSyncWindowAdjacent(adjacent) => {
            rt.wallpaper.sync_stage_window_adjacent(adjacent).await;
        }
        BackendCommand::StageSyncTheme(req) => rt.wallpaper.sync_stage_theme(&req).await,
        BackendCommand::StageOutputs { focused, activated } => {
            rt.placement.follow(&rt.wallpaper, focused, activated).await;
        }
        BackendCommand::RailPlacement { revision, apply, reply } => {
            rt.placement.review(&rt.wallpaper, revision, apply, reply).await;
        }
        BackendCommand::StageRequest(req) => rt.wallpaper.send_stage_request(&req).await,
        BackendCommand::StageSyncRailState(state) => {
            rt.wallpaper.sync_stage_rail_state(&state).await
        }
        BackendCommand::StageUploadTrayIcon {
            icon_hash,
            width,
            height,
            rgba_b64,
        } => {
            rt.wallpaper
                .upload_stage_tray_icon(icon_hash, width, height, rgba_b64)
                .await;
        }
        BackendCommand::ToggleScreenRecord => {
            rt.screen_recorder.dispatch(niridesk_ipc::DaemonRequest::ScreenRecordToggle, None);
        }
        BackendCommand::RecordingCall { request, reply } => {
            rt.screen_recorder.dispatch(*request, Some(reply));
        }
        BackendCommand::PrepareRecordingShutdown(reply) => {
            let _ = reply.send(rt.screen_recorder.begin_shutdown());
        }
        BackendCommand::RunScreenOcr {
            preferred_lang,
            delay_ms,
        } => spawn_screen_ocr(rt.ephemeral, preferred_lang, delay_ms, &rt.ui_tx),
        BackendCommand::RunColorPick { delay_ms } => {
            spawn_color_pick(rt.ephemeral, delay_ms, &rt.ui_tx);
        }
        cmd @ (BackendCommand::TrayActivate { .. }
        | BackendCommand::TraySecondaryActivate { .. }
        | BackendCommand::TrayContextMenu { .. }
        | BackendCommand::TrayScroll { .. }
        | BackendCommand::TrayFetchMenu { .. }
        | BackendCommand::TrayMenuClick { .. }) => rt.dbus.handle_tray_command(cmd),
        BackendCommand::StartAiStream {
            cancel,
            request_id,
            conversation_id,
            settings,
            messages,
        } => start_ai_stream(
            cancel,
            request_id,
            conversation_id,
            settings,
            messages,
            &rt.ui_tx,
        ),
        BackendCommand::ExecutePower(kind) => rt.dbus.execute_power(kind, &rt.locker).await,
        BackendCommand::AuthenticatePolkit {
            username,
            cookie,
            password,
        } => rt.dbus.authenticate_polkit(username, cookie, password),
        BackendCommand::CancelPolkit { cookie } => rt.dbus.cancel_polkit(cookie),
        BackendCommand::Shutdown(ack_tx) => return Some(ack_tx),
    }
    None
}
