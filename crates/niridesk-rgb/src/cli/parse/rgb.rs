//! Argument parsers for `niridesk-rgb rgb` subcommands (`set`, `sync-theme`, `mode`).
//!
//! - **What this file owns**: Parsing and eager bounds validation for motherboard ARGB
//!   CLI commands (`--mode`, `--brightness`, `--channel`, `--leds`, `--preset`, `--secondary`,
//!   `--dry-run`, `--json`, and positional `<HEX>` / `<MODE>` arguments).
//! - **Does NOT own**: Top-level CLI dispatch (`mod.rs`), mouse subcommands (`mouse.rs`),
//!   or HID/sysfs execution (`execute.rs`).
//! - **Safety boundaries**: Rejects `--mode direct` (which requires a per-LED payload not
//!   exposed on CLI) and enforces `brightness` (`0..=100`), `channel` (`0..=7`), and
//!   `leds` (`1..=16`) before any hardware handle is opened.

use crate::ene_argb::{RgbColor, RgbMode};
use crate::error::RgbError;
use crate::theme_sync::DesktopLightingMode;

use super::super::sanitize::{MAX_CLI_ERR_ECHO_CHARS, is_bounded_ascii_uint, sanitize_cli_text};
use super::super::types::CliCommand;
use super::next_value;

fn echo(raw: &str) -> String {
    sanitize_cli_text(raw, MAX_CLI_ERR_ECHO_CHARS)
}

pub(super) fn parse_rgb_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(RgbError::Cli(
            "missing 'rgb' subcommand (expected 'set', 'sync-theme', or 'mode')".into(),
        ));
    };
    let rest = &args[1..];
    match sub {
        "set" => parse_rgb_set(rest),
        "sync-theme" => parse_rgb_sync_theme(rest),
        "mode" => parse_rgb_mode(rest),
        other => Err(RgbError::Cli(format!(
            "unknown rgb subcommand '{}' (expected 'set', 'sync-theme', or 'mode')",
            echo(other)
        ))),
    }
}

fn parse_rgb_set(rest: &[String]) -> Result<CliCommand, RgbError> {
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
                mode = parse_rgb_mode_flag(val, "set")?;
            }
            "--brightness" => {
                let val = next_value(rest, &mut i, "--brightness")?;
                brightness = parse_bounded_u8(val, "--brightness", "brightness", 0, 100)?;
            }
            "--channel" => {
                let val = next_value(rest, &mut i, "--channel")?;
                channel = parse_bounded_u8(val, "--channel", "channel", 0, 7)?;
            }
            "--leds" => {
                let val = next_value(rest, &mut i, "--leds")?;
                led_count = parse_bounded_u8(val, "--leds", "leds", 1, 16)?;
            }
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            arg if arg.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for rgb set",
                    echo(arg)
                )));
            }
            positional => {
                if hex_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{}' for rgb set",
                        echo(positional)
                    )));
                }
                hex_arg = Some(positional.to_string());
            }
        }
        i += 1;
    }

    let color = match (hex_arg, mode) {
        (Some(hex), _) => parse_hex_color(&hex)?,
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

fn parse_rgb_sync_theme(rest: &[String]) -> Result<CliCommand, RgbError> {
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
                mode = parse_rgb_mode_flag(val, "sync-theme")?;
            }
            "--brightness" => {
                let val = next_value(rest, &mut i, "--brightness")?;
                brightness = parse_bounded_u8(val, "--brightness", "brightness", 0, 100)?;
            }
            "--preset" => {
                preset = Some(next_value(rest, &mut i, "--preset")?.to_string());
            }
            "--secondary" => include_secondary = true,
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            other => {
                return Err(RgbError::Cli(format!(
                    "unknown argument '{}' for rgb sync-theme",
                    echo(other)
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

fn parse_rgb_mode(rest: &[String]) -> Result<CliCommand, RgbError> {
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
                channel = parse_bounded_u8(val, "--channel", "channel", 0, 7)?;
            }
            "--leds" => {
                let val = next_value(rest, &mut i, "--leds")?;
                led_count = parse_bounded_u8(val, "--leds", "leds", 1, 16)?;
            }
            "--preset" => {
                preset = Some(next_value(rest, &mut i, "--preset")?.to_string());
            }
            "--dry-run" => dry_run = true,
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for rgb mode",
                    echo(flag)
                )));
            }
            positional => {
                if mode_arg.is_some() {
                    return Err(RgbError::Cli(format!(
                        "unexpected extra argument '{}' for rgb mode",
                        echo(positional)
                    )));
                }
                let parsed = DesktopLightingMode::from_slug(positional).ok_or_else(|| {
                    RgbError::Cli(format!(
                        "invalid desktop mode '{}' (expected focus, gaming, presentation, eco, or off)",
                        echo(positional)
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

fn parse_rgb_mode_flag(val: &str, subcommand: &str) -> Result<RgbMode, RgbError> {
    let mode = RgbMode::from_slug(val).ok_or_else(|| {
        RgbError::Cli(format!(
            "invalid --mode '{}' (expected static, breath, or off)",
            echo(val)
        ))
    })?;
    // Direct mode needs per-LED frame payloads that single-color CLI subcommands do not carry.
    if mode == RgbMode::Direct {
        return Err(RgbError::Cli(format!(
            "--mode direct requires a per-LED payload and is not supported by 'rgb {subcommand}' (expected static, breath, or off)"
        )));
    }
    Ok(mode)
}

/// Strictly validate `#RRGGBB` / `RRGGBB` ASCII hex digits (rejecting `+` signs and oversized
/// tokens) and sanitize invalid input echoed inside [`RgbError::InvalidColor`].
fn parse_hex_color(raw: &str) -> Result<RgbColor, RgbError> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(RgbError::InvalidColor(echo(raw)));
    }
    RgbColor::from_hex(trimmed).map_err(|_| RgbError::InvalidColor(echo(raw)))
}

fn parse_bounded_u8(
    val: &str,
    flag: &str,
    name: &'static str,
    min: u8,
    max: u8,
) -> Result<u8, RgbError> {
    let parsed = is_bounded_ascii_uint(val)
        .then(|| val.parse::<u8>().ok())
        .flatten()
        .ok_or_else(|| {
            RgbError::Cli(format!(
                "invalid {flag} '{}' (expected {min}..{max})",
                echo(val)
            ))
        })?;
    if parsed < min || parsed > max {
        return Err(RgbError::OutOfRange {
            name,
            value: u64::from(parsed),
            min: u64::from(min),
            max: u64::from(max),
        });
    }
    Ok(parsed)
}
