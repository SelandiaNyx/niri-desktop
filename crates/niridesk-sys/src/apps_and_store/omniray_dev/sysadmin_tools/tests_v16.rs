//! Unit tests for Omni-Ray Offline Toolkit v16 (`color_net_tools.rs`):
//! Exact WCAG 2.1 contrast ratio & grading (`contrast`), equal IPv4 CIDR subnet splitter
//! (`subnet`) with RFC 3021 `/31` & `/32` host counts, offline RFC 3492 Punycode IDN encode/decode
//! (`puny`) with overflow & domain-length guards, canonical 17-char Bidi & control rejection,
//! bare-word anti-hijack invariants, and oversized input rejection.

use super::color_net_tools::{eval_contrast, eval_puny, eval_subnet};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}',
];

#[test]
fn contrast_computes_exact_wcag21_ratios_and_grades() {
    let bw = try_eval_dev_tool("contrast #000 #fff").expect("black vs white");
    assert_eq!(bw.primary_output, "21.00:1");
    assert_eq!(bw.subtitle, "WCAG AAA (>=7.0) · #000000 vs #FFFFFF");
    assert!(bw.color.is_none());

    let wb = try_eval_dev_tool("CONTRAST ffffff 000000").expect("white vs black no hash");
    assert_eq!(wb.primary_output, "21.00:1");
    assert_eq!(wb.subtitle, "WCAG AAA (>=7.0) · #FFFFFF vs #000000");

    let same = eval_contrast("#39c5bb #39C5BB").expect("identical colors");
    assert_eq!(same.primary_output, "1.00:1");
    assert_eq!(same.subtitle, "WCAG Fail (<3.0) · #39C5BB vs #39C5BB");

    // Threshold boundary checks against `#FFFFFF` (W3C WCAG 2.1 canonical pairs).
    let aaa = eval_contrast("#595959 #ffffff").expect("AAA threshold");
    assert_eq!(aaa.primary_output, "7.00:1");
    assert!(aaa.subtitle.contains("AAA (>=7.0)"));

    let aa = eval_contrast("#767676 #fff").expect("AA threshold");
    assert_eq!(aa.primary_output, "4.54:1");
    assert!(aa.subtitle.contains("AA (>=4.5)"));

    let aa_large = eval_contrast("#777777 #fff").expect("AA-Large threshold");
    assert_eq!(aa_large.primary_output, "4.48:1");
    assert!(aa_large.subtitle.contains("AA-Large (>=3.0)"));

    let fail = eval_contrast("#969696 #fff").expect("Fail below 3.0");
    assert!(fail.subtitle.contains("Fail (<3.0)"));

    // Mixed 3- and 6-digit hex with and without `#`, symmetry invariant.
    let mixed_a = eval_contrast("#0f0 112233").expect("mixed a");
    let mixed_b = eval_contrast("#112233 00ff00").expect("mixed b");
    assert_eq!(mixed_a.primary_output, mixed_b.primary_output);
}

#[test]
fn contrast_rejects_invalid_extra_and_bidi_inputs() {
    for bad in [
        "",
        "   ",
        "#fff",
        "#fff #000 #123",
        "##fff #000",
        "#ff #000",
        "#ffff #000",
        "#fffff #000",
        "#ffffffff #000",
        "red blue",
        "#ggg #000",
        "#000_000 #fff",
        "ééé #fff",
    ] {
        assert!(
            eval_contrast(bad).is_none(),
            "expected None for contrast({bad:?})"
        );
    }

    for &ch in BIDI_AND_CONTROLS {
        let dirty = format!("#00{ch}0 #fff");
        assert!(
            eval_contrast(&dirty).is_none(),
            "contrast must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn subnet_splits_ipv4_by_prefix_and_power_of_two_count() {
    let by_prefix = try_eval_dev_tool("subnet 10.0.0.0/24 /26").expect("split /24 -> /26");
    assert_eq!(by_prefix.primary_output, "4 x /26");
    assert_eq!(
        by_prefix.subtitle,
        "62 usable/subnet · 64 addr · 10.0.0.0/26, 10.0.0.64/26, 10.0.0.128/26, 10.0.0.192/26"
    );
    assert!(by_prefix.color.is_none());

    let by_count = try_eval_dev_tool("SUBNET 192.168.1.0/24 8").expect("split /24 into 8");
    assert_eq!(by_count.primary_output, "8 x /27");
    assert_eq!(
        by_count.subtitle,
        "30 usable/subnet · 32 addr · 192.168.1.0/27, 192.168.1.32/27, 192.168.1.64/27, 192.168.1.96/27, ..."
    );

    // RFC 3021 `/31` point-to-point (2 usable) and `/32` host route (1 usable).
    let p2p = eval_subnet("10.0.0.0/30 /31").expect("RFC 3021 /31");
    assert_eq!(p2p.primary_output, "2 x /31");
    assert_eq!(
        p2p.subtitle,
        "2 usable/subnet · 2 addr · 10.0.0.0/31, 10.0.0.2/31"
    );

    let host = eval_subnet("10.0.0.0/30 4").expect("RFC 3021 /32");
    assert_eq!(host.primary_output, "4 x /32");
    assert_eq!(
        host.subtitle,
        "1 usable/subnet · 1 addr · 10.0.0.0/32, 10.0.0.1/32, 10.0.0.2/32, 10.0.0.3/32"
    );

    // Unmasked base address is masked cleanly to its network boundary.
    let masked = eval_subnet("192.168.1.42/24 4").expect("masked base");
    assert_eq!(masked.primary_output, "4 x /26");
    assert!(masked.subtitle.contains("192.168.1.0/26"));
    assert!(masked.subtitle.contains("base 192.168.1.0/24"));

    // Maximum allowed power-of-2 count (65536 = 2^16).
    let max_count = eval_subnet("10.0.0.0/16 65536").expect("max 65536 subnets");
    assert_eq!(max_count.primary_output, "65536 x /32");
    assert!(max_count.subtitle.contains("1 usable/subnet · 1 addr · 10.0.0.0/32"));

    // Splitting `/0` by `/32` exercises `u64` count without overflow.
    let full_v4 = eval_subnet("0.0.0.0/0 /32").expect("/0 -> /32");
    assert_eq!(full_v4.primary_output, "4294967296 x /32");
}

#[test]
fn subnet_rejects_invalid_non_pow2_overflow_and_bidi_inputs() {
    for bad in [
        "",
        "   ",
        "10.0.0.0/24",
        "10.0.0.0/24 /26 extra",
        "10.0.0.0/24 /24",
        "10.0.0.0/24 /23",
        "10.0.0.0/24 /33",
        "10.0.0.0/32 /32",
        "10.0.0.0/32 2",
        "10.0.0.0/24 0",
        "10.0.0.0/24 1",
        "10.0.0.0/24 3",
        "10.0.0.0/24 6",
        "10.0.0.0/24 512",
        "10.0.0.0/17 65536",
        "10.0.0.0/16 131072",
        "10.0.0.0/24 -4",
        "10.0.0.0/24 +4",
        "10.0.0.0/+24 /26",
        "10.0.0.999/24 /26",
        "2001:db8::/32 /48",
        "not-a-cidr /26",
    ] {
        assert!(
            eval_subnet(bad).is_none(),
            "expected None for subnet({bad:?})"
        );
    }

    for &ch in BIDI_AND_CONTROLS {
        let dirty = format!("10.0.0.0/24 {ch}/26");
        assert!(
            eval_subnet(&dirty).is_none(),
            "subnet must reject control/bidi U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn puny_encodes_decodes_rfc3492_vectors_and_domains() {
    // Classic RFC 3492 / IDN vectors.
    let cases = [
        ("bücher", "xn--bcher-kva"),
        ("münchen", "xn--mnchen-3ya"),
        ("中国", "xn--fiqs8s"),
        ("bücher.example", "xn--bcher-kva.example"),
        ("münchen.de", "xn--mnchen-3ya.de"),
        ("my-bücher.example.org", "xn--my-bcher-95a.example.org"),
    ];

    for (unicode, ace) in cases {
        let enc = try_eval_dev_tool(&format!("puny {unicode}")).expect("puny encode");
        assert_eq!(enc.primary_output, ace, "encode({unicode})");
        assert!(enc.subtitle.contains("encoded"), "subtitle: {}", enc.subtitle);
        assert!(enc.color.is_none());

        let dec = try_eval_dev_tool(&format!("PUNY {ace}")).expect("puny decode");
        assert_eq!(dec.primary_output, unicode, "decode({ace})");
        assert!(dec.subtitle.contains("decoded"), "subtitle: {}", dec.subtitle);
    }

    // Case-insensitive uppercase input handling on both encode and decode.
    let upper_enc = eval_puny("München.DE").expect("mixed-case encode");
    assert_eq!(upper_enc.primary_output, "xn--mnchen-3ya.de");
    let upper_dec = eval_puny("XN--MNCHEN-3YA.DE").expect("uppercase decode");
    assert_eq!(upper_dec.primary_output, "münchen.de");

    // Mixed domain combining both encoded and decoded labels.
    let mixed = eval_puny("xn--bcher-kva.中国.de").expect("mixed domain");
    assert_eq!(mixed.primary_output, "bücher.xn--fiqs8s.de");
    assert!(mixed.subtitle.contains("mixed (1 decoded, 1 encoded)"));

    // Pure ASCII domain passes through normalized without unnecessary ACE wrapping.
    let ascii = eval_puny("Example.COM").expect("ascii domain");
    assert_eq!(ascii.primary_output, "example.com");
    assert!(ascii.subtitle.contains("already ASCII"));

    // Maximum 63-byte ASCII label and 253-byte domain accepted.
    let max_label = "a".repeat(63);
    assert!(eval_puny(&max_label).is_some());
    let max_domain = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    assert_eq!(max_domain.len(), 253);
    assert!(eval_puny(&max_domain).is_some());
}

#[test]
fn puny_rejects_overflow_controls_bidi_and_length_violations() {
    let label_64 = "a".repeat(64);
    let domain_254 = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(62)
    );
    assert_eq!(domain_254.len(), 254);

    // Distinct non-ASCII characters whose ACE representation exceeds 63 bytes (unlike repeated '中').
    let overlong_unicode = "一二三四五六七八九十甲乙丙丁戊己庚辛壬癸子丑寅卯辰巳午未申酉戌亥";

    for bad in [
        "",
        "   ",
        ".",
        "..",
        ".example.com",
        "example.com.",
        "a..b",
        "a b",
        "xn--",
        "xn--abc-",
        "xn--bücher",
        "xn--999999999999999999999",
        "xn--a",
        "xn--!",
        "foo/bar",
        "foo$bar.中国",
        &label_64,
        &domain_254,
        overlong_unicode,
    ] {
        assert!(eval_puny(bad).is_none(), "expected None for puny({bad:?})");
    }

    for &ch in BIDI_AND_CONTROLS {
        let dirty = format!("münchen{ch}.de");
        assert!(
            eval_puny(&dirty).is_none(),
            "puny must reject control/bidi U+{:04X}",
            ch as u32
        );
    }

    // Encoded payload that decodes to a Bidi control (U+202E RLO = 8238; 8238 - 128 = 8110).
    // Verify via encoder-equivalent delta for U+202E so decoded Bidi is always rejected.
    // 8110 = 1 + 35*231 + 24 -> 'z' (25), 231 = 1 + 35*6 + 20 -> 'v' (21), 6 -> 'g' (6)
    assert!(eval_puny("xn--zvg").is_none());
}

#[test]
fn v16_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "contrast",
        "subnet",
        "puny",
        "CONTRAST",
        "SUBNET",
        "PUNY",
        "contrast   ",
        "subnet   ",
        "puny   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_contrast(&format!("{over_limit} #fff")).is_none());
    assert!(eval_subnet(&format!("10.0.0.0/24 {over_limit}")).is_none());
    assert!(eval_puny(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("contrast {over_limit} #fff")).is_none());
    assert!(try_eval_dev_tool(&format!("subnet 10.0.0.0/24 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("puny {over_limit}")).is_none());
}
