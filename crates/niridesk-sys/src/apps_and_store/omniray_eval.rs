//! Pure-Rust Omni-Ray mathematical expression, base conversion, timestamp/world-clock, and
//! physical/CSS unit evaluator.
//!
//! - **What this file owns**: `OmniEvalResult`, `eval_omni_expression`, base conversions (`hex`,
//!   `bin`, `oct`, `dec`), zero-network Unix epoch <-> human date & world-clock (`now in <zone>`)
//!   evaluators, temperature & reciprocal frequency/period conversions, SI/IEC data/CSS/length/
//!   mass/time unit conversions, and the recursive-descent scientific/bitwise `MathParser`.
//! - **Explicitly does NOT own**: CSS color parsing / OKLCH conversion (`omniray_colors.rs`),
//!   desktop app ranking (`frecency_rank.rs`), or launcher UI rendering (`niridesk-shell`).
//! - **Safety invariants**: `MathParser` caps recursion depth at `MAX_MATH_DEPTH = 64` so deeply
//!   nested parentheses or unary chains return `None` cleanly instead of overflowing the stack;
//!   non-finite results (`NaN`/`inf`) and division/modulo by zero always return `None`. Timezone
//!   DST rules for `ny`/`la`/`london`/`cet` use pure local Gregorian math with zero network calls.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::omniray_colors::{ColorSwatchInfo, parse_css_color_func, parse_hex_color};
use super::omniray_snippets::{local_tz_offset_secs, unix_secs_to_ymd_hms};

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

    // 4. Unit & Base conversions (`<expr><unit> in|to <target>`, e.g. `72F in C`, `3072 in hex`)
    if let Some(conv) = try_eval_conversion(trimmed) {
        return Some(conv);
    }

    // 5. Arithmetic / bitwise / scientific recursive-descent expression evaluator
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let has_math_signal = trimmed.chars().any(|c| {
        matches!(
            c,
            '+' | '-' | '*' | '/' | '%' | '^' | '&' | '|' | '(' | ')' | '×' | '÷' | 'π'
        )
    }) || trimmed.contains("<<")
        || trimmed.contains(">>")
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

/// Convert a proleptic Gregorian `(year, month, day)` to days since Unix epoch (`1970-01-01`)
/// using Howard Hinnant's `days_from_civil` algorithm.
pub(super) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64; // [0, 399]
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + (doe as i64) - 719_468
}

/// Day of week (`0 = Sunday .. 6 = Saturday`) for days since Unix epoch (`1970-01-01` was Thursday = 4).
pub(super) const fn weekday_from_unix_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// First/nth Sunday day-of-month (`nth = 1..=5`) in a given `(year, month)`.
fn nth_sunday_of_month(year: i64, month: u32, nth: u32) -> u32 {
    let first_dow = weekday_from_unix_days(days_from_civil(year, month, 1));
    let first_sun = 1 + ((7 - first_dow) % 7);
    first_sun + 7 * (nth - 1)
}

/// Last Sunday day-of-month in a given `(year, month)` for months with 31 days (Mar/Oct).
fn last_sunday_of_31_day_month(year: i64, month: u32) -> u32 {
    let last_dow = weekday_from_unix_days(days_from_civil(year, month, 31));
    31 - last_dow
}

/// Pure-Rust approximate DST check for US Eastern/Pacific (2nd Sunday Mar 02:00 -> 1st Sunday Nov 02:00).
fn is_us_dst_utc(unix_secs: i64, std_offset_secs: i32) -> bool {
    let (y, _, _, _, _, _) = unix_secs_to_ymd_hms(unix_secs);
    let start_day = nth_sunday_of_month(y, 3, 2);
    let end_day = nth_sunday_of_month(y, 11, 1);
    let dst_start_utc = days_from_civil(y, 3, start_day) * 86_400 + 2 * 3600 - i64::from(std_offset_secs);
    let dst_end_utc =
        days_from_civil(y, 11, end_day) * 86_400 + 2 * 3600 - i64::from(std_offset_secs + 3600);
    unix_secs >= dst_start_utc && unix_secs < dst_end_utc
}

/// Pure-Rust approximate DST check for UK/EU (last Sunday Mar 01:00 UTC -> last Sunday Oct 01:00 UTC).
fn is_eu_dst_utc(unix_secs: i64) -> bool {
    let (y, _, _, _, _, _) = unix_secs_to_ymd_hms(unix_secs);
    let start_day = last_sunday_of_31_day_month(y, 3);
    let end_day = last_sunday_of_31_day_month(y, 10);
    let dst_start_utc = days_from_civil(y, 3, start_day) * 86_400 + 3600;
    let dst_end_utc = days_from_civil(y, 10, end_day) * 86_400 + 3600;
    unix_secs >= dst_start_utc && unix_secs < dst_end_utc
}

/// Resolve a zero-network timezone alias (`utc`, `tokyo`, `ny`, `london`, `shanghai`, etc.)
/// to `(offset_secs, short_label)` at `unix_secs`.
fn resolve_timezone_offset(zone_lower: &str, unix_secs: i64) -> Option<(i32, &'static str)> {
    match zone_lower {
        "utc" | "gmt" | "z" => Some((0, "UTC")),
        "tokyo" | "jst" | "japan" | "东京" => Some((9 * 3600, "JST")),
        "shanghai" | "beijing" | "china" | "cst" | "bjt" | "上海" | "北京" => {
            Some((8 * 3600, "CST"))
        }
        "singapore" | "sgt" | "hongkong" | "hkt" | "taipei" => Some((8 * 3600, "UTC+8")),
        "seoul" | "kst" | "首尔" => Some((9 * 3600, "KST")),
        "london" | "uk" | "bst" | "伦敦" => {
            if is_eu_dst_utc(unix_secs) {
                Some((3600, "BST"))
            } else {
                Some((0, "GMT"))
            }
        }
        "paris" | "berlin" | "cet" | "cest" | "eu" => {
            if is_eu_dst_utc(unix_secs) {
                Some((2 * 3600, "CEST"))
            } else {
                Some((3600, "CET"))
            }
        }
        "ny" | "nyc" | "new york" | "newyork" | "est" | "edt" | "et" | "纽约" => {
            if is_us_dst_utc(unix_secs, -5 * 3600) {
                Some((-4 * 3600, "EDT"))
            } else {
                Some((-5 * 3600, "EST"))
            }
        }
        "la" | "los angeles" | "sf" | "pst" | "pdt" | "pt" | "洛杉矶" => {
            if is_us_dst_utc(unix_secs, -8 * 3600) {
                Some((-7 * 3600, "PDT"))
            } else {
                Some((-8 * 3600, "PST"))
            }
        }
        "sydney" | "aest" => Some((10 * 3600, "AEST")),
        "local" | "here" | "本地" => {
            let off = local_tz_offset_secs();
            Some((off, "LOCAL"))
        }
        _ => None,
    }
}

fn format_utc_offset(offset_secs: i32) -> String {
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs = offset_secs.unsigned_abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    format!("UTC{sign}{h:02}:{m:02}")
}

fn format_timestamp_in_zone(unix_secs: i64, offset_secs: i32, label: &str) -> String {
    let shifted = unix_secs.saturating_add(i64::from(offset_secs));
    let (y, mo, d, h, mi, s) = unix_secs_to_ymd_hms(shifted);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} {label}")
}

fn parse_epoch_to_secs(raw: &str) -> Option<(i64, &'static str)> {
    let clean: String = raw.chars().filter(|&c| c != '_').collect();
    if clean.is_empty() {
        return None;
    }
    let val = clean.parse::<i64>().ok()?;
    // Guard against absurd dates outside ±200 years of year 2000 for auto unit inference.
    let abs = val.unsigned_abs();
    if abs >= 100_000_000_000_000 {
        // Microseconds (16+ digits)
        let secs = val.div_euclid(1_000_000);
        if !(-62_135_596_800..=253_402_300_799).contains(&secs) {
            return None;
        }
        Some((secs, "us"))
    } else if abs >= 100_000_000_000 {
        // Milliseconds (12–14 digits)
        let secs = val.div_euclid(1_000);
        if !(-62_135_596_800..=253_402_300_799).contains(&secs) {
            return None;
        }
        Some((secs, "ms"))
    } else if abs >= 1_000_000 || val == 0 {
        // Seconds (0 or >= 1970-01-12)
        if !(-62_135_596_800..=253_402_300_799).contains(&val) {
            return None;
        }
        Some((val, "s"))
    } else {
        None
    }
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parse `YYYY-MM-DD`, `YYYY-MM-DD HH:MM[:SS]`, or `YYYY-MM-DDTHH:MM[:SS][Z]` as UTC Unix seconds.
fn parse_iso_date_to_unix_secs(input: &str) -> Option<i64> {
    let s = input.trim().trim_end_matches(['Z', 'z']);
    let (date_part, time_part) = if let Some(pair) = s.split_once('T') {
        pair
    } else if let Some(pair) = s.split_once(' ') {
        pair
    } else {
        (s, "00:00:00")
    };
    let mut dp = date_part.split('-');
    let year = dp.next()?.parse::<i64>().ok()?;
    let month = dp.next()?.parse::<u32>().ok()?;
    let day = dp.next()?.parse::<u32>().ok()?;
    if dp.next().is_some()
        || !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }

    let mut tp = time_part.trim().split(':');
    let hour = tp.next()?.parse::<u32>().ok()?;
    let min = tp.next().unwrap_or("0").parse::<u32>().ok()?;
    let sec = tp.next().unwrap_or("0").parse::<u32>().ok()?;
    if tp.next().is_some() || hour >= 24 || min >= 60 || sec >= 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec))
}

fn try_eval_datetime(input: &str) -> Option<OmniEvalResult> {
    let lower = input.to_ascii_lowercase();
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);

    // Direct `now` / `epoch` / `unix`
    if matches!(lower.as_str(), "now" | "now local") {
        let off = local_tz_offset_secs();
        let primary = format_timestamp_in_zone(now_secs, off, &format_utc_offset(off));
        let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
        return Some(OmniEvalResult {
            primary_output: primary,
            subtitle: format!("{utc} · Unix {now_secs}"),
            color: None,
        });
    }

    let (lhs, rhs) = if let Some(idx) = lower.rfind(" in ") {
        (input[..idx].trim(), input[idx + 4..].trim())
    } else {
        let idx = lower.rfind(" to ")?;
        (input[..idx].trim(), input[idx + 4..].trim())
    };

    let lhs_low = lhs.to_ascii_lowercase();
    let rhs_low = rhs.to_ascii_lowercase();

    // Case A: `now in <zone>` or `now to epoch|unix|date|iso`
    if lhs_low == "now" {
        if matches!(rhs_low.as_str(), "epoch" | "unix" | "ts" | "timestamp") {
            let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: now_secs.to_string(),
                subtitle: format!("{utc} · {} ms", now_secs.saturating_mul(1000)),
                color: None,
            });
        }
        if matches!(rhs_low.as_str(), "date" | "datetime" | "iso") {
            let primary = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("Unix {now_secs} · {} ms", now_secs.saturating_mul(1000)),
                color: None,
            });
        }
        if let Some((off, label)) = resolve_timezone_offset(&rhs_low, now_secs) {
            let primary = format_timestamp_in_zone(now_secs, off, label);
            let utc = format_timestamp_in_zone(now_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("{} · {utc} · Unix {now_secs}", format_utc_offset(off)),
                color: None,
            });
        }
        return None;
    }

    // Case B: `<unix_epoch> to date|datetime|iso|<zone>`
    if let Some((epoch_secs, unit_kind)) = parse_epoch_to_secs(lhs) {
        if matches!(rhs_low.as_str(), "date" | "datetime" | "iso") {
            let utc = format_timestamp_in_zone(epoch_secs, 0, "UTC");
            let local_off = local_tz_offset_secs();
            let local = format_timestamp_in_zone(epoch_secs, local_off, &format_utc_offset(local_off));
            return Some(OmniEvalResult {
                primary_output: utc,
                subtitle: format!("Local {local} · src {unit_kind} · Unix {epoch_secs}"),
                color: None,
            });
        }
        if let Some((off, label)) = resolve_timezone_offset(&rhs_low, epoch_secs) {
            let primary = format_timestamp_in_zone(epoch_secs, off, label);
            let utc = format_timestamp_in_zone(epoch_secs, 0, "UTC");
            return Some(OmniEvalResult {
                primary_output: primary,
                subtitle: format!("{} · {utc} · src {unit_kind}", format_utc_offset(off)),
                color: None,
            });
        }
    }

    // Case C: `<YYYY-MM-DD [HH:MM[:SS]]> to epoch|unix|ts|timestamp`
    if matches!(rhs_low.as_str(), "epoch" | "unix" | "ts" | "timestamp")
        && let Some(unix_secs) = parse_iso_date_to_unix_secs(lhs)
    {
        let utc = format_timestamp_in_zone(unix_secs, 0, "UTC");
        return Some(OmniEvalResult {
            primary_output: unix_secs.to_string(),
            subtitle: format!("{utc} · {} ms", unix_secs.saturating_mul(1000)),
            color: None,
        });
    }

    None
}

fn try_eval_conversion(input: &str) -> Option<OmniEvalResult> {
    let lower = input.to_ascii_lowercase();
    let (lhs, rhs) = if let Some(idx) = lower.rfind(" in ") {
        (input[..idx].trim(), input[idx + 4..].trim())
    } else {
        let idx = lower.rfind(" to ")?;
        (input[..idx].trim(), input[idx + 4..].trim())
    };

    let target_lower = rhs.to_ascii_lowercase();

    // Base conversion (`3072 in hex`, `0xff in bin`, `255 in oct`, `0x100 in dec`)
    if matches!(
        target_lower.as_str(),
        "hex" | "bin" | "binary" | "oct" | "octal" | "dec" | "decimal"
    ) {
        let num = MathParser::evaluate(lhs)?;
        if num < 0.0 || num > (u64::MAX as f64) {
            return None;
        }
        let int_val = num.round() as u64;
        let formatted = match target_lower.as_str() {
            "hex" => format!("0x{int_val:X}"),
            "bin" | "binary" => format!("0b{int_val:b}"),
            "oct" | "octal" => format!("0o{int_val:o}"),
            _ => int_val.to_string(),
        };
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{lhs} → {formatted}"),
            color: None,
        });
    }

    // Split `<number><source_unit>` (e.g. `72F`, `72 F`, `-40 C`, `12809404416 B`)
    let unit_start = lhs
        .char_indices()
        .rev()
        .take_while(|&(_, c)| c.is_ascii_alphabetic() || c == '°' || c == '/')
        .last()
        .map(|(idx, _)| idx)?;
    let num_part = lhs[..unit_start].trim();
    let src_unit = lhs[unit_start..].trim().trim_start_matches('°');
    let dst_unit = rhs.trim().trim_start_matches('°');
    let val = MathParser::evaluate(num_part)?;

    // Temperature (`C`, `F`, `K`)
    if let Some((converted, canonical_dst)) = convert_temperature(val, src_unit, dst_unit) {
        if !converted.is_finite() {
            return None;
        }
        let formatted = format!("{} {}", format_clean_f64_prec(converted, 2), canonical_dst);
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{val} {src_unit} = {formatted}"),
            color: None,
        });
    }

    // Reciprocal frame rate <-> frame time (`160hz in ms` -> `6.25 ms`, `6.25ms in hz` -> `160 Hz`)
    if let Some((converted, canonical_dst)) = convert_frequency_period(val, src_unit, dst_unit) {
        let formatted = format!("{} {}", format_clean_f64_prec(converted, 4), canonical_dst);
        return Some(OmniEvalResult {
            primary_output: formatted.clone(),
            subtitle: format!("{lhs} = {formatted}"),
            color: None,
        });
    }

    // Linear factor units (bytes, CSS px/rem, length, mass, duration, frequency)
    let (src_cat, src_factor, _) = unit_factor(src_unit)?;
    let (dst_cat, dst_factor, dst_label) = unit_factor(dst_unit)?;
    if src_cat != dst_cat {
        return None;
    }
    let converted = (val * src_factor) / dst_factor;
    if !converted.is_finite() {
        return None;
    }
    let formatted = format!("{} {}", format_clean_f64_prec(converted, 4), dst_label);
    Some(OmniEvalResult {
        primary_output: formatted.clone(),
        subtitle: format!("{lhs} = {formatted}"),
        color: None,
    })
}

fn convert_frequency_period(val: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    if val <= 0.0 || !val.is_finite() {
        return None;
    }
    let freq_scale = |u: &str| match u.to_ascii_lowercase().as_str() {
        "hz" => Some((1.0, "Hz")),
        "khz" => Some((1_000.0, "kHz")),
        "mhz" => Some((1_000_000.0, "MHz")),
        _ => None,
    };
    let time_scale = |u: &str| match u.to_ascii_lowercase().as_str() {
        "us" => Some((1e-6, "us")),
        "ms" => Some((1e-3, "ms")),
        "s" | "sec" => Some((1.0, "s")),
        _ => None,
    };
    if let (Some((f_hz, _)), Some((t_s, label))) = (freq_scale(from), time_scale(to)) {
        let out = 1.0 / (val * f_hz * t_s);
        return out.is_finite().then_some((out, label));
    }
    if let (Some((t_s, _)), Some((f_hz, label))) = (time_scale(from), freq_scale(to)) {
        let out = 1.0 / (val * t_s * f_hz);
        return out.is_finite().then_some((out, label));
    }
    None
}

fn convert_temperature(val: f64, from: &str, to: &str) -> Option<(f64, &'static str)> {
    let f = from.to_ascii_lowercase();
    let t = to.to_ascii_lowercase();
    let celsius = match f.as_str() {
        "c" | "celsius" => val,
        "f" | "fahrenheit" => (val - 32.0) * (5.0 / 9.0),
        "k" | "kelvin" => val - 273.15,
        _ => return None,
    };
    match t.as_str() {
        "c" | "celsius" => Some((celsius, "°C")),
        "f" | "fahrenheit" => Some((celsius * (9.0 / 5.0) + 32.0, "°F")),
        "k" | "kelvin" => Some((celsius + 273.15, "K")),
        _ => None,
    }
}

fn unit_factor(u: &str) -> Option<(&'static str, f64, &'static str)> {
    match u {
        "B" | "b" | "bytes" => Some(("data", 1.0, "B")),
        "KB" | "kb" => Some(("data", 1_000.0, "KB")),
        "MB" | "mb" => Some(("data", 1_000_000.0, "MB")),
        "GB" | "gb" => Some(("data", 1_000_000_000.0, "GB")),
        "TB" | "tb" => Some(("data", 1_000_000_000_000.0, "TB")),
        "KiB" | "kib" => Some(("data", 1024.0, "KiB")),
        "MiB" | "mib" => Some(("data", 1_048_576.0, "MiB")),
        "GiB" | "gib" => Some(("data", 1_073_741_824.0, "GiB")),
        "TiB" | "tib" => Some(("data", 1_099_511_627_776.0, "TiB")),
        "b/s" => Some(("rate", 1.0, "bps")),
        "B/s" => Some(("rate", 8.0, "B/s")),
        "KB/s" => Some(("rate", 8_000.0, "KB/s")),
        "MB/s" => Some(("rate", 8_000_000.0, "MB/s")),
        "GB/s" => Some(("rate", 8_000_000_000.0, "GB/s")),
        "KiB/s" => Some(("rate", 8_192.0, "KiB/s")),
        "MiB/s" => Some(("rate", 8_388_608.0, "MiB/s")),
        "GiB/s" => Some(("rate", 8_589_934_592.0, "GiB/s")),
        _ => match u.to_ascii_lowercase().as_str() {
            "mm" => Some(("len", 0.001, "mm")),
            "cm" => Some(("len", 0.01, "cm")),
            "m" => Some(("len", 1.0, "m")),
            "km" => Some(("len", 1000.0, "km")),
            "in" | "inch" | "inches" => Some(("len", 0.0254, "in")),
            "ft" | "feet" => Some(("len", 0.3048, "ft")),
            "mi" | "mile" | "miles" => Some(("len", 1609.344, "mi")),
            "g" => Some(("mass", 1.0, "g")),
            "kg" => Some(("mass", 1000.0, "kg")),
            "oz" => Some(("mass", 28.349_523_125, "oz")),
            "lb" | "lbs" => Some(("mass", 453.592_37, "lb")),
            "us" => Some(("time", 0.000_001, "us")),
            "ms" => Some(("time", 0.001, "ms")),
            "s" | "sec" => Some(("time", 1.0, "s")),
            "min" => Some(("time", 60.0, "min")),
            "h" | "hr" | "hours" => Some(("time", 3600.0, "h")),
            "d" | "day" | "days" => Some(("time", 86_400.0, "d")),
            "hz" => Some(("freq", 1.0, "Hz")),
            "khz" => Some(("freq", 1_000.0, "kHz")),
            "mhz" => Some(("freq", 1_000_000.0, "MHz")),
            "px" => Some(("css_len", 1.0, "px")),
            "rem" => Some(("css_len", 16.0, "rem")),
            "em" => Some(("css_len", 16.0, "em")),
            "pt" => Some(("css_len", 96.0 / 72.0, "pt")),
            "bps" => Some(("rate", 1.0, "bps")),
            "kbps" => Some(("rate", 1_000.0, "Kbps")),
            "mbps" => Some(("rate", 1_000_000.0, "Mbps")),
            "gbps" => Some(("rate", 1_000_000_000.0, "Gbps")),
            "tbps" => Some(("rate", 1_000_000_000_000.0, "Tbps")),
            "kb/s" => Some(("rate", 8_000.0, "KB/s")),
            "mb/s" => Some(("rate", 8_000_000.0, "MB/s")),
            "gb/s" => Some(("rate", 8_000_000_000.0, "GB/s")),
            "kib/s" => Some(("rate", 8_192.0, "KiB/s")),
            "mib/s" => Some(("rate", 8_388_608.0, "MiB/s")),
            "gib/s" => Some(("rate", 8_589_934_592.0, "GiB/s")),
            _ => None,
        },
    }
}

fn format_clean_f64(val: f64) -> String {
    format_clean_f64_prec(val, 8)
}

fn format_clean_f64_prec(val: f64, decimals: usize) -> String {
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        return format!("{:.0}", val.round());
    }
    let s = format!("{val:.decimals$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

struct MathParser<'a> {
    src: &'a str,
    pos: usize,
}

const MAX_MATH_DEPTH: usize = 64;

impl<'a> MathParser<'a> {
    fn evaluate(expr: &'a str) -> Option<f64> {
        let normalized = expr.replace('×', "*").replace('÷', "/").replace("π", "pi");
        let mut p = MathParser {
            src: &normalized,
            pos: 0,
        };
        let val = p.parse_bitwise_or(0)?;
        p.skip_ws();
        if p.pos == p.src.len() && val.is_finite() {
            Some(val)
        } else {
            None
        }
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.peek_char() {
            if ch.is_whitespace() {
                self.pos += ch.len_utf8();
            } else {
                break;
            }
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn eat_str(&mut self, lit: &str) -> bool {
        self.skip_ws();
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_bitwise_or(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        let mut lhs = self.parse_bitwise_and(depth)?;
        while self.eat_str("|") {
            let rhs = self.parse_bitwise_and(depth)?;
            lhs = ((lhs as i64) | (rhs as i64)) as f64;
        }
        Some(lhs)
    }

    fn parse_bitwise_and(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_shift(depth)?;
        while self.eat_str("&") {
            let rhs = self.parse_shift(depth)?;
            lhs = ((lhs as i64) & (rhs as i64)) as f64;
        }
        Some(lhs)
    }

    fn parse_shift(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_add_sub(depth)?;
        loop {
            if self.eat_str("<<") {
                let rhs = self.parse_add_sub(depth)?;
                lhs = ((lhs as i64).wrapping_shl(rhs as u32)) as f64;
            } else if self.eat_str(">>") {
                let rhs = self.parse_add_sub(depth)?;
                lhs = ((lhs as i64).wrapping_shr(rhs as u32)) as f64;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_add_sub(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_mul_div(depth)?;
        loop {
            if self.eat_str("+") {
                let rhs = self.parse_mul_div(depth)?;
                lhs += rhs;
            } else if self.eat_str("-") {
                let rhs = self.parse_mul_div(depth)?;
                lhs -= rhs;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_mul_div(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_power(depth)?;
        loop {
            // Leave `**` intact so exponentiation binds tighter than `*` in `parse_power`.
            if self.src[self.pos..].trim_start().starts_with("**") {
                break;
            }
            if self.eat_str("*") {
                let rhs = self.parse_power(depth)?;
                lhs *= rhs;
            } else if self.eat_str("/") {
                let rhs = self.parse_power(depth)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs /= rhs;
            } else if self.eat_str("%") {
                let rhs = self.parse_power(depth)?;
                if rhs == 0.0 {
                    return None;
                }
                lhs %= rhs;
            } else {
                break;
            }
        }
        Some(lhs)
    }

    fn parse_power(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        let base = self.parse_unary(depth)?;
        if self.eat_str("**") || self.eat_str("^") {
            let exp = self.parse_power(depth + 1)?;
            Some(base.powf(exp))
        } else {
            Some(base)
        }
    }

    fn parse_unary(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        if self.eat_str("+") {
            return self.parse_unary(depth + 1);
        }
        if self.eat_str("-") {
            return self.parse_unary(depth + 1).map(|v| -v);
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: usize) -> Option<f64> {
        if depth > MAX_MATH_DEPTH {
            return None;
        }
        self.skip_ws();
        if self.eat_str("(") {
            let inner = self.parse_bitwise_or(depth + 1)?;
            if !self.eat_str(")") {
                return None;
            }
            return Some(inner);
        }

        let rest = &self.src[self.pos..];
        if rest.starts_with("0x") || rest.starts_with("0X") {
            self.pos += 2;
            let digits = self.take_digits(16)?;
            return u64::from_str_radix(&digits, 16).ok().map(|v| v as f64);
        }
        if rest.starts_with("0b") || rest.starts_with("0B") {
            self.pos += 2;
            let digits = self.take_digits(2)?;
            return u64::from_str_radix(&digits, 2).ok().map(|v| v as f64);
        }
        if rest.starts_with("0o") || rest.starts_with("0O") {
            self.pos += 2;
            let digits = self.take_digits(8)?;
            return u64::from_str_radix(&digits, 8).ok().map(|v| v as f64);
        }

        if rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
        {
            let start = self.pos;
            while let Some(c) = self.peek_char() {
                if c.is_ascii_digit() || c == '.' || c == '_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let clean: String = self.src[start..self.pos]
                .chars()
                .filter(|&c| c != '_')
                .collect();
            return clean.parse::<f64>().ok();
        }

        // Identifiers: constants (`pi`, `e`, `tau`) & functions (`sqrt`, `sin`, `cos`, `tan`, `abs`, `ln`, `log2`, `log10`, `round`, `floor`, `ceil`)
        if rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            let start = self.pos;
            while let Some(c) = self.peek_char() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let ident = self.src[start..self.pos].to_ascii_lowercase();
            match ident.as_str() {
                "pi" => return Some(std::f64::consts::PI),
                "e" => return Some(std::f64::consts::E),
                "tau" => return Some(std::f64::consts::TAU),
                _ => {}
            }
            if !self.eat_str("(") {
                return None;
            }
            let arg1 = self.parse_bitwise_or(depth + 1)?;
            let val = if self.eat_str(",") {
                let arg2 = self.parse_bitwise_or(depth + 1)?;
                match ident.as_str() {
                    "min" => arg1.min(arg2),
                    "max" => arg1.max(arg2),
                    "pow" => arg1.powf(arg2),
                    _ => return None,
                }
            } else {
                match ident.as_str() {
                    "sqrt" => arg1.sqrt(),
                    "abs" => arg1.abs(),
                    "sin" => arg1.sin(),
                    "cos" => arg1.cos(),
                    "tan" => arg1.tan(),
                    "ln" => arg1.ln(),
                    "log2" => arg1.log2(),
                    "log10" | "log" => arg1.log10(),
                    "round" => arg1.round(),
                    "floor" => arg1.floor(),
                    "ceil" => arg1.ceil(),
                    _ => return None,
                }
            };
            if !self.eat_str(")") {
                return None;
            }
            return Some(val);
        }

        None
    }

    fn take_digits(&mut self, radix: u32) -> Option<String> {
        let mut out = String::new();
        while let Some(c) = self.peek_char() {
            if c == '_' {
                self.pos += 1;
                continue;
            }
            if c.is_digit(radix) {
                out.push(c);
                self.pos += 1;
            } else {
                break;
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }
}
