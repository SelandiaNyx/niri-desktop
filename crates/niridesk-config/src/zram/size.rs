//! Bounded arithmetic subset for zram-generator's MiB expressions.
//!
//! The generator uses floating point and may saturate on infinite values.
//! Validate independently of the current host, including both operands of
//! min/max. Never run the generator to validate a file. Its top-level set!
//! directives in other configuration fragments can invoke a shell.

const MIN_FIXED: f64 = 256.0;
const MAX_FIXED: f64 = 262_144.0;
const MAX_FACTOR: f64 = 2.0;
const MAX_DEPTH: u8 = 8;
const SYNTAX: &str = "invalid zram-size expression";
const RANGE: &str = "zram-size outside supported range";

/// Accept a fixed integer MiB count, or an expression referencing ram.
/// No environment, additional variables, commands or implicit multiplication.
pub fn validate_size(size: &str) -> Result<(), String> {
    if !size.is_ascii() || size.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
        return Err("control/bidi or non-ASCII zram-size".into());
    }
    let size = super::trim(size);
    if size.is_empty() || size.len() > 64 {
        return Err("zram-size must be 1..=64 bytes".into());
    }
    let mut parser = Parser { rest: size };
    let result = parser.expr(0, 0)?;
    if !parser.rest.is_empty() || (!result.dynamic && !size.bytes().all(|b| b.is_ascii_digit())) {
        return Err(SYNTAX.into());
    }
    // The upstream cast to bytes truncates tiny positives to zero and
    // silently disables the device. Keep the lower envelope above one byte.
    if result.small < 1.0 / (1024.0 * 1024.0) || !(MIN_FIXED..=MAX_FIXED).contains(&result.boundary)
    {
        return Err(RANGE.into());
    }
    Ok(())
}

// Supported formulas are non-decreasing. Bound them at the smallest positive
// integer MemTotal in MiB and at the point where 2 × RAM reaches the fixed
// size cap. Above that point their growth must never exceed 2 MiB per MiB of
// RAM. This keeps ram and ram * 2 valid on large hosts without allowing a
// hidden large multiplier, a zero denominator, or an unbounded nonlinear term.
#[derive(Clone, Copy)]
struct Bounds {
    small: f64,
    boundary: f64,
    growth: f64,
    dynamic: bool,
}

impl Bounds {
    const RAM: Self = Self {
        small: 1.0,
        boundary: MAX_FIXED / MAX_FACTOR,
        growth: 1.0,
        dynamic: true,
    };

    fn number(value: u32) -> Result<Self, String> {
        let value = f64::from(value);
        Self {
            small: value,
            boundary: value,
            growth: 0.0,
            dynamic: false,
        }
        .checked()
    }

    fn checked(self) -> Result<Self, String> {
        // Checking every intermediate also rejects e.g. min(ram, 1/0).
        if !(-MAX_FIXED..=MAX_FIXED).contains(&self.small)
            || !(-MAX_FIXED..=MAX_FIXED).contains(&self.boundary)
            || !(0.0..=MAX_FACTOR).contains(&self.growth)
        {
            return Err(RANGE.into());
        }
        Ok(self)
    }

    fn apply(self, op: u8, right: Self) -> Result<Self, String> {
        let dynamic = self.dynamic || right.dynamic;
        let (small, boundary, growth) = match op {
            b'+' => (
                self.small + right.small,
                self.boundary + right.boundary,
                self.growth + right.growth,
            ),
            // A RAM-dependent subtrahend or divisor breaks monotonicity.
            // Reject rather than accepting a formula valid on this host alone.
            b'-' if !right.dynamic => (
                self.small - right.small,
                self.boundary - right.boundary,
                self.growth,
            ),
            b'*' if !self.dynamic && right.dynamic => return right.apply(op, self),
            b'*' if !right.dynamic && right.small > 0.0 => (
                self.small * right.small,
                self.boundary * right.small,
                self.growth * right.small,
            ),
            b'/' if !right.dynamic && right.small > 0.0 => (
                self.small / right.small,
                self.boundary / right.small,
                self.growth / right.small,
            ),
            b'/' => return Err("zram-size divisor must be a positive constant".into()),
            _ => return Err(SYNTAX.into()),
        };
        Self {
            small,
            boundary,
            growth,
            dynamic,
        }
        .checked()
    }

    fn limit(self, right: Self, minimum: bool) -> Self {
        let select = if minimum { f64::min } else { f64::max };
        Self {
            small: select(self.small, right.small),
            boundary: select(self.boundary, right.boundary),
            growth: self.growth.max(right.growth),
            dynamic: self.dynamic || right.dynamic,
        }
    }
}

struct Parser<'a> {
    rest: &'a str,
}

impl Parser<'_> {
    fn eat(&mut self, token: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = super::trim(rest);
            true
        } else {
            false
        }
    }

    fn consume_token(&mut self, token: &str) -> Result<(), String> {
        if self.eat(token) {
            Ok(())
        } else {
            Err(SYNTAX.into())
        }
    }

    // Match fasteval's evaluation order: division and subtraction group
    // left-to-right, multiplication and addition right-to-left. Parenthesis
    // nesting is bounded separately from the 64-byte input cap.
    fn expr(&mut self, min_priority: u8, depth: u8) -> Result<Bounds, String> {
        let mut value = self.atom(depth)?;
        while let Some(&op) = self.rest.as_bytes().first() {
            let (priority, next) = match op {
                b'+' => (1, 1),
                b'-' => (2, 3),
                b'*' => (3, 3),
                b'/' => (4, 5),
                _ => break,
            };
            if priority < min_priority {
                break;
            }
            self.rest = super::trim(&self.rest[1..]);
            value = value.apply(op, self.expr(next, depth)?)?;
        }
        Ok(value)
    }

    fn atom(&mut self, depth: u8) -> Result<Bounds, String> {
        if depth > MAX_DEPTH {
            return Err("zram-size expression is too deeply nested".into());
        }
        if self.eat("ram") {
            return Ok(Bounds::RAM);
        }
        if self.eat("(") {
            let value = self.expr(0, depth + 1)?;
            self.consume_token(")")?;
            return Ok(value);
        }
        let minimum = self.eat("min");
        if minimum || self.eat("max") {
            self.consume_token("(")?;
            let left = self.expr(0, depth + 1)?;
            self.consume_token(",")?;
            let right = self.expr(0, depth + 1)?;
            self.consume_token(")")?;
            return Ok(left.limit(right, minimum));
        }
        let n = self.rest.bytes().take_while(u8::is_ascii_digit).count();
        let value = self.rest[..n].parse::<u32>().map_err(|_| SYNTAX)?;
        self.rest = super::trim(&self.rest[n..]);
        Bounds::number(value)
    }
}
