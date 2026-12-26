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
