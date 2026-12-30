//! Exhaustive `DaemonRequest` RPC handler for the in-process mock shell daemon.
//!
//! Does NOT own D-Bus service setup ([`super::dbus_mocks`]) or state types ([`super::state`]).

use std::sync::Arc;
use std::time::Instant;

use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, ErrorCode, MonkeyAction, PROTOCOL_VERSION,
    ShellSurface, SurfaceAction,
};
use tokio::sync::{Mutex, broadcast};

use super::state::MockDaemonState;

fn toggle(guard: &mut MockDaemonState, surface: ShellSurface) -> DaemonResponse {
    DaemonResponse::SurfaceState {
        surface: surface.namespace().to_owned(),
        visible: guard.set_surface_visibility(&surface, SurfaceAction::Toggle),
    }
}

pub(super) async fn handle_mock_request(
    state: &Arc<Mutex<MockDaemonState>>,
    events: &broadcast::Sender<DaemonEvent>,
    req: DaemonRequest,
) -> DaemonResponse {
    let t0 = Instant::now();
    let mut guard = state.lock().await;

    match req {
        DaemonRequest::Ping => DaemonResponse::Pong {
            pid: guard.snapshot.daemon_pid,
            protocol_version: PROTOCOL_VERSION,
            timestamp_ns: u64::try_from(guard.started_at.elapsed().as_nanos()).unwrap_or(0),
        },
        DaemonRequest::Surface { surface, action } => {
            let visible = guard.set_surface_visibility(&surface, action);
            let ns = surface.namespace().to_string();
            let _ = events.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: ns.clone(),
                visible,
            });
            DaemonResponse::SurfaceState {
                surface: ns,
                visible,
            }
        }
        DaemonRequest::Launcher => toggle(&mut guard, ShellSurface::Launcher),
        DaemonRequest::Clipboard => toggle(&mut guard, ShellSurface::Clipboard),
        DaemonRequest::ClipboardClear => {
            guard.clipboard_ring.clear();
            DaemonResponse::Ack {
                message: "clipboard cleared".to_string(),
            }
        }
        DaemonRequest::QuickDeck => toggle(&mut guard, ShellSurface::QuickDeck),
        DaemonRequest::AiDrawer => {
            let visible =
                guard.set_surface_visibility(&ShellSurface::AiDrawer, SurfaceAction::Toggle);
            let _ = events.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-ai".to_string(),
                visible,
            });
            DaemonResponse::SurfaceState {
                surface: "niridesk-ai".to_string(),
                visible,
            }
        }
        DaemonRequest::Studio(tab) => toggle(&mut guard, ShellSurface::Studio(tab)),
        DaemonRequest::Notifications => toggle(&mut guard, ShellSurface::Notifications),
        DaemonRequest::NotificationsClear => {
            guard.notifications.clear();
            guard.snapshot.unread_notifications = 0;
            guard.transient_toast_active = false;
            DaemonResponse::Ack {
                message: "notifications cleared".to_string(),
            }
        }
        DaemonRequest::DoNotDisturbToggle => {
            guard.snapshot.dnd_enabled = !guard.snapshot.dnd_enabled;
            if guard.snapshot.dnd_enabled {
                guard.transient_toast_active = false;
            }
            DaemonResponse::Ack {
                message: format!("dnd={}", guard.snapshot.dnd_enabled),
            }
        }
        DaemonRequest::PowerMenu => toggle(&mut guard, ShellSurface::PowerMenu),
        DaemonRequest::Osd(payload) => {
            let _ = guard.set_surface_visibility(
                &ShellSurface::Osd(payload.clone()),
                SurfaceAction::Open,
            );
            let _ = events.send(DaemonEvent::OsdTriggered(payload));
            DaemonResponse::SurfaceState {
                surface: "niridesk-osd".to_string(),
                visible: true,
            }
        }
        DaemonRequest::BarToggle => {
            guard.snapshot.rail_visible = !guard.snapshot.rail_visible;
            DaemonResponse::BarState {
                visible: guard.snapshot.rail_visible,
            }
        }
        DaemonRequest::SetDockEdge { edge } => {
            guard.snapshot.rail_edge = edge;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("rail_edge={}", edge.as_slug()),
            }
        }
        DaemonRequest::SetRailStyle {
            style,
            show_telemetry,
        } => {
            guard.snapshot.rail_style = style;
            if let Some(show) = show_telemetry {
                guard.snapshot.rail_show_telemetry = show;
            }
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!(
                    "rail_style={} telemetry={}",
                    style.as_slug(),
                    guard.snapshot.rail_show_telemetry
                ),
            }
        }
        DaemonRequest::SetLocale { locale } => {
            guard.snapshot.locale = locale;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("locale={}", locale.as_code()),
            }
        }
        DaemonRequest::ScreenRecordToggle => {
            guard.snapshot.recording_active = !guard.snapshot.recording_active;
            guard.sync_snapshot_surfaces();
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("recording_active={}", guard.snapshot.recording_active),
            }
        }
        DaemonRequest::OcrCapture => {
            if let Some(item) = guard.ingest_clipboard(
                "text/plain;charset=utf-8".to_string(),
                b"NiriDesk OCR".to_vec(),
            ) {
                let _ = events.send(DaemonEvent::ClipboardUpdated {
                    entry_id: guard.clipboard_ring.len() as i64,
                    mime_type: item.mime_type,
                    preview: item.preview,
                });
            }
            DaemonResponse::Ack {
                message: "ocr captured".to_string(),
            }
        }
        DaemonRequest::WallpaperCycle => DaemonResponse::Ack {
            message: "wallpaper cycled".to_string(),
        },
        DaemonRequest::WallpaperSet { path } => {
            guard.snapshot.wallpaper_path = Some(path);
            DaemonResponse::Ack {
                message: "wallpaper updated".to_string(),
            }
        }
        DaemonRequest::WallpaperReloadDisplay => DaemonResponse::Ack {
            message: "wallpaper display updated".to_string(),
        },
        DaemonRequest::PerfCycle => {
            guard.snapshot.perf_mode = guard.snapshot.perf_mode.next();
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfSet { mode, auto_enabled } => {
            guard.snapshot.perf_mode = mode;
            if let Some(a) = auto_enabled {
                guard.snapshot.perf_auto = a;
            }
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfToggleAuto => {
            guard.snapshot.perf_auto = !guard.snapshot.perf_auto;
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::PerfSetAuto { enabled } => {
            guard.snapshot.perf_auto = enabled;
            let mode = guard.snapshot.perf_mode;
            let auto_enabled = guard.snapshot.perf_auto;
            let _ = events.send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
            DaemonResponse::PerfState { mode, auto_enabled }
        }
        DaemonRequest::IdleToggle => {
            guard.snapshot.idle_inhibited = !guard.snapshot.idle_inhibited;
            let inhibited = guard.snapshot.idle_inhibited;
            let _ = events.send(DaemonEvent::IdleInhibitChanged { inhibited });
            DaemonResponse::IdleState { inhibited }
        }
        DaemonRequest::ReloadTheme {
            preset,
            dark,
            eye_care,
            corner_profile,
            rail_edge,
            locale,
            opacity_override,
            font_scale,
            reduced_motion: _,
            clear_opacity_override: _,
            dynamic_palette: _,
            wallpaper_seed: _,
            dynamic_variant: _,
            optical_frost_ring: _,
            hue_nudge_deg: _,
            chroma_scale: _,
        } => match guard.apply_theme_v2(
            preset.as_deref(),
            dark,
            eye_care.as_deref(),
            corner_profile.as_deref(),
            rail_edge,
            locale,
            opacity_override,
            font_scale,
        ) {
            Ok(()) => {
                let _ = events.send(DaemonEvent::ThemeReloaded {
                    preset: guard.snapshot.active_theme_preset.clone(),
                    dark: guard.snapshot.dark_mode,
                });
                DaemonResponse::Ack {
                    message: format!(
                        "theme={} dark={} edge={} locale={}",
                        guard.snapshot.active_theme_preset,
                        guard.snapshot.dark_mode,
                        guard.snapshot.rail_edge.as_slug(),
                        guard.snapshot.locale.as_code()
                    ),
                }
            }
            Err(message) => DaemonResponse::Error {
                code: ErrorCode::InvalidArgument,
                message,
            },
        },
        DaemonRequest::VolumeStep { delta } => {
            let next = (i32::from(guard.snapshot.audio_volume_percent) + i32::from(delta))
                .clamp(0, 150) as u16;
            guard.snapshot.audio_volume_percent = next;
            DaemonResponse::Ack {
                message: format!("volume={next}%"),
            }
        }
        DaemonRequest::VolumeSet { percent } => {
            let next = percent.min(150);
            guard.snapshot.audio_volume_percent = next;
            DaemonResponse::Ack {
                message: format!("volume={next}%"),
            }
        }
        DaemonRequest::VolumeMuteToggle => {
            guard.snapshot.audio_muted = !guard.snapshot.audio_muted;
            DaemonResponse::Ack {
                message: format!("muted={}", guard.snapshot.audio_muted),
            }
        }
        DaemonRequest::MicMuteToggle => {
            guard.snapshot.mic_muted = !guard.snapshot.mic_muted;
            DaemonResponse::Ack {
                message: format!("mic_muted={}", guard.snapshot.mic_muted),
            }
        }
        DaemonRequest::SetAudioOveramp { enabled } => DaemonResponse::Ack {
            message: format!("audio_overamp={enabled}"),
        },
        DaemonRequest::BrightnessTarget { .. } => DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable, message: "brightness_unavailable".into(),
        },
        DaemonRequest::BrightnessStep { delta } => {
            let next = (i32::from(guard.snapshot.brightness_percent) + i32::from(delta))
                .clamp(1, 100) as u8;
            guard.snapshot.brightness_percent = next;
            DaemonResponse::Ack { message: format!("brightness={next}%") }
        }
        DaemonRequest::BrightnessSet { percent } => {
            let next = percent.min(100);
            guard.snapshot.brightness_percent = next;
            DaemonResponse::Ack { message: format!("brightness={next}%") }
        }
        DaemonRequest::Performance(_) => DaemonResponse::Error {
            code: niridesk_ipc::ErrorCode::SubsystemUnavailable,
            message: "performance_unavailable".into(),
        },
        DaemonRequest::ReloadAppearance { .. } | DaemonRequest::ReloadDayNightSchedule { .. } => DaemonResponse::Error {
            code: ErrorCode::SubsystemUnavailable, message: "appearance_read_only".into(),
        },
        DaemonRequest::ReloadNightLight => DaemonResponse::Ack {
            message: format!("night_light={} kelvin={}", guard.night_light_enabled, guard.night_light_kelvin),
        },
        DaemonRequest::SetNightLight { enabled, kelvin } => {
            guard.night_light_enabled = enabled;
            if let Some(k) = kelvin {
                guard.night_light_kelvin = k.clamp(2500, 6500) as u16;
            }
            DaemonResponse::Ack {
                message: format!("night_light={} kelvin={}", guard.night_light_enabled, guard.night_light_kelvin),
            }
        }
        DaemonRequest::ReloadNotificationRules => DaemonResponse::Ack {
            message: "notification rules reloaded".to_string(),
        },
        DaemonRequest::ReloadPowerTimers => DaemonResponse::Ack {
            message: "power timers reloaded".to_string(),
        },
        DaemonRequest::ReloadPerformancePolicy => DaemonResponse::Ack {
            message: "performance policy reloaded".to_string(),
        },
        DaemonRequest::ReloadRailLayout => DaemonResponse::Ack {
            message: "rail layout reloaded".to_string(),
        },
        DaemonRequest::RecordColorSwatch { r, g, b } => DaemonResponse::Ack {
            message: format!("color_swatch=#{r:02X}{g:02X}{b:02X}"),
        },
        DaemonRequest::MediaControl { command } => DaemonResponse::Ack {
            message: format!("media={command:?}"),
        },
        DaemonRequest::LockSession => DaemonResponse::Ack {
            message: "session locked".to_string(),
        },
        DaemonRequest::SubscribeEvents => DaemonResponse::Subscribed,
        DaemonRequest::GetStateSnapshot => {
            guard.sync_snapshot_surfaces();
            DaemonResponse::StateSnapshot(Box::new(guard.snapshot.clone()))
        }
        DaemonRequest::MonkeyProbe(action) => {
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
                        guard.next_notification_id =
                            guard.next_notification_id.wrapping_add(1).max(1);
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
        DaemonRequest::SetClockTimezone {
            sync_with_system,
            timezone,
        } => {
            guard.snapshot.clock_sync_system_tz = sync_with_system;
            guard.snapshot.clock_timezone = if sync_with_system { None } else { timezone };
            let _ = events.send(DaemonEvent::StateUpdated(Box::new(guard.snapshot.clone())));
            DaemonResponse::Ack {
                message: format!("clock_sync_system_tz={sync_with_system}"),
            }
        }
        DaemonRequest::OpenStudioCard { tab, card_id } => {
            if !niridesk_ipc::is_valid_studio_card_id(&card_id) {
                return DaemonResponse::Error {
                    code: ErrorCode::InvalidArgument,
                    message: format!("invalid Studio card_id '{card_id}'"),
                };
            }
            let visible = guard
                .set_surface_visibility(&ShellSurface::Studio(Some(tab)), SurfaceAction::Open);
            DaemonResponse::SurfaceState {
                surface: "niridesk-studio".to_string(),
                visible,
            }
        }
        DaemonRequest::LauncherWindows | DaemonRequest::LauncherCommands => {
            let visible = guard.set_surface_visibility(&ShellSurface::Launcher, SurfaceAction::Open);
            DaemonResponse::SurfaceState {
                surface: "niridesk-omniray".to_string(),
                visible,
            }
        }
        DaemonRequest::ThemeToggle => {
            guard.snapshot.dark_mode = !guard.snapshot.dark_mode;
            DaemonResponse::Ack {
                message: format!("dark={}", guard.snapshot.dark_mode),
            }
        }
        DaemonRequest::NightLightToggle => {
            guard.night_light_enabled = !guard.night_light_enabled;
            DaemonResponse::Ack {
                message: format!(
                    "night_light={} kelvin={}",
                    guard.night_light_enabled, guard.night_light_kelvin
                ),
            }
        }
        DaemonRequest::DesktopMode { ref action } if niridesk_ipc::SceneGoal::from_slug(action).is_some() =>
            DaemonResponse::Ack { message: "scene_review_requested".into() },
        DaemonRequest::Scene(niridesk_ipc::SceneAction::Open(_)) => DaemonResponse::Ack { message: "scene_review_requested".into() },
        DaemonRequest::DesktopMode { .. } | DaemonRequest::Scene(_) => DaemonResponse::Error {
            code: ErrorCode::InvalidArgument, message: "scene_review_unavailable".into(),
        },
        DaemonRequest::CastSetWindow { id } => DaemonResponse::Ack {
            message: format!("cast_window={}", id.map_or("focused".into(), |v| v.to_string())),
        },
        DaemonRequest::CastSetMonitor { output } => DaemonResponse::Ack {
            message: format!("cast_monitor={}", output.unwrap_or_else(|| "focused".into())),
        },
        DaemonRequest::CastClearTarget => DaemonResponse::Ack {
            message: "cast_target=cleared".to_string(),
        },
        DaemonRequest::CastStop { session_id } => DaemonResponse::Ack {
            message: format!("cast_stopped_session={session_id}"),
        },
        DaemonRequest::CastStopAll => DaemonResponse::Ack {
            message: "cast_stopped_all=0".to_string(),
        },
        DaemonRequest::WorkspaceRename { name, .. } => DaemonResponse::Ack {
            message: format!("workspace_renamed={name}"),
        },
        DaemonRequest::WorkspaceClearName { .. } => DaemonResponse::Ack {
            message: "workspace_name_cleared".to_string(),
        },
        DaemonRequest::ReloadLanguage => DaemonResponse::Ack { message: "language reloaded".into() },
        DaemonRequest::ToggleOverview => {
            guard.snapshot.overview_open = !guard.snapshot.overview_open;
            DaemonResponse::Ack {
                message: format!("overview_open={}", guard.snapshot.overview_open),
            }
        }
    }
}
