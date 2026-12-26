//! ENE MS-ARGB command execution (`rgb set`, `rgb sync-theme`, `rgb mode`).
//!
//! - **What this file owns**: Theme color resolution for CLI invocations and dry-run/live
//!   execution of ENE MS-ARGB lighting commands.
//! - **Does NOT own**: Packet framing (`crate::ene_argb`), device discovery (`crate::probe`),
//!   human-readable text rendering (`super::format`), or CLI flag parsing (`super::super::parse`).
//! - **Safety boundaries**: When `opts.dry_run` is true, zero bytes are written to `/dev/hidraw*`.
//!   In `rgb mode`, missing ARGB hardware (`RgbError::DeviceNotFound`) degrades gracefully to a
//!   zero-byte dry-run plan with `applied = false` (`AGENTS.md` Rule 1).

use niridesk_design::{ColorMode, EyeCareMode};

use crate::ene_argb::{EneArgbController, RgbColor, RgbMode, plan_set_mode_dry_run};
use crate::error::RgbError;
use crate::hidraw::HidrawDevice;
use crate::probe::find_ene_ms_argb_device;
use crate::theme_sync::{
    DesktopLightingMode, ThemeRgbColors, load_active_theme_colors, resolve_theme_colors,
};

use super::super::sanitize::{MAX_DISPLAY_TEXT_CHARS, sanitize_cli_text};
use super::super::types::{DesktopModeOutput, ThemeSyncOutput};
use super::OutputOpts;
use super::format::{format_desktop_mode_human, format_ene_plan_human, format_theme_sync_human};

/// Resolve either an explicit theme preset ID or the live active theme state.
fn resolve_theme_for_preset(preset: Option<&str>) -> ThemeRgbColors {
    match preset {
        Some(id) => resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None),
        None => load_active_theme_colors(),
    }
}

/// Execute `rgb set` in either dry-run planning mode or live `hidraw` write mode.
pub(super) fn execute_rgb_set(
    color: RgbColor,
    mode: RgbMode,
    brightness: u8,
    channel: u8,
    led_count: u8,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let plan = if opts.dry_run {
        let detected_path = find_ene_ms_argb_device().ok().map(|d| d.dev_path);
        plan_set_mode_dry_run(channel, mode, color, brightness, led_count, detected_path)?
    } else {
        let dev_info = find_ene_ms_argb_device()?;
        let handle = HidrawDevice::open_read_write(&dev_info.dev_path)?;
        let mut ctrl = EneArgbController::new(handle);
        ctrl.apply_mode(channel, mode, color, brightness, led_count)?
    };
    if opts.json {
        Ok(serde_json::to_string_pretty(&plan)?)
    } else {
        Ok(format_ene_plan_human(&plan))
    }
}

/// Execute `rgb sync-theme` across channel 0 (accent) and optionally channel 1 (secondary).
pub(super) fn execute_rgb_sync_theme(
    mode: RgbMode,
    brightness: u8,
    preset: Option<&str>,
    include_secondary: bool,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let theme = resolve_theme_for_preset(preset);
    let mut plans = Vec::new();
    if opts.dry_run {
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
    if opts.json {
        Ok(serde_json::to_string_pretty(&output)?)
    } else {
        Ok(format_theme_sync_human(&output))
    }
}

/// Execute `rgb mode`, falling back to a zero-byte plan when ARGB hardware is absent.
pub(super) fn execute_rgb_mode_preset(
    desktop_mode: DesktopLightingMode,
    channel: u8,
    led_count: u8,
    preset: Option<&str>,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let theme = resolve_theme_for_preset(preset);
    let lighting = desktop_mode.lighting_preset(&theme);
    let (applied, skipped_reason, plan) = if opts.dry_run {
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
                (
                    false,
                    Some(format!(
                        "hardware unavailable: {}",
                        sanitize_cli_text(&msg, MAX_DISPLAY_TEXT_CHARS)
                    )),
                    plan,
                )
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
    if opts.json {
        Ok(serde_json::to_string_pretty(&output)?)
    } else {
        Ok(format_desktop_mode_human(&output))
    }
}
