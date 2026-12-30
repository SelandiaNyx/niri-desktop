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
    let n = val
        .parse::<usize>()
        .map_err(|_| CliParseError::InvalidArgument {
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
                let n = val
                    .parse::<usize>()
                    .map_err(|_| CliParseError::InvalidArgument {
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
    let goal =
        niridesk_ipc::SceneGoal::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "unknown mode (expected focus|gaming|presentation|eco|undo)".to_string(),
        })?;
    // Never fall back to DesktopMode on an older server. That route used
    // to bypass review and commit changes immediately.
    Ok(CliCommand::Rpc(DaemonRequest::Scene(
        niridesk_ipc::SceneAction::Open(goal),
    )))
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
    let style =
        niridesk_ipc::RailStyle::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("unknown rail style '{raw}' (expected floating_islands|unified_spine)"),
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
    let mut count_requested = false;
    let invalid = |message: &str| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: message.to_string(),
    };
    let mut i = 0usize;
    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            // This is also the pre-write compatibility check. Older versions
            // reject this option before probing or opening any destination.
            _ if tok.starts_with("--bundle-parent-v2=") => {
                let value = &tok["--bundle-parent-v2=".len()..];
                let identity = value.split_once(',').and_then(|(dev, ino)| {
                    Some((dev.parse::<u64>().ok()?, ino.parse::<u64>().ok()?))
                });
                if args.bundle_parent.is_some() || identity.is_none() {
                    return Err(invalid("invalid or duplicate export directory identity"));
                }
                args.bundle_parent = identity;
                i += 1;
            }
            _ if args.bundle_path.is_some()
                && (matches!(tok, "--bundle" | "-b") || tok.starts_with("--bundle=")) =>
            {
                return Err(invalid("only one bundle destination is allowed"));
            }
            "--bundle" | "-b" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <path.tar.gz> after --bundle".to_string(),
                    });
                };
                if val.starts_with('-') {
                    return Err(invalid("use --bundle=<path> for a name starting with '-'"));
                }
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
                count_requested = true;
                args.journal_lines = parse_journal_lines_value(cmd, val)?;
                i += 2;
            }
            _ if tok.starts_with("--journal-lines=") => {
                count_requested = true;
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
    if args.bundle_path.is_some() {
        // The ordinary local doctor retains its existing behavior. A saved
        // report reads only priorities and only on explicit request.
        args.include_journal &= count_requested;
    } else if args.bundle_parent.is_some() {
        return Err(invalid("an export directory identity requires --bundle"));
    }
    Ok(CliCommand::Doctor(args))
}
