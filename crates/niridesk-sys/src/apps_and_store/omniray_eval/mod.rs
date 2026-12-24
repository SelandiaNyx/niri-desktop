//! Pure-Rust Omni-Ray mathematical expression, base conversion, timestamp/world-clock, and
//! physical/CSS unit evaluator.
//!
//! - **What this file owns**: `OmniEvalResult`, `eval_omni_expression`, and submodule routing
//!   across [`datetime`], [`units`], and [`math_parser`].
//! - **Explicitly does NOT own**: CSS color parsing / OKLCH conversion (`omniray_colors.rs`),
//!   desktop app ranking (`frecency_rank.rs`), or launcher UI rendering (`niridesk-shell`).
//! - **Safety invariants**: `MathParser` caps recursion depth at `MAX_MATH_DEPTH = 64`, validates
//!   exact integer operands for bitwise/shift operations (rejecting shifts outside `0..=63`), and
//!   returns `None` on non-finite results or division/modulo by zero.

mod datetime;
mod math_parser;
mod units;

use serde::{Deserialize, Serialize};

use super::omniray_colors::{ColorSwatchInfo, parse_css_color_func, parse_hex_color};
use datetime::try_eval_datetime;
use math_parser::{MathParser, is_scientific_number_literal};
use units::{format_clean_f64, try_eval_conversion};

pub(super) use datetime::{days_from_civil, weekday_from_unix_days};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OmniEvalResult {
    /// Primary formatted answer copied on `Enter` (e.g. `"2400"`, `"#39C5BB"`, `"22.22 °C"`).
    pub primary_output: String,
    /// Secondary detail line (`HEX / RGB / OKLCH / Binary`).
    pub subtitle: String,
    pub color: Option<ColorSwatchInfo>,
}

/// Evaluate an Omni-Ray query as a color literal (`#39C5BB`, `0x39C5BB`), unit/base conversion
/// (`72F in C`, `12809404416 B in GiB`, `3072 in hex`), or mathematical expression (`1920 * 1.25`).
pub fn eval_omni_expression(input: &str) -> Option<OmniEvalResult> {
    let trimmed = input.trim().trim_start_matches('=').trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Direct CSS colors: `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`
    if let Some(swatch) = trimmed
        .strip_prefix('#')
        .and_then(parse_hex_color)
        .or_else(|| parse_css_color_func(trimmed))
    {
        let dec = (u32::from(swatch.r) << 16) | (u32::from(swatch.g) << 8) | u32::from(swatch.b);
        return Some(OmniEvalResult {
            primary_output: swatch.hex.clone(),
            subtitle: format!(
                "RGB({}, {}, {}) · {} · {} · DEC {dec}",
                swatch.r, swatch.g, swatch.b, swatch.hsl_summary, swatch.oklch_summary
            ),
            color: Some(swatch),
        });
    }

    // 2. Standalone 6-digit `0xRRGGBB` hex literal -> provide BOTH numeric & color swatch!
    if (trimmed.starts_with("0x") || trimmed.starts_with("0X"))
        && trimmed.len() == 8
        && trimmed[2..].chars().all(|c| c.is_ascii_hexdigit())
        && let Some(swatch) = parse_hex_color(&trimmed[2..])
    {
        let dec = u64::from_str_radix(&trimmed[2..], 16).ok()?;
        return Some(OmniEvalResult {
            primary_output: dec.to_string(),
            subtitle: format!(
                "{} · RGB({}, {}, {}) · {} · 0b{:b}",
                swatch.hex, swatch.r, swatch.g, swatch.b, swatch.oklch_summary, dec
            ),
            color: Some(swatch),
        });
    }

    // 3. Offline developer & sysadmin toolkit (`chmod`, CIDR, Base64, URL encode/decode, SHA-256, UUID v4)
    if let Some(dev_res) = super::omniray_dev::try_eval_dev_tool(trimmed) {
        return Some(dev_res);
    }

    // 4. Zero-network timestamps & world clock (`1735000000 to date`, `now in tokyo`, `2025-01-01 to epoch`)
    if let Some(ts_res) = try_eval_datetime(trimmed) {
        return Some(ts_res);
    }

    // 5. Unit & Base conversions (`<expr><unit> in|to <target>`, e.g. `72F in C`, `3072 in hex`)
    if let Some(conv) = try_eval_conversion(trimmed) {
        return Some(conv);
    }

    // 6. Arithmetic / bitwise / scientific recursive-descent expression evaluator
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let has_math_signal = trimmed.chars().any(|c| {
        matches!(
            c,
            '+' | '-' | '*' | '/' | '%' | '^' | '&' | '|' | '(' | ')' | '×' | '÷' | 'π'
        )
    }) || trimmed.contains("<<")
        || trimmed.contains(">>")
        || is_scientific_number_literal(trimmed)
        || matches!(lower_trimmed.as_str(), "pi" | "e" | "tau")
        || lower_trimmed.starts_with("0x")
        || lower_trimmed.starts_with("0b")
        || lower_trimmed.starts_with("0o")
        || lower_trimmed.starts_with("sqrt(")
        || lower_trimmed.starts_with("sin(")
        || lower_trimmed.starts_with("cos(")
        || lower_trimmed.starts_with("tan(")
        || lower_trimmed.starts_with("log")
        || lower_trimmed.starts_with("ln(")
        || lower_trimmed.starts_with("abs(")
        || lower_trimmed.starts_with("round(")
        || lower_trimmed.starts_with("floor(")
        || lower_trimmed.starts_with("ceil(");

    if !has_math_signal {
        return None;
    }

    let value = MathParser::evaluate(trimmed)?;
    if !value.is_finite() {
        return None;
    }

    let primary = format_clean_f64(value);
    let subtitle = if value.fract().abs() < 1e-9 && value >= 0.0 && value <= (u64::MAX as f64) {
        let int_val = value.round() as u64;
        format!("HEX 0x{int_val:X} · OCT 0o{int_val:o} · BIN 0b{int_val:b}")
    } else {
        format!("{trimmed} = {primary}")
    };

    Some(OmniEvalResult {
        primary_output: primary,
        subtitle,
        color: None,
    })
}
