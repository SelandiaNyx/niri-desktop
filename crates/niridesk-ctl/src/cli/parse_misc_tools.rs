//! Sub-parsers for `events`, `mode`, `rail-style`, `color-pick`, and `doctor` in `niridesk-ctl`.
//!
//! - **What this file owns**: `parse_events_command`, `parse_mode_command`,
//!   `parse_rail_style_command`, `parse_color_pick_command`, and `parse_doctor_command`.
//! - **Does NOT own**: Doctor probe execution (`doctor/`) or IPC socket transport.
//! - **Hardening invariants**: Deduplicates `--bundle`/`--bundle=` and
//!   `--journal-lines`/`--journal-lines=` validation, rejecting empty/NUL bundle paths and
//!   out-of-range journal line counts (`1..=500`).

use std::path::PathBuf;

use niridesk_ipc::DaemonRequest;

use super::types::{CliCommand, CliParseError, ColorFormat, DoctorCliArgs, is_bidi_format_char};

fn validate_bundle_path(cmd: &str, val: &str) -> Result<PathBuf, CliParseError> {
    if val.is_empty()
        || val
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "bundle path must be non-empty without control or Bidi characters".to_string(),
        });
    }
    Ok(PathBuf::from(val))
}

fn parse_journal_lines_value(cmd: &str, val: &str) -> Result<usize, CliParseError> {
    let n = val.parse::<usize>().map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid --journal-lines '{val}'"),
    })?;
    if !(1..=500).contains(&n) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "--journal-lines must be within 1..=500".to_string(),
        });
    }
    Ok(n)
}

pub(super) fn parse_events_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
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
                let n = val.parse::<usize>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid count '{val}'"),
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

pub(super) fn parse_mode_command(cmd: &str, rest: &[String]) -> Result<CliCommand, CliParseError> {
    let Some(raw) = rest.first() else {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "missing mode (expected focus|gaming|presentation|eco|undo)".to_string(),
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

pub(super) fn parse_rail_style_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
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

pub(super) fn parse_color_pick_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
    let mut fmt = None;
    let mut i = 0usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--format" | "-f" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing format after --format (expected hex|rgb|hsl)".to_string(),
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

pub(super) fn parse_doctor_command(
    cmd: &str,
    rest: &[String],
) -> Result<CliCommand, CliParseError> {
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
                args.bundle_path = Some(validate_bundle_path(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--bundle=") => {
                args.bundle_path = Some(validate_bundle_path(cmd, &tok["--bundle=".len()..])?);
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
                args.journal_lines = parse_journal_lines_value(cmd, val)?;
                i += 2;
            }
            _ if tok.starts_with("--journal-lines=") => {
                args.journal_lines =
                    parse_journal_lines_value(cmd, &tok["--journal-lines=".len()..])?;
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
