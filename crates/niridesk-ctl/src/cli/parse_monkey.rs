//! CLI parser for the 5-stage `monkey` Chaos Monkey harness and wallpaper path validation.

use std::path::PathBuf;

use super::types::{CliParseError, MonkeyCliArgs, is_bidi_format_char};

const MAX_MONKEY_ROUNDS: u32 = 1_000;
const MAX_MONKEY_JITTER_MS: u64 = 60_000;

fn parse_rounds(cmd: &str, val: &str) -> Result<u32, CliParseError> {
    let rounds = val.parse::<u32>().map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid --rounds '{val}'"),
    })?;
    if !(1..=MAX_MONKEY_ROUNDS).contains(&rounds) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("--rounds must be within 1..={MAX_MONKEY_ROUNDS}"),
        });
    }
    Ok(rounds)
}

fn parse_jitter_ms(cmd: &str, val: &str) -> Result<u64, CliParseError> {
    let ms = val.parse::<u64>().map_err(|_| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid --jitter-max-ms '{val}'"),
    })?;
    if ms > MAX_MONKEY_JITTER_MS {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("--jitter-max-ms must be <= {MAX_MONKEY_JITTER_MS}"),
        });
    }
    Ok(ms)
}

fn validate_clean_option_value(cmd: &str, flag: &str, val: &str) -> Result<String, CliParseError> {
    if val.is_empty() || val.chars().any(|c| c.is_control() || is_bidi_format_char(c)) {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("{flag} must be non-empty without control or Bidi characters"),
        });
    }
    Ok(val.to_string())
}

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
                cfg.rounds = parse_rounds(cmd, val)?;
                i += 2;
            }
            _ if tok.starts_with("--rounds=") => {
                cfg.rounds = parse_rounds(cmd, &tok["--rounds=".len()..])?;
                i += 1;
            }
            "--report" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <path.json> after --report".to_string(),
                    });
                };
                cfg.report_path = Some(PathBuf::from(validate_clean_option_value(
                    cmd, "--report", val,
                )?));
                i += 2;
            }
            _ if tok.starts_with("--report=") => {
                let val = &tok["--report=".len()..];
                cfg.report_path = Some(PathBuf::from(validate_clean_option_value(
                    cmd, "--report", val,
                )?));
                i += 1;
            }
            "--dbus-address" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing D-Bus address after --dbus-address".to_string(),
                    });
                };
                cfg.dbus_address = Some(validate_clean_option_value(cmd, "--dbus-address", val)?);
                i += 2;
            }
            _ if tok.starts_with("--dbus-address=") => {
                cfg.dbus_address = Some(validate_clean_option_value(
                    cmd,
                    "--dbus-address",
                    &tok["--dbus-address=".len()..],
                )?);
                i += 1;
            }
            "--jitter-max-ms" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing <u64> after --jitter-max-ms".to_string(),
                    });
                };
                cfg.jitter_max_ms = parse_jitter_ms(cmd, val)?;
                i += 2;
            }
            _ if tok.starts_with("--jitter-max-ms=") => {
                cfg.jitter_max_ms = parse_jitter_ms(cmd, &tok["--jitter-max-ms=".len()..])?;
                i += 1;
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
    if path.is_empty()
        || path
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "wallpaper path must be non-empty without control or Bidi characters"
                .to_string(),
        });
    }
    Ok(())
}
