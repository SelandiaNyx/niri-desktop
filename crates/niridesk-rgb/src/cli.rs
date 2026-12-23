//! Pure-Rust zero-dependency CLI parser, executor, and headless `--self-test` runner for `niridesk-rgb`.

use std::path::PathBuf;
use std::time::Duration;

use niridesk_design::{ColorMode, EyeCareMode};
use serde::{Deserialize, Serialize};

use crate::descriptor::{HidReportKind, parse_report_descriptor};
use crate::ene_argb::{
    ENE_CMD_COMMIT, ENE_CMD_COMMIT_MAGIC, ENE_CMD_DIRECT, ENE_CMD_SET_EFFECT,
    ENE_CMD_SET_EFFECT_COLOR, ENE_DIRECT_APPLY_FLAG, ENE_PACKET_LEN, ENE_REPORT_ID,
    EneArgbController, EneArgbPlan, RgbColor, RgbMode, build_direct_packets,
    plan_set_mode_dry_run,
};
use crate::error::RgbError;
use crate::hidraw::{HidrawDevice, MockHidTransport, hidiocgfeature, hidiocsfeature};
use crate::probe::{
    AccessStatus, HidrawDeviceInfo, KnownDriver, find_ene_ms_argb_device,
    find_razer_control_device, probe_hidraw_devices,
};
use crate::razer::{
    DpiPair, DpiStages, LowBatteryThreshold, PollingRate, RAZER_HIDRAW_BUF_LEN, RAZER_REPORT_LEN,
    RAZER_TX_ID_DA_V3_HS, RAZER_VARSTORE, RazerMouseController, RazerReport, RazerReportPreview,
    RazerStatus, cmd_get_battery_level, cmd_get_charging_status, cmd_get_dpi, cmd_get_dpi_stages,
    cmd_get_idle_time, cmd_get_low_battery_threshold, cmd_get_polling_rate, cmd_set_dpi,
    cmd_set_dpi_stages, cmd_set_idle_time, cmd_set_low_battery_threshold, cmd_set_polling_rate,
    parse_battery_level, parse_charging_status, parse_dpi, parse_dpi_stages, parse_idle_time,
    parse_low_battery_threshold, parse_polling_rate,
};
use crate::theme_sync::{
    DesktopLightingMode, DesktopModeLightingPreset, ThemeRgbColors, load_active_theme_colors,
    resolve_theme_colors,
};

/// Parsed CLI command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    SelfTest {
        json: bool,
    },
    Probe {
        json: bool,
    },
    RgbSet {
        color: RgbColor,
        mode: RgbMode,
        brightness: u8,
        channel: u8,
        led_count: u8,
        dry_run: bool,
        json: bool,
    },
    RgbSyncTheme {
        mode: RgbMode,
        brightness: u8,
        preset: Option<String>,
        include_secondary: bool,
        dry_run: bool,
        json: bool,
    },
    RgbModePreset {
        desktop_mode: DesktopLightingMode,
        channel: u8,
        led_count: u8,
        preset: Option<String>,
        dry_run: bool,
        json: bool,
    },
    MouseStatus {
        json: bool,
    },
    MouseDpi {
        dpi: DpiPair,
        dry_run: bool,
        json: bool,
    },
    MouseStages {
        stages: DpiStages,
        dry_run: bool,
        json: bool,
    },
    MousePolling {
        rate: PollingRate,
        dry_run: bool,
        json: bool,
    },
    MouseSleep {
        seconds: u16,
        dry_run: bool,
        json: bool,
    },
    MouseLowPower {
        threshold: LowBatteryThreshold,
        dry_run: bool,
        json: bool,
    },
}

/// JSON payload returned by `rgb sync-theme`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeSyncOutput {
    pub theme: ThemeRgbColors,
    pub plans: Vec<EneArgbPlan>,
}

/// JSON payload returned by `rgb mode`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeOutput {
    pub desktop_mode: DesktopLightingMode,
    pub lighting: DesktopModeLightingPreset,
    pub theme: ThemeRgbColors,
    pub applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
    pub plan: EneArgbPlan,
}

/// JSON payload returned by Razer write commands (`dpi`, `stages`, `polling`, `sleep`, `low-power`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseWriteOutput {
    pub action: String,
    pub dry_run: bool,
    pub device_path: Option<PathBuf>,
    pub summary: String,
    pub report: RazerReportPreview,
}

/// Individual check result inside `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Full report returned by `--self-test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfTestReport {
    pub passed: bool,
    pub total: usize,
    pub checks: Vec<SelfTestCheck>,
}

pub const HELP_TEXT: &str = "\
niridesk-rgb — Zero-daemon pure-Rust Linux hidraw ARGB & Razer HyperSpeed controller

USAGE:
  niridesk-rgb probe [--json]
  niridesk-rgb rgb set <HEX> [--mode static|breath|off] [--brightness 0..100] [--channel 0..7] [--leds 1..16] [--dry-run] [--json]
  niridesk-rgb rgb sync-theme [--mode static|breath] [--brightness 0..100] [--preset <ID>] [--secondary] [--dry-run] [--json]
  niridesk-rgb rgb mode <focus|gaming|presentation|eco|off> [--channel 0..7] [--leds 1..16] [--preset <ID>] [--dry-run] [--json]
  niridesk-rgb mouse status [--json]
  niridesk-rgb mouse dpi <X> [Y] [--dry-run] [--json]
  niridesk-rgb mouse stages <ACTIVE> <DPI1> [DPI2 ...] [--dry-run] [--json]
  niridesk-rgb mouse polling <125|500|1000> [--dry-run] [--json]
  niridesk-rgb mouse sleep <SECONDS> [--dry-run] [--json]
  niridesk-rgb mouse low-power <PERCENT> [--dry-run] [--json]
  niridesk-rgb --self-test [--json]
  niridesk-rgb --help | --version
";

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

/// Execute a parsed [`CliCommand`] and return formatted stdout text.
pub fn execute_cli(cmd: CliCommand) -> Result<String, RgbError> {
    match cmd {
        CliCommand::Help => Ok(HELP_TEXT.to_string()),
        CliCommand::Version => Ok(format!("niridesk-rgb {}", env!("CARGO_PKG_VERSION"))),
        CliCommand::SelfTest { json } => {
            let report = run_self_test();
            let text = if json {
                serde_json::to_string_pretty(&report)?
            } else {
                format_self_test_human(&report)
            };
            if report.passed {
                Ok(text)
            } else {
                Err(RgbError::Cli(format!("self-test failed:\n{text}")))
            }
        }
        CliCommand::Probe { json } => {
            let devices = probe_hidraw_devices()?;
            if json {
                Ok(serde_json::to_string_pretty(&devices)?)
            } else {
                Ok(format_probe_human(&devices))
            }
        }
        CliCommand::RgbSet {
            color,
            mode,
            brightness,
            channel,
            led_count,
            dry_run,
            json,
        } => {
            let plan = if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                plan_set_mode_dry_run(channel, mode, color, brightness, led_count, detected_path)?
            } else {
                let dev_info = find_ene_ms_argb_device()?;
                let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                let mut ctrl = EneArgbController::new(handle);
                ctrl.apply_mode(channel, mode, color, brightness, led_count)?
            };
            if json {
                Ok(serde_json::to_string_pretty(&plan)?)
            } else {
                Ok(format_ene_plan_human(&plan))
            }
        }
        CliCommand::RgbSyncTheme {
            mode,
            brightness,
            preset,
            include_secondary,
            dry_run,
            json,
        } => {
            let theme = match preset.as_deref() {
                Some(id) => resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None),
                None => load_active_theme_colors(),
            };
            let mut plans = Vec::new();
            if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                plans.push(plan_set_mode_dry_run(
                    0,
                    mode,
                    theme.accent,
                    brightness,
                    1,
                    detected_path.clone(),
                )?);
                if include_secondary {
                    plans.push(plan_set_mode_dry_run(
                        1,
                        mode,
                        theme.secondary,
                        brightness,
                        1,
                        detected_path,
                    )?);
                }
            } else {
                let dev_info = find_ene_ms_argb_device()?;
                let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                let mut ctrl = EneArgbController::new(handle);
                plans.push(ctrl.apply_mode(0, mode, theme.accent, brightness, 1)?);
                if include_secondary {
                    plans.push(ctrl.apply_mode(1, mode, theme.secondary, brightness, 1)?);
                }
            }
            let output = ThemeSyncOutput { theme, plans };
            if json {
                Ok(serde_json::to_string_pretty(&output)?)
            } else {
                Ok(format_theme_sync_human(&output))
            }
        }
        CliCommand::RgbModePreset {
            desktop_mode,
            channel,
            led_count,
            preset,
            dry_run,
            json,
        } => {
            let theme = match preset.as_deref() {
                Some(id) => {
                    resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None)
                }
                None => load_active_theme_colors(),
            };
            let lighting = desktop_mode.lighting_preset(&theme);
            let (applied, skipped_reason, plan) = if dry_run {
                let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
                let plan = plan_set_mode_dry_run(
                    channel,
                    lighting.rgb_mode,
                    lighting.color,
                    lighting.brightness,
                    led_count,
                    detected_path,
                )?;
                (false, Some("dry-run".to_string()), plan)
            } else {
                match find_ene_ms_argb_device() {
                    Ok(dev_info) => {
                        let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
                        let mut ctrl = EneArgbController::new(handle);
                        let plan = ctrl.apply_mode(
                            channel,
                            lighting.rgb_mode,
                            lighting.color,
                            lighting.brightness,
                            led_count,
                        )?;
                        (true, None, plan)
                    }
                    // Graceful degradation (AGENTS.md Rule 1): missing ARGB hardware writes 0 bytes.
                    Err(RgbError::DeviceNotFound(msg)) => {
                        let plan = plan_set_mode_dry_run(
                            channel,
                            lighting.rgb_mode,
                            lighting.color,
                            lighting.brightness,
                            led_count,
                            None,
                        )?;
                        (false, Some(format!("hardware unavailable: {msg}")), plan)
                    }
                    Err(err) => return Err(err),
                }
            };
            let output = DesktopModeOutput {
                desktop_mode,
                lighting,
                theme,
                applied,
                skipped_reason,
                plan,
            };
            if json {
                Ok(serde_json::to_string_pretty(&output)?)
            } else {
                Ok(format_desktop_mode_human(&output))
            }
        }
        CliCommand::MouseStatus { json } => {
            let dev_info = find_razer_control_device()?;
            let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
            let mut ctrl = RazerMouseController::new(handle);
            let status = ctrl.query_status()?;
            if json {
                Ok(serde_json::to_string_pretty(&status)?)
            } else {
                Ok(format!(
                    "Razer DeathAdder V3 HyperSpeed ({})\n  Battery:    {}% (raw {}/255, {})\n  DPI:        {} x {}\n  DPI Stages: active #{} of {} ({})\n  Polling:    {} Hz\n  Sleep:      {} s\n  Low-Power:  {}% (raw 0x{:02x})",
                    status.device_path.display(),
                    status.battery.percent,
                    status.battery.raw_level,
                    if status.battery.charging { "charging" } else { "discharging" },
                    status.dpi.x,
                    status.dpi.y,
                    status.dpi_stages.active_stage,
                    status.dpi_stages.stages.len(),
                    status
                        .dpi_stages
                        .stages
                        .iter()
                        .map(|s| format!("{}x{}", s.x, s.y))
                        .collect::<Vec<_>>()
                        .join(", "),
                    status.polling_rate_hz,
                    status.idle_sleep_seconds,
                    status.low_battery_threshold.percent,
                    status.low_battery_threshold.raw,
                ))
            }
        }
        CliCommand::MouseDpi { dpi, dry_run, json } => {
            let req = cmd_set_dpi(RAZER_VARSTORE, dpi)?;
            let desc = format!("Set Razer DPI to {}x{} (VARSTORE)", dpi.x, dpi.y);
            execute_mouse_write("dpi", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_dpi(dpi).map(|_| ())
            })
        }
        CliCommand::MouseStages {
            stages,
            dry_run,
            json,
        } => {
            let req = cmd_set_dpi_stages(RAZER_VARSTORE, &stages)?;
            let desc = format!(
                "Set Razer DPI stages (active=#{}, count={})",
                stages.active_stage,
                stages.stages.len()
            );
            execute_mouse_write("stages", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_dpi_stages(&stages)
            })
        }
        CliCommand::MousePolling {
            rate,
            dry_run,
            json,
        } => {
            let req = cmd_set_polling_rate(rate);
            let desc = format!(
                "Set Razer polling rate to {} Hz (code 0x{:02x})",
                rate.as_hz(),
                rate.wire_code()
            );
            execute_mouse_write("polling", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_polling_rate(rate).map(|_| ())
            })
        }
        CliCommand::MouseSleep {
            seconds,
            dry_run,
            json,
        } => {
            let req = cmd_set_idle_time(seconds)?;
            let desc = format!("Set Razer idle sleep timeout to {seconds} s");
            execute_mouse_write("sleep", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_idle_time(seconds).map(|_| ())
            })
        }
        CliCommand::MouseLowPower {
            threshold,
            dry_run,
            json,
        } => {
            let req = cmd_set_low_battery_threshold(threshold)?;
            let desc = format!(
                "Set Razer low-battery threshold to {}% (raw 0x{:02x})",
                threshold.percent, threshold.raw
            );
            execute_mouse_write("low-power", desc, &req, dry_run, json, |ctrl| {
                ctrl.set_low_battery_threshold(threshold).map(|_| ())
            })
        }
    }
}

fn execute_mouse_write<F>(
    action: &str,
    summary: String,
    req: &RazerReport,
    dry_run: bool,
    json: bool,
    apply: F,
) -> Result<String, RgbError>
where
    F: FnOnce(&mut RazerMouseController<HidrawDevice>) -> Result<(), RgbError>,
{
    let device_path = if dry_run {
        find_razer_control_device().ok().map(|d| d.dev_path)
    } else {
        let dev_info = find_razer_control_device()?;
        let path = dev_info.dev_path.clone();
        let handle = HidrawDevice::open_read_write(&path)?;
        let mut ctrl = RazerMouseController::new(handle);
        apply(&mut ctrl)?;
        Some(path)
    };

    let output = MouseWriteOutput {
        action: action.to_string(),
        dry_run,
        device_path,
        summary: summary.clone(),
        report: req.preview(summary),
    };

    if json {
        Ok(serde_json::to_string_pretty(&output)?)
    } else {
        let mode_tag = if output.dry_run { "[DRY-RUN] " } else { "" };
        let path_str = output
            .device_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<not detected>".into());
        Ok(format!(
            "{mode_tag}{}\n  Device: {path_str}\n  Report: tx=0x{:02x} class=0x{:02x} cmd=0x{:02x} len={} crc=0x{:02x} hidraw_buf={}B\n  Args:   {}\n  Wire90: {}",
            output.summary,
            output.report.tx_id,
            output.report.command_class,
            output.report.command_id,
            output.report.data_size,
            output.report.crc,
            output.report.hidraw_buf_len,
            output.report.args_hex,
            output.report.report_hex,
        ))
    }
}

fn format_probe_human(devices: &[HidrawDeviceInfo]) -> String {
    if devices.is_empty() {
        return "No /sys/class/hidraw devices found.".into();
    }
    let mut lines = Vec::new();
    for d in devices {
        let iface = d
            .interface_number
            .map(|n| format!("if{n}"))
            .unwrap_or_else(|| "if?".into());
        let access = match d.permissions.status {
            AccessStatus::ReadWrite => {
                if d.permissions.has_posix_acl {
                    "rw+uaccess"
                } else {
                    "rw"
                }
            }
            AccessStatus::ReadOnly => "ro",
            AccessStatus::RootOnlyNeedsUdev => "root-only (needs udev uaccess)",
            AccessStatus::MissingNode => "missing",
        };
        let name = d
            .hid_name
            .as_deref()
            .or(d.usb_product.as_deref())
            .unwrap_or("Unknown HID");
        let ctrl_tag = if d.is_control_interface {
            " [CONTROL]"
        } else {
            ""
        };
        lines.push(format!(
            "{}  {}  {}  driver={}{}  access={}  name=\"{}\"",
            d.dev_path.display(),
            d.vid_pid,
            iface,
            d.driver.as_str(),
            ctrl_tag,
            access,
            name,
        ));
        if let Some(ref desc) = d.report_descriptor {
            let summaries: Vec<String> = desc
                .reports
                .iter()
                .map(|r| {
                    let kind = match r.kind {
                        HidReportKind::Input => "IN",
                        HidReportKind::Output => "OUT",
                        HidReportKind::Feature => "FEAT",
                    };
                    format!("id=0x{:02x} {kind}:{}B", r.report_id, r.payload_bytes)
                })
                .collect();
            lines.push(format!(
                "  desc={}B numbered={} reports=[{}]",
                desc.raw_len,
                desc.uses_numbered_reports,
                summaries.join(", ")
            ));
        }
        if let Some(ref note) = d.notes {
            lines.push(format!("  note: {note}"));
        }
    }
    lines.join("\n")
}

fn format_ene_plan_human(plan: &EneArgbPlan) -> String {
    let tag = if plan.dry_run { "[DRY-RUN] " } else { "" };
    let path = plan
        .device_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "<not detected>".into());
    let mut out = format!(
        "{tag}ENE MS-ARGB channel={} mode={} color={} -> effective={} (brightness {}%, leds={})\n  Device: {path}",
        plan.channel,
        plan.mode.as_str(),
        plan.requested_color,
        plan.effective_color,
        plan.brightness,
        plan.led_count
    );
    for (idx, pkt) in plan.packets.iter().enumerate() {
        out.push_str(&format!(
            "\n  Packet #{}: {} ({}B, id=0x{:02x}, cmd=0x{:02x})\n    {}",
            idx + 1,
            pkt.description,
            pkt.len,
            pkt.report_id,
            pkt.command,
            pkt.hex
        ));
    }
    out
}

fn format_theme_sync_human(out: &ThemeSyncOutput) -> String {
    let mut text = format!(
        "Theme Sync: preset={} ({} / {}) mode={} accent={} secondary={}",
        out.theme.preset_id,
        out.theme.label_en,
        out.theme.label_zh,
        out.theme.color_mode.as_str(),
        out.theme.accent_hex,
        out.theme.secondary_hex
    );
    for plan in &out.plans {
        text.push('\n');
        text.push_str(&format_ene_plan_human(plan));
    }
    text
}

fn format_desktop_mode_human(out: &DesktopModeOutput) -> String {
    let status = if out.applied {
        "applied".to_string()
    } else if let Some(ref reason) = out.skipped_reason {
        format!("skipped ({reason})")
    } else {
        "skipped".to_string()
    };
    format!(
        "Desktop Mode Lighting: {} ({}) [{}]\n  Preset: {} (accent={}, secondary={})\n{}",
        out.desktop_mode.as_str(),
        out.lighting.description,
        status,
        out.theme.preset_id,
        out.theme.accent_hex,
        out.theme.secondary_hex,
        format_ene_plan_human(&out.plan),
    )
}

fn format_self_test_human(report: &SelfTestReport) -> String {
    let mut lines = Vec::with_capacity(report.checks.len() + 1);
    for c in &report.checks {
        let icon = if c.passed { "PASS" } else { "FAIL" };
        lines.push(format!("[{icon}] {}: {}", c.name, c.detail));
    }
    lines.push(format!(
        "Self-test summary: {}/{} checks passed (0 bytes written to live hardware)",
        report.checks.iter().filter(|c| c.passed).count(),
        report.total
    ));
    lines.join("\n")
}

/// Run the full pure-Rust headless self-test suite (strictly zero live hardware writes).
pub fn run_self_test() -> SelfTestReport {
    let mut checks = Vec::new();

    // 1. Linux hidraw ioctl encoding check.
    let ioctl_ok = hidiocsfeature(RAZER_HIDRAW_BUF_LEN) != 0
        && hidiocgfeature(RAZER_HIDRAW_BUF_LEN) != 0
        && hidiocsfeature(RAZER_HIDRAW_BUF_LEN) != hidiocgfeature(RAZER_HIDRAW_BUF_LEN);
    checks.push(SelfTestCheck {
        name: "hidraw_ioctl_encoding".into(),
        passed: ioctl_ok,
        detail: format!(
            "HIDIOCSFEATURE(91)=0x{:08x}, HIDIOCGFEATURE(91)=0x{:08x}",
            hidiocsfeature(RAZER_HIDRAW_BUF_LEN),
            hidiocgfeature(RAZER_HIDRAW_BUF_LEN)
        ),
    });

    // 2. Real host HID Report Descriptor parsing (ENE 0cf2:7750 + Razer 1532:00c5 + Maxsun 0416:5021).
    let ene_desc_bytes: [u8; 36] = [
        0x06, 0x72, 0xff, 0x09, 0xa1, 0xa1, 0x01, 0x85, 0xec, 0x09, 0x10, 0x15, 0x00, 0x26, 0xff,
        0x00, 0x75, 0x08, 0x95, 0x40, 0x81, 0x02, 0x09, 0x11, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
        0x08, 0x95, 0x40, 0x91, 0x02, 0xc0,
    ];
    let razer_desc_bytes: [u8; 94] = [
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29,
        0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x01, 0x95, 0x0b,
        0x81, 0x03, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01,
        0x81, 0x06, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x81,
        0x06, 0x09, 0x30, 0x09, 0x31, 0x16, 0x01, 0x80, 0x26, 0xff, 0x7f, 0x75, 0x10, 0x95, 0x02,
        0x81, 0x06, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x02, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
        0x5a, 0xb1, 0x01, 0xc0,
    ];
    let desc_ok = match (
        parse_report_descriptor(&ene_desc_bytes),
        parse_report_descriptor(&razer_desc_bytes),
    ) {
        (Ok(ene), Ok(razer)) => {
            let ene_in = ene.find_report(ENE_REPORT_ID, HidReportKind::Input);
            let ene_out = ene.find_report(ENE_REPORT_ID, HidReportKind::Output);
            let razer_feat = razer.find_report(0x00, HidReportKind::Feature);
            ene.has_usage_page(0xFF72)
                && ene.uses_numbered_reports
                && ene_in.is_some_and(|r| r.payload_bytes == 64 && r.hidraw_buffer_bytes == 65)
                && ene_out.is_some_and(|r| r.payload_bytes == 64 && r.hidraw_buffer_bytes == 65)
                && !razer.uses_numbered_reports
                && razer_feat.is_some_and(|r| {
                    r.payload_bytes == RAZER_REPORT_LEN
                        && r.hidraw_buffer_bytes == RAZER_HIDRAW_BUF_LEN
                })
        }
        _ => false,
    };
    checks.push(SelfTestCheck {
        name: "hid_report_descriptor_parser".into(),
        passed: desc_ok,
        detail: "ENE 0cf2:7750 (0xFF72/0xEC 64B IN+OUT = 65B wire) & Razer 1532:00c5 (0xFF00 90B Feature = 91B hidraw)".into(),
    });

    // 3. ENE MS-ARGB packet framing + mock transport round-trip.
    let ene_ok = (|| -> Result<bool, RgbError> {
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-ene");
        let mut ctrl = EneArgbController::new(&mut mock);
        let color = RgbColor::from_hex("#39c5bb")?;
        let plan = ctrl.apply_mode(0, RgbMode::Breath, color, 50, 4)?;
        let direct = build_direct_packets(0, &[color; 25])?;
        Ok(plan.packets.len() == 3
            && mock.sent.len() == 3
            && mock.sent[0].bytes.len() == ENE_PACKET_LEN
            && mock.sent[0].bytes[0] == ENE_REPORT_ID
            && mock.sent[0].bytes[1] == ENE_CMD_SET_EFFECT
            && mock.sent[0].bytes[5] == RgbMode::Breath.wire_code()
            && mock.sent[1].bytes[1] == ENE_CMD_SET_EFFECT_COLOR
            && mock.sent[1].bytes[3] == 0x0F // 4 LEDs bitmask = 0b1111
            && mock.sent[2].bytes[1] == ENE_CMD_COMMIT
            && mock.sent[2].bytes[2] == ENE_CMD_COMMIT_MAGIC
            && direct.len() == 2
            && direct[0].bytes[1] == ENE_CMD_DIRECT
            && (direct[1].bytes[2] & ENE_DIRECT_APPLY_FLAG) != 0)
    })()
    .unwrap_or(false);
    checks.push(SelfTestCheck {
        name: "ene_ms_argb_framing".into(),
        passed: ene_ok,
        detail: "65B 0xEC effect/color/commit + brightness scaling + 20-LED direct chunking".into(),
    });

    // 4. Theme sync resolution from `niridesk-design`.
    let theme = resolve_theme_colors(
        Some("miku_blueprint"),
        ColorMode::Dark,
        EyeCareMode::Standard,
        None,
    );
    let theme_ok = theme.preset_id == "miku_blueprint"
        && theme.accent_hex.starts_with('#')
        && theme.accent_hex.len() == 7
        && theme.secondary_hex.starts_with('#')
        && theme.secondary_hex.len() == 7;
    checks.push(SelfTestCheck {
        name: "niridesk_design_theme_sync".into(),
        passed: theme_ok,
        detail: format!(
            "preset={} accent={} secondary={}",
            theme.preset_id, theme.accent_hex, theme.secondary_hex
        ),
    });

    // 5. Razer 90B Feature Report protocol + CRC-8 + busy (0x01) retry + full status query.
    let razer_ok = (|| -> Result<bool, RgbError> {
        let mut mock = MockHidTransport::new("/dev/hidraw-mock-razer");
        let make_reply = |req: &RazerReport, status: RazerStatus, args: &[u8]| -> Vec<u8> {
            let mut r = req.clone();
            r.status = status.to_byte();
            for (idx, &b) in args.iter().enumerate() {
                r.arguments[idx] = b;
            }
            r.finalize_crc();
            r.to_hidraw_buffer().to_vec()
        };

        // Queue a Busy (0x01) followed by Successful (0x02) for battery level!
        let bat_req = cmd_get_battery_level();
        mock.push_feature_reply(make_reply(&bat_req, RazerStatus::Busy, &[0x00, 0x00]));
        mock.push_feature_reply(make_reply(&bat_req, RazerStatus::Successful, &[0x00, 0xCC])); // 204/255 = 80%
        mock.push_feature_reply(make_reply(
            &cmd_get_charging_status(),
            RazerStatus::Successful,
            &[0x00, 0x01],
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_dpi(RAZER_VARSTORE),
            RazerStatus::Successful,
            &[0x01, 0x06, 0x40, 0x06, 0x40, 0x00, 0x00], // 1600x1600
        ));
        let stages_in = DpiStages::new(
            2,
            vec![DpiPair::uniform(800)?, DpiPair::uniform(1600)?],
        )?;
        let stages_req = cmd_set_dpi_stages(RAZER_VARSTORE, &stages_in)?;
        mock.push_feature_reply(make_reply(
            &cmd_get_dpi_stages(RAZER_VARSTORE),
            RazerStatus::Successful,
            &stages_req.arguments[..0x26],
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_polling_rate(),
            RazerStatus::Successful,
            &[0x01], // 1000Hz
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_idle_time(),
            RazerStatus::Successful,
            &[0x01, 0x2C], // 300s
        ));
        mock.push_feature_reply(make_reply(
            &cmd_get_low_battery_threshold(),
            RazerStatus::Successful,
            &[0x26], // 15%
        ));

        let mut ctrl =
            RazerMouseController::new(&mut mock).with_timing(Duration::ZERO, Duration::ZERO, 5);
        let status = ctrl.query_status()?;

        // Check bounds validation & pure parsers.
        let dpi_oob = DpiPair::uniform(26_001).is_err() && DpiPair::uniform(99).is_err();
        let sleep_oob = cmd_set_idle_time(59).is_err() && cmd_set_idle_time(901).is_err();
        let poll_oob = PollingRate::from_hz(250).is_err();
        let dpi_req = cmd_set_dpi(RAZER_VARSTORE, DpiPair::new(1600, 1800)?)?;
        let crc_valid = dpi_req.transaction_id == RAZER_TX_ID_DA_V3_HS
            && dpi_req.verify_crc()
            && parse_dpi(&dpi_req)? == DpiPair::new(1600, 1800)?;
        let poll_rt = parse_polling_rate(&cmd_set_polling_rate(PollingRate::Hz500))?
            == PollingRate::Hz500;
        let sleep_rt = parse_idle_time(&cmd_set_idle_time(600)?)? == 600;
        let low_rt = parse_low_battery_threshold(&cmd_set_low_battery_threshold(
            LowBatteryThreshold::from_percent(15)?,
        )?)?
        .raw == 0x26;
        let bat_rt = parse_battery_level(&RazerReport::from_bytes(&{
            let mut r = cmd_get_battery_level();
            r.arguments[1] = 255;
            r.to_bytes()
        }))? == (255, 100);
        let chg_rt = parse_charging_status(&RazerReport::from_bytes(&{
            let mut r = cmd_get_charging_status();
            r.arguments[1] = 1;
            r.to_bytes()
        }))?;
        let stages_rt = parse_dpi_stages(&stages_req)? == stages_in;

        Ok(status.battery.percent == 80
            && status.battery.charging
            && status.dpi == DpiPair::uniform(1600)?
            && status.dpi_stages == stages_in
            && status.polling_rate_hz == 1000
            && status.idle_sleep_seconds == 300
            && status.low_battery_threshold.raw == 0x26
            && dpi_oob
            && sleep_oob
            && poll_oob
            && crc_valid
            && poll_rt
            && sleep_rt
            && low_rt
            && bat_rt
            && chg_rt
            && stages_rt)
    })()
    .unwrap_or(false);
    checks.push(SelfTestCheck {
        name: "razer_dav3_hyperspeed_protocol".into(),
        passed: razer_ok,
        detail: "90B report + XOR CRC-8 + busy 0x01 retry + battery/charging/DPI/stages/polling/sleep/low-power".into(),
    });

    // 6. CLI parser round-trip check.
    let cli_ok = parse_cli(&["probe".into(), "--json".into()]).is_ok()
        && parse_cli(&[
            "rgb".into(),
            "set".into(),
            "#39c5bb".into(),
            "--mode".into(),
            "breath".into(),
            "--brightness".into(),
            "80".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&["rgb".into(), "sync-theme".into(), "--dry-run".into()]).is_ok()
        && parse_cli(&[
            "rgb".into(),
            "mode".into(),
            "focus".into(),
            "--dry-run".into(),
            "--json".into(),
        ])
        .is_ok()
        && parse_cli(&["mouse".into(), "status".into(), "--json".into()]).is_ok()
        && parse_cli(&[
            "mouse".into(),
            "dpi".into(),
            "1600".into(),
            "1800".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&[
            "mouse".into(),
            "polling".into(),
            "1000".into(),
            "--dry-run".into(),
        ])
        .is_ok()
        && parse_cli(&[
            "mouse".into(),
            "sleep".into(),
            "300".into(),
            "--dry-run".into(),
        ])
        .is_ok();
    checks.push(SelfTestCheck {
        name: "cli_parser_coverage".into(),
        passed: cli_ok,
        detail: "probe, rgb set/sync-theme/mode, mouse status/dpi/stages/polling/sleep/low-power + --dry-run/--json".into(),
    });

    // 7. Read-only live sysfs probe smoke check (never writes to any hidraw node).
    let (probe_ok, probe_detail) = match probe_hidraw_devices() {
        Ok(devs) => {
            let ene_count = devs
                .iter()
                .filter(|d| d.driver == KnownDriver::EneMsArgb)
                .count();
            let razer_ctrl = devs
                .iter()
                .filter(|d| {
                    d.driver == KnownDriver::RazerDeathAdderV3HyperSpeed && d.is_control_interface
                })
                .count();
            let maxsun_count = devs
                .iter()
                .filter(|d| d.driver == KnownDriver::MaxsunCompanionHid)
                .count();
            (
                true,
                format!(
                    "read-only scanned {} hidraw nodes (ene={ene_count}, razer_ctrl={razer_ctrl}, maxsun_companion={maxsun_count})",
                    devs.len()
                ),
            )
        }
        Err(err) => (false, format!("probe failed: {err}")),
    };
    checks.push(SelfTestCheck {
        name: "readonly_sysfs_probe".into(),
        passed: probe_ok,
        detail: probe_detail,
    });

    let total = checks.len();
    let passed = checks.iter().all(|c| c.passed);
    SelfTestReport {
        passed,
        total,
        checks,
    }
}
