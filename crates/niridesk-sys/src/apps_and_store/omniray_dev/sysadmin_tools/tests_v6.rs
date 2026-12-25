//! Unit tests for Omni-Ray Offline Toolkit v6 (`dev_calc.rs`):
//! PPI / Wayland scaling, contiguous IPv4 netmask <-> CIDR, frequency <-> period conversion,
//! radix / two's-complement base conversion, boundary rejections, and bare-word anti-hijack.

use super::dev_calc::{eval_base, eval_freq, eval_netmask, eval_period, eval_ppi};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

#[test]
fn ppi_computes_density_pitch_physical_size_and_wayland_scale() {
    let uhd27 = try_eval_dev_tool("ppi 3840x2160 27\"").expect("4k 27");
    assert_eq!(uhd27.primary_output, "163.2 PPI · 1.25× scale (3072×1728)");
    assert!(uhd27.subtitle.contains("Pitch 0.156 mm"));
    assert!(uhd27.subtitle.contains("597.7×336.2 mm"));
    assert!(uhd27.subtitle.contains("59.8×33.6 cm"));
    assert!(uhd27.subtitle.contains("logical DPI"));

    let qhd27 = try_eval_dev_tool("dpi 2560x1440 27").expect("qhd 27");
    assert_eq!(qhd27.primary_output, "108.8 PPI · 1× scale (2560×1440)");
    assert!(qhd27.subtitle.contains("Pitch 0.233 mm"));

    let laptop14 = try_eval_dev_tool("ppi 2880x1800 14").expect("2.8k 14");
    assert_eq!(laptop14.primary_output, "242.6 PPI · 2× scale (1440×900)");
    assert!(laptop14.subtitle.contains("Pitch 0.105 mm"));
    assert!(laptop14.subtitle.contains("301.5×188.5 mm"));

    // Alternate Unicode multiplication sign, inch suffixes, and space before unit.
    let alt = eval_ppi("3840×2160 15.6 in").expect("4k 15.6 in");
    assert!(alt.primary_output.starts_with("282.4 PPI · 2.5× scale (1536×864)"));
    assert!(eval_ppi("3840X2160 32inch").is_some());
    assert!(eval_ppi("3840x2160 27″").is_some());

    // Exact 1×/2×/3× scale targets, exact tie-break (224 PPI ties 1.75× and 2× -> prefers 1.75×).
    assert_eq!(eval_ppi("960x720 10").expect("120 ppi").primary_output, "120.0 PPI · 1× scale (960×720)");
    assert_eq!(eval_ppi("1920x1440 10").expect("240 ppi").primary_output, "240.0 PPI · 2× scale (960×720)");
    assert_eq!(eval_ppi("2880x2160 10").expect("360 ppi").primary_output, "360.0 PPI · 3× scale (960×720)");
    assert_eq!(eval_ppi("2240x1680 12.5").expect("224 ppi tie").primary_output, "224.0 PPI · 1.75× scale (1280×960)");

    // Extreme aspect ratios & boundary dimensions (never produce a 0-px logical viewport).
    assert_eq!(eval_ppi("1x32768 1").expect("1x32768 1").primary_output, "32768.0 PPI · 3× scale (1×10923)");
    assert_eq!(eval_ppi("1x32768 200").expect("1x32768 200").primary_output, "163.8 PPI · 1.5× scale (1×21845)");
    assert_eq!(eval_ppi("32768x32768 1").expect("max dims").primary_output, "46341.0 PPI · 3× scale (10923×10923)");
    assert_eq!(eval_ppi("1x1 1").expect("min dims").primary_output, "1.4 PPI · 1× scale (1×1)");
    assert!(eval_ppi("1x1 200").is_some());
}

#[test]
fn ppi_rejects_out_of_range_and_malformed_inputs() {
    for bad in [
        "",
        "3840x2160",
        "0x2160 27",
        "3840x0 27",
        "32769x2160 27",
        "3840x32769 27",
        "3840x2160 0",
        "3840x2160 0.9",
        "3840x2160 200.1",
        "3840x2160 -27",
        "3840x2160 +27",
        "3840x2160 1e1",
        "3840x2160 27.5.0",
        "3840x2160 NaN",
        "3840x2160 inf",
        "3840x2160 27cm",
        "3840x2160 27\"in",
        "3840x2160 27in\"",
        "3840x2160 27 in extra",
    ] {
        assert!(eval_ppi(bad).is_none(), "expected None for ppi {bad:?}");
    }
}

#[test]
fn netmask_converts_dotted_cidr_hex_and_edges() {
    let m24 = try_eval_dev_tool("mask 255.255.255.0").expect("mask 24");
    assert_eq!(m24.primary_output, "255.255.255.0 (/24)");
    assert_eq!(
        m24.subtitle,
        "Wildcard 0.0.0.255 · 0xFFFFFF00 · Total 256 · Usable 254"
    );

    let slash24 = try_eval_dev_tool("netmask /24").expect("/24");
    assert_eq!(slash24, m24);

    let bare24 = eval_netmask("24").expect("24");
    assert_eq!(bare24, m24);

    let hex24 = eval_netmask("0xffffff00").expect("hex 24");
    assert_eq!(hex24, m24);

    let m0 = eval_netmask("/0").expect("/0");
    assert_eq!(m0.primary_output, "0.0.0.0 (/0)");
    assert!(m0.subtitle.contains("Wildcard 255.255.255.255"));
    assert!(m0.subtitle.contains("0x00000000"));
    assert!(m0.subtitle.contains("Total 4294967296 · Usable 4294967294"));
    assert_eq!(eval_netmask("0").expect("0"), m0);
    assert_eq!(eval_netmask("0x00000000").expect("hex 0"), m0);

    let m31 = eval_netmask("255.255.255.254").expect("/31");
    assert_eq!(m31.primary_output, "255.255.255.254 (/31)");
    assert!(m31.subtitle.contains("Usable 2 (RFC 3021)"));
    assert_eq!(eval_netmask("/31").expect("/31"), m31);

    let m32 = eval_netmask("32").expect("/32");
    assert_eq!(m32.primary_output, "255.255.255.255 (/32)");
    assert!(m32.subtitle.contains("Total 1 · Usable 1"));
    assert_eq!(eval_netmask("0xffffffff").expect("hex 32"), m32);
}

#[test]
fn netmask_rejects_non_contiguous_and_invalid_masks() {
    for bad in [
        "",
        "255.0.255.0",
        "255.255.255.1",
        "127.0.0.0",
        "0xFF00FF00",
        "0xf0f0f0f0",
        "0xFF",
        "0x000000000",
        "/33",
        "33",
        "-1",
        "256.0.0.0",
        "01.0.0.0",
        "255.255.255.00",
        "024",
        "/024",
        "00",
        "/00",
        "255.255.255.0 extra",
    ] {
        assert!(eval_netmask(bad).is_none(), "expected None for mask {bad:?}");
    }
}

#[test]
fn freq_and_period_convert_units_defaults_and_bpm() {
    let f240 = try_eval_dev_tool("freq 240hz").expect("240hz");
    assert_eq!(f240.primary_output, "4.167 ms");
    assert!(f240.subtitle.contains("240 Hz"));
    assert!(f240.subtitle.contains("frame budget"));
    assert!(f240.subtitle.contains("4166.667 µs"));

    // Bare number with `freq` defaults to Hz.
    let f144 = try_eval_dev_tool("freq 144").expect("144");
    assert_eq!(f144.primary_output, "6.944 ms");
    assert!(f144.subtitle.contains("144 Hz"));

    let f120bpm = try_eval_dev_tool("freq 120bpm").expect("120bpm");
    assert_eq!(f120bpm.primary_output, "500 ms · 2 Hz");
    assert!(f120bpm.subtitle.contains("120 BPM · 2 beats/s · 0.5 s"));
    assert_eq!(eval_freq("120BPM").expect("120BPM"), f120bpm);

    let f48k = eval_freq("48 kHz").expect("48khz");
    assert_eq!(f48k.primary_output, "20.833 µs");
    assert_eq!(eval_freq("48KHZ").expect("48KHZ"), f48k);
    assert_eq!(eval_freq("1Mhz").expect("1Mhz").primary_output, "1 µs");

    let f2g = eval_freq("2GHz").expect("2ghz");
    assert_eq!(f2g.primary_output, "0.5 ns");

    // Tiny decimal inputs format via scientific notation instead of 40+ imprecise digits.
    let f_tiny = eval_freq("0.000000000000000000000000000000000000000001").expect("tiny freq");
    assert_eq!(f_tiny.primary_output, "1.000e42 s");
    assert!(f_tiny.subtitle.starts_with("1.000e-42 Hz"));

    // Period conversions & bare-number default to ms.
    let p16 = try_eval_dev_tool("period 16.667ms").expect("16.667ms");
    assert_eq!(p16.primary_output, "59.999 Hz");
    assert!(p16.subtitle.contains("frame budget"));

    let p_bare = eval_period("16.667").expect("bare ms");
    assert_eq!(p_bare, p16);

    let p4166 = try_eval_dev_tool("period 4166us").expect("4166us");
    assert_eq!(p4166.primary_output, "240.038 Hz");

    for variant in ["4166US", "4166µs", "4166µS", "4166μs", "4166μS", "4166Μs", "4166ΜS"] {
        assert_eq!(eval_period(variant).expect(variant), p4166, "unit variant {variant}");
    }

    let p500n = try_eval_dev_tool("period 500ns").expect("500ns");
    assert_eq!(p500n.primary_output, "2 MHz");
    assert_eq!(eval_period("500NS").expect("500NS"), p500n);

    let p_tiny = eval_period("0.000000000000000000000000000000000000000001ns").expect("tiny period");
    assert_eq!(p_tiny.primary_output, "1.000e42 GHz");
    assert!(p_tiny.subtitle.starts_with("1.000e-51 s"));

    let p2s = try_eval_dev_tool("period 2s").expect("2s");
    assert_eq!(p2s.primary_output, "0.5 Hz");
    assert!(p2s.subtitle.contains("0.5 beats/s · 30 BPM"));
}

#[test]
fn freq_and_period_reject_invalid_cross_unit_and_non_positive_values() {
    for bad in ["", "0", "0.0", "-0", "0hz", "-60hz", "16ms", "12.3.4hz", "1e-300", "1e300", "NaN", "inf", "100 hz extra"] {
        assert!(eval_freq(bad).is_none(), "expected None for freq {bad:?}");
    }
    for bad in ["", "0", "0.0", "-0", "0ms", "-5ms", "144hz", "120bpm", "1.2.3s", "1e-300", "1e300", "NaN", "inf", "10 ms extra"] {
        assert!(eval_period(bad).is_none(), "expected None for period {bad:?}");
    }
}

#[test]
fn base_converts_hex_dec_bin_oct_and_signed_negative_values() {
    let ff = try_eval_dev_tool("base 0xff").expect("0xff");
    assert_eq!(ff.primary_output, "255 · 0xFF");
    assert_eq!(
        ff.subtitle,
        "DEC 255 · HEX 0xFF · OCT 0o377 · 0b1111_1111 · u8 · i8=-1"
    );

    let d42 = try_eval_dev_tool("radix 42").expect("42");
    assert_eq!(d42.primary_output, "0x2A · 42");
    assert_eq!(
        d42.subtitle,
        "DEC 42 · HEX 0x2A · OCT 0o52 · 0b0010_1010 · u8"
    );

    let b42 = try_eval_dev_tool("base 0b101010").expect("0b101010");
    assert_eq!(b42.primary_output, "42 · 0x2A");
    assert!(b42.subtitle.contains("0b0010_1010 · u8"));

    let o755 = try_eval_dev_tool("base 0o755").expect("0o755");
    assert_eq!(o755.primary_output, "493 · 0x1ED");
    assert_eq!(
        o755.subtitle,
        "DEC 493 · HEX 0x1ED · OCT 0o755 · 0b0001_1110_1101 · u16"
    );

    let neg = try_eval_dev_tool("base -128").expect("-128");
    assert_eq!(neg.primary_output, "-128 · 0x80");
    assert_eq!(
        neg.subtitle,
        "i8 -128 · HEX 0x80 · OCT 0o200 · 0b1000_0000 · u8=128"
    );

    let neg_hex = eval_base("-0x80").expect("-0x80");
    assert_eq!(neg_hex, neg);

    let i64_min = eval_base("-9223372036854775808").expect("i64::MIN");
    assert!(i64_min.primary_output.starts_with("-9223372036854775808"));
    assert!(i64_min.subtitle.contains("i64"));
    // Round-trip own 82-byte signed 64-bit nibble-grouped binary output.
    assert_eq!(
        eval_base("-0b1000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000_0000").expect("i64::MIN bin"),
        i64_min
    );

    let i64_max = eval_base("9223372036854775807").expect("i64::MAX");
    assert_eq!(i64_max.primary_output, "0x7FFFFFFFFFFFFFFF · 9223372036854775807");
    assert!(i64_max.subtitle.ends_with("· u64"));

    let u64_max = eval_base("0xFFFF_FFFF_FFFF_FFFF").expect("u64::MAX");
    assert!(u64_max.subtitle.contains("u64 · i64=-1"));
    // Round-trip own 81-byte unsigned 64-bit nibble-grouped binary output.
    assert_eq!(
        eval_base("0b1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111_1111").expect("u64::MAX bin"),
        u64_max
    );

    let zero = eval_base("-0").expect("-0");
    assert_eq!(zero.primary_output, "0x0 · 0");
    assert!(zero.subtitle.contains("0b0000_0000 · u8"));
    assert_eq!(eval_base("0").expect("0"), zero);
}

#[test]
fn base_rejects_overflow_and_malformed_literals() {
    for bad in [
        "",
        "0x",
        "0b",
        "0o",
        "-0x",
        "-0b",
        "-0o",
        "0b102",
        "0o8",
        "0o89",
        "0xgg",
        "0xGG",
        "0x_FF",
        "0xFF_",
        "0xFF__00",
        "_42",
        "42_",
        "4__2",
        "18446744073709551616",
        "0x1_0000_0000_0000_0000",
        "-9223372036854775809",
        "-0x8000000000000001",
        "42 extra",
    ] {
        assert!(eval_base(bad).is_none(), "expected None for base {bad:?}");
    }
}

#[test]
fn v6_commands_never_hijack_bare_words_or_whitespace_only_args() {
    for bare in [
        "ppi",
        "dpi",
        "mask",
        "netmask",
        "freq",
        "period",
        "base",
        "radix",
        "ppi   ",
        "dpi   ",
        "mask   ",
        "netmask   ",
        "freq   ",
        "period   ",
        "base   ",
        "radix   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare or empty-arg query {bare:?} must return None"
        );
    }
}
