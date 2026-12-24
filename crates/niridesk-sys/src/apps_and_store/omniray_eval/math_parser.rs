//! Recursive-descent scientific, bitwise, and scientific-notation math parser for Omni-Ray.
//!
//! - **What this file owns**: `MathParser`, `MAX_MATH_DEPTH = 64` recursion guard, exact-integer
//!   bitwise/shift validation (rejecting non-integers and shifts outside `0..=63`), and strict
//!   scientific notation literal detection (`is_scientific_number_literal`).
//! - **Explicitly does NOT own**: Unit conversion tables (`units.rs`) or datetime math (`datetime.rs`).

const MAX_MATH_DEPTH: usize = 64;

fn f64_to_exact_i64(v: f64) -> Option<i64> {
    if !v.is_finite() || v.fract().abs() >= 1e-9 || v < (i64::MIN as f64) || v >= (i64::MAX as f64)
    {
        return None;
    }
    Some(v.round() as i64)
}

/// Returns `true` when `s` is strictly a standalone scientific-notation number literal such as
/// `1e6`, `-2.5e-3`, or `1_000E+2` (never hijacking words or CSS units like `2em`).
pub(super) fn is_scientific_number_literal(s: &str) -> bool {
    let bytes = s.trim().as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut has_mantissa_digit = false;
    let mut seen_dot = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            has_mantissa_digit = true;
            i += 1;
        } else if b == b'_' {
            i += 1;
        } else if b == b'.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if !has_mantissa_digit || i >= bytes.len() || !matches!(bytes[i], b'e' | b'E') {
        return false;
    }
    i += 1;
    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
        i += 1;
    }
    let mut has_exp_digit = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() {
            has_exp_digit = true;
            i += 1;
        } else if b == b'_' {
            i += 1;
        } else {
            return false;
        }
    }
    has_exp_digit
}

pub(super) struct MathParser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> MathParser<'a> {
    pub(super) fn evaluate(expr: &'a str) -> Option<f64> {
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
            let li = f64_to_exact_i64(lhs)?;
            let ri = f64_to_exact_i64(rhs)?;
            lhs = (li | ri) as f64;
        }
        Some(lhs)
    }

    fn parse_bitwise_and(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_shift(depth)?;
        while self.eat_str("&") {
            let rhs = self.parse_shift(depth)?;
            let li = f64_to_exact_i64(lhs)?;
            let ri = f64_to_exact_i64(rhs)?;
            lhs = (li & ri) as f64;
        }
        Some(lhs)
    }

    fn parse_shift(&mut self, depth: usize) -> Option<f64> {
        let mut lhs = self.parse_add_sub(depth)?;
        loop {
            if self.eat_str("<<") {
                let rhs = self.parse_add_sub(depth)?;
                let li = f64_to_exact_i64(lhs)?;
                let ri = f64_to_exact_i64(rhs)?;
                let shift = u32::try_from(ri).ok().filter(|&s| s < 64)?;
                lhs = li.wrapping_shl(shift) as f64;
            } else if self.eat_str(">>") {
                let rhs = self.parse_add_sub(depth)?;
                let li = f64_to_exact_i64(lhs)?;
                let ri = f64_to_exact_i64(rhs)?;
                let shift = u32::try_from(ri).ok().filter(|&s| s < 64)?;
                lhs = li.wrapping_shr(shift) as f64;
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
            // Optional scientific exponent `[eE][+-]?[0-9_]+` only when digits actually follow.
            if matches!(self.peek_char(), Some('e' | 'E')) {
                let tail = &self.src[self.pos + 1..];
                let mut idx = 0;
                let bytes = tail.as_bytes();
                if idx < bytes.len() && matches!(bytes[idx], b'+' | b'-') {
                    idx += 1;
                }
                let mut has_exp_digit = false;
                while idx < bytes.len() {
                    if bytes[idx].is_ascii_digit() {
                        has_exp_digit = true;
                        idx += 1;
                    } else if bytes[idx] == b'_' {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                if has_exp_digit {
                    self.pos += 1 + idx;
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
