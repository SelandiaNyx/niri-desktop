//! Subcommand dispatcher mapping CLI verbs to typed `CliCommand` / `DaemonRequest` payloads.

use crate::completions::CompletionShell;
use niridesk_ipc::{
    DaemonRequest, MediaCommand, MonkeyAction, PerfMode, ShellSurface, StudioTab, SurfaceAction,
};

use super::parse_core::{
    ensure_no_extra_args, parse_direct_studio_subcommand, parse_step_i16, parse_studio_command,
    parse_surface_action_flag, resolve_studio_tab_alias, wrap_surface_or_default,
};
use super::parse_monkey::{parse_monkey_args, validate_wallpaper_path};
use super::parse_osd_theme::{parse_dock_edge_arg, parse_locale_strict, parse_osd_command, parse_theme_reload};
use super::types::{CliCommand, CliParseError, ColorFormat, DoctorCliArgs, LaunchCategory};

pub(super) fn parse_subcommand(cmd: &str, rest: &[String]) -> Result<CliCommand, CliParseError> {
    if let Some(tab) = parse_direct_studio_subcommand(cmd) {
        return parse_studio_command(cmd, Some(tab), rest);
    }

    match cmd {
        "ping" => Ok(CliCommand::Rpc(DaemonRequest::Ping)),
        "state" | "status" => Ok(CliCommand::Rpc(DaemonRequest::GetStateSnapshot)),
        "events" | "subscribe" => {
            let mut limit = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--count" | "--limit" | "-n" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing event count after --count".to_string(),
                            });
                        };
                        let n = val.parse::<usize>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid count '{val}'"),
                            }
                        })?;
                        limit = Some(n);
                        i += 2;
                    }
                    other => {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unexpected argument '{other}'"),
                        });
                    }
                }
            }
            Ok(CliCommand::Events { limit })
        }

        // Surfaces
        "launcher" | "omniray" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Launcher,
            DaemonRequest::Launcher,
        ),
        "windows" | "window-switcher" => Ok(CliCommand::Rpc(DaemonRequest::LauncherWindows)),
        "commands" | "command-palette" | "palette" => {
            Ok(CliCommand::Rpc(DaemonRequest::LauncherCommands))
        }
        "theme-toggle" | "dark-toggle" => Ok(CliCommand::Rpc(DaemonRequest::ThemeToggle)),
        "night-light-toggle" => Ok(CliCommand::Rpc(DaemonRequest::NightLightToggle)),
        "mode" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing mode (expected focus|gaming|presentation|eco|undo)"
                        .to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            let normalized = raw.trim().to_ascii_lowercase();
            let canonical = match normalized.as_str() {
                "focus" | "work" | "study" => "focus",
                "gaming" | "game" => "gaming",
                "presentation" | "present" | "meeting" => "presentation",
                "eco" | "saver" | "battery" => "eco",
                "undo" | "restore" => "undo",
                _ => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "unknown mode '{raw}' (expected focus|gaming|presentation|eco|undo)"
                        ),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::DesktopMode {
                action: canonical.to_string(),
            }))
        }
        "clipboard" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Clipboard,
            DaemonRequest::Clipboard,
        ),
        "clipboard-clear" => Ok(CliCommand::Rpc(DaemonRequest::ClipboardClear)),
        "quick" | "deck" | "quick-deck" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::QuickDeck,
            DaemonRequest::QuickDeck,
        ),
        "island" | "dynamic-island" => {
            let action = parse_surface_action_flag(cmd, rest)?.unwrap_or(SurfaceAction::Toggle);
            Ok(CliCommand::Rpc(DaemonRequest::Surface {
                surface: ShellSurface::DynamicIsland,
                action,
            }))
        }
        "ai" | "ai-drawer" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::AiDrawer,
            DaemonRequest::AiDrawer,
        ),
        "studio" | "control" => parse_studio_command(cmd, None, rest),
        "notifications" | "notification-toggle" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::Notifications,
            DaemonRequest::Notifications,
        ),
        "notifications-clear" => Ok(CliCommand::Rpc(DaemonRequest::NotificationsClear)),
        "dnd" | "dnd-toggle" => Ok(CliCommand::Rpc(DaemonRequest::DoNotDisturbToggle)),
        "power" => wrap_surface_or_default(
            cmd,
            rest,
            ShellSurface::PowerMenu,
            DaemonRequest::PowerMenu,
        ),
        "bar-toggle" | "rail-toggle" => Ok(CliCommand::Rpc(DaemonRequest::BarToggle)),
        "dock-edge" | "rail-edge" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing dock edge (expected left|right|top|bottom)".to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            let edge = parse_dock_edge_arg(cmd, cmd, raw)?;
            Ok(CliCommand::Rpc(DaemonRequest::SetDockEdge { edge }))
        }
        "rail-style" | "bar-style" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing rail style (expected floating_islands|unified_spine)".to_string(),
                });
            };
            let style = niridesk_ipc::RailStyle::from_slug(raw).ok_or_else(|| {
                CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown rail style '{raw}' (expected floating_islands|unified_spine)"
                    ),
                }
            })?;
            let mut show_telemetry = None;
            for arg in rest.iter().skip(1) {
                match arg.as_str() {
                    "--telemetry" | "--show-telemetry" => show_telemetry = Some(true),
                    "--no-telemetry" | "--hide-telemetry" => show_telemetry = Some(false),
                    other => {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unexpected argument '{other}'"),
                        });
                    }
                }
            }
            Ok(CliCommand::Rpc(DaemonRequest::SetRailStyle {
                style,
                show_telemetry,
            }))
        }
        "rail-reload" | "reload-rail-layout" => {
            if let Some(extra) = rest.first() {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected argument '{extra}'"),
                });
            }
            Ok(CliCommand::Rpc(DaemonRequest::ReloadRailLayout))
        }
        "locale" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing locale (expected zh_CN|en_US|toggle)".to_string(),
                });
            };
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            if raw.trim().eq_ignore_ascii_case("toggle") {
                Ok(CliCommand::LocaleToggle)
            } else {
                let locale = parse_locale_strict(cmd, "locale", raw)?;
                Ok(CliCommand::Rpc(DaemonRequest::SetLocale { locale }))
            }
        }
        "ocr" | "ocr-capture" => {
            if let Some(extra) = rest.first() {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected argument '{extra}'"),
                });
            }
            Ok(CliCommand::Rpc(DaemonRequest::OcrCapture))
        }
        "record" | "screen-record" => {
            if rest.len() > 1 {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{}'", rest[1]),
                });
            }
            match rest.first().map(String::as_str) {
                None | Some("toggle") | Some("--toggle") => {
                    Ok(CliCommand::Rpc(DaemonRequest::ScreenRecordToggle))
                }
                Some("status") | Some("--status") => Ok(CliCommand::RecordStatus),
                Some(other) => Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("expected optional toggle|status, got '{other}'"),
                }),
            }
        }
        "cast" => match rest.first().map(String::as_str) {
            None | Some("status") | Some("--status") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::CastStatus)
            }
            Some("window") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let id = match rest.get(1) {
                    None => None,
                    Some(raw) => Some(raw.parse::<u64>().map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid window id '{raw}'"),
                    })?),
                };
                Ok(CliCommand::Rpc(DaemonRequest::CastSetWindow { id }))
            }
            Some("monitor") | Some("output") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let output = rest.get(1).cloned().filter(|s| !s.trim().is_empty());
                Ok(CliCommand::Rpc(DaemonRequest::CastSetMonitor { output }))
            }
            Some("clear") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::CastClearTarget))
            }
            Some("stop") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <session-id> for 'cast stop'".to_string(),
                    });
                };
                let session_id = raw.parse::<u64>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid session id '{raw}'"),
                })?;
                Ok(CliCommand::Rpc(DaemonRequest::CastStop { session_id }))
            }
            Some("stop-all") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::CastStopAll))
            }
            Some(other) => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected status|window|monitor|clear|stop|stop-all, got '{other}'"),
            }),
        },
        "workspace" => match rest.first().map(String::as_str) {
            Some("rename") => {
                let mut name: Option<String> = None;
                let mut workspace: Option<String> = None;
                let mut i = 1usize;
                while i < rest.len() {
                    match rest[i].as_str() {
                        "--workspace" | "-w" => {
                            let Some(val) = rest.get(i + 1) else {
                                return Err(CliParseError::InvalidArgument {
                                    command: cmd.to_string(),
                                    reason: "missing value after --workspace".to_string(),
                                });
                            };
                            workspace = Some(val.clone());
                            i += 2;
                        }
                        _ if rest[i].starts_with("--workspace=") => {
                            workspace = Some(rest[i]["--workspace=".len()..].to_string());
                            i += 1;
                        }
                        tok if tok.starts_with('-') => {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown option '{tok}'"),
                            });
                        }
                        raw => {
                            if name.is_none() {
                                name = Some(raw.to_string());
                                i += 1;
                            } else {
                                return Err(CliParseError::InvalidArgument {
                                    command: cmd.to_string(),
                                    reason: format!("unexpected trailing argument '{raw}'"),
                                });
                            }
                        }
                    }
                }
                let Some(name) = name.filter(|s| !s.trim().is_empty()) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing workspace name for 'workspace rename <name>'".to_string(),
                    });
                };
                Ok(CliCommand::Rpc(DaemonRequest::WorkspaceRename {
                    name,
                    workspace,
                }))
            }
            Some("unname") | Some("clear-name") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let workspace = rest.get(1).cloned().filter(|s| !s.trim().is_empty());
                Ok(CliCommand::Rpc(DaemonRequest::WorkspaceClearName {
                    workspace,
                }))
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected rename|unname, got {other:?}"),
            }),
        },
        "overview-toggle" | "toggle-overview" => {
            ensure_no_extra_args(cmd, rest)?;
            Ok(CliCommand::Rpc(DaemonRequest::ToggleOverview))
        }
        "surface" => {
            let Some(target) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason:
                        "missing surface name (launcher|clipboard|quick|island|ai|studio|notifications|power)"
                            .to_string(),
                });
            };
            let surface = match target.as_str() {
                "launcher" | "omniray" => ShellSurface::Launcher,
                "clipboard" => ShellSurface::Clipboard,
                "quick" | "deck" | "quick-deck" => ShellSurface::QuickDeck,
                "island" | "dynamic-island" => ShellSurface::DynamicIsland,
                "ai" | "ai-drawer" => ShellSurface::AiDrawer,
                "studio" | "control" => ShellSurface::Studio(None),
                "notifications" => ShellSurface::Notifications,
                "power" => ShellSurface::PowerMenu,
                other => {
                    if let Some(tab_slug) = other.strip_prefix("studio:") {
                        let tab = resolve_studio_tab_alias(tab_slug).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown studio tab '{tab_slug}'"),
                            }
                        })?;
                        ShellSurface::Studio(Some(tab))
                    } else {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unknown surface '{other}'"),
                        });
                    }
                }
            };
            let action =
                parse_surface_action_flag(cmd, &rest[1..])?.unwrap_or(SurfaceAction::Toggle);
            Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action }))
        }
        "osd" => Ok(CliCommand::Rpc(DaemonRequest::Osd(parse_osd_command(
            cmd, rest,
        )?))),

        // Hardware, Wallpaper, Theme & Media
        "volume" => match rest.first().map(String::as_str) {
            Some("up") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: step }))
            }
            Some("down") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeStep { delta: -step }))
            }
            Some("set") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing target percent for 'volume set <0..150>'".to_string(),
                    });
                };
                let pct = raw
                    .trim()
                    .trim_end_matches('%')
                    .parse::<u16>()
                    .map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid volume percent '{raw}'"),
                    })?;
                if pct > 150 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("volume percent {pct} exceeds 150% limit"),
                    });
                }
                Ok(CliCommand::VolumeSet { percent: pct })
            }
            Some("mute") | Some("toggle-mute") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::VolumeMuteToggle))
            }
            Some("mic") | Some("mic-mute") => {
                ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
                Ok(CliCommand::Rpc(DaemonRequest::MicMuteToggle))
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected up|down|set|mute|mic, got {other:?}"),
            }),
        },
        "brightness" => match rest.first().map(String::as_str) {
            Some("up") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: step,
                }))
            }
            Some("down") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let step = parse_step_i16(cmd, rest.get(1), 5)?;
                Ok(CliCommand::Rpc(DaemonRequest::BrightnessStep {
                    delta: -step,
                }))
            }
            Some("set") => {
                ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
                let Some(raw) = rest.get(1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing target percent for 'brightness set <0..100>'".to_string(),
                    });
                };
                let pct = raw
                    .trim()
                    .trim_end_matches('%')
                    .parse::<u8>()
                    .map_err(|_| CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid brightness percent '{raw}'"),
                    })?;
                if pct > 100 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("brightness percent {pct} exceeds 100%"),
                    });
                }
                Ok(CliCommand::BrightnessSet { percent: pct })
            }
            other => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("expected up|down|set, got {other:?}"),
            }),
        },
        "media" => {
            let command = match rest.first().map(String::as_str) {
                Some("play-pause") | Some("play") | Some("pause") => MediaCommand::PlayPause,
                Some("next") => MediaCommand::Next,
                Some("previous") | Some("prev") => MediaCommand::Previous,
                Some("stop") => MediaCommand::Stop,
                other => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("expected play-pause|next|previous|stop, got {other:?}"),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::MediaControl { command }))
        }
        "perf-cycle" => Ok(CliCommand::Rpc(DaemonRequest::PerfCycle)),
        "perf-set" => {
            let raw = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "expected eco|balanced|performance|gaming".to_string(),
            })?;
            let mode = PerfMode::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("unknown perf mode '{raw}'"),
            })?;
            let auto_enabled = match rest.get(1).map(String::as_str) {
                None => None,
                Some("manual") => Some(false),
                Some("auto") => Some(true),
                Some(source) => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "unexpected perf source '{source}' (expected manual|auto)"
                        ),
                    });
                }
            };
            Ok(CliCommand::Rpc(DaemonRequest::PerfSet {
                mode,
                auto_enabled,
            }))
        }
        "perf-toggle-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfToggleAuto)),
        "perf-restore-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfSetAuto {
            enabled: true,
        })),
        "perf-status" => Ok(CliCommand::PerfStatus),
        "idle-toggle" => Ok(CliCommand::Rpc(DaemonRequest::IdleToggle)),
        "wallpaper" | "wallpaper-cycle" => match rest.first().map(String::as_str) {
            None | Some("cycle") => Ok(CliCommand::Rpc(DaemonRequest::WallpaperCycle)),
            Some("reload-display") | Some("reload") => {
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperReloadDisplay))
            }
            Some("set") => {
                let path = rest.get(1).ok_or_else(|| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing image path after 'wallpaper set'".to_string(),
                })?;
                validate_wallpaper_path(cmd, path)?;
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                    path: path.clone(),
                }))
            }
            Some(direct_path) if cmd == "wallpaper" => {
                validate_wallpaper_path(cmd, direct_path)?;
                Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                    path: direct_path.to_string(),
                }))
            }
            Some(other) => Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("unexpected argument '{other}'"),
            }),
        },
        "wallpaper-set" => {
            let path = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "missing wallpaper path".to_string(),
            })?;
            validate_wallpaper_path(cmd, path)?;
            Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                path: path.clone(),
            }))
        }
        "theme-reload" | "reload-theme" | "reload" => {
            Ok(CliCommand::Rpc(parse_theme_reload(cmd, rest)?))
        }

        // Session, Launchers & Native Color Picker
        "lock" => Ok(CliCommand::Lock),
        "launch" => {
            let Some((target, tail)) = rest.split_first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "expected terminal|files|browser|editor|audio|network|bluetooth|input"
                        .to_string(),
                });
            };
            let extra_args: Vec<String> = if tail.first().map(String::as_str) == Some("--") {
                tail[1..].to_vec()
            } else {
                tail.to_vec()
            };

            match target.as_str() {
                "terminal" | "term" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Terminal,
                    extra_args,
                }),
                "files" | "file-manager" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Files,
                    extra_args,
                }),
                "browser" | "web" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Browser,
                    extra_args,
                }),
                "editor" | "code" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Editor,
                    extra_args,
                }),
                "input" | "ime" => Ok(CliCommand::Launch {
                    category: LaunchCategory::Input,
                    extra_args,
                }),
                "audio" | "sound" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::AudioCapture,
                )))),
                "network" | "bluetooth" => Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                    StudioTab::NetworkRemote,
                )))),
                other => Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown launch target '{other}' (expected terminal|files|browser|editor|input|audio|network|bluetooth)"
                    ),
                }),
            }
        }
        "color-pick" => {
            let mut fmt = None;
            let mut i = 0usize;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--format" | "-f" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing format after --format (expected hex|rgb|hsl)"
                                    .to_string(),
                            });
                        };
                        fmt = Some(ColorFormat::from_slug(val).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown color format '{val}' (expected hex|rgb|hsl)"),
                            }
                        })?);
                        i += 2;
                    }
                    raw => {
                        fmt = Some(ColorFormat::from_slug(raw).ok_or_else(|| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("unknown color format '{raw}' (expected hex|rgb|hsl)"),
                            }
                        })?);
                        i += 1;
                    }
                }
            }
            Ok(CliCommand::ColorPick { format: fmt })
        }

        // Shell completions (`bash` | `fish` | `zsh`)
        "completions" | "completion" => {
            let Some(raw) = rest.first() else {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "missing target shell (expected bash|fish|zsh)".to_string(),
                });
            };
            if let Some(extra) = rest.get(1) {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unexpected trailing argument '{extra}'"),
                });
            }
            let shell = CompletionShell::from_slug(raw).ok_or_else(|| {
                CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown shell '{raw}' (expected bash|fish|zsh)"),
                }
            })?;
            Ok(CliCommand::Completions(shell))
        }

        // Diagnostics & zero-PII support bundle
        "doctor" | "diagnose" => {
            let mut args = DoctorCliArgs::default();
            let mut i = 0usize;
            while i < rest.len() {
                let tok = rest[i].as_str();
                match tok {
                    "--bundle" | "-b" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing <path.tar.gz> after --bundle".to_string(),
                            });
                        };
                        if val.is_empty() || val.contains('\0') {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "bundle path must be non-empty without NUL bytes"
                                    .to_string(),
                            });
                        }
                        args.bundle_path = Some(std::path::PathBuf::from(val));
                        i += 2;
                    }
                    _ if tok.starts_with("--bundle=") => {
                        let val = &tok["--bundle=".len()..];
                        if val.is_empty() || val.contains('\0') {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "bundle path must be non-empty without NUL bytes"
                                    .to_string(),
                            });
                        }
                        args.bundle_path = Some(std::path::PathBuf::from(val));
                        i += 1;
                    }
                    "--no-journal" => {
                        args.include_journal = false;
                        i += 1;
                    }
                    "--journal-lines" => {
                        let Some(val) = rest.get(i + 1) else {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "missing <1..=500> after --journal-lines".to_string(),
                            });
                        };
                        let n = val.parse::<usize>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid --journal-lines '{val}'"),
                            }
                        })?;
                        if !(1..=500).contains(&n) {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "--journal-lines must be within 1..=500".to_string(),
                            });
                        }
                        args.journal_lines = n;
                        i += 2;
                    }
                    _ if tok.starts_with("--journal-lines=") => {
                        let val = &tok["--journal-lines=".len()..];
                        let n = val.parse::<usize>().map_err(|_| {
                            CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("invalid --journal-lines '{val}'"),
                            }
                        })?;
                        if !(1..=500).contains(&n) {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: "--journal-lines must be within 1..=500".to_string(),
                            });
                        }
                        args.journal_lines = n;
                        i += 1;
                    }
                    other => {
                        return Err(CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unexpected argument '{other}'"),
                        });
                    }
                }
            }
            Ok(CliCommand::Doctor(args))
        }

        // Monkey harness & quick probes
        "monkey" => Ok(CliCommand::Monkey(parse_monkey_args(cmd, rest)?)),
        "monkey-health" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::HealthMetrics,
        ))),
        "monkey-tree" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::InspectTree,
        ))),
        "monkey-toggle-deck" => {
            let iterations = match rest.first() {
                None => 100,
                Some(raw) => raw.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid iteration count '{raw}'"),
                })?,
            };
            Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
                MonkeyAction::RapidSurfaceToggle {
                    surface: ShellSurface::QuickDeck,
                    iterations,
                },
            )))
        }

        other => Err(CliParseError::UnknownCommand(other.to_string())),
    }
}

