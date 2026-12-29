//! Incoming async backend snapshots, Polkit/Passkey completions, Stage bridge actions, and hot reloads.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::OsdPayload;

use super::super::ipc_dispatch;
use super::super::passkey_events;
use super::super::stage_rail_bridge::{handle_stage_rail_action, schedule_or_cancel_eco_idle_trim};
use super::super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::super::theme_engine::preferences::Edits;
use super::super::{STUDIO_APP_ID, ShellCoordinator};
use super::{retire_polkit_locked, sync_niri_cast_snapshot};
use crate::state::{BackendCommand, OmniMode, UiEvent};

pub(super) fn handle_backend_update_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::NiriUpdated(niri_live) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.active_workspace_id = niri_live.focused_workspace().map(|w| w.id);
            guard.model.snapshot.running_window_count =
                u32::try_from(niri_live.windows.len()).unwrap_or(u32::MAX);
            guard.model.paste.observe(&niri_live);
            if let Some(win) = niri_live.focused_window() {
                guard.model.snapshot.focused_app_id = win.app_id.clone();
                guard.model.snapshot.focused_title = win.title.clone();
            } else {
                guard.model.snapshot.focused_app_id = None;
                guard.model.snapshot.focused_title = None;
            }

            if !guard.model.ephemeral {
                let has_studio = niri_live
                    .windows
                    .values()
                    .any(|w| {
                        w.app_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
                    });
                if has_studio {
                    guard.studio_seen_on_niri = true;
                    guard.studio_logical_open = true;
                    guard.open_interactive.insert("niridesk-studio".to_string());
                } else if guard.studio_seen_on_niri {
                    guard.studio_seen_on_niri = false;
                    guard.studio_logical_open = false;
                    guard.open_interactive.remove("niridesk-studio");
                }
            }

            let prev_focused_out = guard
                .model
                .niri
                .focused_workspace()
                .and_then(|w| w.output.clone());
            let next_focused_out = niri_live
                .focused_workspace()
                .and_then(|w| w.output.clone());
            let outputs_changed = prev_focused_out != next_focused_out;
            // A stale session must not survive a reconnect or an incomplete
            // event. Never redraw the sharing popup on unrelated window events.
            let previous = &guard.model.niri;
            let casts_changed = previous.connected != niri_live.connected
                || previous.cast_origin != niri_live.cast_origin
                || previous.casts != niri_live.casts;
            let lost_sharing = casts_changed
                && !guard.model.ephemeral
                && !previous.casts.is_empty()
                && (previous.connected != niri_live.connected
                    || previous.cast_origin != niri_live.cast_origin)
                && niri_live.review_casts().is_err();
            guard.model.niri = niri_live;
            sync_niri_cast_snapshot(&mut guard.model);
            if outputs_changed {
                guard.sync_stage_output_policy();
            }
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard.sync_snapshot_surfaces();
            guard.rail.sync_from_model(&guard.model);
            if casts_changed {
                guard.rail.sync_cast_menu_if_open(&guard.model);
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_sharing(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            guard.stage_rail_dirty = true;
            if guard.is_omniray_open() && guard.omniray.current_mode() == OmniMode::Windows {
                guard.omniray.refresh_results(&guard.model);
            }
            drop(guard);
            if lost_sharing {
                super::casts::lost_connection(rc_coord);
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::AudioUpdated(snap) => super::audio::receive(rc_coord, snap, None),
        UiEvent::AudioCompleted { action, outcome } => {
            super::audio::receive(rc_coord, outcome.snapshot, Some((action, outcome.result)))
        }
        UiEvent::NetworkUpdated {
            status,
            access_points,
        } => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.network_status = status;
                guard.model.wifi_aps = access_points;
                guard.model.wifi_scanning = false;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::BluetoothUpdated(bt_snap) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.bluetooth = bt_snap;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
                if !guard.model.ephemeral {
                    guard.last_wireless_refresh = Some(Instant::now());
                    guard.backend.send(BackendCommand::RefreshWirelessBatteries);
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::WirelessBatteriesUpdated(wb_snap) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.wireless_batteries = wb_snap;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::MprisUpdated(track_opt) => {
            let need_prog_timer = {
                let mut guard = rc_coord.borrow_mut();
                guard.model.mpris_synced_at = track_opt.as_ref().map(|_| Instant::now());
                guard.model.mpris = track_opt;
                guard.rail.sync_from_model(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
                if guard.is_dynamic_island_open() {
                    guard.dynamic_island.sync_from_model(&guard.model);
                } else {
                    guard.dynamic_island_dirty = true;
                }
                !guard.model.ephemeral
                    && guard.is_rail_open()
                    && guard.model.mpris.as_ref().is_some_and(|t| {
                        t.status == niridesk_sys::MprisPlaybackStatus::Playing
                            && t.length_us.is_some_and(|l| l > 0)
                    })
            };
            ShellCoordinator::sync_island_rail_progress_timer(rc_coord, need_prog_timer);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::MprisPlayersUpdated(tracks) => {
            let guard = rc_coord.borrow();
            guard
                .quick_deck
                .update_mpris_players(tracks.clone(), &guard.model);
            guard
                .dynamic_island
                .update_mpris_players(tracks, &guard.model);
        }
        UiEvent::HardwareSampled(tele) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.model.telemetry = Some(tele);
                guard.rail.sync_telemetry(&guard.model);
                guard.stage_rail_dirty = true;
                if guard.is_quick_deck_open() {
                    guard.quick_deck.sync_from_model(&guard.model);
                } else {
                    guard.quick_deck_dirty = true;
                }
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::WaylandClipboardCaptured { mime_type, packet } => {
            if let Some(data) = std::sync::Arc::into_inner(packet) {
                rc_coord.borrow_mut().ingest_clipboard_bytes(mime_type, data.into_vec());
            }
        }
        UiEvent::ClipboardInvalidated(_) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.paste.cancel();
            guard.model.store.publish_revision.advance();
        }
        UiEvent::TextPublished { revision, packet, notice } => {
            let mut guard = rc_coord.borrow_mut();
            if guard.model.store.publish_revision.current(revision)
                && let Some(data) = std::sync::Arc::into_inner(packet)
            {
                guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_owned(), data.into_vec());
                if let Some(notice) = notice {
                    guard.present_osd(&notice);
                }
            }
        }
        UiEvent::PolkitPromptRequested(prompt) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(prev_cookie) = guard.polkit.active_cookie()
                    && prev_cookie != prompt.cookie
                {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: prev_cookie });
                }
                let win = guard.polkit.window.clone();
                if guard.polkit_locale_dirty {
                    let loc = guard.model.locale();
                    guard.polkit.set_locale(loc);
                    guard.polkit_locale_dirty = false;
                }
                guard.polkit.populate_prompt(prompt);
                guard.open_interactive.insert("niridesk-polkit".to_string());
                guard.present_layer_surface("niridesk-polkit", &win, KeyboardMode::Exclusive);
                guard.polkit.grab_initial_focus();
                guard.sync_snapshot_surfaces();
                guard.sync_compositor_blur_all();
            }
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
        }
        UiEvent::PolkitPromptCancelled(cookie) => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                if guard.polkit.matches_cookie(&cookie) {
                    Some(retire_polkit_locked(&mut guard))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
            }
        }
        UiEvent::PolkitAuthFinished {
            cookie,
            authorized,
            error_message,
        } => {
            let pending = {
                let mut guard = rc_coord.borrow_mut();
                let should_close =
                    guard
                        .polkit
                        .handle_auth_finished(&cookie, authorized, error_message.as_deref());
                if should_close {
                    Some(retire_polkit_locked(&mut guard))
                } else {
                    None
                }
            };
            if let Some((seq, win)) = pending {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
            }
        }
        UiEvent::PasskeyPromptRequested(req) => {
            passkey_events::handle_passkey_prompt_requested(rc_coord, req);
        }
        UiEvent::PasskeyPromptCancelled(request_id) => {
            passkey_events::handle_passkey_prompt_cancelled(rc_coord, request_id);
        }
        UiEvent::SubmitPasskeyAuth { request_id, secret } => {
            passkey_events::handle_submit_passkey_auth(rc_coord, request_id, secret);
        }
        UiEvent::CancelPasskeyPrompt { request_id } => {
            passkey_events::handle_cancel_passkey_prompt(rc_coord, request_id);
        }
        UiEvent::PasskeyAuthFinished {
            request_id,
            authorized,
            error_message,
        } => {
            passkey_events::handle_passkey_auth_finished(
                rc_coord,
                request_id,
                authorized,
                error_message,
            );
        }
        UiEvent::PerfOutcomeApplied {
            mode,
            recommended_dnd,
        } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.perf_mode = mode;
            if let Some(dnd) = recommended_dnd {
                guard.model.snapshot.dnd_enabled = dnd;
                if dnd {
                    guard.toast.clear_all();
                }
                if guard.is_surface_key_open("niridesk-notifications") {
                    guard.notif_drawer.sync_header_only(&guard.model);
                } else {
                    guard.notif_drawer_dirty = true;
                }
            }
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
        }
        UiEvent::DesktopAppsUpdated(apps) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.desktop_apps = apps;
            guard.model.desktop_apps_gen = guard.model.desktop_apps_gen.wrapping_add(1);
            guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
            guard
                .omniray
                .sync_desktop_apps_icons(&guard.model.desktop_apps);
            if guard.is_omniray_open()
                && matches!(guard.omniray.current_mode(), OmniMode::Apps | OmniMode::Windows)
            {
                guard.omniray.refresh_results(&guard.model);
            }
            guard.rail.sync_from_model(&guard.model);
        }
        UiEvent::MonitorsChanged => {
            rc_coord.borrow_mut().handle_monitors_changed();
        }
        UiEvent::StageRailStateChanged { active } => {
            rc_coord.borrow_mut().handle_stage_rail_lifecycle(active);
        }
        UiEvent::StageRailAction(action) => {
            handle_stage_rail_action(rc_coord, action);
        }
        UiEvent::StageNeedTrayIcon {
            item_id,
            icon_hash,
            target_px,
        } => {
            rc_coord
                .borrow_mut()
                .handle_stage_need_tray_icon(&item_id, icon_hash, target_px);
        }
        UiEvent::StageTooltipPush(tip_opt) => {
            let guard = rc_coord.borrow();
            if guard.stage_tooltip_delegated() {
                let req = match tip_opt {
                    Some(state) => niridesk_ipc::stage::StageRequest::ShowTooltip {
                        state: Box::new(state),
                    },
                    None => niridesk_ipc::stage::StageRequest::HideTooltip,
                };
                guard
                    .backend
                    .send(BackendCommand::StageRequest(Box::new(req)));
            }
        }
        UiEvent::SetStageUiResidencePolicy(policy) => {
            {
                let mut guard = rc_coord.borrow_mut();
                guard.residence_policy = policy;
                let mut edits = Edits::appearance();
                edits.update(
                    "stage_ui_residence",
                    &mut guard.model.user_state.appearance.stage_ui_residence,
                    policy.as_str().to_string(),
                );
                guard.persist_preferences(edits);
            }
            schedule_or_cancel_eco_idle_trim(rc_coord);
        }
        UiEvent::ReloadNotificationRules => {
            let guard = rc_coord.borrow();
            if !guard.model.request_rules(true) {
                guard.storage_warning(
                    "规则已保存，暂未刷新。请在设置中重新载入通知规则。",
                    "Rules were saved. Reload them in settings to apply the change.",
                );
            }
        }
        UiEvent::ReloadRailLayout => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                guard.model.rail_layout = niridesk_sys::RailLayoutConfig::load_from(
                    &niridesk_sys::default_rail_layout_path(),
                );
            }
            let cfg_boxed = Box::new(guard.model.rail_layout.clone());
            guard
                .backend
                .send(BackendCommand::ReloadRailLayout(cfg_boxed));
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
        }
        UiEvent::RailCapsulesEvaluated(caps) => {
            let mut guard = rc_coord.borrow_mut();
            if guard.model.evaluated_rail_capsules != caps {
                guard.model.evaluated_rail_capsules = caps;
                guard.rail.sync_custom_capsules(&guard.model);
                guard.sync_stage_rail_if_changed();
            }
        }
        UiEvent::NiriConfigReloadFailed(err) => {
            let guard = rc_coord.borrow();
            if !ipc_dispatch::is_sub_osd_suppressed() {
                let loc = guard.model.locale();
                let prefix = niridesk_design::tr(
                    loc,
                    "Niri 配置重载失败：",
                    "Niri config reload failed: ",
                );
                guard.present_osd(&OsdPayload::Custom {
                    icon: "dialog-warning-symbolic".to_string(),
                    label: format!("{prefix}{err}"),
                    progress: None,
                });
            }
        }
        _ => {}
    }
}
