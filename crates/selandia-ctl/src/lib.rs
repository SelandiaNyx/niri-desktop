//! Fast Unix socket CLI controller (`selandia-ctl`) translating user/Niri hotkey invocations
//! and automated Monkey Probe commands into `selandia_ipc::DaemonRequest` calls.

use thiserror::Error;

use selandia_ipc::{
    DaemonRequest, MediaCommand, MonkeyAction, PerfMode, ShellSurface, StudioTab,
};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliParseError {
    #[error("missing subcommand (expected e.g. ping, state, launcher, clipboard, deck, studio, notifications, power, bar-toggle, perf-cycle, perf-set, reload-theme, monkey)")]
    MissingCommand,

    #[error("unknown subcommand '{0}'")]
    UnknownCommand(String),

    #[error("invalid argument for '{command}': {reason}")]
    InvalidArgument { command: String, reason: String },
}

/// Parse CLI argument tokens (excluding `argv[0]`) into a strongly typed `DaemonRequest`.
pub fn parse_cli_request<I, S>(args: I) -> Result<DaemonRequest, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let tokens: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let Some((cmd, rest)) = tokens.split_first() else {
        return Err(CliParseError::MissingCommand);
    };

    match cmd.as_str() {
        "ping" => Ok(DaemonRequest::Ping),
        "state" | "status" => Ok(DaemonRequest::GetStateSnapshot),
        "launcher" | "omniray" => Ok(DaemonRequest::Launcher),
        "clipboard" => Ok(DaemonRequest::Clipboard),
        "clipboard-clear" => Ok(DaemonRequest::ClipboardClear),
        "deck" | "quick-deck" => Ok(DaemonRequest::QuickDeck),
        "studio" | "control" => {
            let tab = match rest.first() {
                None => None,
                Some(raw) => Some(StudioTab::from_slug(raw).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.clone(),
                        reason: format!("unknown studio tab '{raw}'"),
                    }
                })?),
            };
            Ok(DaemonRequest::Studio(tab))
        }
        "notifications" => Ok(DaemonRequest::Notifications),
        "notifications-clear" => Ok(DaemonRequest::NotificationsClear),
        "dnd-toggle" => Ok(DaemonRequest::DoNotDisturbToggle),
        "power" => Ok(DaemonRequest::PowerMenu),
        "bar-toggle" | "rail-toggle" => Ok(DaemonRequest::BarToggle),
        "wallpaper" | "wallpaper-cycle" => Ok(DaemonRequest::WallpaperCycle),
        "wallpaper-set" => {
            let path = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.clone(),
                reason: "missing wallpaper path".to_string(),
            })?;
            Ok(DaemonRequest::WallpaperSet { path: path.clone() })
        }
        "perf-cycle" => Ok(DaemonRequest::PerfCycle),
        "perf-set" => {
            let raw = rest.first().ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.clone(),
                reason: "expected eco|balanced|performance|gaming".to_string(),
            })?;
            let mode = PerfMode::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
                command: cmd.clone(),
                reason: format!("unknown perf mode '{raw}'"),
            })?;
            Ok(DaemonRequest::PerfSet { mode })
        }
        "perf-toggle-auto" => Ok(DaemonRequest::PerfToggleAuto),
        "idle-toggle" => Ok(DaemonRequest::IdleToggle),
        "reload" | "reload-theme" => {
            let preset = rest.first().cloned();
            let dark = match rest.get(1).map(String::as_str) {
                None => None,
                Some("dark") => Some(true),
                Some("light") => Some(false),
                Some(other) => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.clone(),
                        reason: format!("expected dark|light, got '{other}'"),
                    });
                }
            };
            Ok(DaemonRequest::ReloadTheme { preset, dark })
        }
        "volume" => match rest.first().map(String::as_str) {
            Some("up") => Ok(DaemonRequest::VolumeStep { delta: 5 }),
            Some("down") => Ok(DaemonRequest::VolumeStep { delta: -5 }),
            Some("mute") => Ok(DaemonRequest::VolumeMuteToggle),
            Some("mic") => Ok(DaemonRequest::MicMuteToggle),
            other => Err(CliParseError::InvalidArgument {
                command: cmd.clone(),
                reason: format!("expected up|down|mute|mic, got {other:?}"),
            }),
        },
        "brightness" => match rest.first().map(String::as_str) {
            Some("up") => Ok(DaemonRequest::BrightnessStep { delta: 5 }),
            Some("down") => Ok(DaemonRequest::BrightnessStep { delta: -5 }),
            other => Err(CliParseError::InvalidArgument {
                command: cmd.clone(),
                reason: format!("expected up|down, got {other:?}"),
            }),
        },
        "media" => {
            let command = match rest.first().map(String::as_str) {
                Some("play-pause") => MediaCommand::PlayPause,
                Some("next") => MediaCommand::Next,
                Some("previous") | Some("prev") => MediaCommand::Previous,
                Some("stop") => MediaCommand::Stop,
                other => {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.clone(),
                        reason: format!("expected play-pause|next|previous|stop, got {other:?}"),
                    });
                }
            };
            Ok(DaemonRequest::MediaControl { command })
        }
        "lock" => Ok(DaemonRequest::LockSession),
        "monkey-health" => Ok(DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics)),
        "monkey-tree" => Ok(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree)),
        "monkey-toggle-deck" => {
            let iterations = rest
                .first()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(100);
            Ok(DaemonRequest::MonkeyProbe(
                MonkeyAction::RapidSurfaceToggle {
                    surface: ShellSurface::QuickDeck,
                    iterations,
                },
            ))
        }
        other => Err(CliParseError::UnknownCommand(other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_hotkey_and_monkey_commands() {
        assert_eq!(parse_cli_request(["ping"]).unwrap(), DaemonRequest::Ping);
        assert_eq!(
            parse_cli_request(["launcher"]).unwrap(),
            DaemonRequest::Launcher
        );
        assert_eq!(
            parse_cli_request(["studio", "audio"]).unwrap(),
            DaemonRequest::Studio(Some(StudioTab::AudioStreams))
        );
        assert_eq!(
            parse_cli_request(["perf-set", "gaming"]).unwrap(),
            DaemonRequest::PerfSet {
                mode: PerfMode::Gaming
            }
        );
        assert_eq!(
            parse_cli_request(["volume", "up"]).unwrap(),
            DaemonRequest::VolumeStep { delta: 5 }
        );
        assert_eq!(
            parse_cli_request(["monkey-toggle-deck", "500"]).unwrap(),
            DaemonRequest::MonkeyProbe(MonkeyAction::RapidSurfaceToggle {
                surface: ShellSurface::QuickDeck,
                iterations: 500
            })
        );
        assert!(parse_cli_request(Vec::<String>::new()).is_err());
    }
}
