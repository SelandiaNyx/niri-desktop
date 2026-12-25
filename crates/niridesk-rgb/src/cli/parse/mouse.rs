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

use super::super::types::CliCommand;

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
            "unknown mouse subcommand '{other}' (expected status, dpi, stages, polling, sleep, or low-power)"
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
                    "unknown argument '{other}' for mouse status"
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
                return Err(RgbError::Cli(format!("unknown flag '{flag}' for mouse dpi")));
            }
            raw => {
                let v = raw.parse::<u16>().map_err(|_| {
                    RgbError::Cli(format!("invalid DPI value '{raw}' (expected 100..26000)"))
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
                    "unknown flag '{flag}' for mouse stages"
                )));
            }
            raw => positionals.push(raw),
        }
    }
    if positionals.len() < 2 {
        return Err(RgbError::Cli(
            "usage: mouse stages <ACTIVE> <DPI1> [DPI2 ...] (1..=5 stages, e.g. 2 800 1600 3200)"
                .into(),
        ));
    }
    let active_stage = positionals[0].parse::<u8>().map_err(|_| {
        RgbError::Cli(format!(
            "invalid active stage '{}' (expected 1..5)",
            positionals[0]
        ))
    })?;
    let mut stage_pairs = Vec::new();
    for spec in &positionals[1..] {
        let pair = if let Some((xs, ys)) = spec.split_once(':').or_else(|| spec.split_once('x')) {
            let x = xs
                .parse::<u16>()
                .map_err(|_| RgbError::Cli(format!("invalid stage DPI X '{xs}'")))?;
            let y = ys
                .parse::<u16>()
                .map_err(|_| RgbError::Cli(format!("invalid stage DPI Y '{ys}'")))?;
            DpiPair::new(x, y)?
        } else {
            let v = spec
                .parse::<u16>()
                .map_err(|_| RgbError::Cli(format!("invalid stage DPI '{spec}'")))?;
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
                    "unknown flag '{flag}' for mouse polling"
                )));
            }
            raw => {
                if hz_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{raw}' for mouse polling"
                    )));
                }
                let v = raw.parse::<u16>().map_err(|_| {
                    RgbError::Cli(format!(
                        "invalid polling rate '{raw}' (expected 125, 500, or 1000)"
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
                    "unknown flag '{flag}' for mouse sleep"
                )));
            }
            raw => {
                if secs_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{raw}' for mouse sleep"
                    )));
                }
                let v = raw.parse::<u16>().map_err(|_| {
                    RgbError::Cli(format!(
                        "invalid sleep timeout '{raw}' (expected 60..900 seconds)"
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
                    "unknown flag '{flag}' for mouse low-power"
                )));
            }
            raw => {
                if pct_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{raw}' for mouse low-power"
                    )));
                }
                let v = raw.parse::<u8>().map_err(|_| {
                    RgbError::Cli(format!(
                        "invalid low-power percentage '{raw}' (expected 5..25)"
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
