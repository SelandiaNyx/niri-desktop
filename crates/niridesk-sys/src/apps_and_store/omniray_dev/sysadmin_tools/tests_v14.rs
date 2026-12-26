//! Unit tests for Omni-Ray Offline Toolkit v14 (`math_bit_tools.rs`):
//! Euclidean GCD and checked `u128` LCM (`2..=8` positive `u64` args, overflow handling, validation),
//! deterministic `2 / 3 / 6k ± 1` primality test and canonical prime factorization (`2..=10^12`),
//! offline non-echoing Shannon entropy analyzer (`H * char_count`, charset estimates, Unicode &
//! Bidi/control hygiene), bare-word anti-hijack invariants, and oversized input rejection.

use super::math_bit_tools::{eval_entropy, eval_gcd, eval_prime};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

#[test]
fn gcd_computes_euclidean_gcd_lcm_and_coprime_pairs() {
    let pair = try_eval_dev_tool("gcd 12 18").expect("gcd 12 18");
    assert_eq!(pair.primary_output, "6");
    assert_eq!(pair.subtitle, "GCD 6 · LCM 36 (2 ints)");
    assert!(pair.color.is_none());

    let coprime = try_eval_dev_tool("GCD 8 15").expect("gcd 8 15");
    assert_eq!(coprime.primary_output, "1");
    assert_eq!(coprime.subtitle, "GCD 1 · LCM 120 (2 ints) · coprime");
    assert!(coprime.color.is_none());

    // Setwise coprime triple must NOT be labeled pairwise coprime.
    let triple = eval_gcd("6 10 15").expect("gcd 6 10 15");
    assert_eq!(triple.primary_output, "1");
    assert_eq!(triple.subtitle, "GCD 1 · LCM 30 (3 ints)");

    let eight = eval_gcd("12 18 24 30 36 42 48 60").expect("8 args gcd");
    assert_eq!(eight.primary_output, "6");
    assert_eq!(eight.subtitle, "GCD 6 · LCM 5040 (8 ints)");

    let padded = eval_gcd("   0042\t\t0056   ").expect("leading zeros and whitespace");
    assert_eq!(padded.primary_output, "14");
    assert_eq!(padded.subtitle, "GCD 14 · LCM 168 (2 ints)");

    let same_max = eval_gcd(&format!("{} {}", u64::MAX, u64::MAX)).expect("u64::MAX pair");
    assert_eq!(same_max.primary_output, u64::MAX.to_string());
    assert_eq!(
        same_max.subtitle,
        format!("GCD {} · LCM {} (2 ints)", u64::MAX, u64::MAX)
    );
}

#[test]
fn gcd_handles_u128_lcm_overflow_and_rejects_invalid_inputs() {
    // 18446744073709551615 = 3 * 5 * 17 * 257 * 641 * 65537 * 6700417
    // 18446744073709551557 is prime; 18446744073709551533 is coprime to the first two.
    // Their product exceeds u128::MAX (~3.4e38) while gcd == 1.
    let overflow = eval_gcd("18446744073709551557 18446744073709551533 18446744073709551521")
        .expect("gcd with lcm overflow");
    assert!(overflow.subtitle.contains("LCM overflow"));
    assert!(overflow.subtitle.starts_with(&format!("GCD {} · ", overflow.primary_output)));
    assert!(overflow.color.is_none());

    let invalid_inputs = [
        "",
        "   \t\n",
        "42",
        "0 5",
        "5 0",
        "0 0",
        "1 2 3 4 5 6 7 8 9",
        "-4 8",
        "+4 8",
        "4, 8",
        "4_000 8_000",
        "4 abc",
        "18446744073709551616 2",
    ];
    for bad in invalid_inputs {
        assert!(eval_gcd(bad).is_none(), "expected None for gcd({bad:?})");
    }
}

#[test]
fn prime_identifies_primes_factorizes_composites_and_handles_bounds() {
    let primes = ["2", "3", "5", "7", "17", "97", "104729", "999999999989"];
    for p in primes {
        let res = try_eval_dev_tool(&format!("prime {p}")).expect("prime check");
        assert_eq!(res.primary_output, "prime", "expected prime for {p}");
        assert_eq!(res.subtitle, format!("{p} is prime · 2 divisors"));
        assert!(res.color.is_none());
    }

    let four = try_eval_dev_tool("PRIME 4").expect("prime 4");
    assert_eq!(four.primary_output, "2^2");
    assert_eq!(four.subtitle, "4 is composite (prime square) · 3 divisors · 1 prime factor");
    assert!(four.color.is_none());

    let fifteen = eval_prime("15").expect("prime 15");
    assert_eq!(fifteen.primary_output, "3 * 5");
    assert_eq!(fifteen.subtitle, "15 is composite (semiprime) · 4 divisors · 2 prime factors");

    let sixty = eval_prime("60").expect("prime 60");
    assert_eq!(sixty.primary_output, "2^2 * 3 * 5");
    assert_eq!(sixty.subtitle, "60 is composite · 12 divisors · 3 prime factors");

    let forty_nine = eval_prime("49").expect("prime 49");
    assert_eq!(forty_nine.primary_output, "7^2");
    assert_eq!(forty_nine.subtitle, "49 is composite (prime square) · 3 divisors · 1 prime factor");

    let max_val = eval_prime("1000000000000").expect("10^12 factorization");
    assert_eq!(max_val.primary_output, "2^12 * 5^12");
    assert_eq!(
        max_val.subtitle,
        "1000000000000 is composite · 169 divisors · 2 prime factors"
    );

    let invalid_inputs = [
        "",
        "   ",
        "0",
        "1",
        "1000000000001",
        "18446744073709551616",
        "-7",
        "+7",
        "7 11",
        "1_000",
        "1e5",
        "prime",
    ];
    for bad in invalid_inputs {
        assert!(eval_prime(bad).is_none(), "expected None for prime({bad:?})");
    }
}

#[test]
fn entropy_computes_shannon_bits_charset_classes_and_never_echoes_input() {
    let mono = try_eval_dev_tool("entropy aaaa").expect("mono entropy");
    assert_eq!(mono.primary_output, "0.0 bits");
    assert_eq!(mono.subtitle, "0.00 bits/char · 1 unique / 4 chars · lower (26)");
    assert!(mono.color.is_none());

    let single = eval_entropy("a").expect("single char entropy");
    assert_eq!(single.primary_output, "0.0 bits");
    assert_eq!(single.subtitle, "0.00 bits/char · 1 unique / 1 char · lower (26)");

    let two_bits = try_eval_dev_tool("ENTROPY abcd").expect("abcd entropy");
    assert_eq!(two_bits.primary_output, "8.0 bits");
    assert_eq!(two_bits.subtitle, "2.00 bits/char · 4 unique / 4 chars · lower (26)");

    let half = eval_entropy("aabb").expect("aabb entropy");
    assert_eq!(half.primary_output, "4.0 bits");
    assert_eq!(half.subtitle, "1.00 bits/char · 2 unique / 4 chars · lower (26)");

    let digits = eval_entropy("0123456789").expect("digits entropy");
    assert_eq!(digits.primary_output, "33.2 bits");
    assert_eq!(digits.subtitle, "3.32 bits/char · 10 unique / 10 chars · digits (10)");

    let upper = eval_entropy("ABCD").expect("upper entropy");
    assert_eq!(upper.subtitle, "2.00 bits/char · 4 unique / 4 chars · upper (26)");

    let alpha = eval_entropy("AbCd").expect("alpha entropy");
    assert_eq!(alpha.subtitle, "2.00 bits/char · 4 unique / 4 chars · alpha (52)");

    let alnum_low = eval_entropy("ab12").expect("alnum-lower entropy");
    assert_eq!(alnum_low.subtitle, "2.00 bits/char · 4 unique / 4 chars · alnum-lower (36)");

    let alnum_up = eval_entropy("AB12").expect("alnum-upper entropy");
    assert_eq!(alnum_up.subtitle, "2.00 bits/char · 4 unique / 4 chars · alnum-upper (36)");

    let alnum = eval_entropy("Ab12").expect("alnum entropy");
    assert_eq!(alnum.subtitle, "2.00 bits/char · 4 unique / 4 chars · alnum (62)");

    let ascii_sym = eval_entropy("Ab1!").expect("ascii sym entropy");
    assert_eq!(ascii_sym.subtitle, "2.00 bits/char · 4 unique / 4 chars · ASCII (94)");

    let ascii_ws = eval_entropy("a b").expect("ascii space entropy");
    assert_eq!(ascii_ws.subtitle, "1.58 bits/char · 3 unique / 3 chars · ASCII+space (95)");

    let unicode = eval_entropy("你你我我").expect("unicode entropy");
    assert_eq!(unicode.primary_output, "4.0 bits");
    assert_eq!(unicode.subtitle, "1.00 bits/char · 2 unique / 4 chars · Unicode");

    let secret = "SuperSecret!9876\u{061C}\u{200B}\u{202E}\u{2066}\u{FEFF}\u{0007}\u{001B}";
    let res = eval_entropy(secret).expect("secret entropy");
    assert!(!res.primary_output.contains("SuperSecret"));
    assert!(!res.subtitle.contains("SuperSecret"));
    for text in [&res.primary_output, &res.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(is_bidi_or_invisible));
    }
    assert!(res.subtitle.ends_with("Unicode"));
}

#[test]
fn entropy_classifies_ascii_control_without_echoing() {
    let ctrl = eval_entropy("ab\x07").expect("ascii control entropy");
    assert_eq!(ctrl.subtitle, "1.58 bits/char · 3 unique / 3 chars · ASCII+ctrl");
    assert!(!ctrl.primary_output.chars().any(char::is_control));
    assert!(!ctrl.subtitle.chars().any(char::is_control));
}

#[test]
fn v14_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "gcd",
        "prime",
        "entropy",
        "GCD",
        "PRIME",
        "ENTROPY",
        "gcd   ",
        "prime   ",
        "entropy   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }

    assert!(eval_entropy("").is_none());
    assert!(eval_entropy("   \t\n").is_none());

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_gcd(&format!("{over_limit} 2")).is_none());
    assert!(eval_prime(&over_limit).is_none());
    assert!(eval_entropy(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("gcd {over_limit} 2")).is_none());
    assert!(try_eval_dev_tool(&format!("prime {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("entropy {over_limit}")).is_none());
}
