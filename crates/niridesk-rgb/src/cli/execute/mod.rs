//! Command dispatcher facade for `niridesk-rgb`.
//!
//! - **What this module owns**: Top-level [`execute_cli`] dispatch, shared [`OutputOpts`]
//!   flags, and inline execution of stateless/read-only commands (`help`, `version`,
//!   `--self-test`, `probe`).
//! - **Submodules**: [`rgb`] handles `rgb {set, sync-theme, mode}`; [`mouse`] handles
//!   `mouse {status, dpi, stages, polling, sleep, low-power}`; [`format`] holds all pure
//!   human-readable output formatters.
//! - **Does NOT own**: CLI flag parsing (`parse`), self-test suite logic (`self_test`), or
//!   low-level `hidraw` packet construction (`ene_argb`, `razer`).
//! - **Safety boundaries**: `dry_run` commands write zero bytes to `/dev/hidraw*`; `rgb mode`
//!   gracefully skips with zero bytes written when ARGB hardware is absent (`AGENTS.md` Rule 1).

mod format;
mod mouse;
mod rgb;
#[cfg(test)]
mod tests;

use crate::error::RgbError;
use crate::probe::probe_hidraw_devices;

use super::self_test::run_self_test;
use super::types::{CliCommand, HELP_TEXT};

use self::format::{format_probe_human, format_self_test_human};

/// Shared output control flags passed across mutating RGB and mouse handlers.
#[derive(Debug, Clone, Copy)]
pub(super) struct OutputOpts {
    pub(super) dry_run: bool,
    pub(super) json: bool,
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
        } => rgb::execute_rgb_set(
            color,
            mode,
            brightness,
            channel,
            led_count,
            OutputOpts { dry_run, json },
        ),
        CliCommand::RgbSyncTheme {
            mode,
            brightness,
            preset,
            include_secondary,
            dry_run,
            json,
        } => rgb::execute_rgb_sync_theme(
            mode,
            brightness,
            preset.as_deref(),
            include_secondary,
            OutputOpts { dry_run, json },
        ),
        CliCommand::RgbModePreset {
            desktop_mode,
            channel,
            led_count,
            preset,
            dry_run,
            json,
        } => rgb::execute_rgb_mode_preset(
            desktop_mode,
            channel,
            led_count,
            preset.as_deref(),
            OutputOpts { dry_run, json },
        ),
        CliCommand::MouseStatus { json } => mouse::execute_mouse_status(json),
        CliCommand::MouseDpi { dpi, dry_run, json } => {
            mouse::execute_mouse_dpi(dpi, OutputOpts { dry_run, json })
        }
        CliCommand::MouseStages {
            stages,
            dry_run,
            json,
        } => mouse::execute_mouse_stages(&stages, OutputOpts { dry_run, json }),
        CliCommand::MousePolling {
            rate,
            dry_run,
            json,
        } => mouse::execute_mouse_polling(rate, OutputOpts { dry_run, json }),
        CliCommand::MouseSleep {
            seconds,
            dry_run,
            json,
        } => mouse::execute_mouse_sleep(seconds, OutputOpts { dry_run, json }),
        CliCommand::MouseLowPower {
            threshold,
            dry_run,
            json,
        } => mouse::execute_mouse_low_power(threshold, OutputOpts { dry_run, json }),
    }
}
