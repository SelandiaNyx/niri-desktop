//! Subcommand dispatcher mapping CLI verbs to typed `CliCommand` / `DaemonRequest` payloads.
//!
//! - **What this file owns**: Top-level verb routing delegating detailed flag parsing to
//!   `parse_cast_workspace`, `parse_hw_media`, `parse_misc_tools`, `parse_osd_theme`, and
//!   `parse_monkey`.
//! - **Does NOT own**: Socket transport, subprocess execution, or GTK/system dependencies.
//! - **Hardening invariants**: Rejects trailing arguments and bounds `monkey-toggle-deck`
//!   iterations to `1..=10_000`.

use crate::completions::CompletionShell;
use niridesk_ipc::{DaemonRequest, MonkeyAction, ShellSurface, SurfaceAction};

use super::parse_cast_workspace::{
    parse_cast_command, parse_surface_command, parse_workspace_command,
};
use super::parse_core::{
    ensure_no_extra_args, parse_direct_studio_subcommand, parse_studio_command,
    parse_surface_action_flag, wrap_surface_or_default,
};
use super::parse_hw_media::{
    parse_brightness_command, parse_launch_command, parse_media_command, parse_perf_set_command,
    parse_volume_command, parse_wallpaper_command,
};
use super::parse_misc_tools::{
    parse_color_pick_command, parse_doctor_command, parse_events_command, parse_mode_command,
    parse_rail_style_command,
};
use super::parse_monkey::{parse_monkey_args, validate_wallpaper_path};
use super::parse_osd_theme::{
    parse_dock_edge_arg, parse_locale_strict, parse_osd_command, parse_theme_reload,
};
use super::types::{CliCommand, CliParseError};

pub(super) fn parse_subcommand(cmd: &str, rest: &[String]) -> Result<CliCommand, CliParseError> {
    if let Some(tab) = parse_direct_studio_subcommand(cmd) {
        return parse_studio_command(cmd, Some(tab), rest);
    }

    match cmd {
        "ping" => Ok(CliCommand::Rpc(DaemonRequest::Ping)),
        "state" | "status" => Ok(CliCommand::Rpc(DaemonRequest::GetStateSnapshot)),
        "events" | "subscribe" => parse_events_command(cmd, rest),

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
        "mode" => parse_mode_command(cmd, rest),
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
        "rail-style" | "bar-style" => parse_rail_style_command(cmd, rest),
        "rail-reload" | "reload-rail-layout" => {
            ensure_no_extra_args(cmd, rest)?;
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
            ensure_no_extra_args(cmd, rest)?;
            Ok(CliCommand::Rpc(DaemonRequest::OcrCapture))
        }
        "record" | "screen-record" => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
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
        "cast" => parse_cast_command(cmd, rest),
        "workspace" => parse_workspace_command(cmd, rest),
        "overview-toggle" | "toggle-overview" => {
            ensure_no_extra_args(cmd, rest)?;
            Ok(CliCommand::Rpc(DaemonRequest::ToggleOverview))
        }
        "surface" => parse_surface_command(cmd, rest),
        "osd" => Ok(CliCommand::Rpc(DaemonRequest::Osd(parse_osd_command(
            cmd, rest,
        )?))),

        // Hardware, Wallpaper, Theme & Media
        "volume" => parse_volume_command(cmd, rest),
        "brightness" => parse_brightness_command(cmd, rest),
        "media" => parse_media_command(cmd, rest),
        "perf-cycle" => Ok(CliCommand::Rpc(DaemonRequest::PerfCycle)),
        "perf-set" => parse_perf_set_command(cmd, rest),
        "perf-toggle-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfToggleAuto)),
        "perf-restore-auto" => Ok(CliCommand::Rpc(DaemonRequest::PerfSetAuto {
            enabled: true,
        })),
        "perf-status" => Ok(CliCommand::PerfStatus),
        "idle-toggle" => Ok(CliCommand::Rpc(DaemonRequest::IdleToggle)),
        "wallpaper" | "wallpaper-cycle" => parse_wallpaper_command(cmd, rest),
        "wallpaper-set" => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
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
        "launch" => parse_launch_command(cmd, rest),
        "color-pick" => parse_color_pick_command(cmd, rest),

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

        // Diagnostics & summary-only support bundle
        "doctor" | "diagnose" => parse_doctor_command(cmd, rest),

        // Monkey harness & quick probes
        "monkey" => Ok(CliCommand::Monkey(parse_monkey_args(cmd, rest)?)),
        "monkey-health" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::HealthMetrics,
        ))),
        "monkey-tree" => Ok(CliCommand::Rpc(DaemonRequest::MonkeyProbe(
            MonkeyAction::InspectTree,
        ))),
        "monkey-toggle-deck" => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
            let iterations = match rest.first() {
                None => 100,
                Some(raw) => raw.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid iteration count '{raw}'"),
                })?,
            };
            if !(1..=10_000).contains(&iterations) {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: "iteration count must be within 1..=10000".to_string(),
                });
            }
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
