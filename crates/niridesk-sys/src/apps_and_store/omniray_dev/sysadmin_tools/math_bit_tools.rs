//! Pure-Rust offline GCD/LCM, primality/factorization, and Shannon entropy tools for Omni-Ray
//! (`omniray_dev`).
//!
//! - **What this file owns**:
//!   - `eval_gcd` (`gcd <a b [c...]>`): Euclidean GCD and checked `u128` LCM for `2..=8` positive
//!     `u64` integers (`>= 1`). Rejects `0`, fewer than 2 or more than 8 arguments, and non-digit
//!     tokens; reports `"LCM overflow"` when the combined LCM exceeds `u128::MAX`.
//!   - `eval_prime` (`prime <n>`): Deterministic primality test and canonical prime factorization
//!     using a `2 / 3 / 6k ± 1` wheel across `2..=1_000_000_000_000` (`10^12`). Rejects `0`, `1`,
//!     values above `10^12`, and non-`u64` tokens.
//!   - `eval_entropy` (`entropy <text>`): Offline Shannon entropy analyzer
//!     (`H = -sum(p_i * log2(p_i))` over Unicode scalar values), reporting total bits
//!     (`H * char_count`), bits/char, unique scalar count, and ASCII charset class estimate. Never
//!     echoes, logs, or stores the input text.
//! - **Explicitly does NOT own**: Core crypto/encoding/CIDR (`core_tools.rs`), Base32/JSON/Roman
//!   (`encoding_tools.rs`), network calls, subprocess spawns, or GTK4 launcher UI
//!   (`niridesk-shell`).
//! - **Safety & anti-hijack invariants**:
//!   - Stdlib-only, zero network calls, zero subprocesses, zero `unsafe`, zero `.unwrap()` /
//!     `.expect()`, zero panics, and zero new Cargo dependencies.
//!   - Bounded inputs (`<= MAX_DEV_INPUT_BYTES = 4096`); callers enforce `<cmd> <non-empty arg>` so
//!     bare words (`gcd`, `prime`, `entropy`) never hijack desktop app search.
//!   - `eval_entropy` guards against non-finite `f64` values, clamps `-0.0` to `0.0`, and never
//!     reflects raw user bytes or invisible Bidi/control characters into output.

use std::collections::HashMap;

use crate::apps_and_store::omniray_dev::MAX_DEV_INPUT_BYTES;
use crate::apps_and_store::omniray_eval::OmniEvalResult;

const MIN_GCD_ARGS: usize = 2;
const MAX_GCD_ARGS: usize = 8;
const MIN_PRIME_INPUT: u64 = 2;
const MAX_PRIME_INPUT: u64 = 1_000_000_000_000;

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn lcm_u128_checked(a: u128, b: u128) -> Option<u128> {
    if a == 0 || b == 0 {
        return Some(0);
    }
    let g = gcd_u128(a, b);
    // Divide before multiplying to avoid spurious overflow when `a * b > u128::MAX >= lcm(a, b)`.
    (a / g).checked_mul(b)
}

/// Evaluate `gcd <a b [c...]>` for `2..=8` positive `u64` integers (`>= 1`).
pub(in crate::apps_and_store::omniray_dev) fn eval_gcd(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Fixed stack array avoids unbounded allocation on pathological whitespace-separated input.
    let mut nums = [0_u64; MAX_GCD_ARGS];
    let mut count = 0usize;
    for token in trimmed.split_whitespace() {
        if count >= MAX_GCD_ARGS {
            return None;
        }
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let val = token.parse::<u64>().ok()?;
        if val == 0 {
            return None;
        }
        nums[count] = val;
        count += 1;
    }
    if count < MIN_GCD_ARGS {
        return None;
    }

    let mut gcd_val = nums[0];
    let mut lcm_val = Some(u128::from(nums[0]));
    for &n in &nums[1..count] {
        gcd_val = gcd_u64(gcd_val, n);
        lcm_val = lcm_val.and_then(|acc| lcm_u128_checked(acc, u128::from(n)));
    }

    // Only label a pair as coprime so 3+ setwise-coprime inputs (e.g. 6, 10, 15) stay precise.
    let coprime_note = if count == 2 && gcd_val == 1 {
        " · coprime"
    } else {
        ""
    };
    let subtitle = match lcm_val {
        Some(lcm) => format!("GCD {gcd_val} · LCM {lcm} ({count} ints){coprime_note}"),
        None => format!("GCD {gcd_val} · LCM overflow ({count} ints){coprime_note}"),
    };

    Some(OmniEvalResult {
        primary_output: gcd_val.to_string(),
        subtitle,
        color: None,
    })
}

fn factorize_bounded(n: u64) -> Vec<(u64, u32)> {
    let mut rem = n;
    let mut factors: Vec<(u64, u32)> = Vec::new();

    for small in [2_u64, 3_u64] {
        if rem.is_multiple_of(small) {
            let mut exp = 0_u32;
            while rem.is_multiple_of(small) {
                rem /= small;
                exp += 1;
            }
            factors.push((small, exp));
        }
    }

    // `6k ± 1` wheel skips multiples of 2 and 3; for `n <= 10^12`, `d <= 10^6`, so `d * d` fits in `u64`.
    let mut d = 5_u64;
    while d.saturating_mul(d) <= rem {
        for cand in [d, d + 2] {
            if cand.saturating_mul(cand) > rem {
                break;
            }
            if rem.is_multiple_of(cand) {
                let mut exp = 0_u32;
                while rem.is_multiple_of(cand) {
                    rem /= cand;
                    exp += 1;
                }
                factors.push((cand, exp));
            }
        }
        d += 6;
    }

    if rem > 1 {
        factors.push((rem, 1));
    }
    factors
}

fn format_factorization(factors: &[(u64, u32)]) -> String {
    let mut parts = Vec::with_capacity(factors.len());
    for &(prime, exp) in factors {
        if exp == 1 {
            parts.push(prime.to_string());
        } else {
            parts.push(format!("{prime}^{exp}"));
        }
    }
    parts.join(" * ")
}

/// Evaluate `prime <n>` deterministically across `2..=1_000_000_000_000` (`10^12`).
pub(in crate::apps_and_store::omniray_dev) fn eval_prime(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }
    let trimmed = arg.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let n = trimmed.parse::<u64>().ok()?;
    if !(MIN_PRIME_INPUT..=MAX_PRIME_INPUT).contains(&n) {
        return None;
    }

    let factors = factorize_bounded(n);
    if factors.len() == 1 && factors[0].1 == 1 {
        return Some(OmniEvalResult {
            primary_output: "prime".to_string(),
            subtitle: format!("{n} is prime · 2 divisors"),
            color: None,
        });
    }

    let divisor_count: u64 = factors
        .iter()
        .fold(1_u64, |acc, &(_, exp)| acc.saturating_mul(u64::from(exp) + 1));
    let total_factors: u32 = factors.iter().map(|&(_, exp)| exp).sum();
    let distinct = factors.len();
    let distinct_label = if distinct == 1 {
        "prime factor"
    } else {
        "prime factors"
    };
    let class_tag = if total_factors == 2 && distinct == 1 {
        "composite (prime square)"
    } else if total_factors == 2 {
        "composite (semiprime)"
    } else {
        "composite"
    };

    Some(OmniEvalResult {
        primary_output: format_factorization(&factors),
        subtitle: format!(
            "{n} is {class_tag} · {divisor_count} divisors · {distinct} {distinct_label}"
        ),
        color: None,
    })
}

fn estimate_charset_class(
    has_lower: bool,
    has_upper: bool,
    has_digit: bool,
    has_symbol: bool,
    has_space: bool,
    has_ctrl: bool,
    has_non_ascii: bool,
) -> &'static str {
    if has_non_ascii {
        return "Unicode";
    }
    if has_ctrl {
        return "ASCII+ctrl";
    }
    match (has_lower, has_upper, has_digit, has_symbol, has_space) {
        (false, false, true, false, false) => "digits (10)",
        (true, false, false, false, false) => "lower (26)",
        (false, true, false, false, false) => "upper (26)",
        (true, true, false, false, false) => "alpha (52)",
        (true, false, true, false, false) => "alnum-lower (36)",
        (false, true, true, false, false) => "alnum-upper (36)",
        (true, true, true, false, false) => "alnum (62)",
        (_, _, _, true, false) => "ASCII (94)",
        (_, _, _, _, true) => "ASCII+space (95)",
        _ => "ASCII",
    }
}

/// Evaluate `entropy <text>` offline without echoing, logging, or persisting the input text.
pub(in crate::apps_and_store::omniray_dev) fn eval_entropy(arg: &str) -> Option<OmniEvalResult> {
    if arg.is_empty() || arg.trim().is_empty() || arg.len() > MAX_DEV_INPUT_BYTES {
        return None;
    }

    let mut freq: HashMap<char, usize> = HashMap::new();
    let mut char_count = 0usize;
    let (
        mut has_lower,
        mut has_upper,
        mut has_digit,
        mut has_symbol,
        mut has_space,
        mut has_ctrl,
        mut has_non_ascii,
    ) = (false, false, false, false, false, false, false);

    for ch in arg.chars() {
        *freq.entry(ch).or_insert(0) += 1;
        char_count += 1;
        if !ch.is_ascii() {
            has_non_ascii = true;
        } else if ch.is_ascii_lowercase() {
            has_lower = true;
        } else if ch.is_ascii_uppercase() {
            has_upper = true;
        } else if ch.is_ascii_digit() {
            has_digit = true;
        } else if ch.is_ascii_whitespace() {
            has_space = true;
        } else if ch.is_ascii_control() {
            has_ctrl = true;
        } else {
            has_symbol = true;
        }
    }

    if char_count == 0 {
        return None;
    }

    // Input length is bounded by `MAX_DEV_INPUT_BYTES = 4096`, so `u32 -> f64` conversion is exact.
    let total_f = f64::from(u32::try_from(char_count).ok()?);
    let mut raw_h = 0.0_f64;
    for &count in freq.values() {
        let p = f64::from(u32::try_from(count).ok()?) / total_f;
        if p > 0.0 {
            raw_h -= p * p.log2();
        }
    }
    if !raw_h.is_finite() {
        return None;
    }

    // Guard against IEEE-754 negative zero (`-0.0`) on single-unique-char inputs like `"aaaa"`.
    let h = if raw_h > 0.0 { raw_h } else { 0.0 };
    let total_bits = h * total_f;
    if !total_bits.is_finite() {
        return None;
    }

    let unique = freq.len();
    let char_label = if char_count == 1 { "char" } else { "chars" };
    let charset = estimate_charset_class(
        has_lower,
        has_upper,
        has_digit,
        has_symbol,
        has_space,
        has_ctrl,
        has_non_ascii,
    );

    Some(OmniEvalResult {
        primary_output: format!("{total_bits:.1} bits"),
        subtitle: format!("{h:.2} bits/char · {unique} unique / {char_count} {char_label} · {charset}"),
        color: None,
    })
}
