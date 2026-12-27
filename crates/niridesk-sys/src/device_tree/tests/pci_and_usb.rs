//! PCIe & USB sysfs probe, `pci.ids`/`usb.ids` lookup, and hardware-text boundary tests.

use super::super::*;
use super::unique_temp_dir;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn pcie_probe_reads_sysfs_iommu_driver_link_and_pci_ids_with_graceful_fallback() {
    let tmp = unique_temp_dir("niridesk-pcie-test");
    let pci_root = tmp.join("sys_pci");
    fs::create_dir_all(&pci_root).unwrap();

    // Device 1: Discrete GPU with link speed/width, driver symlink, iommu_group symlink
    let gpu_dir = pci_root.join("0000:01:00.0");
    fs::create_dir_all(gpu_dir.join("power")).unwrap();
    fs::write(gpu_dir.join("vendor"), "0x8086\n").unwrap();
    fs::write(gpu_dir.join("device"), "0xe20b\n").unwrap();
    fs::write(gpu_dir.join("class"), "0x030000\n").unwrap();
    fs::write(gpu_dir.join("current_link_speed"), "16.0 GT/s PCIe\n").unwrap();
    fs::write(gpu_dir.join("current_link_width"), "8\n").unwrap();
    fs::write(gpu_dir.join("power/runtime_status"), "active\n").unwrap();
    symlink("../../../bus/pci/drivers/xe", gpu_dir.join("driver")).unwrap();
    symlink("../../../kernel/iommu_groups/14", gpu_dir.join("iommu_group")).unwrap();

    // Device 2: NVMe with unknown vendor/device -> graceful hex fallback
    let nvme_dir = pci_root.join("0000:04:00.0");
    fs::create_dir_all(nvme_dir.join("power")).unwrap();
    fs::write(nvme_dir.join("vendor"), "0x144d\n").unwrap();
    fs::write(nvme_dir.join("device"), "0xa80c\n").unwrap();
    fs::write(nvme_dir.join("class"), "0x010802\n").unwrap();
    fs::write(nvme_dir.join("current_link_speed"), "Unknown\n").unwrap();
    fs::write(nvme_dir.join("current_link_width"), "0\n").unwrap();
    fs::write(nvme_dir.join("power/runtime_status"), "suspended\n").unwrap();
    symlink("../../../bus/pci/drivers/nvme", nvme_dir.join("driver")).unwrap();
    symlink("../../../kernel/iommu_groups/15", nvme_dir.join("iommu_group")).unwrap();

    let pci_ids = tmp.join("pci.ids");
    fs::write(
        &pci_ids,
        "\
# sample pci.ids
8086  Intel Corporation
\te20b  Battlemage G21 [Arc B580]
\t\t8086 1100  Arc B580 Limited Edition
C 03  Display controller
\t00  VGA compatible controller
",
    )
    .unwrap();

    let found = probe_pcie_devices_in(&pci_root, Some(&pci_ids));
    assert_eq!(found.len(), 2);

    let gpu = &found[0];
    assert_eq!(gpu.bdf, "0000:01:00.0");
    assert_eq!(gpu.vendor_id, "8086");
    assert_eq!(gpu.device_id, "e20b");
    assert_eq!(gpu.vendor_name, "Intel Corporation");
    assert_eq!(gpu.device_name, "Battlemage G21 [Arc B580]");
    assert_eq!(gpu.class_name, "VGA compatible controller");
    assert_eq!(gpu.driver.as_deref(), Some("xe"));
    assert_eq!(gpu.iommu_group, Some(14));
    assert_eq!(gpu.link_summary().as_deref(), Some("Gen4 x8"));
    assert_eq!(gpu.runtime_status.as_deref(), Some("active"));

    let nvme = &found[1];
    assert_eq!(nvme.vendor_name, "Vendor 144d");
    assert_eq!(nvme.device_name, "Device 144d:a80c");
    assert_eq!(nvme.class_name, "Non-Volatile memory controller (NVMe)");
    assert_eq!(nvme.driver.as_deref(), Some("nvme"));
    assert_eq!(nvme.iommu_group, Some(15));
    assert_eq!(nvme.link_summary(), None);

    // Missing pci.ids must fall back cleanly without failing
    let fallback_only = probe_pcie_devices_in(&pci_root, Some(&tmp.join("missing.ids")));
    assert_eq!(fallback_only[0].vendor_name, "Vendor 8086");
    assert_eq!(fallback_only[0].device_name, "Device 8086:e20b");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn usb_probe_skips_colon_interfaces_aggregates_drivers_and_uses_usb_ids_fallback() {
    let tmp = unique_temp_dir("niridesk-usb-test");
    let usb_root = tmp.join("sys_usb");
    fs::create_dir_all(&usb_root).unwrap();

    // USB peripheral 3-10.4 with child interface drivers in both sibling & nested layouts
    let dev_dir = usb_root.join("3-10.4");
    fs::create_dir_all(dev_dir.join("power")).unwrap();
    fs::write(dev_dir.join("idVendor"), "1532\n").unwrap();
    fs::write(dev_dir.join("idProduct"), "00c5\n").unwrap();
    fs::write(dev_dir.join("speed"), "1000\n").unwrap();
    fs::write(dev_dir.join("power/control"), "on\n").unwrap();
    // Nested interface dir
    let nested_iface = dev_dir.join("3-10.4:1.0");
    fs::create_dir_all(&nested_iface).unwrap();
    symlink("../../../../../bus/usb/drivers/usbhid", nested_iface.join("driver")).unwrap();
    // Top-level interface dir (must be skipped as device, driver aggregated!)
    let sibling_iface = usb_root.join("3-10.4:1.1");
    fs::create_dir_all(&sibling_iface).unwrap();
    symlink("../../../../../bus/usb/drivers/snd-usb-audio", sibling_iface.join("driver"))
        .unwrap();

    // Root hub usb1
    let hub_dir = usb_root.join("usb1");
    fs::create_dir_all(hub_dir.join("power")).unwrap();
    fs::write(hub_dir.join("idVendor"), "1d6b\n").unwrap();
    fs::write(hub_dir.join("idProduct"), "0002\n").unwrap();
    fs::write(hub_dir.join("manufacturer"), "Linux 6.18.0 xhci-hcd\n").unwrap();
    fs::write(hub_dir.join("product"), "xHCI Host Controller\n").unwrap();
    fs::write(hub_dir.join("speed"), "480\n").unwrap();
    fs::write(hub_dir.join("power/control"), "auto\n").unwrap();

    let usb_ids = tmp.join("usb.ids");
    fs::write(
        &usb_ids,
        "\
1532  Razer USA, Ltd
\t00c5  DeathAdder V3 HyperSpeed
C 03  Human Interface Device
\t01  Boot Interface Subclass
",
    )
    .unwrap();

    let nodes = probe_usb_tree_in(&usb_root, Some(&usb_ids));
    assert_eq!(nodes.len(), 2);

    let mouse = &nodes[0];
    assert_eq!(mouse.sysfs_id, "3-10.4");
    assert!(!mouse.is_root_hub);
    assert_eq!(mouse.manufacturer, "Razer USA, Ltd");
    assert_eq!(mouse.product_name, "DeathAdder V3 HyperSpeed");
    assert_eq!(mouse.speed_mbps.as_deref(), Some("1000"));
    assert_eq!(mouse.power_control, "on");
    assert_eq!(
        mouse.interface_drivers,
        vec!["snd-usb-audio".to_string(), "usbhid".to_string()]
    );

    let hub = &nodes[1];
    assert_eq!(hub.sysfs_id, "usb1");
    assert!(hub.is_root_hub);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn probes_live_host_pcie_usb_and_sanitized_report_readonly() {
    let pcie = probe_pcie_devices();
    let host_has_pcie = fs::read_dir("/sys/bus/pci/devices")
        .ok()
        .is_some_and(|mut it| it.next().is_some());
    if host_has_pcie {
        assert!(!pcie.is_empty(), "expected live host PCIe devices");
    }
    let usb = probe_usb_tree();
    // Headless VMs and CI containers frequently have no USB host controllers.
    let host_has_usb = fs::read_dir("/sys/bus/usb/devices").ok().is_some_and(|it| {
        it.flatten()
            .any(|entry| entry.path().join("idVendor").is_file())
    });
    if host_has_usb {
        assert!(!usb.is_empty(), "expected live host USB nodes");
    }

    let report = generate_sanitized_diagnostic_report();
    assert!(report.contains("# NiriDesk Sanitized Diagnostic Report"));
    assert!(report.contains("## PCIe & IOMMU Topology"));
    assert!(report.contains("## USB Topology"));
    if let Ok(home) = env::var("HOME")
        && !home.trim().is_empty()
        && home != "/"
    {
        assert!(
            !report.contains(&home),
            "sanitized report leaked HOME path: {home}"
        );
    }
}

#[test]
fn pcie_and_usb_bidi_control_sanitization_and_hwdata_boundary_edges() {
    use super::super::pcie::normalize_4hex_id;
    use super::super::sanitize_hw::{
        for_each_hwdata_line, sanitize_hw_text, strip_bidi_and_non_layout_controls,
    };

    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

    // `sanitize_hw_text`: zero cap, Bidi/control stripping, whitespace-before-control, trailing trim
    assert_eq!(sanitize_hw_text("Intel", 0), "");
    assert_eq!(
        sanitize_hw_text(&format!("\t  A{bidi_all}\n\r\x0B\x0CB\x07\x1B\x7F\u{009B}C  "), 64),
        "A BC"
    );
    assert_eq!(sanitize_hw_text("éééé", 3), "ééé");
    assert_eq!(sanitize_hw_text("A  B", 2), "A");

    // `strip_bidi_and_non_layout_controls`: strips Bidi + C0/C1/DEL/NEL, keeps `\n` and `\t`
    let stripped = strip_bidi_and_non_layout_controls(&format!(
        "L1\t{bidi_all}\x00\x07\r\x0B\x0C\x1B\x7F\u{0085}\u{009B}\nL2"
    ));
    assert_eq!(stripped, "L1\t\nL2");

    // `normalize_4hex_id` and `for_each_hwdata_line` (invalid UTF-8 skipped + early stop)
    assert_eq!(normalize_4hex_id("0X10DE\n").as_deref(), Some("10de"));
    assert_eq!(normalize_4hex_id("0x80"), None);
    assert_eq!(normalize_4hex_id("0xZZZZ"), None);
    let mut raw_hw = b"8086  \xFF\xFE bad\n10de  NVIDIA\n1002  AMD\n".to_vec();
    raw_hw.extend_from_slice(b"144d  Samsung\n");
    let mut seen = Vec::new();
    for_each_hwdata_line(std::io::Cursor::new(&raw_hw), |line| {
        seen.push(line.to_string());
        !line.starts_with("1002")
    });
    assert_eq!(seen, vec!["10de  NVIDIA", "1002  AMD"]);

    // PCIe link_summary branches, speed-to-Gen mapping, non-numeric iommu, invalid vendor skip
    let make_pci = |speed: Option<&str>, width: Option<u32>| PcieDeviceInfo {
        bdf: "0000:05:00.0".into(),
        vendor_id: "10de".into(),
        device_id: "2684".into(),
        class_code: "0x030000".into(),
        class_name: "VGA compatible controller".into(),
        vendor_name: "NVIDIA".into(),
        device_name: "GPU".into(),
        driver: None,
        current_link_speed: speed.map(str::to_string),
        current_link_width: width,
        runtime_status: None,
        iommu_group: None,
    };
    assert_eq!(make_pci(Some("2.5 GT/s PCIe"), Some(1)).link_summary().as_deref(), Some("Gen1 x1"));
    assert_eq!(make_pci(Some("5.0 GT/s PCIe"), Some(4)).link_summary().as_deref(), Some("Gen2 x4"));
    assert_eq!(make_pci(Some("8.0 GT/s PCIe"), Some(8)).link_summary().as_deref(), Some("Gen3 x8"));
    assert_eq!(make_pci(Some("32.0 GT/s PCIe"), None).link_summary().as_deref(), Some("Gen5"));
    assert_eq!(make_pci(Some("64.0 GT/s PCIe"), Some(16)).link_summary().as_deref(), Some("Gen6 x16"));
    assert_eq!(make_pci(Some("128.0 GT/s"), Some(4)).link_summary().as_deref(), Some("128.0 GT/s x4"));
    assert_eq!(make_pci(None, Some(8)).link_summary().as_deref(), Some("x8"));
    assert_eq!(make_pci(None, None).link_summary(), None);

    let tmp = unique_temp_dir("niridesk-hw-edges");
    let pci_root = tmp.join("pci");
    let good_pci = pci_root.join("0000:06:00.0");
    let bad_vendor_pci = pci_root.join("0000:06:00.1");
    fs::create_dir_all(good_pci.join("power")).unwrap();
    fs::create_dir_all(&bad_vendor_pci).unwrap();
    fs::write(good_pci.join("vendor"), "0x10de\n").unwrap();
    fs::write(good_pci.join("device"), "0x2684\n").unwrap();
    fs::write(good_pci.join("class"), "0x039900\n").unwrap();
    fs::write(good_pci.join("current_link_speed"), format!("32.0 GT/s PCIe{bidi_all}\x07\n")).unwrap();
    fs::write(good_pci.join("current_link_width"), "16\n").unwrap();
    fs::write(good_pci.join("power/runtime_status"), "unsupported\n").unwrap();
    symlink("../../../kernel/iommu_groups/not-a-num", good_pci.join("iommu_group")).unwrap();
    fs::write(bad_vendor_pci.join("vendor"), "0xZZ\n").unwrap();
    fs::write(bad_vendor_pci.join("device"), "0x2684\n").unwrap();
    let pci_ids = tmp.join("pci.ids");
    fs::write(&pci_ids, "C 03  Display controller\n").unwrap();
    let pcie = probe_pcie_devices_in(&pci_root, Some(&pci_ids));
    assert_eq!(pcie.len(), 1);
    assert_eq!(pcie[0].class_name, "Display controller");
    assert_eq!(pcie[0].link_summary().as_deref(), Some("Gen5 x16"));
    assert_eq!(pcie[0].iommu_group, None);
    assert_eq!(pcie[0].runtime_status.as_deref(), Some("unsupported"));

    // USB: Bidi/control dirs skipped, `:` interface skipped, `usb.ids` section tags stop parsing,
    // dirty names sanitized, `1d6b` marks root hub regardless of sysfs_id, missing ids fall back
    let usb_root = tmp.join("usb");
    let clean_usb = usb_root.join("3-5");
    let dirty_dir = usb_root.join("3-6\u{202E}");
    let ctrl_dir = usb_root.join("3-7\x07");
    let iface_dir = usb_root.join("3-5:1.0");
    let linux_hub = usb_root.join("9-0");
    let unknown_usb = usb_root.join("4-1");
    for d in [&clean_usb, &dirty_dir, &ctrl_dir, &iface_dir, &linux_hub, &unknown_usb] {
        fs::create_dir_all(d).unwrap();
    }
    for d in [&dirty_dir, &ctrl_dir, &iface_dir] {
        fs::write(d.join("idVendor"), "1234\n").unwrap();
        fs::write(d.join("idProduct"), "5678\n").unwrap();
    }
    fs::write(clean_usb.join("idVendor"), "046d\n").unwrap();
    fs::write(clean_usb.join("idProduct"), "c52b\n").unwrap();
    fs::write(clean_usb.join("manufacturer"), format!("Logi{bidi_all}\x1b tech\n")).unwrap();
    fs::write(linux_hub.join("idVendor"), "1d6b\n").unwrap();
    fs::write(linux_hub.join("idProduct"), "0003\n").unwrap();
    fs::write(unknown_usb.join("idVendor"), "abcd\n").unwrap();
    fs::write(unknown_usb.join("idProduct"), "ef01\n").unwrap();

    let usb_ids = tmp.join("usb.ids");
    fs::write(
        &usb_ids,
        format!("046d  Logitech\n\tc52b  Unifying{bidi_all}\x7f Receiver\nHID 01  StopHere\nabcd  MustNotMatch\n\tef01  MustNotMatch\n"),
    )
    .unwrap();
    let usb = probe_usb_tree_in(&usb_root, Some(&usb_ids));
    assert_eq!(usb.len(), 3);
    let logi = usb.iter().find(|n| n.sysfs_id == "3-5").unwrap();
    assert_eq!(logi.manufacturer, "Logi tech");
    assert_eq!(logi.product_name, "Unifying Receiver");
    assert_eq!(logi.power_control, "unknown");
    assert!(!logi.is_root_hub);
    let unk = usb.iter().find(|n| n.sysfs_id == "4-1").unwrap();
    assert_eq!(unk.manufacturer, "Vendor abcd");
    assert_eq!(unk.product_name, "USB abcd:ef01");
    let hub = usb.iter().find(|n| n.sysfs_id == "9-0").unwrap();
    assert!(hub.is_root_hub);

    let _ = fs::remove_dir_all(&tmp);
}
