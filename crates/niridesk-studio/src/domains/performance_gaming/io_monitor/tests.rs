//! Unit tests for `performance_gaming::io_monitor`.
//!
//! - **What this file owns**: Pure headless Rust edge-case tests for SI rate/IOPS formatters,
//!   localized interface/disk badges, secondary series color fallback, FIFO ring buffer clamping,
//!   headless Cairo dual-throughput waveform rendering (including pixel checks), canonical 17
//!   Bidi/C0/C1/Unicode-whitespace error sanitization (`card.rs` cap `200`), and strict
//!   single-language copy validation (`zh_CN` / `en_US`).
//! - **What this file does NOT own**: GTK widget wiring or periodic `glib::timeout_add_local`
//!   lifecycle (`card.rs`). Zero GTK display, zero `env::set_var`, zero hardcoded host paths.

use std::collections::VecDeque;

use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{DiskIoRate, NetInterfaceIoRate, NetInterfaceKind};

use super::badges_and_waveform::{
    WAVEFORM_LEN, WaveformPalette, draw_dual_throughput_waveform, pick_secondary_series_color,
    push_pair_sample,
};
use super::formatters::{
    format_disk_metrics, format_disk_summary, format_iops_compact, format_net_summary,
    format_nic_kind_label, format_nic_metrics, format_rate_compact,
};
use crate::domains::sanitize::sanitize_error_text;

type RateCase = (f64, &'static str);
type IopsCase = (f64, &'static str);
type PairSample = (f64, f64);
type SampleQueue = VecDeque<PairSample>;
type LocalePair = [UiLocale; 2];
type CopyPair = (&'static str, &'static str);
type NicKindCase = (NetInterfaceKind, &'static str, &'static str);

const LOCALES: LocalePair = [UiLocale::ZhCn, UiLocale::EnUs];
// Mirrors `card.rs` `sanitize_error_text(&err, 200)` tooltip cap.
const ERROR_TOOLTIP_MAX_CHARS: usize = 200;
const MIN_NET_FLOOR_BPS: f64 = 64_000.0;
const MIN_DISK_FLOOR_BPS: f64 = 512_000.0;
const COLOR_DISTANCE_THRESHOLD: i32 = 65;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Unicode whitespace characters collapsed to `' '` before control stripping.
const UNICODE_WHITESPACE_SAMPLES: [char; 23] = [
    ' ', '\t', '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}',
    '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
    '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{3000}',
];

fn sample_nic() -> NetInterfaceIoRate {
    NetInterfaceIoRate {
        interface: "eth0".into(),
        kind: NetInterfaceKind::Ethernet,
        is_loopback: false,
        is_up: true,
        operstate: "up".into(),
        rx_bytes_per_sec: 12_500_000.0,
        tx_bytes_per_sec: 420_000.0,
        rx_packets_per_sec: 1200.0,
        tx_packets_per_sec: 400.0,
        total_rx_bytes: 1_000_000,
        total_tx_bytes: 500_000,
    }
}

fn sample_disk() -> DiskIoRate {
    DiskIoRate {
        device: "nvme0n1".into(),
        model: Some("Generic SSD".into()),
        size_bytes: 1_000_000_000_000,
        rotational: false,
        read_bytes_per_sec: 256_000_000.0,
        write_bytes_per_sec: 48_500_000.0,
        read_iops: 1400.0,
        write_iops: 620.0,
        total_iops: 2020.0,
        io_in_progress: 3,
        total_read_bytes: 8_000_000,
        total_write_bytes: 4_000_000,
    }
}

fn assert_single_language(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "invalid io_monitor copy ({loc:?}): {text:?}"
    );
}

#[test]
fn io_monitor_compile_time_constants_hold() {
    const {
        assert!(WAVEFORM_LEN == 48);
        assert!(ERROR_TOOLTIP_MAX_CHARS == 200);
        assert!(MIN_NET_FLOOR_BPS > 0.0);
        assert!(MIN_NET_FLOOR_BPS < MIN_DISK_FLOOR_BPS);
        assert!(COLOR_DISTANCE_THRESHOLD == 65);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(LOCALES.len() == 2);
    }
    assert_eq!(format_rate_compact(MIN_NET_FLOOR_BPS), "64.0KB/s");
    assert_eq!(format_rate_compact(MIN_DISK_FLOOR_BPS), "512KB/s");
}

#[test]
fn format_rate_compact_covers_non_finite_subnormals_tiers_and_rounding_edges() {
    let zero_cases = [
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001), // +sNaN
        f64::from_bits(0xfff8_0000_0000_0042), // -qNaN payload
        f64::INFINITY,
        f64::NEG_INFINITY,
        -0.0,
        0.0,
        -1.0,
        -f64::MIN_POSITIVE,
        f64::from_bits(0x8000_0000_0000_0001), // -subnormal
        f64::MIN,
    ];
    for raw in zero_cases {
        assert_eq!(format_rate_compact(raw), "0B/s", "raw={raw:?}");
    }

    let cases: [RateCase; 21] = [
        (f64::from_bits(1), "0B/s"), // smallest +subnormal
        (0.4, "0B/s"),
        (0.5, "0B/s"), // round half to even -> 0
        (1.0, "1B/s"),
        (512.0, "512B/s"),
        (999.4, "999B/s"),
        (999.5, "1000B/s"), // tier rounding crossover
        (1_000.0, "1.0KB/s"),
        (1_250.0, "1.2KB/s"),
        (99_949.0, "99.9KB/s"),
        (99_999.0, "100.0KB/s"), // tier rounding crossover
        (100_000.0, "100KB/s"),
        (420_000.0, "420KB/s"),
        (999_499.0, "999KB/s"),
        (999_999.0, "1000KB/s"), // tier rounding crossover
        (1_000_000.0, "1.00MB/s"),
        (12_500_000.0, "12.50MB/s"),
        (99_999_999.0, "100.00MB/s"), // tier rounding crossover
        (256_000_000.0, "256.0MB/s"),
        (999_999_999.0, "1000.0MB/s"), // tier rounding crossover
        (1_250_000_000.0, "1.25GB/s"),
    ];
    for (raw, expected) in cases {
        let out = format_rate_compact(raw);
        assert_eq!(out, expected, "raw={raw}");
        for loc in LOCALES {
            assert_single_language(loc, &out);
        }
    }

    let huge = format_rate_compact(f64::MAX);
    assert!(huge.ends_with("GB/s"));
    assert!(!huge.contains("inf") && !huge.contains("NaN"));
    for loc in LOCALES {
        assert_single_language(loc, &huge);
    }
}

#[test]
fn format_iops_compact_clamps_non_finite_rounds_and_saturates_u64_max() {
    let cases: [IopsCase; 12] = [
        (f64::NAN, "0 IOPS"),
        (-f64::NAN, "0 IOPS"),
        (f64::INFINITY, "0 IOPS"),
        (f64::NEG_INFINITY, "0 IOPS"),
        (-0.0, "0 IOPS"),
        (0.0, "0 IOPS"),
        (-25.0, "0 IOPS"),
        (0.4, "0 IOPS"),
        (0.5, "1 IOPS"),
        (1.5, "2 IOPS"),
        (2.5, "3 IOPS"),
        (2020.4, "2020 IOPS"),
    ];
    for (raw, expected) in cases {
        assert_eq!(format_iops_compact(raw), expected, "raw={raw:?}");
    }

    let max_expected = format!("{} IOPS", u64::MAX);
    for huge in [u64::MAX as f64, (u64::MAX as f64) * 2.0, 1e30, f64::MAX] {
        assert_eq!(format_iops_compact(huge), max_expected, "huge={huge:?}");
    }
}

#[test]
fn net_and_disk_summaries_and_all_nic_kinds_are_locale_pure() {
    let kinds: [NicKindCase; 6] = [
        (NetInterfaceKind::Ethernet, "有线网卡", "Ethernet"),
        (NetInterfaceKind::Wireless, "Wi-Fi 无线", "Wi-Fi"),
        (NetInterfaceKind::Vpn, "VPN 隧道", "VPN"),
        (NetInterfaceKind::VirtualBridge, "虚拟网桥", "Bridge"),
        (NetInterfaceKind::Loopback, "回环", "Loopback"),
        (NetInterfaceKind::Other, "网络接口", "Interface"),
    ];
    for (kind, zh, en) in kinds {
        assert_eq!(format_nic_kind_label(kind, UiLocale::ZhCn), zh);
        assert_eq!(format_nic_kind_label(kind, UiLocale::EnUs), en);
        assert_single_language(UiLocale::ZhCn, zh);
        assert_single_language(UiLocale::EnUs, en);
    }

    for (rx, tx, iops) in [
        (0.0, 0.0, 0.0),
        (-0.0, -50.0, -10.0),
        (f64::NAN, f64::INFINITY, f64::NEG_INFINITY),
        (12_500_000.0, 420_000.0, 2020.0),
        (f64::MAX, 1_000_000.0, f64::MAX),
    ] {
        for loc in LOCALES {
            let net = format_net_summary(rx, tx, loc);
            let disk = format_disk_summary(rx, tx, iops, loc);
            assert_single_language(loc, &net);
            assert_single_language(loc, &disk);
            for out in [&net, &disk] {
                assert!(!out.contains("NaN") && !out.contains("inf") && !out.contains("-0B/s"));
            }
        }
    }
}

#[test]
fn format_nic_and_disk_metrics_handle_down_nan_overflow_and_hostile_names() {
    let mut hostile = String::from("dev");
    for ch in ALL_17_BIDI_CHARS.into_iter().chain(UNICODE_WHITESPACE_SAMPLES) {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x07\x1b\x7f\u{0080}\u{009f}");

    // Down interface with zero or negative throughput renders localized Down badge.
    let mut down = sample_nic();
    down.is_up = false;
    down.rx_bytes_per_sec = 0.0;
    down.tx_bytes_per_sec = -5.0;
    assert_eq!(format_nic_metrics(&down, UiLocale::ZhCn), "未连接");
    assert_eq!(format_nic_metrics(&down, UiLocale::EnUs), "Down");

    // `!is_up` with non-finite (`NaN`, `±inf`) or `<= 0.0` rates cleanly renders Down / 未连接.
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        down.rx_bytes_per_sec = bad;
        down.tx_bytes_per_sec = 0.0;
        for loc in LOCALES {
            let out = format_nic_metrics(&down, loc);
            assert_eq!(out, tr(loc, "未连接", "Down"), "bad={bad:?} loc={loc:?}");
            assert_single_language(loc, &out);
        }
    }

    // Packet rate non-finite clamping & overflow: `f64::MAX + f64::MAX` becomes `inf` -> 0 pkts,
    // while `u64::MAX as f64 + 0.0` saturates cleanly at `u64::MAX`.
    let mut pkt_inf = sample_nic();
    pkt_inf.interface = hostile.clone();
    pkt_inf.operstate = hostile.clone();
    pkt_inf.rx_packets_per_sec = f64::MAX;
    pkt_inf.tx_packets_per_sec = f64::MAX;
    assert!(format_nic_metrics(&pkt_inf, UiLocale::EnUs).ends_with("0 pkt/s"));

    let mut pkt_dirty = sample_nic();
    pkt_dirty.rx_packets_per_sec = f64::NAN;
    pkt_dirty.tx_packets_per_sec = -99.0;
    assert!(format_nic_metrics(&pkt_dirty, UiLocale::ZhCn).ends_with("0 包/秒"));

    let mut pkt_max = sample_nic();
    pkt_max.rx_packets_per_sec = u64::MAX as f64;
    pkt_max.tx_packets_per_sec = 0.0;
    assert!(format_nic_metrics(&pkt_max, UiLocale::EnUs).ends_with(&format!("{} pkt/s", u64::MAX)));

    // Untrusted device/model strings with Bidi/control/whitespace must never leak into metrics.
    let mut disk = sample_disk();
    disk.device = hostile.clone();
    disk.model = Some(hostile);
    disk.io_in_progress = u64::MAX;
    disk.read_bytes_per_sec = f64::NEG_INFINITY;
    disk.write_bytes_per_sec = f64::NAN;
    disk.total_iops = f64::INFINITY;
    for loc in LOCALES {
        let out = format_disk_metrics(&disk, loc);
        assert!(out.contains(&u64::MAX.to_string()));
        assert_single_language(loc, &out);
        for ch in out.chars() {
            assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
        }
    }
}

#[test]
fn io_monitor_static_and_overflow_copy_passes_single_language_audit() {
    let pairs: [CopyPair; 19] = [
        ("网络吞吐与物理磁盘读写实时波形", "Live Network & Physical Disk I/O Waveforms"),
        (
            "实时采样活跃网卡收发速率、包速率以及物理硬盘读写带宽与 IOPS，切换离开本页后自动休眠。",
            "Stream live RX/TX interface throughput, packet rates, and physical block drive read/write MB/s and IOPS, pausing automatically when hidden.",
        ),
        ("只读快照", "Snapshot"),
        ("就绪", "Ready"),
        ("刷新采样", "Sample"),
        ("网络接口吞吐", "Network Interfaces"),
        ("物理磁盘读写与 IOPS", "Physical Disk I/O & IOPS"),
        ("接收", "RX"),
        ("发送", "TX"),
        ("读取", "Read"),
        ("写入", "Write"),
        ("正在探测活跃网络接口…", "Probing active network interfaces..."),
        ("正在探测物理块设备…", "Probing physical block drives..."),
        ("采样异常", "Sample Error"),
        ("实时监控中", "Live Telemetry"),
        ("后台已休眠", "Paused"),
        ("未检测到活跃的物理、无线或 VPN 网络接口。", "No active Ethernet, Wi-Fi, or VPN interfaces detected."),
        ("未从 /sys/block 探测到物理块设备。", "No physical block drives discovered under /sys/block."),
        ("未连接", "Down"),
    ];
    for loc in LOCALES {
        for (zh, en) in pairs {
            assert_single_language(loc, tr(loc, zh, en));
        }
        assert_single_language(loc, &format_nic_metrics(&sample_nic(), loc));
        assert_single_language(loc, &format_disk_metrics(&sample_disk(), loc));
        for extra in [1_usize, 99] {
            let nic_more = match loc {
                UiLocale::ZhCn => format!("另有 {extra} 个网络接口未展开。"),
                UiLocale::EnUs => format!("+{extra} more interface(s) not shown."),
            };
            let disk_more = match loc {
                UiLocale::ZhCn => format!("另有 {extra} 块物理磁盘未展开。"),
                UiLocale::EnUs => format!("+{extra} more drive(s) not shown."),
            };
            assert_single_language(loc, &nic_more);
            assert_single_language(loc, &disk_more);
        }
    }
}

#[test]
fn pick_secondary_series_color_respects_exact_manhattan_threshold() {
    let mut roles = default_preset()
        .resolve(ColorMode::Dark, EyeCareMode::Standard, false)
        .roles;
    roles.accent = Rgb { r: 100, g: 100, b: 100 };
    roles.warning = Rgb { r: 240, g: 180, b: 40 };

    // Distance 0 -> warning fallback.
    roles.secondary = roles.accent;
    assert_eq!(pick_secondary_series_color(&roles), roles.warning);

    // Distance 64 (< 65) -> warning fallback.
    roles.secondary = Rgb { r: 120, g: 120, b: 124 };
    assert_eq!(pick_secondary_series_color(&roles), roles.warning);

    // Distance 65 (>= 65) -> keeps secondary.
    roles.secondary = Rgb { r: 120, g: 120, b: 125 };
    assert_eq!(pick_secondary_series_color(&roles), roles.secondary);

    // Maximum RGB distance (765) -> keeps secondary.
    roles.accent = Rgb { r: 0, g: 0, b: 0 };
    roles.secondary = Rgb { r: 255, g: 255, b: 255 };
    assert_eq!(pick_secondary_series_color(&roles), roles.secondary);
}

#[test]
fn push_pair_sample_enforces_fifo_cap_and_normalizes_dirty_values() {
    let mut buf: SampleQueue = VecDeque::new();
    push_pair_sample(&mut buf, f64::NAN, -1.0);
    push_pair_sample(&mut buf, f64::INFINITY, f64::NEG_INFINITY);
    push_pair_sample(&mut buf, -0.0, -f64::MIN_POSITIVE);
    for (a, b) in &buf {
        assert_eq!(a.to_bits(), 0.0_f64.to_bits(), "expected +0.0 for a={a:?}");
        assert_eq!(b.to_bits(), 0.0_f64.to_bits(), "expected +0.0 for b={b:?}");
    }

    // Preserve positive subnormals and f64::MAX.
    let sub = f64::from_bits(1);
    push_pair_sample(&mut buf, sub, f64::MAX);
    assert_eq!(buf.back().copied(), Some((sub, f64::MAX)));

    // Push past WAVEFORM_LEN and confirm FIFO eviction keeps exactly 48 newest entries.
    let mut fifo: SampleQueue = VecDeque::new();
    for i in 0..(WAVEFORM_LEN + 10) {
        let v = (i + 1) as f64;
        push_pair_sample(&mut fifo, v, v * 2.0);
    }
    assert_eq!(fifo.len(), WAVEFORM_LEN);
    assert_eq!(fifo.front().copied(), Some((11.0, 22.0)));
    assert_eq!(
        fifo.back().copied(),
        Some(((WAVEFORM_LEN + 10) as f64, ((WAVEFORM_LEN + 10) * 2) as f64))
    );
}

#[test]
fn dual_throughput_waveform_verifies_pixel_guards_and_scale_steps() {
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 64, 32)
        .expect("cairo image surface");
    let primary = Rgb { r: 80, g: 160, b: 255 };
    let secondary = Rgb { r: 120, g: 220, b: 140 };
    let sunken = Rgb { r: 16, g: 20, b: 28 };
    let ink_muted = Rgb { r: 160, g: 170, b: 185 };
    let palette = WaveformPalette {
        primary: &primary,
        secondary: &secondary,
        sunken: &sunken,
        ink_muted: &ink_muted,
    };

    let dirty: SampleQueue = VecDeque::from([
        (f64::NAN, 128.0),
        (512.0, f64::INFINITY),
        (f64::NEG_INFINITY, -10.0),
        (2_048.0, 1_024.0),
    ]);

    // Degenerate non-positive or non-finite dimensions must bail before painting any pixel.
    {
        let cr = cairo::Context::new(&surface).expect("cairo context");
        for (w, h) in [
            (0.0, 16.0),
            (-10.0, 16.0),
            (16.0, 0.0),
            (16.0, -5.0),
            (f64::NAN, 16.0),
            (32.0, f64::INFINITY),
            (f64::NEG_INFINITY, 16.0),
        ] {
            draw_dual_throughput_waveform(&cr, w, h, &dirty, MIN_NET_FLOOR_BPS, &palette);
        }
    }
    surface.flush();
    assert!(surface.data().expect("surface bytes").iter().all(|&b| b == 0));

    // Tiny heights (0 < h < 12.0, incl. h < 4.0) and extreme scale floors must not panic.
    let cr = cairo::Context::new(&surface).expect("cairo context");
    for (w, h, floor) in [
        (32.0, 1e-300, MIN_NET_FLOOR_BPS),
        (32.0, 1.0, MIN_NET_FLOOR_BPS),
        (32.0, 2.0, MIN_NET_FLOOR_BPS),
        (32.0, 3.9, MIN_NET_FLOOR_BPS),
        (32.0, 8.0, f64::NAN),
        (32.0, 16.0, f64::INFINITY),
        (32.0, 16.0, -5.0),
        (64.0, 32.0, f64::MAX),
    ] {
        draw_dual_throughput_waveform(&cr, w, h, &dirty, floor, &palette);
    }

    // Exercise empty, single-sample, and full 48-sample series across the ceiling ladder.
    let empty: SampleQueue = VecDeque::new();
    let single: SampleQueue = VecDeque::from([(128_000.0, 64_000.0)]);
    let mut full: SampleQueue = VecDeque::new();
    for i in 0..WAVEFORM_LEN {
        push_pair_sample(&mut full, (i as f64) * 500_000_000.0, (i as f64) * 200_000_000.0);
    }
    let overflow_peak: SampleQueue = VecDeque::from([(f64::MAX, 1_000.0), (1_000.0, f64::MAX)]);

    draw_dual_throughput_waveform(&cr, 64.0, 32.0, &empty, MIN_NET_FLOOR_BPS, &palette);
    draw_dual_throughput_waveform(&cr, 64.0, 32.0, &single, MIN_DISK_FLOOR_BPS, &palette);
    draw_dual_throughput_waveform(&cr, 64.0, 32.0, &full, MIN_DISK_FLOOR_BPS, &palette);
    draw_dual_throughput_waveform(&cr, 64.0, 32.0, &overflow_peak, MIN_NET_FLOOR_BPS, &palette);

    drop(cr);
    surface.flush();
    assert!(
        surface.data().expect("surface bytes").iter().any(|&b| b != 0),
        "valid waveform draw must paint pixels"
    );
}

#[test]
fn sanitize_error_text_strips_17_bidi_controls_whitespace_and_bounds_at_200() {
    let mut hostile = String::from("probe");
    for code in (0x00_u32..=0x1F).chain([0x7F]).chain(0x80..=0x9F) {
        if let Some(ch) = char::from_u32(code) {
            hostile.push(ch);
        }
    }
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("error");
    let cleaned = sanitize_error_text(&hostile, ERROR_TOOLTIP_MAX_CHARS);
    assert_eq!(cleaned, "probe error");
    for ch in cleaned.chars() {
        assert!(!ch.is_control() && !is_bidi_or_invisible_format(ch));
    }

    for ws in UNICODE_WHITESPACE_SAMPLES {
        let input = format!("io{ws}fail");
        assert_eq!(sanitize_error_text(&input, ERROR_TOOLTIP_MAX_CHARS), "io fail");
    }

    let exact_200 = "x".repeat(ERROR_TOOLTIP_MAX_CHARS);
    assert_eq!(sanitize_error_text(&exact_200, ERROR_TOOLTIP_MAX_CHARS).len(), 200);

    let over_200 = "x".repeat(ERROR_TOOLTIP_MAX_CHARS + 5);
    let truncated = sanitize_error_text(&over_200, ERROR_TOOLTIP_MAX_CHARS);
    assert_eq!(truncated.chars().count(), ERROR_TOOLTIP_MAX_CHARS);
    assert!(truncated.ends_with('…'));

    let cjk_over = "采样异常".repeat(60);
    let cjk_trunc = sanitize_error_text(&cjk_over, ERROR_TOOLTIP_MAX_CHARS);
    assert_eq!(cjk_trunc.chars().count(), ERROR_TOOLTIP_MAX_CHARS);
    assert!(cjk_trunc.ends_with('…'));

    assert_eq!(sanitize_error_text("err", 0), "");
    assert_eq!(sanitize_error_text("err", 1), "…");
}
