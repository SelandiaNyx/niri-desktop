//! Pure-Rust unit tests for `rail/telemetry`: compile-time contracts, `MonitorKind` metadata,
//! numeric/non-finite sanitization, SI tooltip rate scaling, IPv4 formatting, canonical 17 Bidi /
//! C0 / C1 / Unicode whitespace handling, and single-language EN/ZH tooltip purity.
//!
//! - **What this file owns**: Offline deterministic unit tests for `rail/telemetry` helpers.
//! - **What this file does NOT own**: Widget construction/drawing (`cell_build.rs`) or live
//!   `render_monitor_cell` GTK integration tests.
//! - **Runtime guarantees**: Zero GTK/Wayland/GPU display requirement, zero `env::set_var`, and
//!   zero hardcoded host paths.

use std::collections::BTreeSet;
use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{
    CpuTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuTelemetry, MemoryTelemetry,
    NetworkTelemetry, SystemTelemetrySnapshot, ThermalSensor,
};

use super::render::{
    build_metric_tooltip, format_net_ip_label, format_tooltip_rate, format_vertical_ipv4,
    round_temp_c, sanitize_pct_f32,
};
use super::{MonitorKind, TelemetryPalette};

type PctCase = (f32, f32);
type TempCase = (Option<f32>, Option<i16>);
type RateCase = (u64, &'static str);
type Ipv4Case = (&'static str, &'static str);

const ALL_MONITOR_KINDS: [MonitorKind; 4] = [
    MonitorKind::Cpu,
    MonitorKind::Gpu,
    MonitorKind::Mem,
    MonitorKind::Net,
];

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const C0_C1_CONTROLS: [char; 12] = [
    '\x00', '\x07', '\x08', '\x0B', '\x0C', '\x1B', '\x1F', '\x7F', '\u{0080}', '\u{0085}',
    '\u{009B}', '\u{009F}',
];

const UNICODE_WHITESPACE: [char; 8] = [
    '\u{00A0}', '\u{1680}', '\u{2003}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn is_strictly_ascending_chars(chars: [char; 17]) -> bool {
    let mut i = 1;
    while i < chars.len() {
        if chars[i] <= chars[i - 1] {
            return false;
        }
        i += 1;
    }
    true
}

fn make_gpu(busy_percent: f32, pkg_temp_c: Option<f32>) -> GpuTelemetry {
    GpuTelemetry {
        info: GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: PathBuf::new(),
            sysfs_device_path: PathBuf::new(),
            render_node: None,
            pci_bdf: "0000:00:00.0".into(),
            vendor_id: "0x1002".into(),
            device_id: "0x0000".into(),
            driver: "amdgpu".into(),
            model_name: "Test GPU".into(),
            has_connected_display: true,
        },
        runtime_suspended: Some(false),
        busy_percent: Some(busy_percent),
        engines: GpuEngineUtilization::default(),
        vram_total_bytes: 0,
        vram_used_bytes: 0,
        sysmem_used_bytes: 0,
        act_freq_mhz: 0,
        cur_freq_mhz: 0,
        max_freq_mhz: 0,
        power_profile: None,
        power_watts: None,
        power_cap_watts: None,
        pkg_temp_c,
        vram_temp_c: None,
        fan_rpm: None,
    }
}

fn make_telemetry(
    cpu_pct: f32,
    cpu_temp: Option<f32>,
    gpus: Vec<GpuTelemetry>,
    mem_pct: f32,
    mem_used: u64,
    mem_total: u64,
    sensors: Vec<ThermalSensor>,
) -> SystemTelemetrySnapshot {
    SystemTelemetrySnapshot {
        cpu: CpuTelemetry {
            usage_percent: cpu_pct,
            per_core_percent: vec![cpu_pct],
            cur_freq_mhz: 3600,
            min_freq_mhz: 800,
            max_freq_mhz: 5000,
            scaling_driver: "test".into(),
            scaling_governor: "powersave".into(),
            epp: None,
            available_epp: Vec::new(),
            package_temp_c: cpu_temp,
        },
        memory: MemoryTelemetry {
            total_bytes: mem_total,
            available_bytes: mem_total.saturating_sub(mem_used),
            used_bytes: mem_used,
            usage_percent: mem_pct,
            swap_total_bytes: 0,
            swap_free_bytes: 0,
            swap_used_bytes: 0,
            swap_usage_percent: 0.0,
        },
        disks: Vec::new(),
        nvme_temps: sensors,
        gpus,
        network: NetworkTelemetry::default(),
    }
}

fn bad_telemetry() -> SystemTelemetrySnapshot {
    make_telemetry(
        f32::NAN,
        Some(999.0),
        vec![make_gpu(f32::NEG_INFINITY, Some(f32::NAN))],
        f32::INFINITY,
        8 * 1024 * 1024 * 1024,
        16 * 1024 * 1024 * 1024,
        Vec::new(),
    )
}

#[test]
fn bidi_table_and_palette_defaults_match_compile_time_contract() {
    const {
        assert!(CANONICAL_17_BIDI.len() == 17);
        assert!(is_strictly_ascending_chars(CANONICAL_17_BIDI));
        assert!(ALL_MONITOR_KINDS.len() == 4);
        assert!(UiLocale::ALL.len() == 2);
    }

    for ch in CANONICAL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing bidi char {ch:?}");
    }
    for safe in [
        'a', '0', '.', ' ', '\t', '\n', '\r', '\x0B', '\x0C', '\u{0085}', '\u{061B}', '\u{061D}',
        '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}', '\u{2065}',
        '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
    }

    let pal = TelemetryPalette::default();
    assert!(pal.dark);
    assert_eq!(pal, TelemetryPalette::default());
    assert_ne!(pal.accent, pal.error);
    assert_ne!(pal.warning, pal.error);
    assert_ne!(pal.ink, pal.ink_secondary);
}

#[test]
fn monitor_kind_metadata_and_studio_targets_are_consistent() {
    let mut classes = BTreeSet::new();
    for kind in ALL_MONITOR_KINDS {
        let cls = kind.css_class();
        assert!(cls.starts_with("kind-"), "unexpected css class: {cls}");
        assert!(classes.insert(cls), "duplicate css class: {cls}");

        let is_net = kind == MonitorKind::Net;
        assert_eq!(kind.glyph().is_none(), is_net);
        assert_eq!(kind.telem_kind().is_none(), is_net);

        let (tab, card) = kind.studio_target();
        assert!(!card.is_empty());
        if is_net {
            assert_eq!((tab, card), (StudioTab::NetworkRemote, "net-wifi"));
        } else {
            assert_eq!((tab, card), (StudioTab::PerformanceGaming, "perf-cockpit"));
        }
    }
    assert_eq!(classes.len(), ALL_MONITOR_KINDS.len());
}

#[test]
fn sanitize_pct_f32_handles_non_finite_negative_zero_and_bounds() {
    let cases: &[PctCase] = &[
        (f32::NAN, 0.0),
        (f32::INFINITY, 0.0),
        (f32::NEG_INFINITY, 0.0),
        (f32::MIN, 0.0),
        (f32::MAX, 100.0),
        (-150.0, 0.0),
        (-0.0001, 0.0),
        (0.0, 0.0),
        (f32::EPSILON, f32::EPSILON),
        (42.5, 42.5),
        (99.99, 99.99),
        (100.0, 100.0),
        (100.0001, 100.0),
        (150.0, 100.0),
    ];

    for &(input, expected) in cases {
        let out = sanitize_pct_f32(input);
        assert!(out.is_finite(), "non-finite output for {input:?}");
        assert!((0.0..=100.0).contains(&out), "out-of-range {out} for {input:?}");
        assert_eq!(out, expected, "input={input:?}");
        let rounded_u8 = out.round() as u8;
        assert!(rounded_u8 <= 100, "rounded overflow for {input:?}");
    }

    // Negative zero must normalize to `+0.0` so `format!("{pct:.0}%")` never renders `"-0%"`.
    let neg_zero = sanitize_pct_f32(-0.0);
    assert_eq!(neg_zero, 0.0);
    assert!(neg_zero.is_sign_positive());
    assert_eq!(format!("{neg_zero:.0}%"), "0%");

    let neg_zero_tele = make_telemetry(-0.0, Some(45.0), vec![make_gpu(-0.0, Some(50.0))], -0.0, 0, 1024, Vec::new());
    for kind in [MonitorKind::Cpu, MonitorKind::Gpu, MonitorKind::Mem] {
        for loc in UiLocale::ALL {
            let tip = build_metric_tooltip(kind, Some(&neg_zero_tele), loc);
            assert!(!tip.contains("-0%"), "negative zero leaked into {kind:?}/{loc:?}: {tip}");
            assert!(tip.contains("0%"), "expected 0% in {kind:?}/{loc:?}: {tip}");
        }
    }
}

#[test]
fn round_temp_c_enforces_strict_bounds_and_finite_checks() {
    let cases: &[TempCase] = &[
        (None, None),
        (Some(f32::NAN), None),
        (Some(f32::INFINITY), None),
        (Some(f32::NEG_INFINITY), None),
        (Some(f32::MIN), None),
        (Some(f32::MAX), None),
        (Some(-50.0), None),
        (Some(-40.1), None),
        (Some(-40.0), None),
        (Some(-39.99), Some(-40)),
        (Some(-39.5), Some(-40)),
        (Some(-39.4), Some(-39)),
        (Some(-0.4), Some(0)),
        (Some(-0.0), Some(0)),
        (Some(0.0), Some(0)),
        (Some(48.4), Some(48)),
        (Some(48.5), Some(49)),
        (Some(48.6), Some(49)),
        (Some(149.49), Some(149)),
        (Some(149.99), Some(150)),
        (Some(150.0), None),
        (Some(150.1), None),
        (Some(200.0), None),
        (Some(999.0), None),
    ];

    for &(input, expected) in cases {
        assert_eq!(round_temp_c(input), expected, "input={input:?}");
    }
}

#[test]
fn format_tooltip_rate_scales_all_si_tiers_and_large_values() {
    let cases: &[RateCase] = &[
        (0, "0B/s"),
        (1, "1B/s"),
        (512, "512B/s"),
        (999, "999B/s"),
        (1_000, "1KB/s"),
        (1_999, "1KB/s"),
        (42_500, "42KB/s"),
        (999_999, "999KB/s"),
        (1_000_000, "1.0MB/s"),
        (2_500_000, "2.5MB/s"),
        (999_949_999, "999.9MB/s"),
        // Promote before `{:.1}MB/s` would round up to `"1000.0MB/s"` below 1 GB/s.
        (999_950_000, "1.00GB/s"),
        (999_950_001, "1.00GB/s"),
        (999_999_999, "1.00GB/s"),
        (1_000_000_000, "1.00GB/s"),
        (1_250_000_000, "1.25GB/s"),
        (10_000_000_000_000, "10000.00GB/s"),
    ];

    for &(bps, expected) in cases {
        assert_eq!(format_tooltip_rate(bps), expected, "bps={bps}");
    }

    let max_rate = format_tooltip_rate(u64::MAX);
    assert!(max_rate.ends_with("GB/s"), "unexpected max rate: {max_rate}");
    assert!(!max_rate.contains("NaN") && !max_rate.contains("inf"));
}

#[test]
fn format_vertical_ipv4_splits_valid_quads_and_rejects_malformed_shapes() {
    let cases: &[Ipv4Case] = &[
        ("", ""),
        ("   \t\r\n  ", ""),
        ("192.168.1.42", "192.168\n.1.42"),
        ("0.0.0.0", "0.0\n.0.0"),
        ("127.0.0.1", "127.0\n.0.1"),
        ("255.255.255.255", "255.255\n.255.255"),
        ("  10.0.0.1  ", "10.0\n.0.1"),
        ("\t\r\n 10.0.0.1 \x0B\x0C\u{0085}", "10.0\n.0.1"),
        ("1.2.3", "1.2.3"),
        ("1.2.3.4.5", "1.2.3.4.5"),
        ("1..3.4", "1..3.4"),
        (".1.2.3", ".1.2.3"),
        ("1.2.3.", "1.2.3."),
        ("...", "..."),
        ("::1", "::1"),
        ("fe80::1", "fe80::1"),
        // Non-IPv4 dotted text and out-of-range / leading-zero quads must not split.
        ("a.b.c.d", "a.b.c.d"),
        ("999.999.999.999", "999.999.999.999"),
        ("01.02.03.04", "01.02.03.04"),
        ("+1.2.3.4", "+1.2.3.4"),
        ("1234.5.6.7", "1234.5.6.7"),
        ("1 9.168.1.42", "1 9.168.1.42"),
    ];

    for &(input, expected) in cases {
        assert_eq!(format_vertical_ipv4(input), expected, "input={input:?}");
    }
}

#[test]
fn format_vertical_ipv4_strips_all_17_bidi_c0_c1_and_handles_unicode_whitespace() {
    for ch in CANONICAL_17_BIDI {
        let embedded = format!("192.{ch}168.1.{ch}42");
        let got = format_vertical_ipv4(&embedded);
        assert_eq!(got, "192.168\n.1.42", "bidi embedded {ch:?}");
        assert!(
            got.chars()
                .all(|c| c == '\n' || (!c.is_control() && !is_bidi_or_invisible_format(c)))
        );
        assert_eq!(format_vertical_ipv4(&ch.to_string()), "", "bidi solo {ch:?}");
    }

    for ctrl in C0_C1_CONTROLS {
        let embedded = format!("10.{ctrl}0.{ctrl}1.2{ctrl}");
        assert_eq!(format_vertical_ipv4(&embedded), "10.0\n.1.2", "ctrl {ctrl:?}");
        assert_eq!(format_vertical_ipv4(&ctrl.to_string()), "", "ctrl solo {ctrl:?}");
    }

    let bidi_plus_ctrl = format!(
        "{}10.0.\u{202E}1.2\x1B{}",
        CANONICAL_17_BIDI.iter().collect::<String>(),
        C0_C1_CONTROLS.iter().collect::<String>()
    );
    assert_eq!(format_vertical_ipv4(&bidi_plus_ctrl), "10.0\n.1.2");

    // Leading/trailing Unicode whitespace is trimmed and internal runs collapse to single ASCII `' '`,
    // never surviving verbatim or fusing digits into a forged IPv4 quad.
    for ws in UNICODE_WHITESPACE {
        let padded = format!("{ws}192.168.1.42{ws}");
        assert_eq!(format_vertical_ipv4(&padded), "192.168\n.1.42", "ws pad {ws:?}");
        assert_eq!(format_vertical_ipv4(&ws.to_string()), "", "ws solo {ws:?}");

        let internal = format!("192.168.1.{ws}42");
        let got = format_vertical_ipv4(&internal);
        assert_eq!(got, "192.168.1. 42", "ws internal {ws:?}");
        assert!(!got.contains(ws), "unicode whitespace leaked: {got:?}");
    }

    // Tight 64-scalar cap ignores leading invisible padding and truncates oversized inputs.
    let padded_long = format!("{}10.0.0.1", "\u{200B}".repeat(128));
    assert_eq!(format_vertical_ipv4(&padded_long), "10.0\n.0.1");
    let oversized = "x".repeat(200);
    assert_eq!(format_vertical_ipv4(&oversized).chars().count(), 64);
    let oversized_ws = format!("a{}b{}", " ".repeat(20), "c".repeat(100));
    let capped = format_vertical_ipv4(&oversized_ws);
    assert_eq!(capped.chars().count(), 64);
    assert!(capped.starts_with("a bccc"));
}

#[test]
fn net_ip_label_falls_back_when_bidi_control_or_whitespace_only() {
    let invisible_inputs: Vec<String> = std::iter::once(String::new())
        .chain(std::iter::once("   \t\r\n  ".to_string()))
        .chain(CANONICAL_17_BIDI.iter().map(char::to_string))
        .chain(C0_C1_CONTROLS.iter().map(char::to_string))
        .chain(UNICODE_WHITESPACE.iter().map(char::to_string))
        .chain(std::iter::once(format!(
            "{}{}",
            CANONICAL_17_BIDI.iter().collect::<String>(),
            C0_C1_CONTROLS.iter().collect::<String>()
        )))
        .collect();

    for loc in UiLocale::ALL {
        let expected_empty = match loc {
            UiLocale::ZhCn => "未分配",
            UiLocale::EnUs => "N/A",
        };
        for horizontal in [false, true] {
            assert_eq!(format_net_ip_label(None, horizontal, loc), expected_empty);
            for raw in &invisible_inputs {
                assert_eq!(
                    format_net_ip_label(Some(raw), horizontal, loc),
                    expected_empty,
                    "raw={raw:?} horizontal={horizontal} loc={loc:?}"
                );
            }
            assert_eq!(
                validate_single_language_copy(loc, expected_empty),
                Ok(())
            );
        }
        assert_eq!(
            format_net_ip_label(Some("\u{202E}192.168.1.42\x1B"), true, loc),
            "192.168.1.42"
        );
        assert_eq!(
            format_net_ip_label(Some("\u{202E}192.168.1.42\x1B"), false, loc),
            "192.168\n.1.42"
        );
        assert_eq!(
            format_net_ip_label(Some(&"a".repeat(200)), true, loc)
                .chars()
                .count(),
            64
        );
    }
}

#[test]
fn metric_tooltips_sanitize_nan_temps_and_respect_single_language_purity() {
    let tele = bad_telemetry();
    for kind in ALL_MONITOR_KINDS {
        for loc in UiLocale::ALL {
            let tip = build_metric_tooltip(kind, Some(&tele), loc);
            if kind == MonitorKind::Net {
                // `NET` tooltip is assembled inline in `render_monitor_cell` (render.rs:307-332).
                assert!(tip.is_empty(), "NET returned unexpected tooltip: {tip:?}");
                continue;
            }
            assert!(!tip.is_empty(), "empty tooltip for {kind:?}/{loc:?}");
            assert!(!tip.contains("NaN"), "NaN leaked into tooltip: {tip}");
            assert!(!tip.contains("999"), "bogus temp leaked into tooltip: {tip}");
            assert!(!tip.contains("inf"), "inf leaked into tooltip: {tip}");
            assert!(
                tip.chars()
                    .all(|c| !c.is_control() && !is_bidi_or_invisible_format(c)),
                "control/bidi leaked into tooltip: {tip:?}"
            );
            let missing_temp = match loc {
                UiLocale::ZhCn => "无温度传感器",
                UiLocale::EnUs => "No temp sensor",
            };
            assert!(
                tip.contains(missing_temp),
                "expected missing-temp label in {tip:?}"
            );
            assert_eq!(
                validate_single_language_copy(loc, &tip),
                Ok(()),
                "copy violation ({kind:?}/{loc:?}): {tip:?}"
            );
        }
    }
}

#[test]
fn metric_tooltips_cover_none_empty_gpu_dimm_filtering_and_extreme_memory() {
    // Missing telemetry snapshot fallback strings across all kinds and locales.
    for kind in ALL_MONITOR_KINDS {
        for loc in UiLocale::ALL {
            let tip = build_metric_tooltip(kind, None, loc);
            if kind == MonitorKind::Net {
                assert!(tip.is_empty());
                continue;
            }
            assert!(!tip.is_empty());
            assert_eq!(
                validate_single_language_copy(loc, &tip),
                Ok(()),
                "none fallback violation ({kind:?}/{loc:?}): {tip:?}"
            );
        }
    }

    // Empty GPU list falls back cleanly without panicking.
    let no_gpu = make_telemetry(25.4, Some(52.4), Vec::new(), 50.0, 0, 0, Vec::new());
    for loc in UiLocale::ALL {
        let gpu_tip = build_metric_tooltip(MonitorKind::Gpu, Some(&no_gpu), loc);
        assert_eq!(gpu_tip, build_metric_tooltip(MonitorKind::Gpu, None, loc));
        assert_eq!(validate_single_language_copy(loc, &gpu_tip), Ok(()));
    }

    // Memory thermal sensor filtering: ignores `nvme`, `NaN`, and out-of-range DIMM values;
    // picks hottest finite `spd5118`/`jc42` reading.
    let sensors = vec![
        ThermalSensor {
            label: "NVMe".into(),
            subsystem: "nvme".into(),
            temp_c: 88.0,
        },
        ThermalSensor {
            label: "DIMM-NaN".into(),
            subsystem: "spd5118".into(),
            temp_c: f32::NAN,
        },
        ThermalSensor {
            label: "DIMM-A".into(),
            subsystem: "spd5118".into(),
            temp_c: 38.2,
        },
        ThermalSensor {
            label: "DIMM-B".into(),
            subsystem: "jc42".into(),
            temp_c: 41.6,
        },
    ];
    let extreme_mem = make_telemetry(
        100.0,
        Some(66.5),
        vec![make_gpu(73.4, Some(59.5))],
        99.9,
        u64::MAX,
        u64::MAX,
        sensors,
    );

    for loc in UiLocale::ALL {
        let cpu_tip = build_metric_tooltip(MonitorKind::Cpu, Some(&extreme_mem), loc);
        assert!(cpu_tip.contains("100%") && cpu_tip.contains("67°C"), "{cpu_tip}");
        assert_eq!(validate_single_language_copy(loc, &cpu_tip), Ok(()));

        let gpu_tip = build_metric_tooltip(MonitorKind::Gpu, Some(&extreme_mem), loc);
        assert!(gpu_tip.contains("73%") && gpu_tip.contains("60°C"), "{gpu_tip}");
        assert_eq!(validate_single_language_copy(loc, &gpu_tip), Ok(()));

        let mem_tip = build_metric_tooltip(MonitorKind::Mem, Some(&extreme_mem), loc);
        assert!(mem_tip.contains("100%"), "{mem_tip}");
        assert!(mem_tip.contains("42°C"), "expected hottest jc42 temp: {mem_tip}");
        assert!(!mem_tip.contains("88°C"), "nvme temp leaked into mem tooltip: {mem_tip}");
        assert!(!mem_tip.contains("NaN") && !mem_tip.contains("inf"), "{mem_tip}");
        assert_eq!(validate_single_language_copy(loc, &mem_tip), Ok(()));
    }

    // Out-of-range hottest DIMM sensor must still suppress bogus temperature via `round_temp_c`.
    let bogus_dimm = make_telemetry(
        10.0,
        None,
        Vec::new(),
        0.0,
        0,
        0,
        vec![
            ThermalSensor {
                label: "DIMM-OK".into(),
                subsystem: "jc42".into(),
                temp_c: 40.0,
            },
            ThermalSensor {
                label: "DIMM-BOGUS".into(),
                subsystem: "spd5118".into(),
                temp_c: 999.0,
            },
        ],
    );
    for loc in UiLocale::ALL {
        let mem_tip = build_metric_tooltip(MonitorKind::Mem, Some(&bogus_dimm), loc);
        assert!(!mem_tip.contains("999"), "{mem_tip}");
        assert!(mem_tip.contains("0.0"), "{mem_tip}");
        assert_eq!(validate_single_language_copy(loc, &mem_tip), Ok(()));
    }
}
