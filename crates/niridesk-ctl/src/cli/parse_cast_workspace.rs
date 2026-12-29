//! Sub-parsers for `cast`, `workspace`, and `surface` commands in `niridesk-ctl`.
//!
//! - **What this file owns**: `parse_cast_command`, `parse_workspace_command`, and
//!   `parse_surface_command`.
//! - **Does NOT own**: IPC socket execution or `niridesk-sys` calls (zero-GTK / zero-sys).
//! - **Hardening invariants**: Rejects empty `--workspace=` flags and NUL/control characters in
//!   workspace names and targets before constructing IPC requests.

use niridesk_ipc::{DaemonRequest, ShellSurface, SurfaceAction};

use super::parse_core::{
    ensure_no_extra_args, parse_surface_action_flag, resolve_studio_tab_alias,
};
use super::types::{CliCommand, CliParseError, is_bidi_format_char};

fn validate_clean_workspace_token(cmd: &str, label: &str, raw: &str) -> Result<String, CliParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("{label} must be non-empty"),
        });
    }
    if raw
        .chars()
        .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("{label} must not contain control or Bidi characters"),
        });
    }
    Ok(raw.to_string())
}

pub(super) fn parse_cast_command(cmd: &str, rest: &[String]) -> Result<CliCommand, CliParseError> {
    let target_required = || CliParseError::InvalidArgument {
        command: cmd.to_owned(),
        reason: "cast-target-required".to_string(),
    };
    match rest.first().map(String::as_str) {
        None | Some("status") | Some("--status") => {
            ensure_no_extra_args(cmd, rest.get(1..).unwrap_or(&[]))?;
            Ok(CliCommand::CastStatus)
        }
        Some("window") => {
            ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
            let id = rest
                .get(1)
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(target_required)?;
            Ok(CliCommand::Rpc(DaemonRequest::CastSetWindow {
                id: Some(id),
            }))
        }
        Some("monitor") | Some("output") => {
            ensure_no_extra_args(cmd, rest.get(2..).unwrap_or(&[]))?;
            let output = match rest.get(1) {
                Some(raw) if !raw.is_empty() && raw.trim() == raw && raw.chars().count() <= 64 => {
                    Some(validate_clean_workspace_token(cmd, "monitor output", raw)?)
                }
                _ => return Err(target_required()),
            };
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
    }
}

pub(super) fn parse_workspace_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    match rest.first().map(String::as_str) {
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
                        workspace = Some(validate_clean_workspace_token(cmd, "--workspace", val)?);
                        i += 2;
                    }
                    tok if tok.starts_with("--workspace=") => {
                        let val = &tok["--workspace=".len()..];
                        workspace = Some(validate_clean_workspace_token(cmd, "--workspace", val)?);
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
                            name = Some(validate_clean_workspace_token(cmd, "workspace name", raw)?);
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
            let Some(name) = name else {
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
            let workspace = match rest.get(1) {
                None => None,
                Some(raw) => Some(validate_clean_workspace_token(cmd, "workspace", raw)?),
            };
            Ok(CliCommand::Rpc(DaemonRequest::WorkspaceClearName {
                workspace,
            }))
        }
        other => Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("expected rename|unname, got {other:?}"),
        }),
    }
}

pub(super) fn parse_surface_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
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
    let action = parse_surface_action_flag(cmd, &rest[1..])?.unwrap_or(SurfaceAction::Toggle);
    Ok(CliCommand::Rpc(DaemonRequest::Surface { surface, action }))
}
