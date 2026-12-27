//! Unit tests for `hero_overview` procfs parsers, GPU selection, copy purity, and deep links.

use std::collections::HashSet;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::GpuDeviceInfo;

use super::probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, pick_primary_gpu, usage_caption,
};
use super::sanitize::{
    CPU_MODEL_MAX_CHARS, GPU_DRIVER_MAX_CHARS, GPU_MODEL_MAX_CHARS, HOSTNAME_MAX_CHARS,
    KERNEL_MAX_CHARS, NIRI_VERSION_MAX_CHARS, OS_NAME_MAX_CHARS, format_cpu_model_display,
    format_gpu_display, format_hostname_caption, format_kernel_display,
    format_niri_version_display, format_os_name_display, sanitize_display_text,
};
use super::tiles::OverviewStatKind;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_c1_controls() -> Vec<char> {
    (0x00u8..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u8..=0x9F)
        .map(char::from)
        .collect()
}

#[test]
fn parses_procfs_and_os_release_robustly() {
    let os = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\n";
    assert_eq!(
        parse_os_release_pretty_name(os).as_deref(),
        Some("Arch Linux")
    );
    assert_eq!(
        parse_os_release_pretty_name("NAME='CachyOS'\nID=cachyos\n").as_deref(),
        Some("CachyOS")
    );
    assert_eq!(parse_os_release_pretty_name("ID=arch\n"), None);

    let mem = "MemTotal:       16303104 kB\nMemFree:  1000 kB\nMemAvailable:    8151552 kB\n";
    assert_eq!(
        parse_meminfo_total_available(mem),
        Some((16_303_104 * 1024, 8_151_552 * 1024))
    );
    assert_eq!(parse_meminfo_total_available("MemFree: 1 kB\n"), None);

    let cpu = "processor\t: 0\nmodel name\t: AMD Ryzen 7  7840HS w/ Radeon 780M Graphics\n";
    assert_eq!(
        parse_cpuinfo_model(cpu).as_deref(),
        Some("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics")
    );
    assert_eq!(parse_uptime_secs("12345.67 98765.43\n"), Some(12_345));
    assert_eq!(parse_uptime_secs("garbage"), None);
}

#[test]
fn meminfo_falls_back_to_memfree_and_uptime_rejects_non_finite() {
    assert_eq!(
        parse_meminfo_total_available("MemTotal: 1000 kB\nMemFree: 1500 kB\n"),
        Some((1000 * 1024, 1000 * 1024))
    );
    assert_eq!(parse_meminfo_total_available("MemTotal: 0 kB\nMemFree: 0 kB\n"), None);
    assert_eq!(parse_uptime_secs("NaN 1.0"), None);
    assert_eq!(parse_uptime_secs("inf 1.0"), None);
    assert_eq!(parse_uptime_secs("-5.0 1.0"), None);
}

#[test]
fn primary_gpu_prefers_display_driving_card_without_vendor_assumptions() {
    let mk = |card: &str, display: bool| GpuDeviceInfo {
        card_name: card.into(),
        sysfs_card_path: format!("/sys/class/drm/{card}").into(),
        sysfs_device_path: format!("/sys/class/drm/{card}/device").into(),
        render_node: None,
        pci_bdf: String::new(),
        vendor_id: String::new(),
        device_id: String::new(),
        driver: String::new(),
        model_name: String::new(),
        has_connected_display: display,
    };
    assert!(pick_primary_gpu(&[]).is_none());
    let gpus = [mk("card0", false), mk("card1", true)];
    assert_eq!(pick_primary_gpu(&gpus).unwrap().card_name, "card1");
    let headless = [mk("card0", false), mk("card1", false)];
    assert_eq!(pick_primary_gpu(&headless).unwrap().card_name, "card0");
}

#[test]
fn overview_copy_is_strict_single_language() {
    for loc in UiLocale::ALL {
        for secs in [42, 7_200, 400_000] {
            validate_single_language_copy(loc, &format_uptime(secs, loc)).unwrap();
        }
        validate_single_language_copy(loc, &usage_caption(3 << 30, 16 << 30, loc)).unwrap();
        for kind in OverviewStatKind::ALL {
            validate_single_language_copy(loc, kind.key_label(loc))
                .unwrap_or_else(|e| panic!("key_label {kind:?} ({loc}) -> {e}"));
            validate_single_language_copy(loc, kind.tooltip(loc))
                .unwrap_or_else(|e| panic!("tooltip {kind:?} ({loc}) -> {e}"));
        }
    }
}

#[test]
fn overview_stat_tiles_deep_link_to_exact_domain_cards() {
    let expected = [
        (
            OverviewStatKind::System,
            (StudioTab::Appearance, "appearance-timezone"),
        ),
        (
            OverviewStatKind::Kernel,
            (StudioTab::StorageServices, "boot-kernels"),
        ),
        (
            OverviewStatKind::Processor,
            (StudioTab::PerformanceGaming, "perf-scx-silicon"),
        ),
        (
            OverviewStatKind::Graphics,
            (StudioTab::PerformanceGaming, "perf-cockpit"),
        ),
        (
            OverviewStatKind::Memory,
            (StudioTab::StorageServices, "storage-zram-maint"),
        ),
        (
            OverviewStatKind::SystemDisk,
            (StudioTab::StorageServices, "storage-mounts"),
        ),
        (
            OverviewStatKind::DesktopSession,
            (StudioTab::DisplayInput, "display-canvas"),
        ),
        (
            OverviewStatKind::Uptime,
            (StudioTab::StorageServices, "services-boot-profile"),
        ),
    ];
    for (kind, target) in expected {
        assert_eq!(kind.target(), target);
        assert_ne!(target.0, StudioTab::Home);
    }
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_control_and_strips_bidi() {
    let dirty = "  arch\r\nlinux\t\u{00A0}zen\u{3000}6.12  \u{202E}\u{0007}\u{2066}\u{2069} ";
    assert_eq!(sanitize_display_text(dirty, 64), "arch linux zen 6.12");

    // Controls, Bidi overrides/marks, and zero-width chars are removed without losing tokens.
    let mixed = "a\u{0000}\u{202E}b\u{200B}\u{200D}\u{200E}\u{200F}\u{061C}\u{2060}\u{FEFF}\u{001B}\u{009F}c";
    assert_eq!(sanitize_display_text(mixed, 64), "abc");

    // Whitespace + Bidi/control-only inputs collapse cleanly to empty string.
    assert_eq!(sanitize_display_text(" \r\n\t\u{202E}\u{200B}\u{0007} ", 64), "");
}

#[test]
fn sanitize_display_text_truncates_whitespace_and_cjk_safely() {
    assert_eq!(sanitize_display_text("Hello   World", 7), "Hello…");
    assert_eq!(sanitize_display_text("Hello   World", 6), "Hello…");
    assert_eq!(sanitize_display_text("Hello   \u{202E}", 5), "Hello");
    assert_eq!(sanitize_display_text("Anything", 0), "");
    assert_eq!(sanitize_display_text("AB", 1), "…");
    assert_eq!(sanitize_display_text("A", 1), "A");

    // CJK scalar boundaries + ideographic space collapsing + trailing-space trim before '…'.
    assert_eq!(sanitize_display_text("主机名\u{3000}测试设备", 6), "主机名 测…");
    assert_eq!(sanitize_display_text("主机名\u{3000}测试", 5), "主机名…");
    assert_eq!(sanitize_display_text("中文主机名测试字符串", 4), "中文主…");
}

#[test]
fn format_hostname_caption_sanitizes_bidi_and_falls_back_when_empty() {
    assert_eq!(
        format_hostname_caption("nyx\u{202E}\r\nbox\u{0007}", UiLocale::ZhCn).as_deref(),
        Some("主机名 nyx box")
    );
    assert_eq!(
        format_hostname_caption("nyx\u{202E}\r\nbox\u{0007}", UiLocale::EnUs).as_deref(),
        Some("Hostname nyx box")
    );
    assert_eq!(
        format_hostname_caption(" \u{202E}\u{200B}\r\n ", UiLocale::EnUs),
        None
    );

    let long_host = "主".repeat(HOSTNAME_MAX_CHARS + 10);
    let cap = format_hostname_caption(&long_host, UiLocale::EnUs);
    let host_part = cap.as_deref().and_then(|s| s.strip_prefix("Hostname "));
    assert_eq!(host_part.map(|s| s.chars().count()), Some(HOSTNAME_MAX_CHARS));
    assert!(host_part.is_some_and(|s| s.ends_with('…')));
}

#[test]
fn format_os_and_kernel_sanitize_bidi_controls_and_fall_back() {
    assert_eq!(
        format_os_name_display(Some("Arch\u{202E}\r\nLinux\u{FEFF}")),
        "Arch Linux"
    );
    assert_eq!(format_os_name_display(Some("\u{202E}\u{0007}\t")), "Linux");
    assert_eq!(format_os_name_display(None), "Linux");

    assert_eq!(
        format_kernel_display(Some("6.12.1\u{2066}-zen\u{2069}\r\n1")),
        "6.12.1-zen 1"
    );
    assert_eq!(format_kernel_display(Some(" \u{200E}\u{001B} ")), "?");
    assert_eq!(format_kernel_display(None), "?");
}

#[test]
fn format_gpu_display_sanitizes_model_card_and_driver_and_preserves_copy() {
    let model = "AMD\u{202E} Radeon\r\n780M\u{0007}";
    let driver = "amd\u{200B}gpu\n";
    assert_eq!(
        format_gpu_display(model, "card0", driver, 1, UiLocale::ZhCn),
        ("AMD Radeon 780M".to_string(), "驱动 amdgpu".to_string())
    );
    assert_eq!(
        format_gpu_display(model, "card0", driver, 2, UiLocale::ZhCn),
        (
            "AMD Radeon 780M".to_string(),
            "驱动 amdgpu，共 2 块显卡".to_string()
        )
    );
    assert_eq!(
        format_gpu_display(model, "card0", driver, 1, UiLocale::EnUs),
        ("AMD Radeon 780M".to_string(), "Driver amdgpu".to_string())
    );
    assert_eq!(
        format_gpu_display(model, "card0", driver, 2, UiLocale::EnUs),
        (
            "AMD Radeon 780M".to_string(),
            "Driver amdgpu, 2 GPUs total".to_string()
        )
    );
    assert_eq!(
        format_gpu_display("\u{202E}\u{200B}", "card\u{202E}1", "\u{2066}\u{2069}", 1, UiLocale::EnUs),
        ("card1".to_string(), "Driver ?".to_string())
    );
    assert_eq!(
        format_gpu_display("\u{202E}", " \u{0007} ", "", 1, UiLocale::ZhCn),
        ("?".to_string(), "驱动 ?".to_string())
    );
}

#[test]
fn format_cpu_and_niri_version_sanitize_before_tokenizing_and_fallback() {
    assert_eq!(
        format_cpu_model_display(Some("Intel\u{202E}\tCore\r\nUltra\u{200B} 7"), UiLocale::EnUs),
        "Intel Core Ultra 7"
    );
    assert_eq!(
        format_cpu_model_display(Some("\u{202E}\u{0007}"), UiLocale::ZhCn),
        "未知处理器"
    );
    assert_eq!(
        format_cpu_model_display(None, UiLocale::EnUs),
        "Unknown processor"
    );

    assert_eq!(
        format_niri_version_display(Some("25.05\u{202E}\u{0007}\n(git abc)")),
        "Niri 25.05"
    );
    assert_eq!(
        format_niri_version_display(Some(" \u{202E}\u{200B}\r\n ")),
        "Niri Wayland"
    );
    assert_eq!(format_niri_version_display(None), "Niri Wayland");
}

#[test]
fn os_release_meminfo_cpuinfo_and_uptime_edge_cases() {
    // Empty PRETTY_NAME falls back to NAME; comments and malformed lines are skipped.
    let os = "# comment\nNO_EQUALS\nNAME=\"EndeavourOS\"\nPRETTY_NAME=\"\"\n";
    assert_eq!(
        parse_os_release_pretty_name(os).as_deref(),
        Some("EndeavourOS")
    );
    assert_eq!(
        parse_os_release_pretty_name("NAME='Arch'\nPRETTY_NAME='  Arch Linux  '\n").as_deref(),
        Some("Arch Linux")
    );
    assert_eq!(parse_os_release_pretty_name(""), None);
    assert_eq!(parse_os_release_pretty_name("PRETTY_NAME=\"   \"\n"), None);

    // MemAvailable wins over MemFree, clamps > MemTotal, and saturates u64::MAX without panic.
    let avail_wins = "MemTotal: 1000 kB\nMemFree: 100 kB\nMemAvailable: 500 kB\n";
    assert_eq!(
        parse_meminfo_total_available(avail_wins),
        Some((1000 * 1024, 500 * 1024))
    );
    let clamped = "MemTotal: 1000 kB\nMemAvailable: 9999 kB\n";
    assert_eq!(
        parse_meminfo_total_available(clamped),
        Some((1000 * 1024, 1000 * 1024))
    );
    let overflow = format!("MemTotal: {} kB\nMemAvailable: {} kB\n", u64::MAX, u64::MAX);
    assert_eq!(
        parse_meminfo_total_available(&overflow),
        Some((u64::MAX, u64::MAX))
    );
    assert_eq!(parse_meminfo_total_available("MemTotal: 1024 kB\n"), None);
    assert_eq!(
        parse_meminfo_total_available("MemTotal: abc kB\nMemAvailable: 10 kB\n"),
        None
    );

    // cpuinfo selects first non-empty model name and preserves colons inside value.
    let cpu = "model name\t:   \nmodel name : Intel: Core  Ultra 7\nmodel name : Second\n";
    assert_eq!(
        parse_cpuinfo_model(cpu).as_deref(),
        Some("Intel: Core Ultra 7")
    );
    assert_eq!(parse_cpuinfo_model("processor : 0\n"), None);
    assert_eq!(parse_cpuinfo_model(""), None);

    // uptime boundaries, float truncation, saturation, and non-finite rejection.
    assert_eq!(parse_uptime_secs("0.0 0.0"), Some(0));
    assert_eq!(parse_uptime_secs("59.99 1.0"), Some(59));
    assert_eq!(parse_uptime_secs("1e30 0.0"), Some(u64::MAX));
    assert_eq!(parse_uptime_secs("-inf 0.0"), None);
    assert_eq!(parse_uptime_secs("   "), None);
    assert_eq!(parse_uptime_secs(""), None);
    // NOTE: In IEEE 754 `-0.0 >= 0.0` is true, so `parse_uptime_secs("-0.0 0.0")` yields `Some(0)`.
    assert_eq!(parse_uptime_secs("-0.0 0.0"), Some(0));
}

#[test]
fn uptime_and_usage_caption_boundaries_saturation_and_copy_purity() {
    for loc in UiLocale::ALL {
        for secs in [0, 59, 60, 3_599, 3_600, 86_399, 86_400, u64::MAX] {
            let s = format_uptime(secs, loc);
            validate_single_language_copy(loc, &s)
                .unwrap_or_else(|e| panic!("uptime({secs}, {loc}) -> {s:?}: {e}"));
        }
        for (used, total) in [
            (0, 0),
            (100, 0),
            (0, 16 << 30),
            (8 << 30, 16 << 30),
            (16 << 30, 16 << 30),
            (24 << 30, 16 << 30),
            (u64::MAX, u64::MAX),
        ] {
            let s = usage_caption(used, total, loc);
            validate_single_language_copy(loc, &s)
                .unwrap_or_else(|e| panic!("usage({used}, {total}, {loc}) -> {s:?}: {e}"));
        }
    }

    assert_eq!(format_uptime(0, UiLocale::EnUs), "Up 0m");
    assert_eq!(format_uptime(0, UiLocale::ZhCn), "已运行 0 分钟");
    assert_eq!(format_uptime(3_600, UiLocale::EnUs), "Up 1h 0m");
    assert_eq!(format_uptime(86_400, UiLocale::EnUs), "Up 1d 0h");
    assert_eq!(usage_caption(100, 0, UiLocale::EnUs), "0% used, 0B free");
    // NOTE: When `used > total`, `usage_caption` saturates free bytes to 0 B but does not clamp
    // `pct` to 100%.
    assert!(usage_caption(200, 100, UiLocale::EnUs).starts_with("200% used, 0B free"));
}

#[test]
fn primary_gpu_picks_first_display_card_when_multiple_exist() {
    let mk = |card: &str, display: bool| GpuDeviceInfo {
        card_name: card.into(),
        sysfs_card_path: format!("/sys/class/drm/{card}").into(),
        sysfs_device_path: format!("/sys/class/drm/{card}/device").into(),
        render_node: None,
        pci_bdf: String::new(),
        vendor_id: String::new(),
        device_id: String::new(),
        driver: String::new(),
        model_name: String::new(),
        has_connected_display: display,
    };
    let gpus = [mk("card0", false), mk("card1", true), mk("card2", true)];
    assert_eq!(pick_primary_gpu(&gpus).unwrap().card_name, "card1");
}

#[test]
fn overview_stat_kind_metadata_is_complete_and_unique() {
    let mut targets = HashSet::new();
    let mut icons = HashSet::new();
    for kind in OverviewStatKind::ALL {
        assert!(
            targets.insert(kind.target()),
            "duplicate target for {kind:?}"
        );
        assert!(
            icons.insert(kind.icon_name()),
            "duplicate icon for {kind:?}"
        );
        assert_eq!(
            kind.has_meter(),
            matches!(kind, OverviewStatKind::Memory | OverviewStatKind::SystemDisk)
        );
        assert_ne!(kind.target().0, StudioTab::Home);
    }
    assert_eq!(targets.len(), 8);
}

#[test]
fn sanitize_strips_all_17_bidi_all_65_controls_and_collapses_18_unicode_ws() {
    // 17 Bidi / invisible format characters are stripped cleanly between tokens.
    let mut bidi = String::from("a");
    for ch in ALL_17_BIDI_CHARS {
        bidi.push(ch);
    }
    bidi.push('b');
    assert_eq!(sanitize_display_text(&bidi, 64), "ab");

    // All 65 C0 + C1 control characters: whitespace controls collapse to ' ', others are dropped.
    let controls = all_65_c0_c1_controls();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let input = format!("L{ch}R");
        let out = sanitize_display_text(&input, 64);
        let expected = if ch.is_whitespace() { "L R" } else { "LR" };
        assert_eq!(out, expected, "control U+{:04X}", ch as u32);
    }

    // All 18 non-control Unicode whitespace characters collapse to a single ASCII space.
    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(
            ch.is_whitespace() && !ch.is_control(),
            "expected non-control Unicode whitespace for U+{:04X}",
            ch as u32
        );
        let input = format!("X{ch}{ch}Y");
        assert_eq!(
            sanitize_display_text(&input, 64),
            "X Y",
            "whitespace U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn display_formatters_enforce_exact_max_char_caps_and_fallback_purity() {
    let over = "x".repeat(200);

    let os = format_os_name_display(Some(&over));
    assert_eq!(os.chars().count(), OS_NAME_MAX_CHARS);
    assert!(os.ends_with('…'));

    let kernel = format_kernel_display(Some(&over));
    assert_eq!(kernel.chars().count(), KERNEL_MAX_CHARS);
    assert!(kernel.ends_with('…'));

    let cpu = format_cpu_model_display(Some(&over), UiLocale::EnUs);
    assert_eq!(cpu.chars().count(), CPU_MODEL_MAX_CHARS);
    assert!(cpu.ends_with('…'));

    let (gpu_model, gpu_cap) = format_gpu_display(&over, "card0", &over, usize::MAX, UiLocale::EnUs);
    assert_eq!(gpu_model.chars().count(), GPU_MODEL_MAX_CHARS);
    assert!(gpu_model.ends_with('…'));
    let drv_part = gpu_cap
        .strip_prefix("Driver ")
        .and_then(|s| s.split(',').next())
        .unwrap();
    assert_eq!(drv_part.chars().count(), GPU_DRIVER_MAX_CHARS);
    assert!(drv_part.ends_with('…'));
    assert!(gpu_cap.contains(&usize::MAX.to_string()));

    let (_, zero_cap) = format_gpu_display("GPU", "card0", "amdgpu", 0, UiLocale::ZhCn);
    assert_eq!(zero_cap, "驱动 amdgpu");

    let niri = format_niri_version_display(Some(&over));
    let niri_tok = niri.strip_prefix("Niri ").unwrap();
    assert_eq!(niri_tok.chars().count(), NIRI_VERSION_MAX_CHARS);
    assert!(niri_tok.ends_with('…'));

    for loc in UiLocale::ALL {
        validate_single_language_copy(loc, &format_cpu_model_display(None, loc)).unwrap();
        let (_, cap_single) = format_gpu_display("GPU", "card0", "drv", 1, loc);
        let (_, cap_multi) = format_gpu_display("GPU", "card0", "drv", 3, loc);
        // Strip the machine-provided driver token before asserting copy purity.
        validate_single_language_copy(loc, &cap_single.replace("drv", "")).unwrap();
        validate_single_language_copy(loc, &cap_multi.replace("drv", "")).unwrap();
        validate_single_language_copy(loc, &format_hostname_caption("h", loc).unwrap().replace('h', "")).unwrap();
    }
}
