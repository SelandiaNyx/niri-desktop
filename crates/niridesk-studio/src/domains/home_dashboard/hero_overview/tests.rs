//! Unit tests for `hero_overview` procfs parsers, GPU selection, copy purity, and deep links.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::GpuDeviceInfo;

use super::probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, pick_primary_gpu, usage_caption,
};
use super::sanitize::{
    HOSTNAME_MAX_CHARS, format_cpu_model_display, format_gpu_display, format_hostname_caption,
    format_kernel_display, format_niri_version_display, format_os_name_display,
    sanitize_display_text,
};
use super::tiles::OverviewStatKind;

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
