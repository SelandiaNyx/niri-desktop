//! Pure-Rust Omni-Ray mathematical expression, base conversion, and physical/CSS unit evaluator.
//!
//! - **What this file owns**: `OmniEvalResult`, `eval_omni_expression`, base conversions (`hex`,
//!   `bin`, `oct`, `dec`), temperature & reciprocal frequency/period conversions, SI/IEC data/CSS/
//!   length/mass/time unit conversions, and the recursive-descent scientific/bitwise `MathParser`.
//! - **Explicitly does NOT own**: CSS color parsing / OKLCH conversion (`omniray_colors.rs`),
//!   desktop app ranking (`frecency_rank.rs`), or launcher UI rendering (`selandia-shell`).
//! - **Safety invariants**: `MathParser` caps recursion depth at `MAX_MATH_DEPTH = 64` so deeply
//!   nested parentheses or unary chains return `None` cleanly instead of overflowing the stack;
//!   non-finite results (`NaN`/`inf`) and division/modulo by zero always return `None`.

use serde::{Deserialize, Serialize};

use super::omniray_colors::{ColorSwatchInfo, parse_css_color_func, parse_hex_color};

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

    // 3. Unit & Base conversions (`<expr><unit> in|to <target>`, e.g. `72F in C`, `3072 in hex`)
    if let Some(conv) = try_eval_conversion(trimmed) {
        return Some(conv);
    }

    // 4. Arithmetic / bitwise / scientific recursive-descent expression evaluator
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let has_math_signal = trimmed.chars().any(|c| {
        matches!(
            c,
            '+' | '-' | '*' | '/' | '%' | '^' | '(' | ')' | '×' | '÷' | 'π'
        )
    }) || matches!(lower_trimmed.as_str(), "pi" | "e" | "tau")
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
        .take_while(|&(_, c)| c.is_ascii_alphabetic() || c == '°')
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
