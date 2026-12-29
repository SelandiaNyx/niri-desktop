//! ENE previews for existing rgb set, sync-theme and mode arguments.
//! The same USB identity is used by other products. No confirmed volatile
//! transaction or reliable restore operation exists for the commit packet.
//! This module accepts no device or transport and never opens a device node.

use niridesk_design::{ColorMode, EyeCareMode, UiLocale, tr};

use crate::ene_argb::{RgbColor, RgbMode, plan_set_mode_dry_run};
use crate::error::RgbError;
use crate::theme_sync::{
    DesktopLightingMode, ThemeRgbColors, load_active_theme_colors, resolve_theme_colors,
};

use super::super::types::{DesktopModeOutput, ThemeSyncOutput};
use super::OutputOpts;
use super::format::{format_desktop_mode_human, format_ene_plan_human, format_theme_sync_human};

fn reason(opts: OutputOpts) -> &'static str {
    if opts.dry_run {
        "dry-run"
    } else {
        "device-identity-and-persistence-unverified"
    }
}

fn preview<T: serde::Serialize>(
    value: &T,
    opts: OutputOpts,
    format: fn(&T) -> String,
) -> Result<String, RgbError> {
    if opts.json {
        let mut result = serde_json::to_value(value)?;
        result["applied"] = false.into();
        result["dry_run"] = true.into();
        result["skipped_reason"] = reason(opts).into();
        return Ok(serde_json::to_string_pretty(&result)?);
    }
    let notice = tr(
        UiLocale::from_env(),
        "仅预览，未写入硬件。无法确认设备型号，也无法确认灯效能否恢复。",
        "Preview only. Nothing was written. The device model and a safe way to restore the lighting are unverified.",
    );
    Ok(format!("{notice}\n{}", format(value)))
}

/// Resolve either an explicit theme preset ID or the live active theme state.
fn resolve_theme_for_preset(preset: Option<&str>) -> ThemeRgbColors {
    match preset {
        Some(id) => resolve_theme_colors(Some(id), ColorMode::Dark, EyeCareMode::Standard, None),
        None => load_active_theme_colors(),
    }
}

pub(super) fn execute_rgb_set(
    color: RgbColor,
    mode: RgbMode,
    brightness: u8,
    channel: u8,
    led_count: u8,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let plan = plan_set_mode_dry_run(channel, mode, color, brightness, led_count, None)?;
    preview(&plan, opts, format_ene_plan_human)
}

pub(super) fn execute_rgb_sync_theme(
    mode: RgbMode,
    brightness: u8,
    preset: Option<&str>,
    include_secondary: bool,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let theme = resolve_theme_for_preset(preset);
    let mut plans = vec![plan_set_mode_dry_run(
        0,
        mode,
        theme.accent,
        brightness,
        1,
        None,
    )?];
    if include_secondary {
        plans.push(plan_set_mode_dry_run(
            1,
            mode,
            theme.secondary,
            brightness,
            1,
            None,
        )?);
    }
    preview(
        &ThemeSyncOutput { theme, plans },
        opts,
        format_theme_sync_human,
    )
}

pub(super) fn execute_rgb_mode_preset(
    desktop_mode: DesktopLightingMode,
    channel: u8,
    led_count: u8,
    preset: Option<&str>,
    opts: OutputOpts,
) -> Result<String, RgbError> {
    let theme = resolve_theme_for_preset(preset);
    let lighting = desktop_mode.lighting_preset(&theme);
    let plan = plan_set_mode_dry_run(
        channel,
        lighting.rgb_mode,
        lighting.color,
        lighting.brightness,
        led_count,
        None,
    )?;
    let output = DesktopModeOutput {
        desktop_mode,
        lighting,
        theme,
        applied: false,
        skipped_reason: Some(reason(opts).into()),
        plan,
    };
    preview(&output, opts, format_desktop_mode_human)
}
