//! Top-level CLI argument parser (`parse_cli`, `parse_cli_request`), Studio tab alias
//! resolution, and shared flag/number/boolean parsing primitives.

use std::path::PathBuf;

use niridesk_ipc::{
    DaemonRequest, ShellSurface, StudioTab, SurfaceAction, UiLocale, is_valid_studio_card_id,
};

use super::parse_subcommand::parse_subcommand;
use super::types::{CliCommand, CliInvocation, CliParseError, OutputFormat};

pub fn resolve_studio_tab_alias(raw: &str) -> Option<StudioTab> {
    let normalized = raw.trim().to_ascii_lowercase();
    if let Some(tab) = StudioTab::from_slug(&normalized) {
        return Some(tab);
    }
    match normalized.as_str() {
        "preferences" => Some(StudioTab::Appearance),
        "power-settings" => Some(StudioTab::PerformanceGaming),
        "time" | "calendar" => Some(StudioTab::NotificationsKeybinds),
        _ => None,
    }
}

/// Top-level direct Studio tab aliases accepted as first-class subcommands
/// (e.g. `niridesk-ctl appearance`, `niridesk-ctl wallpapers`, `niridesk-ctl storage-services`).
///
/// Note: `notifications`, `ai`, `ocr`, and `wallpaper` are dedicated first-class shell actions
/// at the top level (`Mod+N`, `Mod+A`, `Mod+Shift+O`, `Mod+Ctrl+T`) and map to Studio tabs when
/// passed as arguments to `niridesk-ctl studio <tab>`.
pub(super) fn parse_direct_studio_subcommand(cmd: &str) -> Option<StudioTab> {
    match cmd {
        // Studio `Home` overview dashboard (`start` is deliberately NOT a top-level alias here
        // because it is too generic as a shell verb; it still resolves via `studio start`).
        "home"
        | "overview"
        | "dashboard"
        // Canonical 10-domain Studio slugs
        | "appearance"
        | "wallpapers"
        | "display-input"
        | "display_input"
        | "audio-capture"
        | "audio_capture"
        | "network-remote"
        | "network_remote"
        | "performance-gaming"
        | "performance_gaming"
        | "storage-services"
        | "storage_services"
        | "packages-security"
        | "packages_security"
        | "notifications-keybinds"
        | "notifications_keybinds"
        | "configs-audit"
        | "configs_audit"
        // Legacy Wave 3 6-domain slugs
        | "visual-themes"
        | "visual_themes"
        | "display-layout"
        | "display_layout"
        | "audio-streams"
        | "audio_streams"
        | "network-bluetooth"
        | "network_bluetooth"
        | "performance-hardware"
        | "performance_hardware"
        | "keybinds-config"
        | "keybinds_config"
        // All legacy page subcommand aliases
        | "displays"
        | "input"
        | "desktop"
        | "applications"
        | "sound"
        | "capture"
        | "network"
        | "bluetooth"
        | "remote"
        | "performance"
        | "gaming"
        | "hardware"
        | "monitor"
        | "power-settings"
        | "storage"
        | "services"
        | "logs"
        | "packages"
        | "virtualization"
        | "security"
        | "notification-rules"
        | "shortcuts"
        | "startup"
        | "configs"
        | "config"
        | "backup"
        | "system"
        | "audit"
        | "health"
        | "preferences"
        | "language"
        | "time"
        | "calendar" => resolve_studio_tab_alias(cmd),
        _ => None,
    }
}

/// Parse CLI arguments (excluding `argv[0]`) into a full [`CliInvocation`].
pub fn parse_cli<I, S>(args: I) -> Result<CliInvocation, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let raw_tokens: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();

    // Extract global options (`--json`/`-j`, `--socket <path>`, `--socket=<path>`) before or after subcommand,
    // stopping global extraction once `--` is encountered.
    let mut format = OutputFormat::Human;
    let mut socket_path: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::with_capacity(raw_tokens.len());
    let mut idx = 0usize;
    let mut after_double_dash = false;

    while idx < raw_tokens.len() {
        let tok = &raw_tokens[idx];
        if after_double_dash {
            positional.push(tok.clone());
            idx += 1;
            continue;
        }
        match tok.as_str() {
            "--" => {
                after_double_dash = true;
                positional.push(tok.clone());
                idx += 1;
            }
            "--json" | "-j" => {
                format = OutputFormat::Json;
                idx += 1;
            }
            "--socket" | "-s" => {
                let Some(val) = raw_tokens.get(idx + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: "--socket".to_string(),
                        reason: "missing socket path".to_string(),
                    });
                };
                socket_path = Some(PathBuf::from(val));
                idx += 2;
            }
            _ if tok.starts_with("--socket=") => {
                let val = &tok["--socket=".len()..];
                if val.is_empty() {
                    return Err(CliParseError::InvalidArgument {
                        command: "--socket".to_string(),
                        reason: "empty socket path".to_string(),
                    });
                }
                socket_path = Some(PathBuf::from(val));
                idx += 1;
            }
            _ => {
                positional.push(tok.clone());
                idx += 1;
            }
        }
    }

    let Some((cmd, rest)) = positional.split_first() else {
        return Err(CliParseError::MissingCommand);
    };

    if matches!(cmd.as_str(), "-h" | "--help" | "help") {
        return Ok(CliInvocation {
            socket_path,
            format,
            command: CliCommand::Help,
        });
    }
    if matches!(cmd.as_str(), "-V" | "--version" | "version") {
        return Ok(CliInvocation {
            socket_path,
            format,
            command: CliCommand::Version,
        });
    }

    let command = parse_subcommand(cmd, rest)?;
    Ok(CliInvocation {
        socket_path,
        format,
        command,
    })
}

/// Parse CLI argument tokens (excluding `argv[0]`) directly into a [`DaemonRequest`].
///
/// Subcommands that map 1:1 to a daemon RPC return that `DaemonRequest`; `lock` returns
/// `DaemonRequest::LockSession`, `perf-status` and `record status` return
/// `DaemonRequest::GetStateSnapshot`, and `locale toggle` returns `DaemonRequest::SetLocale`
/// toggled against `UiLocale::from_env()`.
pub fn parse_cli_request<I, S>(args: I) -> Result<DaemonRequest, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let invocation = parse_cli(args)?;
    match invocation.command {
        CliCommand::Rpc(req) => Ok(req),
        CliCommand::Lock => Ok(DaemonRequest::LockSession),
        CliCommand::PerfStatus | CliCommand::RecordStatus | CliCommand::CastStatus => {
            Ok(DaemonRequest::GetStateSnapshot)
        }
        CliCommand::LocaleToggle => Ok(DaemonRequest::SetLocale {
            locale: UiLocale::from_env().toggle(),
        }),
        CliCommand::VolumeSet { percent } => Ok(DaemonRequest::VolumeSet { percent }),
        CliCommand::BrightnessSet { percent } => Ok(DaemonRequest::BrightnessSet { percent }),
        CliCommand::Events { .. } => Ok(DaemonRequest::SubscribeEvents),
        CliCommand::Launch { category, .. } => Err(CliParseError::InvalidArgument {
            command: "launch".to_string(),
            reason: format!(
                "local execvp target '{}' is executed directly without daemon RPC",
                category.as_slug()
            ),
        }),
        CliCommand::ColorPick { .. } => Err(CliParseError::InvalidArgument {
            command: "color-pick".to_string(),
            reason: "color-pick orchestrates niri pick-color + clipboard + OSD".to_string(),
        }),
        CliCommand::Completions(_) => Err(CliParseError::InvalidArgument {
            command: "completions".to_string(),
            reason: "completions generates a local shell script without daemon RPC".to_string(),
        }),
        CliCommand::Doctor(_) => Err(CliParseError::InvalidArgument {
            command: "doctor".to_string(),
            reason: "doctor executes local diagnostics and optional bundle export without a single RPC".to_string(),
        }),
        CliCommand::Monkey(_) => Err(CliParseError::InvalidArgument {
            command: "monkey".to_string(),
            reason: "monkey runs a multi-stage RPC & D-Bus test harness".to_string(),
        }),
        CliCommand::Help | CliCommand::Version => Err(CliParseError::InvalidArgument {
            command: "help".to_string(),
            reason: "meta flag does not produce a daemon RPC".to_string(),
        }),
    }
}

pub(super) fn parse_surface_action_flag(
    cmd: &str,
    rest: &[String],
) -> Result<Option<SurfaceAction>, CliParseError> {
    if rest.len() > 1 {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unexpected trailing argument '{}'", rest[1]),
        });
    }
    let Some(first) = rest.first().map(String::as_str) else {
        return Ok(None);
    };
    match first {
        "toggle" | "--toggle" => Ok(Some(SurfaceAction::Toggle)),
        "open" | "--open" => Ok(Some(SurfaceAction::Open)),
        "close" | "--close" => Ok(Some(SurfaceAction::Close)),
        other => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("expected optional open|close|toggle, got '{other}'"),
        }),
    }
}

pub(super) fn wrap_surface_or_default(
    cmd: &str,
    rest: &[String],
    surface: ShellSurface,
    default_req: DaemonRequest,
) -> Result<CliCommand, CliParseError> {
    match parse_surface_action_flag(cmd, rest)? {
        None => Ok(CliCommand::Rpc(default_req)),
        Some(action) => Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action })),
    }
}

pub(super) fn parse_studio_command(
    cmd: &str,
    preset_tab: Option<StudioTab>,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    let mut tab = preset_tab;
    let mut card_id: Option<String> = None;
    let mut action: Option<SurfaceAction> = None;
    let mut i = 0usize;

    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--card" | "-c" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing card ID after --card".to_string(),
                    });
                };
                if !is_valid_studio_card_id(val) {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "invalid card ID '{val}' (expected ^[a-z0-9_-]{{1,64}}$)"
                        ),
                    });
                }
                card_id = Some(val.clone());
                i += 2;
            }
            _ if tok.starts_with("--card=") => {
                let val = &tok["--card=".len()..];
                if !is_valid_studio_card_id(val) {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "invalid card ID '{val}' (expected ^[a-z0-9_-]{{1,64}}$)"
                        ),
                    });
                }
                card_id = Some(val.to_string());
                i += 1;
            }
            "--tab" | "-t" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing tab slug after --tab".to_string(),
                    });
                };
                let parsed_tab = resolve_studio_tab_alias(val).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown studio tab '{val}'"),
                    }
                })?;
                if tab.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "duplicate studio tab argument".to_string(),
                    });
                }
                tab = Some(parsed_tab);
                i += 2;
            }
            _ if tok.starts_with("--tab=") => {
                let val = &tok["--tab=".len()..];
                let parsed_tab = resolve_studio_tab_alias(val).ok_or_else(|| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unknown studio tab '{val}'"),
                    }
                })?;
                if tab.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "duplicate studio tab argument".to_string(),
                    });
                }
                tab = Some(parsed_tab);
                i += 1;
            }
            "toggle" | "--toggle" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Toggle);
                i += 1;
            }
            "open" | "--open" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Open);
                i += 1;
            }
            "close" | "--close" => {
                if action.is_some() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected duplicate surface action '{tok}'"),
                    });
                }
                action = Some(SurfaceAction::Close);
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("unknown studio option '{other}'"),
                });
            }
            raw => {
                if tab.is_none() {
                    let parsed_tab = resolve_studio_tab_alias(raw).ok_or_else(|| {
                        CliParseError::InvalidArgument {
                            command: cmd.to_string(),
                            reason: format!("unknown studio tab '{raw}'"),
                        }
                    })?;
                    tab = Some(parsed_tab);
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

    if let Some(cid) = card_id {
        if matches!(action, Some(SurfaceAction::Close | SurfaceAction::Toggle)) {
            return Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "--card cannot be combined with close or toggle".to_string(),
            });
        }
        let Some(target_tab) = tab else {
            return Err(CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: "--card requires a Studio <tab> (e.g. studio performance-gaming --card perf-scx-silicon)".to_string(),
            });
        };
        return Ok(CliCommand::Rpc(DaemonRequest::OpenStudioCard {
            tab: target_tab,
            card_id: cid,
        }));
    }

    match action {
        None => Ok(CliCommand::Rpc(DaemonRequest::Studio(tab))),
        Some(act) => Ok(CliCommand::Rpc(DaemonRequest::Surface {
            surface: ShellSurface::Studio(tab),
            action: act,
        })),
    }
}

pub(super) fn ensure_no_extra_args(cmd: &str, trailing: &[String]) -> Result<(), CliParseError> {
    if let Some(extra) = trailing.first() {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unexpected trailing argument '{extra}'"),
        });
    }
    Ok(())
}

pub(super) fn parse_step_i16(cmd: &str, raw: Option<&String>, default: i16) -> Result<i16, CliParseError> {
    let Some(token) = raw else {
        return Ok(default);
    };
    let trimmed = token.trim().trim_end_matches('%').trim_start_matches('+');
    let step = trimmed.parse::<i16>().map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid step '{token}' (expected positive integer 1..=100)"),
    })?;
    if !(1..=100).contains(&step) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("step {step} out of range 1..=100"),
        });
    }
    Ok(step)
}

pub(super) fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" | "enabled" | "active" | "muted" => Some(true),
        "0" | "false" | "off" | "no" | "disabled" | "inactive" | "unmuted" => Some(false),
        _ => None,
    }
}

