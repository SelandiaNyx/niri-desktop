//! Unit tests for Omni-Ray math expressions, CSS/OKLCH color swatches, unit/base conversions,
//! untrusted UTF-8/recursion-depth safety bounds, and pseudo-random fuzz resilience.
//!
//! - **What this file owns**: Tests exercising `eval_omni_expression` and `parse_hex_color`.
//! - **Explicitly does NOT own**: Desktop app parsing (`scanner_and_state.rs`) or launching
//!   (`launch_and_gpu.rs`).

use super::super::omniray_colors::parse_hex_color;
use super::super::omniray_eval::eval_omni_expression;

#[test]
fn omni_calculator_evaluates_math_hex_colors_and_unit_conversions() {
    let math = eval_omni_expression("1920 * 1.25").expect("eval 1920*1.25");
    assert_eq!(math.primary_output, "2400");

    let scale_4k = eval_omni_expression("3840 / 1.25").expect("eval 3840/1.25");
    assert_eq!(scale_4k.primary_output, "3072");

    let hex_color = eval_omni_expression("0x39C5BB").expect("eval 0x39C5BB");
    assert_eq!(hex_color.primary_output, "3786171");
    assert_eq!(
        hex_color.color.as_ref().map(|c| c.hex.as_str()),
        Some("#39C5BB")
    );

    let css_color = eval_omni_expression("#39c5bb").expect("eval #39c5bb");
    assert_eq!(css_color.primary_output, "#39C5BB");
    assert!(css_color.subtitle.contains("RGB(57, 197, 187)"));
    assert!(css_color.subtitle.contains("OKLCH("));

    let temp = eval_omni_expression("72F in C").expect("eval 72F in C");
    assert_eq!(temp.primary_output, "22.22 °C");

    let gib = eval_omni_expression("12809404416 B in GiB").expect("eval VRAM GiB");
    assert!(gib.primary_output.starts_with("11.929"), "got {}", gib.primary_output);
}

#[test]
fn untrusted_hex_colors_and_deep_math_do_not_panic_or_overflow() {
    // Multi-byte UTF-8 payloads of byte length 3/6/8 must return None, never panic on slice.
    assert!(parse_hex_color("12🦀").is_none());
    assert!(parse_hex_color("1é2345").is_none());
    assert!(parse_hex_color("🦀").is_none());
    assert!(eval_omni_expression("#12🦀").is_none());
    assert!(eval_omni_expression("#1é2345").is_none());

    // Deeply nested parentheses / unary / exponentiation must abort cleanly at MAX_MATH_DEPTH.
    let deep_parens = format!("{}1{}", "(".repeat(200), ")".repeat(200));
    assert!(eval_omni_expression(&deep_parens).is_none());

    let deep_unary = format!("{}1", "-".repeat(200));
    assert!(eval_omni_expression(&deep_unary).is_none());
}

#[test]
fn omni_eval_supports_math_funcs_css_colors_and_desktop_units() {
    // Constants & math functions (including depth limit & domain errors returning None)
    let pi_res = eval_omni_expression("pi").unwrap();
    assert!(pi_res.primary_output.starts_with("3.14159"));
    assert!(eval_omni_expression("e").unwrap().primary_output.starts_with("2.71828"));
    assert_eq!(eval_omni_expression("sqrt(144)").unwrap().primary_output, "12");
    assert_eq!(eval_omni_expression("abs(-42.5)").unwrap().primary_output, "42.5");
    assert_eq!(eval_omni_expression("round(3.6)").unwrap().primary_output, "4");
    assert_eq!(eval_omni_expression("floor(3.9)").unwrap().primary_output, "3");
    assert_eq!(eval_omni_expression("ceil(3.1)").unwrap().primary_output, "4");
    assert_eq!(eval_omni_expression("sin(0)").unwrap().primary_output, "0");
    assert_eq!(eval_omni_expression("cos(0)").unwrap().primary_output, "1");
    assert_eq!(eval_omni_expression("log2(1024)").unwrap().primary_output, "10");
    assert_eq!(eval_omni_expression("log10(1000)").unwrap().primary_output, "3");
    assert!(eval_omni_expression("sqrt(-1)").is_none());
    assert!(eval_omni_expression("log2(0)").is_none());

    // Colors: #rgb, #rrggbb, rgb(...), hsl(...)
    let short_hex = eval_omni_expression("#0af").unwrap();
    assert_eq!(short_hex.primary_output, "#00AAFF");
    assert!(short_hex.color.is_some());

    let full_hex = eval_omni_expression("#39C5BB").unwrap();
    let sw = full_hex.color.unwrap();
    assert_eq!((sw.r, sw.g, sw.b), (57, 197, 187));
    assert!(sw.hsl_summary.starts_with("HSL("));
    assert!(sw.oklch_summary.starts_with("OKLCH("));

    let rgb_res = eval_omni_expression("rgb(57, 197, 187)").unwrap();
    assert_eq!(rgb_res.primary_output, "#39C5BB");
    assert_eq!(rgb_res.color.as_ref().unwrap().hex, "#39C5BB");

    let hsl_cyan = eval_omni_expression("hsl(180, 100%, 50%)").unwrap();
    assert_eq!(hsl_cyan.primary_output, "#00FFFF");
    let hsl_swatch = hsl_cyan.color.unwrap();
    assert_eq!((hsl_swatch.r, hsl_swatch.g, hsl_swatch.b), (0, 255, 255));
    assert!(hsl_swatch.hsl_summary.contains("180°"));
    assert!(hsl_swatch.oklch_summary.starts_with("OKLCH("));
    assert!(eval_omni_expression("rgb(999, 0, 0)").is_none());
    assert!(eval_omni_expression("hsl(120, 150%, 50%)").is_none());

    // Developer & desktop unit conversions
    assert_eq!(eval_omni_expression("160hz in ms").unwrap().primary_output, "6.25 ms");
    assert_eq!(eval_omni_expression("6.25ms to hz").unwrap().primary_output, "160 Hz");
    assert_eq!(eval_omni_expression("24px in rem").unwrap().primary_output, "1.5 rem");
    assert_eq!(eval_omni_expression("2rem to px").unwrap().primary_output, "32 px");
    assert_eq!(eval_omni_expression("2 GiB in MiB").unwrap().primary_output, "2048 MiB");
    assert_eq!(eval_omni_expression("1024 KiB in MiB").unwrap().primary_output, "1 MiB");
    assert_eq!(eval_omni_expression("1 TiB in GiB").unwrap().primary_output, "1024 GiB");
    assert_eq!(eval_omni_expression("100°C in °F").unwrap().primary_output, "212 °F");
    assert_eq!(eval_omni_expression("10 km in mi").unwrap().primary_output, "6.2137 mi");
    assert_eq!(eval_omni_expression("100 kg in lb").unwrap().primary_output, "220.4623 lb");
    assert_eq!(eval_omni_expression("10 inch in cm").unwrap().primary_output, "25.4 cm");
}

#[test]
fn fuzz_eval_omni_expression_never_panics_over_1200_inputs() {
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
    let edge_cases = [
        "",
        "=",
        "#",
        "#zzzzzz",
        "rgb(",
        "rgb(,,)",
        "hsl(NaN, NaN%, NaN%)",
        "160hz in",
        "0hz in ms",
        "0ms in hz",
        "1 / 0",
        "2 ** 100000",
        &format!("{}1{}", "(".repeat(128), ")".repeat(128)),
        "pi * sqrt(-1)",
        "é()",
        "1<<999999999",
        "9999999999999999999999999999 in hex",
    ];
    for s in edge_cases {
        let _ = eval_omni_expression(s);
    }

    let tokens = [
        "0", "1", "9", ".", "_", "+", "-", "*", "/", "^", "(", ")", ",", "#", "x", "rgb(",
        "hsl(", "sqrt(", "log2(", "pi", "hz", "ms", "px", "rem", "GiB", " in ", " to ", "°C",
        "°F", "\u{3C0}", "\u{1F431}", "\0", "NaN", "Inf", "%", " ",
    ];
    for _ in 0..1200 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let len = ((seed >> 24) as usize % 20) + 1;
        let mut q = String::new();
        for _ in 0..len {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            q.push_str(tokens[(seed >> 40) as usize % tokens.len()]);
        }
        let _ = eval_omni_expression(&q);
    }
}
