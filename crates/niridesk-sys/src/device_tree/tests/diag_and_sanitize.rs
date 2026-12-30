//! Diagnostic redaction, Bidi/control sanitization, and app launch profile tests.

use crate::fs_safe::transaction::PrivateStage;
use super::super::*;
use std::collections::BTreeMap;
use std::fs;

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
    let tmp_guard = PrivateStage::in_runtime("launch-profiles").unwrap();
    let tmp = tmp_guard.path().to_owned();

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
}

#[test]
fn hardens_hwdata_utf8_boundaries_bidi_sanitization_and_profile_ids() {
    use super::super::pcie::split_hex_id_and_name;
    use super::super::sanitize_hw::for_each_hwdata_line;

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
    let tmp_guard = PrivateStage::in_runtime("hw-bidi").unwrap();
    let tmp = tmp_guard.path().to_owned();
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
        cpu_model: "alice host 192.168.1.9 /home/alice/capture".into(),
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
    assert!(report.contains("# NiriDesk Sanitized Diagnostic Report"));
    assert!(report.contains("## PCIe & IOMMU Topology"));
    assert!(report.contains("## USB Topology"));
    assert!(!report.contains("/home/alice"));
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

    let tmp_guard = PrivateStage::in_runtime("launch-edges").unwrap();
    let tmp = tmp_guard.path().to_owned();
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
}
