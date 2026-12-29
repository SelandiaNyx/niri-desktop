//! Sub-parsers for hardware, media, performance, wallpaper, and launcher commands in `niridesk-ctl`.
//!
//! - **What this file owns**: `parse_volume_command`, `parse_brightness_command`,
//!   `parse_media_command`, `parse_perf_set_command`, `parse_wallpaper_command`, and
//!   `parse_launch_command`.
//! - **Does NOT own**: IPC socket calls or OS execution.
//! - **Hardening invariants**: Rejects trailing unexpected arguments on `media`, `perf-set`, and
//!   `wallpaper` subcommands so typos never fail silently.

use niridesk_ipc::{DaemonRequest, MediaCommand, PerfMode, StudioTab};

use super::parse_core::{ensure_no_extra_args, parse_step_i16};
use super::parse_monkey::validate_wallpaper_path;
use super::types::{CliCommand, CliParseError, LaunchCategory};

pub(super) fn parse_volume_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    match rest.first().map(String::as_str) {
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
            let trimmed = raw.trim();
            let pct = trimmed
                .strip_suffix('%')
                .unwrap_or(trimmed)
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
    }
}

pub(super) fn parse_brightness_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    match rest.first().map(String::as_str) {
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
                    reason: "missing target percent for 'brightness set <1..100>'".to_string(),
                });
            };
            let trimmed = raw.trim();
            let pct = trimmed
                .strip_suffix('%')
                .unwrap_or(trimmed)
                .parse::<u8>()
                .map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid brightness percent '{raw}'"),
                })?;
            if !(1..=100).contains(&pct) {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("brightness percent {pct} outside 1..=100%"),
                });
            }
            Ok(CliCommand::BrightnessSet { percent: pct })
        }
        other => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("expected up|down|set, got {other:?}"),
        }),
    }
}

pub(super) fn parse_media_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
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

pub(super) fn parse_perf_set_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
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
                reason: format!("unexpected perf source '{source}' (expected manual|auto)"),
            });
        }
    };
    Ok(CliCommand::Rpc(DaemonRequest::PerfSet {
        mode,
        auto_enabled,
    }))
}

pub(super) fn parse_wallpaper_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    match rest.first().map(String::as_str) {
        None | Some("cycle") => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
            Ok(CliCommand::Rpc(DaemonRequest::WallpaperCycle))
        }
        Some("reload-display") | Some("reload") => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
            Ok(CliCommand::Rpc(DaemonRequest::WallpaperReloadDisplay))
        }
        Some("set") => {
            ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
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
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
            validate_wallpaper_path(cmd, direct_path)?;
            Ok(CliCommand::Rpc(DaemonRequest::WallpaperSet {
                path: direct_path.to_string(),
            }))
        }
        Some(other) => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unexpected argument '{other}'"),
        }),
    }
}

pub(super) fn parse_launch_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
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
    if extra_args.iter().any(|a| a.contains('\0')) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "launch argument must not contain NUL bytes".to_string(),
        });
    }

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
        "audio" | "sound" => {
            ensure_no_extra_args(cmd, tail)?;
            Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                StudioTab::AudioCapture,
            ))))
        }
        "network" | "bluetooth" => {
            ensure_no_extra_args(cmd, tail)?;
            Ok(CliCommand::Rpc(DaemonRequest::Studio(Some(
                StudioTab::NetworkRemote,
            ))))
        }
        other => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!(
                "unknown launch target '{other}' (expected terminal|files|browser|editor|input|audio|network|bluetooth)"
            ),
        }),
    }
}
