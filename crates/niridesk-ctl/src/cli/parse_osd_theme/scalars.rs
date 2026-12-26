//! Scalar value validators and preset normalization shared by theme-reload and CLI
//! subcommand parsers.
//!
//! - **Owns**: Bounded float/percent parsing, `DockEdge`, `EyeCareMode`, `CornerProfile`,
//!   strict `UiLocale` parsing, and preset ID canonicalization.
//! - **Does NOT own**: Full `theme-reload` flag loops, OSD payloads, or daemon RPC execution.
//! - **Safety & boundaries**: Pure in-memory parsing; rejects non-finite or out-of-range ratios
//!   with a small `1e-5` floating-point tolerance before clamping into `[min, max]`.

use niridesk_design::{CornerProfile, EyeCareMode, find_preset};
use niridesk_ipc::{DockEdge, UiLocale};

use super::super::types::CliParseError;

pub(super) fn parse_ratio_in_range(
    cmd: &str,
    flag: &str,
    raw: &str,
    min: f32,
    max: f32,
) -> Result<f32, CliParseError> {
    let trimmed = raw.trim();
    let value = if let Some(pct_str) = trimmed.strip_suffix('%') {
        let pct = pct_str.trim().parse::<f32>().map_err(|_| {
            CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("invalid {flag} percentage '{raw}'"),
            }
        })?;
        pct / 100.0
    } else {
        trimmed
            .parse::<f32>()
            .map_err(|_| CliParseError::InvalidArgument {
                command: cmd.to_string(),
                reason: format!("invalid {flag} float '{raw}'"),
            })?
    };

    if !min.is_finite() || !max.is_finite() || min > max {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("invalid {flag} range {min:.2}..={max:.2}"),
        });
    }
    if !value.is_finite() || value < min - 1e-5 || value > max + 1e-5 {
        return Err(CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("{flag} value '{raw}' out of range {min:.2}..={max:.2}"),
        });
    }
    Ok(value.clamp(min, max))
}

pub(in super::super) fn parse_dock_edge_arg(
    cmd: &str,
    flag: &str,
    raw: &str,
) -> Result<DockEdge, CliParseError> {
    DockEdge::from_slug(raw).ok_or_else(|| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} '{raw}' (expected left|right|top|bottom)"),
    })
}

pub(super) fn parse_eye_care_arg(cmd: &str, raw: &str) -> Result<String, CliParseError> {
    EyeCareMode::from_slug(raw)
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!("invalid --eye-care '{raw}' (expected standard|comfort|night_warm)"),
        })
}

pub(super) fn parse_corner_profile_arg(cmd: &str, raw: &str) -> Result<String, CliParseError> {
    CornerProfile::from_slug(raw)
        .map(|p| p.as_str().to_string())
        .ok_or_else(|| CliParseError::InvalidArgument {
            command: cmd.to_string(),
            reason: format!(
                "invalid --corner '{raw}' (expected architectural_crisp|soft_tactile|technical_chamfer)"
            ),
        })
}

pub(in super::super) fn parse_locale_strict(
    cmd: &str,
    flag: &str,
    raw: &str,
) -> Result<UiLocale, CliParseError> {
    UiLocale::try_from_code(raw).ok_or_else(|| CliParseError::InvalidArgument {
        command: cmd.to_string(),
        reason: format!("invalid {flag} '{raw}' (expected zh_CN|en_US)"),
    })
}

pub(super) fn normalize_preset_id(raw: &str) -> String {
    if let Some(found) = find_preset(raw) {
        found.id.to_string()
    } else {
        raw.trim().to_string()
    }
}
