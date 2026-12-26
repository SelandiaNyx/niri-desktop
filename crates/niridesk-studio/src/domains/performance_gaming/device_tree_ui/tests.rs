//! Pure-Rust unit tests for `device_tree_ui` filter invariants, matchers, and copy purity.
//!
//! Zero GTK/Wayland display requirement, zero hardcoded host paths, zero env mutation.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PcieDeviceInfo, UsbDeviceNode};

use super::{
    DeviceTreeFilter, format_device_tree_count_badge, pcie_matches_filter, usb_matches_filter,
};

type FilterScopeRow = (DeviceTreeFilter, bool, bool);
type MatchCase = (&'static str, DeviceTreeFilter, bool);
type BadgeCountPair = (usize, usize);

// Compile-time invariants for the filter pill ordering and count.
const _: () = {
    assert!(DeviceTreeFilter::ALL.len() == 4);
    assert!(matches!(DeviceTreeFilter::ALL[0], DeviceTreeFilter::All));
    assert!(matches!(DeviceTreeFilter::ALL[1], DeviceTreeFilter::Pcie));
    assert!(matches!(
        DeviceTreeFilter::ALL[2],
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(matches!(DeviceTreeFilter::ALL[3], DeviceTreeFilter::Usb));
};

fn sample_pcie_gpu() -> PcieDeviceInfo {
    PcieDeviceInfo {
        bdf: "0000:03:00.0".into(),
        vendor_id: "8086".into(),
        device_id: "e20b".into(),
        class_code: "0x030000".into(),
        class_name: "VGA compatible controller".into(),
        vendor_name: "Intel Corporation".into(),
        device_name: "Arc B580".into(),
        driver: Some("xe".into()),
        current_link_speed: Some("16.0 GT/s PCIe".into()),
        current_link_width: Some(8),
        runtime_status: Some("active".into()),
        iommu_group: Some(14),
    }
}

fn sample_pcie_ungrouped() -> PcieDeviceInfo {
    PcieDeviceInfo {
        bdf: "0000:00:00.0".into(),
        vendor_id: "8086".into(),
        device_id: "7d00".into(),
        class_code: "0x060000".into(),
        class_name: "Host bridge".into(),
        vendor_name: "Intel Corporation".into(),
        device_name: "Host Bridge".into(),
        driver: None,
        current_link_speed: None,
        current_link_width: None,
        runtime_status: None,
        iommu_group: None,
    }
}

fn sample_usb_device() -> UsbDeviceNode {
    UsbDeviceNode {
        sysfs_id: "3-10.4".into(),
        vendor_id: "1532".into(),
        product_id: "00c5".into(),
        manufacturer: "Razer".into(),
        product_name: "DeathAdder V3".into(),
        speed_mbps: Some("1000".into()),
        power_control: "on".into(),
        interface_drivers: vec!["usbhid".into(), "snd-usb-audio".into()],
        is_root_hub: false,
    }
}

fn sample_usb_empty_fields() -> UsbDeviceNode {
    UsbDeviceNode {
        sysfs_id: String::new(),
        vendor_id: String::new(),
        product_id: String::new(),
        manufacturer: String::new(),
        product_name: String::new(),
        speed_mbps: None,
        power_control: String::new(),
        interface_drivers: Vec::new(),
        is_root_hub: true,
    }
}

#[test]
fn device_tree_filter_labels_and_badges_obey_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for f in DeviceTreeFilter::ALL {
            let lbl = f.label(loc);
            assert!(!lbl.is_empty(), "empty label ({loc:?}): {f:?}");
            assert_eq!(lbl, lbl.trim(), "padded label ({loc:?}): {lbl:?}");
            assert!(
                !lbl.chars().any(char::is_control),
                "control char in label ({loc:?}): {lbl:?}"
            );
            assert!(
                validate_single_language_copy(loc, lbl).is_ok(),
                "filter label violation ({loc:?}): {lbl:?}"
            );
        }
        let badge = format_device_tree_count_badge(18, 6, loc);
        assert!(
            validate_single_language_copy(loc, &badge).is_ok(),
            "count badge violation ({loc:?}): {badge:?}"
        );
        let iommu = "IOMMU #14";
        assert!(
            validate_single_language_copy(loc, iommu).is_ok(),
            "IOMMU badge violation ({loc:?}): {iommu:?}"
        );
        let spd = "5000 Mbps";
        assert!(
            validate_single_language_copy(loc, spd).is_ok(),
            "Mbps badge violation ({loc:?}): {spd:?}"
        );
    }
}

#[test]
fn device_tree_filter_scope_predicates_and_uniqueness() {
    let rows: [FilterScopeRow; 4] = [
        (DeviceTreeFilter::All, true, true),
        (DeviceTreeFilter::Pcie, true, false),
        (DeviceTreeFilter::IommuGrouped, true, false),
        (DeviceTreeFilter::Usb, false, true),
    ];
    for (filter, expect_pcie, expect_usb) in rows {
        assert_eq!(filter.includes_pcie(), expect_pcie, "{filter:?} pcie");
        assert_eq!(filter.includes_usb(), expect_usb, "{filter:?} usb");
    }

    for (i, a) in DeviceTreeFilter::ALL.iter().enumerate() {
        for b in &DeviceTreeFilter::ALL[i + 1..] {
            assert_ne!(a, b);
            assert_ne!(a.label(UiLocale::ZhCn), b.label(UiLocale::ZhCn));
            assert_ne!(a.label(UiLocale::EnUs), b.label(UiLocale::EnUs));
        }
    }
}

#[test]
fn format_device_tree_count_badge_handles_boundaries_and_locale_purity() {
    let counts: [BadgeCountPair; 6] = [
        (0, 0),
        (1, 0),
        (0, 1),
        (18, 6),
        (1024, 512),
        (usize::MAX, usize::MAX),
    ];
    for (pcie_n, usb_n) in counts {
        let zh = format_device_tree_count_badge(pcie_n, usb_n, UiLocale::ZhCn);
        let en = format_device_tree_count_badge(pcie_n, usb_n, UiLocale::EnUs);
        assert_eq!(zh, format!("{pcie_n} 项 PCIe · {usb_n} 项 USB"));
        assert_eq!(en, format!("{pcie_n} PCIe · {usb_n} USB"));
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
            "zh badge violation: {zh:?}"
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
            "en badge violation: {en:?}"
        );
    }
}

#[test]
fn rows_badge_templates_obey_single_language_copy() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let count_lbl = match loc {
            UiLocale::ZhCn => format!("{} 项", 0_usize),
            UiLocale::EnUs => format!("{} devices", 0_usize),
        };
        for sample in [
            count_lbl.as_str(),
            "IOMMU #0",
            "IOMMU #4294967295",
            "5000 Mbps",
            "480 Mbps",
            "12 Mbps",
            "+3",
        ] {
            assert!(
                validate_single_language_copy(loc, sample).is_ok(),
                "row badge violation ({loc:?}): {sample:?}"
            );
        }
    }
}

#[test]
fn pcie_and_usb_filter_matchers_filter_by_iommu_driver_and_query() {
    let pcie_gpu = sample_pcie_gpu();
    let pcie_ungrouped = sample_pcie_ungrouped();
    assert!(pcie_matches_filter(
        &pcie_gpu,
        "14",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(pcie_matches_filter(&pcie_gpu, "xe", DeviceTreeFilter::Pcie));
    assert!(!pcie_matches_filter(
        &pcie_ungrouped,
        "",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(!pcie_matches_filter(&pcie_gpu, "", DeviceTreeFilter::Usb));

    let usb = sample_usb_device();
    assert!(usb_matches_filter(&usb, "usbhid", DeviceTreeFilter::Usb));
    assert!(usb_matches_filter(&usb, "1532:00c5", DeviceTreeFilter::All));
    assert!(!usb_matches_filter(&usb, "", DeviceTreeFilter::Pcie));
}

#[test]
fn pcie_matcher_covers_all_indexed_fields_links_and_group_zero() {
    let gpu = sample_pcie_gpu();
    let cases: [MatchCase; 18] = [
        ("", DeviceTreeFilter::All, true),
        ("Arc", DeviceTreeFilter::Pcie, true),
        ("INTEL", DeviceTreeFilter::Pcie, true),
        ("0000:03:00.0", DeviceTreeFilter::Pcie, true),
        ("8086:E20B", DeviceTreeFilter::Pcie, true),
        ("vga compatible", DeviceTreeFilter::Pcie, true),
        ("0x030000", DeviceTreeFilter::Pcie, true),
        ("XE", DeviceTreeFilter::Pcie, true),
        ("iommu", DeviceTreeFilter::IommuGrouped, true),
        ("#14", DeviceTreeFilter::IommuGrouped, true),
        ("iommu 14", DeviceTreeFilter::IommuGrouped, true),
        ("gen4", DeviceTreeFilter::Pcie, true),
        ("x8", DeviceTreeFilter::Pcie, true),
        ("Gen4 x8", DeviceTreeFilter::All, true),
        ("intel arc 14 xe gen4", DeviceTreeFilter::All, true),
        ("intel nonexistent", DeviceTreeFilter::All, false),
        // `runtime_status` is rendered in rows.rs and indexed in pcie_matches_filter.
        ("active", DeviceTreeFilter::All, true),
        ("suspended", DeviceTreeFilter::All, false),
    ];
    for (q, filter, expect) in cases {
        assert_eq!(
            pcie_matches_filter(&gpu, q, filter),
            expect,
            "pcie query={q:?} filter={filter:?}"
        );
    }

    // IOMMU group 0 is valid and must match `IommuGrouped`.
    let mut group_zero = sample_pcie_ungrouped();
    group_zero.iommu_group = Some(0);
    group_zero.current_link_width = Some(4);
    assert!(pcie_matches_filter(
        &group_zero,
        "#0",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(pcie_matches_filter(
        &group_zero,
        "iommu 0",
        DeviceTreeFilter::IommuGrouped
    ));
    assert!(pcie_matches_filter(
        &group_zero,
        "x4",
        DeviceTreeFilter::Pcie
    ));
    assert!(!pcie_matches_filter(
        &group_zero,
        "none",
        DeviceTreeFilter::All
    ));
    assert!(!pcie_matches_filter(
        &group_zero,
        "unbound",
        DeviceTreeFilter::All
    ));
    assert!(!pcie_matches_filter(
        &group_zero,
        "active",
        DeviceTreeFilter::All
    ));

    // Empty PCIe vendor_id + device_id must not falsely match query ":".
    let mut empty_ids = sample_pcie_ungrouped();
    empty_ids.vendor_id.clear();
    empty_ids.device_id.clear();
    empty_ids.bdf.clear();
    assert!(!pcie_matches_filter(&empty_ids, ":", DeviceTreeFilter::Pcie));
    empty_ids.vendor_id = "8086".into();
    assert!(pcie_matches_filter(
        &empty_ids,
        "8086:",
        DeviceTreeFilter::Pcie
    ));

    // Speed without width and non-standard speed fallback strings.
    let mut speed_only = sample_pcie_ungrouped();
    speed_only.current_link_speed = Some("32.0 GT/s PCIe".into());
    assert!(pcie_matches_filter(
        &speed_only,
        "gen5",
        DeviceTreeFilter::Pcie
    ));
    speed_only.current_link_speed = Some("4.0 GT/s custom".into());
    assert!(pcie_matches_filter(
        &speed_only,
        "custom",
        DeviceTreeFilter::Pcie
    ));
}

#[test]
fn usb_matcher_covers_multi_drivers_speed_power_and_empty_device() {
    let usb = sample_usb_device();
    let cases: [MatchCase; 16] = [
        ("", DeviceTreeFilter::All, true),
        ("", DeviceTreeFilter::Usb, true),
        ("", DeviceTreeFilter::Pcie, false),
        ("", DeviceTreeFilter::IommuGrouped, false),
        ("RAZER", DeviceTreeFilter::Usb, true),
        ("deathadder", DeviceTreeFilter::Usb, true),
        ("3-10.4", DeviceTreeFilter::Usb, true),
        ("1532:00C5", DeviceTreeFilter::Usb, true),
        ("snd-usb-audio", DeviceTreeFilter::Usb, true),
        ("usbhid snd-usb-audio", DeviceTreeFilter::Usb, true),
        ("1000 mbps", DeviceTreeFilter::Usb, true),
        ("on", DeviceTreeFilter::Usb, true),
        ("root", DeviceTreeFilter::Usb, false),
        ("root hub", DeviceTreeFilter::Usb, false),
        ("根集线器", DeviceTreeFilter::Usb, false),
        ("razer missing", DeviceTreeFilter::Usb, false),
    ];
    for (q, filter, expect) in cases {
        assert_eq!(
            usb_matches_filter(&usb, q, filter),
            expect,
            "usb query={q:?} filter={filter:?}"
        );
    }

    let mut empty = sample_usb_empty_fields();
    assert!(usb_matches_filter(&empty, "", DeviceTreeFilter::Usb));
    assert!(!usb_matches_filter(&empty, "", DeviceTreeFilter::Pcie));
    assert!(!usb_matches_filter(&empty, "mbps", DeviceTreeFilter::Usb));
    assert!(!usb_matches_filter(&empty, "usbhid", DeviceTreeFilter::Usb));
    // `is_root_hub == true` matches both English and Chinese Root Hub badges rendered by rows.rs.
    assert!(usb_matches_filter(&empty, "root", DeviceTreeFilter::Usb));
    assert!(usb_matches_filter(
        &empty,
        "Root Hub",
        DeviceTreeFilter::Usb
    ));
    assert!(usb_matches_filter(
        &empty,
        "根集线器",
        DeviceTreeFilter::Usb
    ));
    // Empty vendor_id + product_id must skip `":"` so query `":"` never falsely matches.
    assert!(!usb_matches_filter(&empty, ":", DeviceTreeFilter::Usb));
    empty.vendor_id = "1d6b".into();
    assert!(usb_matches_filter(&empty, "1d6b:", DeviceTreeFilter::Usb));
}

#[test]
fn matchers_handle_unicode_whitespace_bidi_controls_and_malformed_queries() {
    let gpu = sample_pcie_gpu();
    let ungrouped = sample_pcie_ungrouped();
    let usb = sample_usb_device();

    // Pure Unicode whitespace trims to empty while preserving filter scope exclusions.
    for ws in ["", "   ", "\t\r\n", "\u{00A0}", "\u{3000}", " \u{2003}\u{3000}\t"] {
        assert!(pcie_matches_filter(&gpu, ws, DeviceTreeFilter::All));
        assert!(pcie_matches_filter(&gpu, ws, DeviceTreeFilter::IommuGrouped));
        assert!(!pcie_matches_filter(
            &ungrouped,
            ws,
            DeviceTreeFilter::IommuGrouped
        ));
        assert!(!pcie_matches_filter(&gpu, ws, DeviceTreeFilter::Usb));
        assert!(usb_matches_filter(&usb, ws, DeviceTreeFilter::Usb));
        assert!(!usb_matches_filter(&usb, ws, DeviceTreeFilter::Pcie));
    }

    // Unicode whitespace splits multi-token queries cleanly.
    assert!(pcie_matches_filter(
        &gpu,
        "Intel\u{3000}Arc\u{00A0}xe",
        DeviceTreeFilter::Pcie
    ));
    assert!(usb_matches_filter(
        &usb,
        "Razer\u{3000}usbhid\t1000",
        DeviceTreeFilter::Usb
    ));

    // Format chars (ZWSP, BOM, Bidi isolates/overrides) and C0/DEL are NOT whitespace.
    let non_ws_controls = [
        "\u{200B}",
        "\u{FEFF}",
        "\u{200E}",
        "\u{200F}",
        "\u{202E}",
        "\u{2066}",
        "\u{2069}",
        "\0",
        "\x07",
        "\x1b",
        "\x7f",
        "\u{202E}xe",
        "xe\u{200B}",
    ];
    for q in non_ws_controls {
        assert!(
            !pcie_matches_filter(&gpu, q, DeviceTreeFilter::All),
            "unexpected pcie match for {q:?}"
        );
        assert!(
            !usb_matches_filter(&usb, q, DeviceTreeFilter::All),
            "unexpected usb match for {q:?}"
        );
    }

    // Synthetic device containing Bidi/control bytes still matches safely without panicking.
    let mut odd_gpu = sample_pcie_gpu();
    odd_gpu.device_name = "Arc\u{202E}B580\0Test".into();
    assert!(pcie_matches_filter(
        &odd_gpu,
        "\u{202E}",
        DeviceTreeFilter::Pcie
    ));
    assert!(pcie_matches_filter(
        &odd_gpu,
        "\0",
        DeviceTreeFilter::Pcie
    ));

    // Prefix markers `"0x"` and `"#"` match PCIe class code / IOMMU label, not USB or ungrouped `#`.
    assert!(pcie_matches_filter(&gpu, "0x", DeviceTreeFilter::All));
    assert!(!usb_matches_filter(&usb, "0x", DeviceTreeFilter::All));
    assert!(pcie_matches_filter(&gpu, "#", DeviceTreeFilter::All));
    assert!(!pcie_matches_filter(&ungrouped, "#", DeviceTreeFilter::All));
    assert!(!usb_matches_filter(&usb, "#", DeviceTreeFilter::All));

    // Malformed / metacharacter / CJK / emoji / case-expanding / very long queries never panic.
    let long_query = "a".repeat(4096);
    let malformed = [
        ":::",
        "\"'",
        "%s%n$(id)",
        "../../etc",
        ".*+?^${}()|[]",
        "测试设备",
        "🎮🔥",
        "ß",
        "İ",
        long_query.as_str(),
    ];
    for q in malformed {
        assert!(
            !pcie_matches_filter(&gpu, q, DeviceTreeFilter::All),
            "unexpected pcie match for {q:?}"
        );
        assert!(
            !usb_matches_filter(&usb, q, DeviceTreeFilter::All),
            "unexpected usb match for {q:?}"
        );
    }
}
