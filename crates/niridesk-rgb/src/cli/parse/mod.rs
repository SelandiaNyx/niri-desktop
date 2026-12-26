//! Pure argument parser facade for `niridesk-rgb` CLI subcommands.
//!
//! - **What this file owns**: Top-level [`parse_cli`] dispatch (`help`, `version`,
//!   `--self-test`, `probe`, `rgb`, `mouse`) and the shared [`next_value`] cursor helper.
//! - **Submodules**: [`rgb`] handles `rgb {set, sync-theme, mode}`; [`mouse`] handles
//!   `mouse {status, dpi, stages, polling, sleep, low-power}`.
//! - **Does NOT own**: Device access, command execution (`execute.rs`), or JSON output types
//!   (`types.rs`).
//! - **Safety boundaries**: Rejects unknown flags, missing flag values, unsupported `--mode direct`,
//!   and out-of-range numeric arguments before any `hidraw` handle is opened.

mod mouse;
mod rgb;
#[cfg(test)]
mod tests;

use crate::error::RgbError;

use super::sanitize::{MAX_CLI_ERR_ECHO_CHARS, sanitize_cli_text};
use super::types::CliCommand;

/// Parse CLI arguments (excluding argv[0]) into a typed [`CliCommand`].
pub fn parse_cli(args: &[String]) -> Result<CliCommand, RgbError> {
    if args.is_empty() {
        return Ok(CliCommand::Help);
    }

    match args[0].as_str() {
        "-h" | "--help" | "help" => Ok(CliCommand::Help),
        "-V" | "--version" | "version" => Ok(CliCommand::Version),
        "--self-test" | "self-test" => Ok(CliCommand::SelfTest {
            json: parse_json_only(&args[1..], "--self-test")?,
        }),
        "probe" => Ok(CliCommand::Probe {
            json: parse_json_only(&args[1..], "probe")?,
        }),
        "rgb" => rgb::parse_rgb_cli(&args[1..]),
        "mouse" => mouse::parse_mouse_cli(&args[1..]),
        other => Err(RgbError::Cli(format!(
            "unknown subcommand '{}' (expected probe, rgb, mouse, or --self-test)",
            sanitize_cli_text(other, MAX_CLI_ERR_ECHO_CHARS)
        ))),
    }
}

/// Parse subcommands that only accept an optional `--json` flag.
fn parse_json_only(args: &[String], command: &str) -> Result<bool, RgbError> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => {
                return Err(RgbError::Cli(format!(
                    "unknown flag '{}' for {command}",
                    sanitize_cli_text(other, MAX_CLI_ERR_ECHO_CHARS)
                )));
            }
        }
    }
    Ok(json)
}

/// Advance the flag index and return the required value token for `flag`.
pub(super) fn next_value<'a>(
    args: &'a [String],
    idx: &mut usize,
    flag: &str,
) -> Result<&'a str, RgbError> {
    *idx += 1;
    args.get(*idx)
        .map(String::as_str)
        .ok_or_else(|| RgbError::Cli(format!("flag '{flag}' requires a value")))
}
