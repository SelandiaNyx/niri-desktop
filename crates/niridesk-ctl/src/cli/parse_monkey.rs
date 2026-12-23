//! CLI parser for the 5-stage `monkey` Chaos Monkey harness and wallpaper path validation.

use std::path::PathBuf;

use super::types::{CliParseError, MonkeyCliArgs};

pub(super) fn parse_monkey_args(cmd: &str, rest: &[String]) -> Result<MonkeyCliArgs, CliParseError> {
    let mut cfg = MonkeyCliArgs::default();
    let mut i = 0usize;
    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--seed" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u64> value after --seed".to_string(),
                    });
                };
                cfg.seed = parse_u64_flexible(cmd, "--seed", val)?;
                i += 2;
            }
            _ if tok.starts_with("--seed=") => {
                cfg.seed = parse_u64_flexible(cmd, "--seed", &tok["--seed=".len()..])?;
                i += 1;
            }
            "--rounds" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u32> value after --rounds".to_string(),
                    });
                };
                let rounds = val.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid --rounds '{val}'"),
                })?;
                if rounds == 0 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "--rounds must be >= 1".to_string(),
                    });
                }
                cfg.rounds = rounds;
                i += 2;
            }
            _ if tok.starts_with("--rounds=") => {
                let val = &tok["--rounds=".len()..];
                let rounds = val.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!("invalid --rounds '{val}'"),
                })?;
                if rounds == 0 {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "--rounds must be >= 1".to_string(),
                    });
                }
                cfg.rounds = rounds;
                i += 1;
            }
            "--report" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <path.json> after --report".to_string(),
                    });
                };
                cfg.report_path = Some(PathBuf::from(val));
                i += 2;
            }
            _ if tok.starts_with("--report=") => {
                let val = &tok["--report=".len()..];
                if val.is_empty() {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "empty path in --report=".to_string(),
                    });
                }
                cfg.report_path = Some(PathBuf::from(val));
                i += 1;
            }
            "--dbus-address" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing D-Bus address after --dbus-address".to_string(),
                    });
                };
                cfg.dbus_address = Some(val.clone());
                i += 2;
            }
            _ if tok.starts_with("--dbus-address=") => {
                cfg.dbus_address = Some(tok["--dbus-address=".len()..].to_string());
                i += 1;
            }
            "--jitter-max-ms" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u64> after --jitter-max-ms".to_string(),
                    });
                };
                cfg.jitter_max_ms = val.parse::<u64>().map_err(|_| {
                    CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("invalid --jitter-max-ms '{val}'"),
                    }
                })?;
                i += 2;
            }
            "--wayland-input" => {
                cfg.wayland_input = true;
                i += 1;
            }
            "--no-wayland-input" => {
                cfg.wayland_input = false;
                i += 1;
            }
            other => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown monkey option '{other}' (expected --seed, --rounds, --report, --dbus-address, --jitter-max-ms, --wayland-input)"
                    ),
                });
            }
        }
    }
    Ok(cfg)
}

fn parse_u64_flexible(cmd: &str, flag: &str, raw: &str) -> Result<u64, CliParseError> {
    let trimmed = raw.trim();
    let parsed =
        if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16)
        } else {
            trimmed.parse::<u64>()
        };
    parsed.map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} value '{raw}'"),
    })
}


pub(super) fn validate_wallpaper_path(cmd: &str, path: &str) -> Result<(), CliParseError> {
    if path.is_empty() || path.contains('\n') || path.contains('\r') || path.contains('\0') {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "wallpaper path must be non-empty and must not contain newline or NUL"
                .to_string(),
        });
    }
    Ok(())
}
