//! Unit tests for `hero_overview` procfs parsers, GPU selection, copy purity, and deep links.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::GpuDeviceInfo;

use super::probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, pick_primary_gpu, usage_caption,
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
