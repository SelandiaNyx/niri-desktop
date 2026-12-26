//! Unit Tests for `device_tree` (Temp Sysfs, `pci.ids`/`usb.ids`, Redaction & Launch Profiles).

use super::*;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_dir(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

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
fn diagnostic_sanitizer_redacts_pii_and_network_while_preserving_pci_and_usb_ids() {
    let raw = "\
User: alice
Config: /home/alice/.config/niri/config.kdl
AltPath: /home/bob/notes.txt
Serial: SN-9988776655
SerialNumber=XYZ123456
MAC: 6C:2F:80:90:A3:7A and AA-BB-CC-DD-EE-FF
IPv4: 192.168.50.12/24 and 10.0.0.7
IPv6: fe80::1ff:fe23:4567:890a%wlan0 and 2001:db8:85a3::8a2e:370:7334/64
PCI: 0000:0a:00.0 (8086:e20b) driver xe IOMMU group 14
Kernel: 6.18.3-zen1-1-zen
USB: 3-10.4 (1532:00c5) 480 Mbps
";
    let clean = sanitize_diagnostic_text(raw, Some("alice"), Some("/home/alice"));
    assert!(!clean.contains("alice"), "username leaked: {clean}");
    assert!(!clean.contains("bob"), "other home username leaked: {clean}");
    assert!(!clean.contains("SN-9988776655"), "serial leaked: {clean}");
    assert!(!clean.contains("XYZ123456"), "serial= leaked: {clean}");
    assert!(!clean.contains("6C:2F:80:90:A3:7A"), "MAC leaked: {clean}");
    assert!(!clean.contains("AA-BB-CC-DD-EE-FF"), "hyphen MAC leaked: {clean}");
    assert!(!clean.contains("192.168.50.12"), "IPv4 leaked: {clean}");
    assert!(!clean.contains("10.0.0.7"), "IPv4 leaked: {clean}");
    assert!(!clean.contains("fe80::"), "IPv6 leaked: {clean}");
    assert!(!clean.contains("2001:db8"), "IPv6 leaked: {clean}");

    assert!(clean.contains("~/.config/niri/config.kdl"));
    assert!(clean.contains("/home/<user>/notes.txt"));
    assert!(clean.contains("<redacted-serial>"));
    assert!(clean.contains("<redacted-mac>"));
    assert!(clean.contains("<redacted-ipv4>"));
    assert!(clean.contains("<redacted-ipv6>"));
    assert!(clean.contains("0000:0a:00.0"));
    assert!(clean.contains("8086:e20b"));
    assert!(clean.contains("6.18.3-zen1-1-zen"));
    assert!(clean.contains("1532:00c5"));
}

#[test]
fn app_launch_profiles_validate_env_vars_and_roundtrip_atomically() {
    let tmp = unique_temp_dir("niridesk-launch-profiles");

    assert!(validate_env_var_name("PROTON_ENABLE_WAYLAND").is_ok());
    assert!(validate_env_var_name("_GL_SYNC_TO_VBLANK").is_ok());
    assert!(validate_env_var_name("bad_lower").is_err());
    assert!(validate_env_var_name("123BAD").is_err());
    assert!(validate_env_var_name("FOO-BAR").is_err());
    assert!(validate_env_var_name("LD_PRELOAD").is_err());
    assert!(validate_env_var_name("LD_LIBRARY_PATH").is_err());
    assert!(validate_env_var_name("BASH_ENV").is_err());
    assert!(validate_env_var_name("PATH").is_err());
    assert!(validate_env_var_value("ok_val=1").is_ok());
    assert!(validate_env_var_value("bad\nline").is_err());
    assert!(validate_env_var_value("bad\0nul").is_err());

    let mut env = BTreeMap::new();
    env.insert("DXVK_HUD".to_string(), "fps".to_string());
    let profile = AppLaunchProfile {
        gamemode: true,
        mangohud: true,
        force_wayland: true,
        custom_env: env,
    };
    set_app_launch_profile(&tmp, "steam.desktop", &profile).unwrap();

    let loaded = load_app_launch_profiles(&tmp);
    assert_eq!(loaded.get("steam.desktop"), Some(&profile));

    // Resetting to default removes entry cleanly
    set_app_launch_profile(&tmp, "steam.desktop", &AppLaunchProfile::default()).unwrap();
    assert!(!load_app_launch_profiles(&tmp).contains_key("steam.desktop"));

    // Invalid hand-edited entries in JSON are stripped safely on load
    fs::write(
        tmp.join(APP_LAUNCH_PROFILES_FILENAME),
        r#"{"evil.desktop":{"gamemode":true,"custom_env":{"LD_PRELOAD":"/tmp/evil.so","GOOD_VAR":"1","BAD\nVAR":"2"}}}"#,
    )
    .unwrap();
    let sanitized = load_app_launch_profiles(&tmp);
    let evil = sanitized.get("evil.desktop").unwrap();
    assert!(evil.gamemode);
    assert_eq!(evil.custom_env.len(), 1);
    assert_eq!(evil.custom_env.get("GOOD_VAR").map(String::as_str), Some("1"));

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
fn hardens_hwdata_utf8_boundaries_bidi_sanitization_and_profile_ids() {
    use super::pcie::split_hex_id_and_name;
    use super::sanitize_hw::for_each_hwdata_line;

    // Multi-byte UTF-8 straddling `expected_hex_len` must return `None` instead of panicking.
    assert_eq!(split_hex_id_and_name("aaaé Vendor", 4), None);
    assert_eq!(split_hex_id_and_name("80é\tVendor", 2), None);
    assert_eq!(
        split_hex_id_and_name("8086  Intel", 4),
        Some(("8086".to_string(), "Intel"))
    );

    // Oversized line (> 4096 B) is skipped without stopping subsequent valid entries.
    let mut corpus = format!("8086 {}\n", "A".repeat(4200));
    corpus.push_str("10de  NVIDIA\n");
    let mut seen = Vec::new();
    for_each_hwdata_line(std::io::Cursor::new(corpus.as_bytes()), |line| {
        seen.push(line.to_string());
        true
    });
    assert_eq!(seen, vec!["10de  NVIDIA"]);

    // `sanitize_diagnostic_text` strips all 17 canonical Bidi/format chars + ANSI escapes
    // while keeping `\n`, `\t`, PCI BDFs, and USB IDs intact.
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let dirty = format!("PCI:\t0000:01:00.0{bidi_all}\x1b[31m\nUSB: 1532:00c5\n");
    let clean = sanitize_diagnostic_text(&dirty, None, None);
    assert_eq!(clean, "PCI:\t0000:01:00.0[31m\nUSB: 1532:00c5\n");

    // PCIe / USB probes sanitize `pci.ids`/`usb.ids` names and skip Bidi-spoofed directory names.
    let tmp = unique_temp_dir("niridesk-hw-bidi");
    let pci_root = tmp.join("pci");
    let dev_dir = pci_root.join("0000:02:00.0");
    let evil_dir = pci_root.join("0000:02:00.1\u{202E}");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::create_dir_all(&evil_dir).unwrap();
    for d in [&dev_dir, &evil_dir] {
        fs::write(d.join("vendor"), "0x8086\n").unwrap();
        fs::write(d.join("device"), "0x1234\n").unwrap();
        fs::write(d.join("class"), "0x+030000\n").unwrap();
    }
    let pci_ids = tmp.join("pci.ids");
    fs::write(
        &pci_ids,
        format!("8086  Intel{bidi_all}\x07 Corp\n\t1234  Arc{bidi_all}\x1b GPU\n"),
    )
    .unwrap();
    let pcie = probe_pcie_devices_in(&pci_root, Some(&pci_ids));
    assert_eq!(pcie.len(), 1);
    assert_eq!(pcie[0].vendor_name, "Intel Corp");
    assert_eq!(pcie[0].device_name, "Arc GPU");
    assert_eq!(pcie[0].class_name, "PCI device");

    // Launch profiles reject Bidi/control `desktop_id` on both save and load.
    let prof = AppLaunchProfile {
        gamemode: true,
        ..AppLaunchProfile::default()
    };
    assert!(set_app_launch_profile(&tmp, "evil\u{202E}.desktop", &prof).is_err());
    fs::write(
        tmp.join(APP_LAUNCH_PROFILES_FILENAME),
        r#"{"evil\u202e.desktop":{"gamemode":true},"good.desktop":{"gamemode":true}}"#,
    )
    .unwrap();
    let loaded = load_app_launch_profiles(&tmp);
    assert_eq!(loaded.len(), 1);
    assert!(loaded.contains_key("good.desktop"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn pcie_and_usb_bidi_control_sanitization_and_hwdata_boundary_edges() {
    use super::pcie::normalize_4hex_id;
    use super::sanitize_hw::{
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

#[test]
fn redact_diagnostic_text_pii_and_network_edge_cases() {
    // Username word-boundary isolation and blank username noop
    let user_text = "alice (alice) user=alice malice alice_dev alice2 /home/alice/x";
    let clean_u = sanitize_diagnostic_text(user_text, Some("alice"), Some("/home/alice/"));
    assert_eq!(clean_u, "<user> (<user>) user=<user> malice alice_dev alice2 ~/x");
    assert_eq!(sanitize_diagnostic_text("plain text", Some("   "), Some("/")), "plain text");

    // Prefix home_dir boundary safety + custom non-/home path + existing `<user>`
    let home_text = "/home/al /home/alice/doc /home/bob-1.2/a /home/<user>/b /var/lib/alice/c";
    let clean_h = sanitize_diagnostic_text(home_text, None, Some("/home/al"));
    assert_eq!(clean_h, "~ /home/<user>/doc /home/<user>/a /home/<user>/b /var/lib/alice/c");
    assert_eq!(
        sanitize_diagnostic_text("/var/lib/svc/state", None, Some("/var/lib/svc")),
        "~/state"
    );

    // Serial marker matrix, already-redacted preservation, empty value, trailing newline fidelity
    let serial_raw = "\
SERIALNUMBER=AB123
serial_number: CD456
Serial Number: EF789
s/n=GH012
product_serial: IJ345
board_serial=KL678
Serial: <redacted-serial>
Serial:   ";
    let serial_clean = sanitize_diagnostic_text(serial_raw, None, None);
    assert!(!serial_clean.ends_with('\n'));
    for leaked in ["AB123", "CD456", "EF789", "GH012", "IJ345", "KL678"] {
        assert!(!serial_clean.contains(leaked), "leaked serial {leaked}: {serial_clean}");
    }
    assert_eq!(serial_clean.matches("<redacted-serial>").count(), 7);
    assert!(sanitize_diagnostic_text("S/N: Z99\n", None, None).ends_with('\n'));

    // MAC edges: mixed separator, overlong, and adjacent hex must NOT redact
    let mac_raw = "ok=aa:bb:cc:dd:ee:ff mix=AA:BB-CC:DD-EE:FF long=00:11:22:33:44:55:66 adj=f00:11:22:33:44:55";
    let mac_clean = sanitize_diagnostic_text(mac_raw, None, None);
    assert_eq!(
        mac_clean,
        "ok=<redacted-mac> mix=AA:BB-CC:DD-EE:FF long=00:11:22:33:44:55:66 adj=f00:11:22:33:44:55"
    );

    // IPv4 edges: bounds, invalid octets, CIDR `/33`, version & adjacent tokens
    let ip4_raw = "a=0.0.0.0 b=255.255.255.255 c=192.168.1.1/32 d=256.1.1.1 e=10.0.0.1/33 f=1.2.3.4foo g=v1.2.3.4 h=6.18.3 i=1.2.3.4.5";
    let ip4_clean = sanitize_diagnostic_text(ip4_raw, None, None);
    assert_eq!(
        ip4_clean,
        "a=<redacted-ipv4> b=<redacted-ipv4> c=<redacted-ipv4> d=256.1.1.1 e=<redacted-ipv4>/33 f=1.2.3.4foo g=v1.2.3.4 h=6.18.3 i=1.2.3.4.5"
    );

    // IPv6 edges: full 8-group, loopback, zone w/ hyphen+underscore, malformed double `::` / 9 groups, PCI/USB/time
    let ip6_raw = "full=2001:0db8:85a3:0000:0000:8a2e:0370:7334 lo=::1 bare=:: z=fe80::1%enp3s0_v2/64 dbl=2001::db8::1 nine=1:2:3:4:5:6:7:8:9 pci=0000:03:00.0 usb=1532:00c5 t=11:50:04";
    let ip6_clean = sanitize_diagnostic_text(ip6_raw, None, None);
    assert_eq!(
        ip6_clean,
        "full=<redacted-ipv6> lo=<redacted-ipv6> bare=:: z=<redacted-ipv6> dbl=2001::db8::1 nine=1:2:3:4:5:6:7:8:9 pci=0000:03:00.0 usb=1532:00c5 t=11:50:04"
    );

    // `render_sanitized_diagnostic_report`: empty GPU branch, IOMMU dedup, redaction across fields
    let snap = DiagnosticReportSnapshot {
        os_pretty_name: "Arch Linux\u{202E}".into(),
        kernel_release: "6.18.3-zen1-1-zen".into(),
        arch: "x86_64".into(),
        session_type: "wayland".into(),
        desktop_env: "niri".into(),
        wayland_active: true,
        niri_socket_active: false,
        mem_total_mib: 32768,
        zram_active: true,
        cpu_model: "alice host 192.168.1.9".into(),
        cpu_online_count: 8,
        cpu_p_cores: 8,
        cpu_e_cores: 0,
        cpu_ht_threads: 0,
        cpu_governor: None,
        scx_state: "disabled".into(),
        scx_ops: None,
        pipewire_lib_version: "1.4.0".into(),
        gamemoded_installed: false,
        mangohud_installed: true,
        gpus: Vec::new(),
        pcie_devices: vec![PcieDeviceInfo {
            bdf: "0000:01:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            class_code: "0x030000".into(),
            class_name: "VGA".into(),
            vendor_name: "Intel".into(),
            device_name: "Arc".into(),
            driver: Some("xe".into()),
            current_link_speed: Some("16.0 GT/s PCIe".into()),
            current_link_width: Some(8),
            runtime_status: Some("active".into()),
            iommu_group: Some(12),
        }],
        usb_devices: vec![UsbDeviceNode {
            sysfs_id: "usb1".into(),
            vendor_id: "1d6b".into(),
            product_id: "0002".into(),
            manufacturer: "Linux".into(),
            product_name: "Root Hub".into(),
            speed_mbps: None,
            power_control: "auto".into(),
            interface_drivers: Vec::new(),
            is_root_hub: true,
        }],
    };
    let report = render_sanitized_diagnostic_report(&snap, Some("alice"), Some("/home/alice"));
    assert!(report.contains("- No DRM GPUs discovered."));
    assert!(report.contains("(1 devices, 1 IOMMU groups)"));
    assert!(report.contains("[root-hub]"));
    assert!(!report.contains('\u{202E}'));
    assert!(!report.contains("alice"));
    assert!(!report.contains("192.168.1.9"));
}

#[test]
fn launch_profiles_env_var_filtering_and_validation_edge_cases() {
    use crate::system_ops::SystemOpsError;
    use std::os::unix::fs::PermissionsExt;

    // Every forbidden env var + arbitrary `LD_*` prefix returns PermissionDenied
    for forbidden in [
        "LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH", "LD_CONFIG", "LD_PROFILE",
        "LD_DYNAMIC_WEAK", "LD_DEBUG", "LD_ORIGIN_PATH", "LD_ASSUME_KERNEL", "LD_CUSTOM_HOOK",
        "GCONV_PATH", "GETCONF_DIR", "HOSTALIASES", "LOCALDOMAIN", "RES_OPTIONS", "IFS", "ENV",
        "BASH_ENV", "SHELLOPTS", "BASHOPTS", "PS4", "CDPATH", "GLOBIGNORE", "PATH", "HOME",
        "USER", "LOGNAME", "SHELL", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS",
        "WAYLAND_DISPLAY", "NIRI_SOCKET",
    ] {
        assert!(
            matches!(validate_env_var_name(forbidden), Err(SystemOpsError::PermissionDenied(_))),
            "expected PermissionDenied for {forbidden}"
        );
    }

    // Name & value length and character boundary checks
    let long_name_ok = "A".repeat(128);
    let long_name_err = "A".repeat(129);
    let long_val_ok = "x".repeat(4096);
    let long_val_err = "x".repeat(4097);
    assert!(validate_env_var_name("_").is_ok());
    assert!(validate_env_var_name("A0_Z9").is_ok());
    assert!(validate_env_var_name(&long_name_ok).is_ok());
    for bad_name in ["", "a", "FOO BAR", "FOO.BAR", "FOO=BAR", "FOO\u{202E}", "ÉVAR", long_name_err.as_str()] {
        assert!(
            matches!(validate_env_var_name(bad_name), Err(SystemOpsError::Validation(_))),
            "expected Validation error for {bad_name:?}"
        );
    }
    assert!(validate_env_var_value("").is_ok());
    assert!(validate_env_var_value("中文/路径=1").is_ok());
    assert!(validate_env_var_value(&long_val_ok).is_ok());
    for bad_val in ["a\0b", "a\x07b", "a\tb", "a\nb", "a\rb", "a\x1Bb", "a\x1Fb", "a\x7Fb", long_val_err.as_str()] {
        assert!(
            matches!(validate_env_var_value(bad_val), Err(SystemOpsError::Validation(_))),
            "expected Validation error for value len={}",
            bad_val.len()
        );
    }

    let tmp = unique_temp_dir("niridesk-launch-edges");
    assert!(load_app_launch_profiles(&tmp.join("missing")).is_empty());

    // `desktop_id` bounds: empty, slash, 257-byte, control, Bidi rejected; 256-byte & trim ok
    let prof = AppLaunchProfile { gamemode: true, ..AppLaunchProfile::default() };
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let long_id_err = "a".repeat(257);
    for bad_id in ["   ", "sub/app.desktop", "app\n.desktop", "app\x7f.desktop", long_id_err.as_str()] {
        assert!(set_app_launch_profile(&tmp, bad_id, &prof).is_err());
    }
    for ch in bidi_all.chars() {
        assert!(set_app_launch_profile(&tmp, &format!("app{ch}.desktop"), &prof).is_err());
    }
    let long_id = "a".repeat(256);
    set_app_launch_profile(&tmp, &long_id, &prof).unwrap();
    set_app_launch_profile(&tmp, "  trim.desktop  ", &prof).unwrap();
    let mode = fs::metadata(tmp.join(APP_LAUNCH_PROFILES_FILENAME)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let saved = load_app_launch_profiles(&tmp);
    assert!(saved.contains_key(&long_id));
    assert!(saved.contains_key("trim.desktop"));

    // Fault isolation on hand-edited JSON: corrupt, oversized (> 2 MiB), mixed valid/invalid
    let prof_path = tmp.join(APP_LAUNCH_PROFILES_FILENAME);
    fs::write(&prof_path, b"{not json").unwrap();
    assert!(load_app_launch_profiles(&tmp).is_empty());
    fs::write(&prof_path, vec![b' '; (2 * 1024 * 1024) + 1]).unwrap();
    assert!(load_app_launch_profiles(&tmp).is_empty());

    let over_val = "z".repeat(4097);
    let json = format!(
        r#"{{"only_evil.desktop":{{"custom_env":{{"LD_PRELOAD":"/x.so"}}}},"sub/evil.desktop":{{"gamemode":true}},"   ":{{"gamemode":true}},"ctrl\u0007.desktop":{{"gamemode":true}},"mixed.desktop":{{"mangohud":true,"custom_env":{{"NIRI_SOCKET":"/s","LD_ANY":"1","lower":"1","TAB":"a\tb","BIG":"{over_val}","GOOD":"ok"}}}}}}"#
    );
    fs::write(&prof_path, json).unwrap();
    let loaded = load_app_launch_profiles(&tmp);
    assert_eq!(loaded.len(), 1);
    let mixed = loaded.get("mixed.desktop").unwrap();
    assert!(mixed.mangohud);
    assert_eq!(mixed.custom_env.len(), 1);
    assert_eq!(mixed.custom_env.get("GOOD").map(String::as_str), Some("ok"));

    // `validate_app_launch_profile` rejects invalid env entries
    assert!(validate_app_launch_profile(&AppLaunchProfile::default()).is_ok());
    let mut bad_prof = AppLaunchProfile::default();
    bad_prof.custom_env.insert("LD_PRELOAD".into(), "/bad.so".into());
    assert!(validate_app_launch_profile(&bad_prof).is_err());

    let _ = fs::remove_dir_all(&tmp);
}
