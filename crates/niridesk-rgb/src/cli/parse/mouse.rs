//! Argument parsers for `niridesk-rgb mouse` subcommands.
//!
//! - **What this file owns**: Parsing and eager bounds validation for `mouse` subcommands
//!   (`status`, `dpi`, `stages`, `polling`, `sleep`, and `low-power`).
//! - **Does NOT own**: Top-level CLI dispatch (`mod.rs`), ARGB subcommands (`rgb.rs`),
//!   or Razer HID transport/execution (`execute.rs`).
//! - **Safety boundaries**: Delegates range checks to `DpiPair`, `DpiStages`, `PollingRate`,
//!   `cmd_set_idle_time`, and `LowBatteryThreshold` at parse time so invalid values fail
//!   before opening any `hidraw` device node.

use crate::error::RgbError;
use crate::razer::{DpiPair, DpiStages, LowBatteryThreshold, PollingRate, cmd_set_idle_time};

use super::super::sanitize::{MAX_CLI_ERR_ECHO_CHARS, is_bounded_ascii_uint, sanitize_cli_text};
use super::super::types::CliCommand;

fn echo(raw: &str) -> String {
    sanitize_cli_text(raw, MAX_CLI_ERR_ECHO_CHARS)
}

fn parse_ascii_u8(raw: &str) -> Option<u8> {
    is_bounded_ascii_uint(raw).then(|| raw.parse::<u8>().ok()).flatten()
}

fn parse_ascii_u16(raw: &str) -> Option<u16> {
    is_bounded_ascii_uint(raw).then(|| raw.parse::<u16>().ok()).flatten()
}

pub(super) fn parse_mouse_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(RgbError::Cli(
            "missing 'mouse' subcommand (expected status, dpi, stages, polling, sleep, or low-power)"
                .into(),
        ));
    };
    let rest = &args[1..];
    match sub {
        "status" => parse_mouse_status(rest),
        "dpi" => parse_mouse_dpi(rest),
        "stages" => parse_mouse_stages(rest),
        "polling" => parse_mouse_polling(rest),
        "sleep" => parse_mouse_sleep(rest),
        "low-power" => parse_mouse_low_power(rest),
        other => Err(RgbError::Cli(format!(
            "unknown mouse subcommand '{}' (expected status, dpi, stages, polling, sleep, or low-power)",
            echo(other)
        ))),
    }
}

fn parse_mouse_status(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--json" => json = true,
            other => {
                return Err(RgbError::Cli(format!(
                    "unknown argument '{}' for mouse status",
                    echo(other)
                )));
            }
        }
    }
    Ok(CliCommand::MouseStatus { json })
}

fn parse_mouse_dpi(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut nums = Vec::new();
    let mut dry_run = false;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for mouse dpi",
                    echo(flag)
                )));
            }
            raw => {
                if nums.len() >= 2 {
                    return Err(RgbError::Cli(
                        "too many DPI arguments (usage: mouse dpi <X> [Y])".into(),
                    ));
                }
                let v = parse_ascii_u16(raw).ok_or_else(|| {
                    RgbError::Cli(format!(
                        "invalid DPI value '{}' (expected 100..26000)",
                        echo(raw)
                    ))
                })?;
                nums.push(v);
            }
        }
    }
    let dpi = match nums.as_slice() {
        [x] => DpiPair::uniform(*x)?,
        [x, y] => DpiPair::new(*x, *y)?,
        [] => {
            return Err(RgbError::Cli(
                "missing DPI value (usage: mouse dpi <X> [Y])".into(),
            ));
        }
        _ => {
            return Err(RgbError::Cli(
                "too many DPI arguments (usage: mouse dpi <X> [Y])".into(),
            ));
        }
    };
    Ok(CliCommand::MouseDpi { dpi, dry_run, json })
}

fn parse_mouse_stages(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut positionals = Vec::new();
    let mut dry_run = false;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for mouse stages",
                    echo(flag)
                )));
            }
            raw => {
                if positionals.len() >= 6 {
                    return Err(RgbError::Cli(
                        "too many stage arguments (expected 1..=5 stages)".into(),
                    ));
                }
                positionals.push(raw);
            }
        }
    }
    if positionals.len() < 2 {
        return Err(RgbError::Cli(
            "usage: mouse stages <ACTIVE> <DPI1> [DPI2 ...] (1..=5 stages, e.g. 2 800 1600 3200)"
                .into(),
        ));
    }
    let active_stage = parse_ascii_u8(positionals[0]).ok_or_else(|| {
        RgbError::Cli(format!(
            "invalid active stage '{}' (expected 1..5)",
            echo(positionals[0])
        ))
    })?;
    let mut stage_pairs = Vec::new();
    for spec in &positionals[1..] {
        let pair = if let Some((xs, ys)) = spec.split_once(':').or_else(|| spec.split_once('x')) {
            let x = parse_ascii_u16(xs)
                .ok_or_else(|| RgbError::Cli(format!("invalid stage DPI X '{}'", echo(xs))))?;
            let y = parse_ascii_u16(ys)
                .ok_or_else(|| RgbError::Cli(format!("invalid stage DPI Y '{}'", echo(ys))))?;
            DpiPair::new(x, y)?
        } else {
            let v = parse_ascii_u16(spec)
                .ok_or_else(|| RgbError::Cli(format!("invalid stage DPI '{}'", echo(spec))))?;
            DpiPair::uniform(v)?
        };
        stage_pairs.push(pair);
    }
    let stages = DpiStages::new(active_stage, stage_pairs)?;
    Ok(CliCommand::MouseStages {
        stages,
        dry_run,
        json,
    })
}

fn parse_mouse_polling(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut hz_arg: Option<u16> = None;
    let mut dry_run = false;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for mouse polling",
                    echo(flag)
                )));
            }
            raw => {
                if hz_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{}' for mouse polling",
                        echo(raw)
                    )));
                }
                let v = parse_ascii_u16(raw).ok_or_else(|| {
                    RgbError::Cli(format!(
                        "invalid polling rate '{}' (expected 125, 500, or 1000)",
                        echo(raw)
                    ))
                })?;
                hz_arg = Some(v);
            }
        }
    }
    let hz = hz_arg.ok_or_else(|| {
        RgbError::Cli("missing polling rate (expected 125, 500, or 1000)".into())
    })?;
    let rate = PollingRate::from_hz(hz)?;
    Ok(CliCommand::MousePolling {
        rate,
        dry_run,
        json,
    })
}

fn parse_mouse_sleep(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut secs_arg: Option<u16> = None;
    let mut dry_run = false;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for mouse sleep",
                    echo(flag)
                )));
            }
            raw => {
                if secs_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{}' for mouse sleep",
                        echo(raw)
                    )));
                }
                let v = parse_ascii_u16(raw).ok_or_else(|| {
                    RgbError::Cli(format!(
                        "invalid sleep timeout '{}' (expected 60..900 seconds)",
                        echo(raw)
                    ))
                })?;
                secs_arg = Some(v);
            }
        }
    }
    let seconds = secs_arg.ok_or_else(|| {
        RgbError::Cli("missing sleep timeout seconds (expected 60..900)".into())
    })?;
    // Validate bounds eagerly at parse time.
    let _ = cmd_set_idle_time(seconds)?;
    Ok(CliCommand::MouseSleep {
        seconds,
        dry_run,
        json,
    })
}

fn parse_mouse_low_power(rest: &[String]) -> Result<CliCommand, RgbError> {
    let mut pct_arg: Option<u8> = None;
    let mut dry_run = false;
    let mut json = false;
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for mouse low-power",
                    echo(flag)
                )));
            }
            raw => {
                if pct_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{}' for mouse low-power",
                        echo(raw)
                    )));
                }
                let v = parse_ascii_u8(raw).ok_or_else(|| {
                    RgbError::Cli(format!(
                        "invalid low-power percentage '{}' (expected 5..25)",
                        echo(raw)
                    ))
                })?;
                pct_arg = Some(v);
            }
        }
    }
    let pct = pct_arg.ok_or_else(|| {
        RgbError::Cli("missing low-power percentage (expected 5..25)".into())
    })?;
    let threshold = LowBatteryThreshold::from_percent(pct)?;
    Ok(CliCommand::MouseLowPower {
        threshold,
        dry_run,
        json,
    })
}
