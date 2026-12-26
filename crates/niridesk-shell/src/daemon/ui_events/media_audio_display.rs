//! PipeWire volume/sink controls, MPRIS playback, Dynamic Island hover/pin, brightness, Night Light, and OSD events.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::{OsdPayload, ShellSurface, SurfaceAction, UiLocale};

use super::super::ShellCoordinator;
use super::persist_night_light_json;
use crate::state::{BackendCommand, UiEvent};
use crate::surfaces::dynamic_island::{
    IslandOpenTrigger, IslandPillClickOutcome, resolve_rail_pill_click,
};

pub(super) fn handle_media_audio_display_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::SetVolumePercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let clamped = pct.min(max_v);
            guard.model.snapshot.audio_volume_percent = clamped;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetVolumePercent(clamped));
        }
        UiEvent::StepVolume(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let next = (i32::from(guard.model.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, max_v) as u16;
            guard.model.snapshot.audio_volume_percent = next;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.present_osd(&OsdPayload::Volume {
                percent: next,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::StepVolume(delta));
        }
        UiEvent::ToggleMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.audio_muted = !guard.model.snapshot.audio_muted;
            let pct = guard.model.snapshot.audio_volume_percent;
            let muted = guard.model.snapshot.audio_muted;
            guard.rail.sync_from_model(&guard.model);
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.present_osd(&OsdPayload::Volume {
                percent: pct,
                muted,
                device_label: None,
            });
            guard.backend.send(BackendCommand::ToggleMute);
        }
        UiEvent::ToggleMicMute => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.snapshot.mic_muted = !guard.model.snapshot.mic_muted;
            let muted = guard.model.snapshot.mic_muted;
            guard.sync_stage_rail_if_changed();
            guard.present_osd(&OsdPayload::MicMute { muted });
            guard.backend.send(BackendCommand::ToggleMicMute);
        }
        UiEvent::SetOveramp(enabled) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.audio.overamp_enabled = enabled;
            guard.model.user_state.appearance.audio_overamp = enabled;
            if !enabled && guard.model.snapshot.audio_volume_percent > 100 {
                guard.model.snapshot.audio_volume_percent = 100;
            }
            if !guard.model.ephemeral {
                let app_path = niridesk_sys::AppearanceConfigFile::default_path();
                let mut app_cfg = niridesk_sys::AppearanceConfigFile::load_from(&app_path);
                app_cfg.audio_overamp = enabled;
                let _ = app_cfg.save_to(&app_path);
            }
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.backend.send(BackendCommand::SetOveramp(enabled));
        }
        UiEvent::SelectSink(name) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::SelectSink(name));
        }
        UiEvent::SetSinkInputVolume {
            stream_index,
            percent,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let max_v = if guard.model.audio.overamp_enabled {
                150
            } else {
                100
            };
            let clamped = percent.min(max_v);
            if let Some(s) = guard
                .model
                .audio
                .sink_inputs
                .iter_mut()
                .find(|s| s.index == stream_index)
            {
                s.volume_percent = clamped;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
            guard.backend.send(BackendCommand::SetSinkInputVolume {
                stream_index,
                percent: clamped,
            });
        }
        UiEvent::SetSinkInputMute {
            stream_index,
            muted,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if let Some(s) = guard
                .model
                .audio
                .sink_inputs
                .iter_mut()
                .find(|s| s.index == stream_index)
            {
                s.muted = muted;
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
            guard.backend.send(BackendCommand::SetSinkInputMute {
                stream_index,
                muted,
            });
        }
        UiEvent::MoveSinkInput {
            stream_index,
            sink_name,
        } => {
            rc_coord.borrow().backend.send(BackendCommand::MoveSinkInput {
                stream_index,
                sink_name,
            });
        }
        UiEvent::RefreshMprisPlayers => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::RefreshMprisPlayers);
            }
        }
        UiEvent::SelectMprisPlayer(bus_name) => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(BackendCommand::SelectMprisPlayer(bus_name));
            }
        }
        UiEvent::MprisSeek {
            bus_name,
            position_us,
        } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::MprisSeek {
                    bus_name,
                    position_us,
                });
            }
        }
        UiEvent::MprisSeekRelative {
            bus_name,
            offset_us,
        } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::MprisSeekRelative {
                    bus_name,
                    offset_us,
                });
            }
        }
        UiEvent::MprisPlayerControl { bus_name, command } => {
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                guard
                    .backend
                    .send(BackendCommand::MprisPlayerControl { bus_name, command });
            }
        }
        UiEvent::DynamicIslandRailClick => {
            let outcome = {
                let guard = rc_coord.borrow();
                let elapsed_ms = guard
                    .island_opened_at
                    .map_or(u64::MAX, |t| t.elapsed().as_millis() as u64);
                resolve_rail_pill_click(
                    guard.is_dynamic_island_open(),
                    guard.island_open_trigger,
                    elapsed_ms,
                )
            };
            match outcome {
                IslandPillClickOutcome::OpenPinned => {
                    {
                        let mut guard = rc_coord.borrow_mut();
                        guard.cancel_island_hover_timers();
                        guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                    }
                    let _ = ShellCoordinator::set_surface_visibility(
                        rc_coord,
                        &ShellSurface::DynamicIsland,
                        SurfaceAction::Open,
                        false,
                    );
                }
                IslandPillClickOutcome::PromoteHoverToPinned => {
                    {
                        let mut guard = rc_coord.borrow_mut();
                        guard.cancel_island_hover_timers();
                        guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                        let win = guard.dynamic_island.window.clone();
                        guard.present_layer_surface(
                            "niridesk-island",
                            &win,
                            KeyboardMode::Exclusive,
                        );
                        guard.dynamic_island.grab_initial_focus();
                    }
                    ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
                }
                IslandPillClickOutcome::Close => {
                    let _ = ShellCoordinator::set_surface_visibility(
                        rc_coord,
                        &ShellSurface::DynamicIsland,
                        SurfaceAction::Close,
                        false,
                    );
                }
            }
        }
        UiEvent::DynamicIslandRailHover(entered) => {
            let canceled = {
                let mut guard = rc_coord.borrow_mut();
                guard.island_rail_hovered = entered;
                if entered {
                    let prev_close = guard.island_hover_close_timer.take();
                    let can_hover_open = !guard.is_dynamic_island_open()
                        && guard.open_interactive.is_empty()
                        && guard.model.mpris.is_some()
                        && guard.island_hover_open_timer.is_none();
                    if can_hover_open {
                        let weak = Rc::downgrade(rc_coord);
                        let src =
                            glib::timeout_add_local_once(Duration::from_millis(180), move || {
                                let Some(strong) = weak.upgrade() else {
                                    return;
                                };
                                let should_open = {
                                    let mut g = strong.borrow_mut();
                                    g.island_hover_open_timer = None;
                                    let ok = g.island_rail_hovered
                                        && !g.is_dynamic_island_open()
                                        && g.open_interactive.is_empty()
                                        && g.model.mpris.is_some();
                                    if ok {
                                        g.island_open_trigger = Some(IslandOpenTrigger::Hover);
                                    }
                                    ok
                                };
                                if should_open {
                                    let _ = ShellCoordinator::set_surface_visibility(
                                        &strong,
                                        &ShellSurface::DynamicIsland,
                                        SurfaceAction::Open,
                                        false,
                                    );
                                }
                            });
                        guard.island_hover_open_timer = Some(src);
                    }
                    prev_close
                } else {
                    let prev_open = guard.island_hover_open_timer.take();
                    let should_schedule_close = guard.is_dynamic_island_open()
                        && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                        && !guard.dynamic_island.is_pointer_inside()
                        && !guard.dynamic_island.is_scrubbing()
                        && guard.island_hover_close_timer.is_none();
                    if should_schedule_close {
                        let weak = Rc::downgrade(rc_coord);
                        let src =
                            glib::timeout_add_local_once(Duration::from_millis(320), move || {
                                let Some(strong) = weak.upgrade() else {
                                    return;
                                };
                                let still_close = {
                                    let mut g = strong.borrow_mut();
                                    g.island_hover_close_timer = None;
                                    g.is_dynamic_island_open()
                                        && g.island_open_trigger == Some(IslandOpenTrigger::Hover)
                                        && !g.island_rail_hovered
                                        && !g.dynamic_island.is_pointer_inside()
                                        && !g.dynamic_island.is_scrubbing()
                                };
                                if still_close {
                                    let _ = ShellCoordinator::set_surface_visibility(
                                        &strong,
                                        &ShellSurface::DynamicIsland,
                                        SurfaceAction::Close,
                                        false,
                                    );
                                }
                            });
                        guard.island_hover_close_timer = Some(src);
                    }
                    prev_open
                }
            };
            if let Some(src) = canceled {
                src.remove();
            }
        }
        UiEvent::DynamicIslandSurfaceHover(entered) => {
            let canceled = {
                let mut guard = rc_coord.borrow_mut();
                if entered {
                    guard.island_hover_close_timer.take()
                } else {
                    let should_schedule_close = guard.is_dynamic_island_open()
                        && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                        && !guard.island_rail_hovered
                        && !guard.dynamic_island.is_pointer_inside()
                        && !guard.dynamic_island.is_scrubbing()
                        && guard.island_hover_close_timer.is_none();
                    if should_schedule_close {
                        let weak = Rc::downgrade(rc_coord);
                        let src =
                            glib::timeout_add_local_once(Duration::from_millis(280), move || {
                                let Some(strong) = weak.upgrade() else {
                                    return;
                                };
                                let still_close = {
                                    let mut g = strong.borrow_mut();
                                    g.island_hover_close_timer = None;
                                    g.is_dynamic_island_open()
                                        && g.island_open_trigger == Some(IslandOpenTrigger::Hover)
                                        && !g.island_rail_hovered
                                        && !g.dynamic_island.is_pointer_inside()
                                        && !g.dynamic_island.is_scrubbing()
                                };
                                if still_close {
                                    let _ = ShellCoordinator::set_surface_visibility(
                                        &strong,
                                        &ShellSurface::DynamicIsland,
                                        SurfaceAction::Close,
                                        false,
                                    );
                                }
                            });
                        guard.island_hover_close_timer = Some(src);
                    }
                    None
                }
            };
            if let Some(src) = canceled {
                src.remove();
            }
        }
        UiEvent::DynamicIslandPromotePin => {
            let promoted = {
                let mut guard = rc_coord.borrow_mut();
                guard.cancel_island_hover_timers();
                if guard.is_dynamic_island_open()
                    && guard.island_open_trigger == Some(IslandOpenTrigger::Hover)
                {
                    guard.island_open_trigger = Some(IslandOpenTrigger::PinnedClick);
                    let win = guard.dynamic_island.window.clone();
                    guard.present_layer_surface("niridesk-island", &win, KeyboardMode::Exclusive);
                    true
                } else {
                    false
                }
            };
            if promoted {
                ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            }
        }
        UiEvent::SetBrightnessPercent(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let clamped = guard.backend.brightness.set_percent(pct);
            guard.model.snapshot.brightness_percent = clamped;
            guard.sync_stage_rail_if_changed();
            guard.quick_deck.sync_sliders_only(&guard.model);
        }
        UiEvent::StepBrightness(delta) => {
            let mut guard = rc_coord.borrow_mut();
            let next = guard.backend.brightness.step(delta);
            guard.model.snapshot.brightness_percent = next;
            guard.sync_stage_rail_if_changed();
            let out_name = guard.backend.brightness.output_name().map(str::to_string);
            guard.quick_deck.sync_sliders_only(&guard.model);
            guard.present_osd(&OsdPayload::Brightness {
                percent: next,
                output_name: out_name,
            });
        }
        UiEvent::BrightnessUpdated(pct) => {
            let mut guard = rc_coord.borrow_mut();
            let clamped = pct.min(100);
            guard.model.snapshot.brightness_percent = clamped;
            guard.sync_stage_rail_if_changed();
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_sliders_only(&guard.model);
            }
        }
        UiEvent::ToggleNightLight => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.night_light_enabled = !guard.model.night_light_enabled;
            let en = guard.model.night_light_enabled;
            let kelvin = guard.model.night_light_kelvin;
            let loc = guard.model.locale();
            guard.model.user_state.night_light.enabled = en;
            guard.model.user_state.night_light.kelvin = kelvin.clamp(2500, 6500) as u16;
            if !guard.model.ephemeral {
                persist_night_light_json(&guard.model.user_state.night_light);
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard
                .backend
                .send(BackendCommand::SetNightLight { enabled: en, kelvin });
            let label = match (en, loc) {
                (true, UiLocale::ZhCn) => format!("{kelvin}K 护眼夜览已开启"),
                (false, UiLocale::ZhCn) => "护眼夜览已关闭".to_string(),
                (true, UiLocale::EnUs) => format!("{kelvin}K Night Light Enabled"),
                (false, UiLocale::EnUs) => "Night Light Disabled".to_string(),
            };
            guard.present_osd(&OsdPayload::Custom {
                icon: "weather-clear-night-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::SetNightLight { enabled, kelvin } => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.night_light_enabled = enabled;
            if let Some(k) = kelvin {
                guard.model.night_light_kelvin = k.clamp(2500, 6500);
            }
            let eff_kelvin = guard.model.night_light_kelvin;
            guard.model.user_state.night_light.enabled = enabled;
            guard.model.user_state.night_light.kelvin = eff_kelvin as u16;
            if !guard.model.ephemeral {
                persist_night_light_json(&guard.model.user_state.night_light);
            }
            if guard.is_quick_deck_open() {
                guard.quick_deck.sync_from_model(&guard.model);
            } else {
                guard.quick_deck_dirty = true;
            }
            guard.backend.send(BackendCommand::SetNightLight {
                enabled,
                kelvin: eff_kelvin,
            });
        }
        UiEvent::ShowOsd(payload) => {
            rc_coord.borrow_mut().present_osd(&payload);
        }
        _ => {}
    }
}
