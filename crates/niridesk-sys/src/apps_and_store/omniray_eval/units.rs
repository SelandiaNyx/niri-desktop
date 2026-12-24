//! Base conversions and physical / data / rate / CSS / frequency unit conversions for Omni-Ray.
//!
//! - **What this file owns**: `try_eval_conversion`, temperature (`C`/`F`/`K`), reciprocal
//!   frequency <-> period (`Hz`/`ms`), SI/IEC data/rate/CSS/length/mass/time tables, and clean
//!   decimal formatting.
//! - **Explicitly does NOT own**: Datetime/timezone math (`datetime.rs`) or expression parsing
//!   (`math_parser.rs`).

use super::OmniEvalResult;
use super::math_parser::MathParser;

pub(super) fn try_eval_conversion(input: &str) -> Option<OmniEvalResult> {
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

pub(super) fn format_clean_f64(val: f64) -> String {
    format_clean_f64_prec(val, 8)
}

pub(super) fn format_clean_f64_prec(val: f64, decimals: usize) -> String {
    if (val - val.round()).abs() < 1e-9 && val.abs() < 1e15 {
        return format!("{:.0}", val.round());
    }
    let s = format!("{val:.decimals$}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
