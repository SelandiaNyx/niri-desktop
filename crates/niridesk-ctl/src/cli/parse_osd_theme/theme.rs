//! CLI parser for `niridesk-ctl theme-reload` flags and positional arguments.
//!
//! - **Owns**: Constructing `DaemonRequest::ReloadTheme` from `--preset`, `--dark`/`--light`,
//!   `--edge`/`--rail-edge`, `--eye-care`, `--corner`/`--corner-profile`, `--locale`,
//!   `--opacity`, `--clear-opacity`, `--font-scale`, `--reduced-motion`/`--no-reduced-motion`,
//!   and up to two positional `<preset> <dark|light>` tokens.
//! - **Does NOT own**: OSD notification parsing, scalar validator implementations, or IPC transport.
//! - **Safety & boundaries**: Pure in-memory parsing; rejects unknown flags, empty `--preset=`,
//!   missing option values, out-of-range ratios, and unexpected trailing positional tokens.

use niridesk_ipc::{DaemonRequest, DockEdge, UiLocale};

use super::super::types::{CliParseError, is_bidi_format_char};
use super::scalars::{
    normalize_preset_id, parse_corner_profile_arg, parse_dock_edge_arg, parse_eye_care_arg,
    parse_locale_strict, parse_ratio_in_range,
};

fn validate_preset_arg(cmd: &str, raw: &str) -> Result<String, CliParseError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || raw
            .chars()
            .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: "preset ID must be non-empty without control or Bidi characters".to_string(),
        });
    }
    Ok(normalize_preset_id(trimmed))
}

pub(in super::super) fn parse_theme_reload(
    cmd: &str,
    rest: &[String],
) -> Result<DaemonRequest, CliParseError> {
    let mut preset: Option<String> = None;
    let mut dark: Option<bool> = None;
    let mut eye_care: Option<String> = None;
    let mut corner_profile: Option<String> = None;
    let mut rail_edge: Option<DockEdge> = None;
    let mut locale: Option<UiLocale> = None;
    let mut opacity_override: Option<f32> = None;
    let mut font_scale: Option<f32> = None;
    let mut reduced_motion: Option<bool> = None;
    let mut clear_opacity_override = false;
    let mut positional_idx = 0usize;
    let mut i = 0usize;

    while i < rest.len() {
        let tok = rest[i].as_str();
        match tok {
            "--dark" => {
                dark = Some(true);
                i += 1;
            }
            "--light" => {
                dark = Some(false);
                i += 1;
            }
            "--preset" | "-p" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing preset ID after --preset".to_string(),
                    });
                };
                preset = Some(validate_preset_arg(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--preset=") => {
                let val = &tok["--preset=".len()..];
                preset = Some(validate_preset_arg(cmd, val)?);
                i += 1;
            }
            "--edge" | "--rail-edge" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("missing edge after {tok} (expected left|right|top|bottom)"),
                    });
                };
                rail_edge = Some(parse_dock_edge_arg(cmd, tok, val)?);
                i += 2;
            }
            _ if tok.starts_with("--edge=") => {
                rail_edge = Some(parse_dock_edge_arg(cmd, "--edge", &tok["--edge=".len()..])?);
                i += 1;
            }
            _ if tok.starts_with("--rail-edge=") => {
                rail_edge = Some(parse_dock_edge_arg(
                    cmd,
                    "--rail-edge",
                    &tok["--rail-edge=".len()..],
                )?);
                i += 1;
            }
            "--eye-care" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing mode after --eye-care (expected standard|comfort|night_warm)"
                            .to_string(),
                    });
                };
                eye_care = Some(parse_eye_care_arg(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--eye-care=") => {
                eye_care = Some(parse_eye_care_arg(cmd, &tok["--eye-care=".len()..])?);
                i += 1;
            }
            "--corner" | "--corner-profile" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!(
                            "missing profile after {tok} (expected architectural_crisp|soft_tactile|technical_chamfer)"
                        ),
                    });
                };
                corner_profile = Some(parse_corner_profile_arg(cmd, val)?);
                i += 2;
            }
            _ if tok.starts_with("--corner=") => {
                corner_profile = Some(parse_corner_profile_arg(cmd, &tok["--corner=".len()..])?);
                i += 1;
            }
            _ if tok.starts_with("--corner-profile=") => {
                corner_profile = Some(parse_corner_profile_arg(
                    cmd,
                    &tok["--corner-profile=".len()..],
                )?);
                i += 1;
            }
            "--locale" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing locale after --locale (expected zh_CN|en_US)".to_string(),
                    });
                };
                locale = Some(parse_locale_strict(cmd, "--locale", val)?);
                i += 2;
            }
            _ if tok.starts_with("--locale=") => {
                locale = Some(parse_locale_strict(
                    cmd,
                    "--locale",
                    &tok["--locale=".len()..],
                )?);
                i += 1;
            }
            "--opacity" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing float after --opacity (expected 0.65..=1.0)".to_string(),
                    });
                };
                opacity_override = Some(parse_ratio_in_range(cmd, "--opacity", val, 0.65, 1.0)?);
                i += 2;
            }
            _ if tok.starts_with("--opacity=") => {
                opacity_override = Some(parse_ratio_in_range(
                    cmd,
                    "--opacity",
                    &tok["--opacity=".len()..],
                    0.65,
                    1.0,
                )?);
                i += 1;
            }
            "--font-scale" => {
                let Some(val) = rest.get(i + 1) else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: "missing float after --font-scale (expected 0.85..=1.35)"
                            .to_string(),
                    });
                };
                font_scale = Some(parse_ratio_in_range(cmd, "--font-scale", val, 0.85, 1.35)?);
                i += 2;
            }
            _ if tok.starts_with("--font-scale=") => {
                font_scale = Some(parse_ratio_in_range(
                    cmd,
                    "--font-scale",
                    &tok["--font-scale=".len()..],
                    0.85,
                    1.35,
                )?);
                i += 1;
            }
            "--reduced-motion" => {
                reduced_motion = Some(true);
                i += 1;
            }
            "--no-reduced-motion" => {
                reduced_motion = Some(false);
                i += 1;
            }
            "--clear-opacity" => {
                opacity_override = None;
                clear_opacity_override = true;
                i += 1;
            }
            _ if tok.starts_with('-') => {
                return Err(CliParseError::InvalidArgument {
                    command: cmd.to_string(),
                    reason: format!(
                        "unknown flag '{tok}' (expected --preset, --dark, --light, --edge, --eye-care, --corner, --locale, --opacity, --clear-opacity, --font-scale, --reduced-motion, --no-reduced-motion)"
                    ),
                });
            }
            pos => {
                if positional_idx == 0 {
                    if pos == "dark" {
                        dark = Some(true);
                    } else if pos == "light" {
                        dark = Some(false);
                    } else {
                        preset = Some(validate_preset_arg(cmd, pos)?);
                    }
                    positional_idx += 1;
                } else if positional_idx == 1 {
                    match pos {
                        "dark" => dark = Some(true),
                        "light" => dark = Some(false),
                        other => {
                            return Err(CliParseError::InvalidArgument {
                                command: cmd.to_string(),
                                reason: format!("expected dark|light, got '{other}'"),
                            });
                        }
                    }
                    positional_idx += 1;
                } else {
                    return Err(CliParseError::InvalidArgument {
                        command: cmd.to_string(),
                        reason: format!("unexpected trailing argument '{pos}'"),
                    });
                }
                i += 1;
            }
        }
    }

    Ok(DaemonRequest::ReloadTheme {
        preset,
        dark,
        eye_care,
        corner_profile,
        rail_edge,
        locale,
        opacity_override,
        font_scale,
        reduced_motion,
        clear_opacity_override,
        dynamic_palette: None,
        wallpaper_seed: None,
        dynamic_variant: None,
        optical_frost_ring: None,
        hue_nudge_deg: None,
        chroma_scale: None,
    })
}
