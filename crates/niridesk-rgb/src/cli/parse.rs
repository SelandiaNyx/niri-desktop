//! Pure argument parser for `niridesk-rgb` CLI subcommands.
//!
//! - **What this file owns**: [`parse_cli`] and subcommand parsers for `rgb` (`set`,
//!   `sync-theme`, `mode`) and `mouse` (`status`, `dpi`, `stages`, `polling`, `sleep`,
//!   `low-power`) with strict eager bounds validation.
//! - **Does NOT own**: Device access, command execution (`execute.rs`), or JSON output types
//!   (`types.rs`).
//! - **Safety boundaries**: Rejects unknown flags, missing flag values, unsupported `--mode direct`,
//!   and out-of-range numeric arguments before any `hidraw` handle is opened.

use crate::ene_argb::{RgbColor, RgbMode};
use crate::error::RgbError;
use crate::razer::{DpiPair, DpiStages, LowBatteryThreshold, PollingRate, cmd_set_idle_time};
use crate::theme_sync::DesktopLightingMode;

use super::types::CliCommand;

/// Parse CLI arguments (excluding argv[0]) into a typed [`CliCommand`].
pub fn parse_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    if args.is_empty() {
        return Ok(CliCommand::Help);
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "--self-test" | "self-test" => {
            let mut json = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--json" => json = true,
                    other => {
                        return Err(RgbError::Cli(format!(
                            "unknown flag '{other}' for --self-test"
                        )));
                    }
                }
            }
            Ok(CliCommand::SelfTest { json })
        }
        "probe" => {
            let mut json = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--json" => json = true,
                    other => {
                        return Err(RgbError::Cli(format!("unknown flag '{other}' for probe")));
                    }
                }
            }
            Ok(CliCommand::Probe { json })
        }
        "rgb" => parse_rgb_cli(&args[1..]),
        "mouse" => parse_mouse_cli(&args[1..]),
        other => Err(RgbError::Cli(format!(
            "unknown subcommand '{other}' (expected probe, rgb, mouse, or --self-test)"
        ))),
    }
}

fn parse_rgb_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(RgbError::Cli(
            "missing 'rgb' subcommand (expected 'set', 'sync-theme', or 'mode')".into(),
        ));
    };
    let rest = &args[1..];
    match sub {
        "set" => {
            let mut hex_arg: Option<String> = None;
            let mut mode = RgbMode::Static;
            let mut brightness: u8 = 100;
            let mut channel: u8 = 0;
            let mut led_count: u8 = 1;
            let mut dry_run = false;
            let mut json = false;

            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--mode" => {
                        let val = next_value(rest, &mut i, "--mode")?;
                        mode = RgbMode::from_slug(val).ok_or_else(|| {
                            RgbError::Cli(format!(
                                "invalid --mode '{val}' (expected static, breath, or off)"
                            ))
                        })?;
                        if mode == RgbMode::Direct {
                            return Err(RgbError::Cli(
                                "--mode direct requires a per-LED payload and is not supported by 'rgb set' (expected static, breath, or off)".into(),
                            ));
                        }
                    }
                    "--brightness" => {
                        let val = next_value(rest, &mut i, "--brightness")?;
                        brightness = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --brightness '{val}' (expected 0..100)"))
                        })?;
                        if brightness > 100 {
                            return Err(RgbError::OutOfRange {
                                name: "brightness",
                                value: u64::from(brightness),
                                min: 0,
                                max: 100,
                            });
                        }
                    }
                    "--channel" => {
                        let val = next_value(rest, &mut i, "--channel")?;
                        channel = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --channel '{val}' (expected 0..7)"))
                        })?;
                        if channel > 7 {
                            return Err(RgbError::OutOfRange {
                                name: "channel",
                                value: u64::from(channel),
                                min: 0,
                                max: 7,
                            });
                        }
                    }
                    "--leds" => {
                        let val = next_value(rest, &mut i, "--leds")?;
                        led_count = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --leds '{val}' (expected 1..16)"))
                        })?;
                        if led_count == 0 || led_count > 16 {
                            return Err(RgbError::OutOfRange {
                                name: "leds",
                                value: u64::from(led_count),
                                min: 1,
                                max: 16,
                            });
                        }
                    }
                    "--dry-run" => dry_run = true,
                    "--json" => json = true,
                    arg if arg.starts_with('-') => {
                        return Err(RgbError::Cli(format!("unknown flag '{arg}' for rgb set")));
                    }
                    positional => {
                        if hex_arg.is_some() {
                            return Err(RgbError::Cli(format!(
                                "unexpected extra argument '{positional}' for rgb set"
                            )));
                        }
                        hex_arg = Some(positional.to_string());
                    }
                }
                i += 1;
            }

            let color = match (hex_arg, mode) {
                (Some(hex), _) => RgbColor::from_hex(&hex)?,
                (None, RgbMode::Off) => RgbColor::OFF,
                (None, _) => {
                    return Err(RgbError::Cli(
                        "missing <HEX> argument for 'rgb set' (e.g. #39c5bb)".into(),
                    ));
                }
            };

            Ok(CliCommand::RgbSet {
                color,
                mode,
                brightness,
                channel,
                led_count,
                dry_run,
                json,
            })
        }
        "sync-theme" => {
            let mut mode = RgbMode::Static;
            let mut brightness: u8 = 100;
            let mut preset: Option<String> = None;
            let mut include_secondary = false;
            let mut dry_run = false;
            let mut json = false;

            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--mode" => {
                        let val = next_value(rest, &mut i, "--mode")?;
                        mode = RgbMode::from_slug(val).ok_or_else(|| {
                            RgbError::Cli(format!(
                                "invalid --mode '{val}' (expected static, breath, or off)"
                            ))
                        })?;
                        if mode == RgbMode::Direct {
                            return Err(RgbError::Cli(
                                "--mode direct requires a per-LED payload and is not supported by 'rgb sync-theme' (expected static, breath, or off)".into(),
                            ));
                        }
                    }
                    "--brightness" => {
                        let val = next_value(rest, &mut i, "--brightness")?;
                        brightness = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --brightness '{val}' (expected 0..100)"))
                        })?;
                        if brightness > 100 {
                            return Err(RgbError::OutOfRange {
                                name: "brightness",
                                value: u64::from(brightness),
                                min: 0,
                                max: 100,
                            });
                        }
                    }
                    "--preset" => {
                        preset = Some(next_value(rest, &mut i, "--preset")?.to_string());
                    }
                    "--secondary" => include_secondary = true,
                    "--dry-run" => dry_run = true,
                    "--json" => json = true,
                    other => {
                        return Err(RgbError::Cli(format!(
                            "unknown argument '{other}' for rgb sync-theme"
                        )));
                    }
                }
                i += 1;
            }

            Ok(CliCommand::RgbSyncTheme {
                mode,
                brightness,
                preset,
                include_secondary,
                dry_run,
                json,
            })
        }
        "mode" => {
            let mut mode_arg: Option<DesktopLightingMode> = None;
            let mut channel: u8 = 0;
            let mut led_count: u8 = 1;
            let mut preset: Option<String> = None;
            let mut dry_run = false;
            let mut json = false;

            let mut i = 0;
            while i < rest.len() {
                match rest[i].as_str() {
                    "--channel" => {
                        let val = next_value(rest, &mut i, "--channel")?;
                        channel = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --channel '{val}' (expected 0..7)"))
                        })?;
                        if channel > 7 {
                            return Err(RgbError::OutOfRange {
                                name: "channel",
                                value: u64::from(channel),
                                min: 0,
                                max: 7,
                            });
                        }
                    }
                    "--leds" => {
                        let val = next_value(rest, &mut i, "--leds")?;
                        led_count = val.parse::<u8>().map_err(|_| {
                            RgbError::Cli(format!("invalid --leds '{val}' (expected 1..16)"))
                        })?;
                        if led_count == 0 || led_count > 16 {
                            return Err(RgbError::OutOfRange {
                                name: "leds",
                                value: u64::from(led_count),
                                min: 1,
                                max: 16,
                            });
                        }
                    }
                    "--preset" => {
                        preset = Some(next_value(rest, &mut i, "--preset")?.to_string());
                    }
                    "--dry-run" => dry_run = true,
                    "--json" => json = true,
                    flag if flag.starts_with('-') => {
                        return Err(RgbError::Cli(format!("unknown flag '{flag}' for rgb mode")));
                    }
                    positional => {
                        if mode_arg.is_some() {
                            return Err(RgbError::Cli(format!(
                                "unexpected extra argument '{positional}' for rgb mode"
                            )));
                        }
                        let parsed = DesktopLightingMode::from_slug(positional).ok_or_else(|| {
                            RgbError::Cli(format!(
                                "invalid desktop mode '{positional}' (expected focus, gaming, presentation, eco, or off)"
                            ))
                        })?;
                        mode_arg = Some(parsed);
                    }
                }
                i += 1;
            }

            let desktop_mode = mode_arg.ok_or_else(|| {
                RgbError::Cli(
                    "missing <MODE> argument for 'rgb mode' (expected focus, gaming, presentation, eco, or off)"
                        .into(),
                )
            })?;

            Ok(CliCommand::RgbModePreset {
                desktop_mode,
                channel,
                led_count,
                preset,
                dry_run,
                json,
            })
        }
        other => Err(RgbError::Cli(format!(
            "unknown rgb subcommand '{other}' (expected 'set', 'sync-theme', or 'mode')"
        ))),
    }
}

fn parse_mouse_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(RgbError::Cli(
            "missing 'mouse' subcommand (expected status, dpi, stages, polling, sleep, or low-power)"
                .into(),
        ));
    };
    let rest = &args[1..];
    match sub {
        "status" => {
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
        "dpi" => {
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
        "stages" => {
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
                    let x = xs.parse::<u16>().map_err(|_| {
                        RgbError::Cli(format!("invalid stage DPI X '{xs}'"))
                    })?;
                    let y = ys.parse::<u16>().map_err(|_| {
                        RgbError::Cli(format!("invalid stage DPI Y '{ys}'"))
                    })?;
                    DpiPair::new(x, y)?
                } else {
                    let v = spec.parse::<u16>().map_err(|_| {
                        RgbError::Cli(format!("invalid stage DPI '{spec}'"))
                    })?;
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
        "polling" => {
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
        "sleep" => {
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
        "low-power" => {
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
        other => Err(RgbError::Cli(format!(
            "unknown mouse subcommand '{other}' (expected status, dpi, stages, polling, sleep, or low-power)"
        ))),
    }
}

fn next_value<'a>(args: &'a [String], idx: &mut usize, flag: &str) -> Result<&'a str, RgbError> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| RgbError::Cli(format!("flag '{flag}' requires a value")))
}
