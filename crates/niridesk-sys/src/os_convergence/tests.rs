//! Unit and live read-only tests for all Wave E-1 `os_convergence` backends, OOBE, and rail layout.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-osconv-test-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn snapper_parsers_restore_guards_and_coredump_scanner() {
    let csv = "config,subvolume,number,default,active,type,pre-number,date,user,cleanup,description\n\
root,/,42,no,no,pre,,2026-12-20 08:00:00,root,number,pacman -Syu\n\
root,/,43,no,no,post,42,2026-12-20 08:02:10,root,number,pacman post\n";
    let rows = parse_snapper_csv_list(csv);
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].id, rows[0].pre_id), (43, Some(42)));
    assert_eq!(rows[1].kind, "pre");

    let diff = parse_snapper_status_diff("+..... /etc/foo.conf\nc..... /etc/pacman.conf\n");
    assert_eq!(diff.len(), 2);
    assert_eq!(diff[1].path, "/etc/pacman.conf");

    assert!(validate_restore_target_path("/etc/shadow").is_err());
    assert!(validate_restore_target_path("/etc/../etc/passwd").is_err());
    assert!(validate_restore_target_path("relative/file").is_err());
    let args = build_snapper_restore_file_polkit_args("root", 42, "/etc/pacman.conf").unwrap();
    assert_eq!(args, ["snapper", "-c", "root", "undochange", "42..0", "--", "/etc/pacman.conf"]);
    assert!(build_snapper_cleanup_polkit_args("root", "number").is_ok());
    assert!(build_snapper_cleanup_polkit_args("root", "evil").is_err());

    let p1 = parse_coredump_filename("core.binder:93_2.1000.7efb9ab93f2443618ba6295b05dae92b.2314.1797289895000000.zst").unwrap();
    assert_eq!(p1, ("binder:93_2".into(), 1000, 2314, 1797289895000000));
    let p2 = parse_coredump_filename("core.niridesk_shell-.1000.d051a9286f85432a9a0eaf55f348f77d.36267.1797768944000000.zst").unwrap();
    assert_eq!((p2.0.as_str(), p2.2), ("niridesk_shell-", 36267));
    let _live = scan_coredump_dir();
}

#[test]
fn users_libc_wheel_guard_fprintd_pam_and_locale_vconsole() {
    let users = list_regular_users_and_groups();
    assert!(!users.is_empty(), "expected at least 1 regular user via libc");

    assert!(build_group_membership_polkit_args("alice", "wheel", false, 1).is_err());
    assert!(build_group_membership_polkit_args("alice", "wheel", false, 2).is_ok());
    assert!(build_group_membership_polkit_args("alice", "root", true, 2).is_err());
    assert_eq!(
        build_group_membership_polkit_args("alice", "video", true, 1).unwrap(),
        ["usermod", "-aG", "video", "--", "alice"]
    );

    let base = "#%PAM-1.0\nauth include system-auth\naccount include system-auth\n";
    let on = patch_pam_fprintd_text(base, true);
    assert_eq!(on, patch_pam_fprintd_text(&on, true));
    assert!(on.contains("pam_fprintd.so # niridesk-fprintd"));
    assert!(!patch_pam_fprintd_text(&on, false).contains("pam_fprintd.so"));

    let rendered = render_kv_conf_lossless(
        "# System locale\nLANG=en_US.UTF-8\nLC_TIME=en_GB.UTF-8\n",
        &[("LANG", "zh_CN.UTF-8")],
    )
    .unwrap();
    assert!(rendered.contains("LANG=zh_CN.UTF-8") && rendered.contains("LC_TIME=en_GB.UTF-8") && rendered.contains("# System locale"));
    assert!(render_kv_conf_lossless("", &[("LANG", "en_US;rm -rf /")]).is_err());

    let td = TempDirGuard::new("etc");
    fs::write(td.0.join("locale.conf"), "LANG=en_US.UTF-8\n").unwrap();
    fs::write(td.0.join("vconsole.conf"), "KEYMAP=us\nFONT=ter-v16n\n").unwrap();
    let parsed = read_system_locale_vconsole_in(&td.0);
    assert_eq!((parsed.lang.as_str(), parsed.keymap.as_str(), parsed.console_font.as_str()), ("en_US.UTF-8", "us", "ter-v16n"));
}

#[tokio::test]
async fn firmware_and_thunderbolt_usb_trust_redaction() {
    let td = TempDirGuard::new("trust");
    let tb = td.0.join("tb/0-1");
    fs::create_dir_all(&tb).unwrap();
    fs::write(tb.join("authorized"), "1\n").unwrap();
    fs::write(tb.join("device_name"), "CalDigit TS4\n").unwrap();
    fs::write(tb.join("vendor_name"), "CalDigit\n").unwrap();
    fs::write(tb.join("unique_id"), "a1b2c3d4-0000-1111-2222-deadbeefcafe\n").unwrap();

    let usb = td.0.join("usb/1-2");
    fs::create_dir_all(&usb).unwrap();
    fs::write(usb.join("idVendor"), "1050\n").unwrap();
    fs::write(usb.join("idProduct"), "0407\n").unwrap();
    fs::write(usb.join("product"), "YubiKey\n").unwrap();
    fs::write(usb.join("authorized"), "1\n").unwrap();

    let devs = scan_bus_trust_devices_in(&td.0.join("tb"), &td.0.join("usb"));
    assert_eq!(devs.len(), 2);
    assert_eq!((devs[0].bus.as_str(), devs[0].id_tag.as_str()), ("Thunderbolt", "…cafe"));
    assert_eq!(devs[1].id_tag, "1050:0407");
    let _fw = probe_fwupd_status().await;
}

#[tokio::test]
async fn media_privacy_v4l2_alsa_and_camera_block_conf() {
    let td = TempDirGuard::new("privacy");
    let v4l2 = td.0.join("v4l2/video0");
    fs::create_dir_all(&v4l2).unwrap();
    fs::write(v4l2.join("name"), "Integrated Camera\n").unwrap();
    assert_eq!(scan_v4l2_cameras_in(&td.0.join("v4l2")), vec!["Integrated Camera"]);

    let sub = td.0.join("asound/card1/pcm0c/sub0");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("status"), "state: RUNNING\nowner_pid   : 4242\n").unwrap();
    let proc_dir = td.0.join("proc/4242");
    fs::create_dir_all(&proc_dir).unwrap();
    fs::write(proc_dir.join("comm"), "firefox\n").unwrap();
    let mics = scan_alsa_capture_in(&td.0.join("asound"), &td.0.join("proc"));
    assert_eq!(mics.len(), 1);
    assert_eq!((mics[0].pid, mics[0].comm.as_str()), (4242, "firefox"));
    assert!(render_camera_block_conf().contains("blacklist uvcvideo"));
    let _snap = probe_media_privacy_snapshot().await;
}

#[tokio::test]
async fn cups_ipp_encode_parse_and_missing_socket_graceful() {
    let req = encode_ipp_request(0x4002, 42, &[]);
    assert_eq!((req[0], req[1]), (2, 0));
    assert_eq!(u16::from_be_bytes([req[2], req[3]]), 0x4002);
    assert_eq!(*req.last().unwrap(), 0x03);

    let mut resp = vec![2, 0, 0, 0, 0, 0, 0, 42, 0x04];
    for (tag, name, val) in [
        (0x42_u8, "printer-name", b"Office_Laser".as_slice()),
        (0x41, "printer-info", b"Studio LaserJet".as_slice()),
        (0x23, "printer-state", &3_u32.to_be_bytes()),
        (0x22, "printer-is-accepting-jobs", &[1]),
        (0x21, "marker-levels", &75_u32.to_be_bytes()),
    ] {
        resp.push(tag);
        resp.extend_from_slice(&(name.len() as u16).to_be_bytes());
        resp.extend_from_slice(name.as_bytes());
        resp.extend_from_slice(&(val.len() as u16).to_be_bytes());
        resp.extend_from_slice(val);
    }
    resp.push(0x03);
    let parsed = parse_ipp_response(&resp).expect("valid synthetic IPP response");
    assert_eq!((parsed.status_code, parsed.request_id, parsed.groups.len()), (0, 42, 1));
    assert!(validate_cups_printer_name("Office_Laser-1").is_ok());
    assert!(validate_cups_printer_name("../bad").is_err());

    let missing = probe_cups_snapshot_at(&PathBuf::from("/nonexistent/cups.sock")).await;
    assert!(!missing.cups_available && missing.printers.is_empty());
}

#[test]
fn acpi_and_usb_wakeup_parsers_and_rule_renderers() {
    let sample = "Device\tS-state\t  Status   Sysfs node\nXHC\t  S3\t*enabled   pci:0000:00:14.0\nGLAN\t  S4\t*disabled  pci:0000:00:1f.6\n";
    let acpi = parse_proc_acpi_wakeup(sample);
    assert_eq!(acpi.len(), 2);
    assert_eq!(acpi[0].device, "XHC");
    assert!(acpi[0].enabled && !acpi[1].enabled);

    let td = TempDirGuard::new("wakeup");
    let dev = td.0.join("usb/1-3");
    fs::create_dir_all(dev.join("power")).unwrap();
    fs::write(dev.join("power/wakeup"), "enabled\n").unwrap();
    fs::write(dev.join("idVendor"), "1532\n").unwrap();
    fs::write(dev.join("idProduct"), "00c5\n").unwrap();
    fs::write(dev.join("manufacturer"), "Razer\n").unwrap();
    fs::write(dev.join("product"), "DeathAdder V3\n").unwrap();
    let usb = scan_usb_wakeup_sources_in(&td.0.join("usb"));
    assert_eq!(usb.len(), 1);
    assert_eq!(usb[0].label, "Razer DeathAdder V3");
    assert!(usb[0].enabled);

    assert!(render_usb_wakeup_udev_rules(&[("1532".into(), "00c5".into())]).unwrap().contains("ATTR{idVendor}==\"1532\""));
    assert!(render_usb_wakeup_udev_rules(&[("bad!".into(), "00c5".into())]).is_err());
    assert!(render_acpi_wakeup_tmpfiles(&["XHC".into()]).unwrap().contains("w- /proc/acpi/wakeup - - - - XHC"));
    assert!(render_acpi_wakeup_tmpfiles(&["xhc;evil".into()]).is_err());
    let _live = probe_wakeup_sources();
}

#[test]
fn accessibility_presets_state_baseline_and_gtk_ini_patching() {
    let td = TempDirGuard::new("a11y");
    let state_path = td.0.join("accessibility.json");
    let niri_dir = td.0.join("niri");
    let gtk3 = td.0.join("gtk3/settings.ini");
    let gtk4 = td.0.join("gtk4/settings.ini");
    fs::create_dir_all(niri_dir.join("conf")).unwrap();
    fs::create_dir_all(gtk3.parent().unwrap()).unwrap();
    fs::create_dir_all(gtk4.parent().unwrap()).unwrap();
    fs::write(&gtk4, "[Settings]\ngtk-enable-animations=1\n").unwrap();
    fs::write(niri_dir.join("conf/input.kdl"), "cursor {\n    xcursor-theme \"Adwaita\"\n    xcursor-size 24\n}\n").unwrap();

    let init = probe_accessibility_state_in(&state_path, &niri_dir, Some(&gtk4));
    assert_eq!(init.cursor_size, 24);
    assert!(!init.gtk_animations_disabled && !init.has_baseline);

    let hc = AccessibilityPreset::HighContrastLarge.to_state();
    assert!(hc.high_contrast && hc.cursor_size == 48 && hc.reduced_motion);
    let applied = apply_accessibility_state_in(&state_path, &niri_dir, Some(&gtk3), Some(&gtk4), &hc, false).unwrap();
    assert!(applied.has_baseline);
    assert_eq!(applied.matching_preset(), Some(AccessibilityPreset::HighContrastLarge));
    let g4_after = fs::read_to_string(&gtk4).unwrap();
    assert!(g4_after.contains("gtk-enable-animations=0") && g4_after.contains("gtk-cursor-theme-size=48"));
    assert!(fs::read_to_string(niri_dir.join("conf/input.kdl")).unwrap().contains("xcursor-size 48"));
}

#[test]
fn power_endurance_probes_energy_charge_desktop_d3cold_and_tmpfiles() {
    let td = TempDirGuard::new("pwr-energy");
    let sys = td.0.join("sys");
    let proc = td.0.join("proc");
    for rel in [
        "class/power_supply/BAT0", "class/power_supply/AC", "class/hwmon/hwmon0",
        "class/hwmon/hwmon1/device/power", "firmware/acpi", "module/pcie_aspm/parameters",
        "class/scsi_host/host0", "devices/system/cpu/cpu0/cpufreq",
    ] {
        fs::create_dir_all(sys.join(rel)).unwrap();
    }
    fs::create_dir_all(proc.join("sys/kernel")).unwrap();
    fs::write(sys.join("class/power_supply/AC/type"), "Mains\n").unwrap();
    fs::write(sys.join("class/power_supply/AC/online"), "0\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/type"), "Battery\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/status"), "Discharging\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/capacity"), "50\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/energy_now"), "25000000\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/energy_full"), "50000000\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/energy_full_design"), "62500000\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/power_now"), "10000000\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/cycle_count"), "120\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "coretemp\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/power1_average"), "12000000\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon1/name"), "amdgpu\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon1/power1_input"), "99000000\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon1/device/power/runtime_status"), "suspended\n").unwrap();
    fs::write(sys.join("firmware/acpi/platform_profile"), "balanced\n").unwrap();
    fs::write(sys.join("firmware/acpi/platform_profile_choices"), "low-power balanced performance\n").unwrap();
    fs::write(sys.join("module/pcie_aspm/parameters/policy"), "[default] performance powersave\n").unwrap();
    fs::write(sys.join("class/scsi_host/host0/link_power_management_policy"), "med_power_with_dipm\n").unwrap();
    fs::write(sys.join("devices/system/cpu/cpu0/cpufreq/energy_performance_preference"), "balance_power\n").unwrap();
    fs::write(proc.join("sys/kernel/nmi_watchdog"), "0\n").unwrap();

    let snap = probe_power_endurance_in(&sys, &proc, &td.0.join("missing.conf"));
    assert_eq!(snap.ac_online, Some(false));
    let bat = snap.battery.expect("BAT0 present");
    assert_eq!((bat.capacity_percent, bat.cycle_count, bat.estimated_minutes), (50, Some(120), Some(150)));
    assert!((bat.power_watts.unwrap() - 10.0).abs() < 0.01);
    assert!((bat.health_percent.unwrap() - 80.0).abs() < 0.1);
    assert_eq!(snap.power_rails.len(), 1, "suspended dGPU hwmon must be skipped");
    assert_eq!(snap.pcie_aspm_policy.as_deref(), Some("default"));
    assert_eq!(snap.nmi_watchdog_enabled, Some(false));
    assert!(validate_platform_profile("low-power", &snap.platform_profile_choices).is_ok());
    assert!(validate_platform_profile("turbo;evil", &snap.platform_profile_choices).is_err());

    let tf = render_power_tune_tmpfiles_conf(PowerSavingPreset::MaxEndurance, &sys);
    assert!(tf.contains("powersupersave") && tf.contains("min_power") && tf.contains("energy_performance_preference"));

    let td2 = TempDirGuard::new("pwr-charge");
    let sys2 = td2.0.join("sys");
    fs::create_dir_all(sys2.join("class/power_supply/BAT1")).unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/type"), "Battery\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/status"), "Charging\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/capacity"), "50\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/voltage_now"), "12000000\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/charge_now"), "2000000\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/charge_full"), "4000000\n").unwrap();
    fs::write(sys2.join("class/power_supply/BAT1/current_now"), "2000000\n").unwrap();
    let b2 = probe_power_endurance_in(&sys2, &proc, &td2.0.join("missing.conf")).battery.expect("BAT1 present");
    assert_eq!(b2.estimated_minutes, Some(60));
    assert!((b2.power_watts.unwrap() - 24.0).abs() < 0.01);

    let td3 = TempDirGuard::new("pwr-desktop");
    assert!(probe_power_endurance_in(&td3.0.join("sys"), &proc, &td3.0.join("missing.conf")).battery.is_none());
}

#[test]
fn rail_layout_config_sanitizes_persists_formats_clock_and_probes_safely() {
    use niridesk_ipc::UiLocale;
    use std::net::TcpListener;
    use std::os::unix::fs::symlink;

    let td = TempDirGuard::new("rail-layout");
    let cfg_path = td.0.join("rail-layout.json");
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), RailLayoutConfig::default());
    fs::write(&cfg_path, "{broken json").unwrap();
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), RailLayoutConfig::default());

    let raw = RailLayoutConfig {
        clock_format: RailClockFormat::Clock12h,
        show_lunar_in_clock: true,
        show_workspaces: false,
        end_controls_order: vec![RailControlSlot::Notifications, RailControlSlot::Volume, RailControlSlot::Notifications],
        capsules: (0..6)
            .map(|i| DeclarativeStatusCapsule {
                id: format!("cap_{i}"), label: format!("L{i}"), enabled: true,
                interval_secs: if i == 0 { 1 } else { 999 }, hide_when_inactive: false,
                probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 + i },
            })
            .collect(),
        ..RailLayoutConfig::default()
    };
    let saved = raw.save_to(&cfg_path).unwrap();
    assert_eq!(saved.end_controls_order.len(), RailControlSlot::CANONICAL.len());
    assert_eq!((saved.end_controls_order[0], saved.end_controls_order[1]), (RailControlSlot::Notifications, RailControlSlot::Volume));
    assert_eq!(saved.capsules.len(), MAX_DECLARATIVE_CAPSULES);
    assert_eq!((saved.capsules[0].interval_secs, saved.capsules[1].interval_secs), (MIN_CAPSULE_INTERVAL_SECS, MAX_CAPSULE_INTERVAL_SECS));
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), saved);

    for fmt in RailClockFormat::ALL {
        for show_lunar in [false, true] {
            let zh = format_rail_clock(2026, 12, 22, 2, 16, 42, UiLocale::ZhCn, fmt, show_lunar);
            let en = format_rail_clock(2026, 12, 22, 2, 16, 42, UiLocale::EnUs, fmt, show_lunar);
            assert!(!zh.inline_text.is_empty());
            assert!(!en.inline_text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "EnUs inline CJK: {}", en.inline_text);
            assert!(!en.tooltip_date.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "EnUs tooltip CJK: {}", en.tooltip_date);
            assert!(!zh.inline_text.chars().any(|c| c.is_ascii_alphabetic()), "ZhCn inline Latin: {}", zh.inline_text);
            if show_lunar {
                assert!(zh.tooltip_date.contains("农历") && en.tooltip_date.contains("L11/"));
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let live_port = listener.local_addr().unwrap().port();
    let up_cap = DeclarativeStatusCapsule {
        id: "api".into(), label: "API".into(), enabled: true, interval_secs: 10,
        hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: live_port },
    };
    assert!(evaluate_declarative_capsule_in(&up_cap, &td.0, &[], false).active);
    drop(listener);
    let mut closed_confirmed = !evaluate_declarative_capsule_in(&up_cap, &td.0, &[], false).active;
    if !closed_confirmed {
        for _ in 0..3 {
            let probe = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = probe.local_addr().unwrap().port();
            drop(probe);
            let closed_cap = DeclarativeStatusCapsule { probe: DeclarativeProbeKind::LocalTcpPort { port }, ..up_cap.clone() };
            if !evaluate_declarative_capsule_in(&closed_cap, &td.0, &[], false).active {
                closed_confirmed = true;
                break;
            }
        }
    }
    assert!(closed_confirmed);
    assert!(!evaluate_declarative_capsule_in(&DeclarativeStatusCapsule { probe: DeclarativeProbeKind::LocalTcpPort { port: 0 }, ..up_cap }, &td.0, &[], false).active);

    let sys = td.0.join("sys");
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "k10temp\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/temp1_input"), "88000\n").unwrap();
    let therm_res = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "cpu_t".into(), label: "CPU".into(), enabled: true, interval_secs: 10, hide_when_inactive: false,
            probe: DeclarativeProbeKind::SysfsThermal { zone_name: "k10temp".into(), warn_c: 85 },
        },
        &sys, &[], false,
    );
    assert!(therm_res.active && therm_res.warn && therm_res.text.contains("88°"));

    let safe_dir = td.0.join("safe");
    fs::create_dir_all(&safe_dir).unwrap();
    let real_file = safe_dir.join("status.txt");
    fs::write(&real_file, format!("OK-{}\n", "X".repeat(200))).unwrap();
    let link_file = safe_dir.join("link.txt");
    symlink(&real_file, &link_file).unwrap();
    let mk_file_cap = |id: &str, p: String| DeclarativeStatusCapsule {
        id: id.into(), label: "F".into(), enabled: true, interval_secs: 10, hide_when_inactive: false,
        probe: DeclarativeProbeKind::FileText { path: p, max_chars: 6 },
    };
    let ok_file = evaluate_declarative_capsule_in(&mk_file_cap("f1", real_file.to_string_lossy().into_owned()), &sys, std::slice::from_ref(&safe_dir), false);
    assert!(ok_file.active && ok_file.text == "F OK-XXX");
    assert!(!evaluate_declarative_capsule_in(&mk_file_cap("f2", link_file.to_string_lossy().into_owned()), &sys, std::slice::from_ref(&safe_dir), false).active);
    assert!(!evaluate_declarative_capsule_in(&mk_file_cap("f3", format!("{}/../safe/status.txt", safe_dir.display())), &sys, &[safe_dir], false).active);

    assert!(is_valid_systemd_unit("docker.service") && is_valid_systemd_unit("pipewire@1000.service"));
    assert!(!is_valid_systemd_unit("--force") && !is_valid_systemd_unit("../etc/passwd"));
}

#[test]
fn read_system_locale_vconsole_degrades_on_oversized_files() {
    let dir = std::env::temp_dir().join(format!("niridesk-locale-oversize-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("locale.conf"), vec![b'A'; 260 * 1024]).unwrap();
    fs::write(dir.join("vconsole.conf"), vec![b'B'; 260 * 1024]).unwrap();
    let got = users_biometrics_locale::read_system_locale_vconsole_in(&dir);
    assert!(got.lang.is_empty() && got.keymap.is_empty() && got.console_font.is_empty());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn os_conv_security_bidi_utf8_nonfinite_and_traversal_guards() {
    let td = TempDirGuard::new("sec-trust");
    let tb = td.0.join("tb/0-1");
    fs::create_dir_all(&tb).unwrap();
    fs::write(tb.join("authorized"), "1\n").unwrap();
    fs::write(tb.join("device_name"), "\u{202E}Dock\t\nPro\x07\u{200B}\n").unwrap();
    fs::write(tb.join("vendor_name"), "\u{FEFF}Acme\u{061C}\n").unwrap();
    fs::write(tb.join("unique_id"), "a1b2-ééé\u{202E}\n").unwrap();
    let devs = scan_bus_trust_devices_in(&td.0.join("tb"), &td.0.join("usb"));
    assert_eq!(devs.len(), 1);
    assert_eq!((devs[0].name.as_str(), devs[0].vendor.as_str(), devs[0].id_tag.as_str()), ("Dock Pro", "Acme", "…-ééé"));

    let v4l2 = td.0.join("v4l2");
    fs::create_dir_all(v4l2.join("video0")).unwrap();
    fs::create_dir_all(v4l2.join("video_bogus")).unwrap();
    fs::write(v4l2.join("video0/name"), "Cam\t\u{202E}HD\x07\n").unwrap();
    fs::write(v4l2.join("video_bogus/name"), "ShouldSkip\n").unwrap();
    assert_eq!(scan_v4l2_cameras_in(&v4l2), vec!["Cam HD"]);

    let asound = td.0.join("asound");
    fs::create_dir_all(asound.join("card0/pcm0c/sub0")).unwrap();
    fs::create_dir_all(asound.join("card_x/pcm0c/sub0")).unwrap();
    fs::write(asound.join("card0/pcm0c/sub0/status"), "state: RUNNING\nowner_pid: 77\n").unwrap();
    fs::write(asound.join("card_x/pcm0c/sub0/status"), "state: RUNNING\nowner_pid: 77\n").unwrap();
    let proc_dir = td.0.join("proc");
    fs::create_dir_all(proc_dir.join("77")).unwrap();
    fs::write(proc_dir.join("77/comm"), "rec\u{202E}\x1bapp\n").unwrap();
    let mics = scan_alsa_capture_in(&asound, &proc_dir);
    assert_eq!(mics.len(), 1);
    assert_eq!(mics[0].comm, "recapp");

    let sys = td.0.join("pwr/sys");
    let proc_pwr = td.0.join("pwr/proc");
    fs::create_dir_all(sys.join("class/power_supply/BAT0")).unwrap();
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/power_supply/BAT0/type"), "Battery\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/status"), "Discharging\n").unwrap();
    for k in ["voltage_now", "charge_now", "charge_full", "charge_full_design", "current_now"] {
        fs::write(sys.join(format!("class/power_supply/BAT0/{k}")), "1e305\n").unwrap();
    }
    fs::write(sys.join("class/hwmon/hwmon0/name"), "cpu\u{202E}pkg\t\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/power1_average"), "15000000\n").unwrap();
    let psnap = probe_power_endurance_in(&sys, &proc_pwr, &td.0.join("missing.conf"));
    let bat = psnap.battery.expect("BAT0 present");
    assert!(bat.energy_now_wh.is_none() && bat.energy_full_wh.is_none() && bat.energy_design_wh.is_none());
    assert!(bat.power_watts.is_none() && bat.health_percent.is_none() && bat.estimated_minutes.is_none());
    assert_eq!(psnap.power_rails[0].label, "cpupkg");

    fs::write(sys.join("class/power_supply/BAT0/energy_now"), "-5000000\n").unwrap();
    assert!(probe_power_endurance_in(&sys, &proc_pwr, &td.0.join("missing.conf")).battery.unwrap().energy_now_wh.is_none());

    let acpi = parse_proc_acpi_wakeup("XHC\u{202E}\tS3\t*enabled\tpci:../../../../etc\nGLAN\tS4\tnot_enabled\tpci:0000:00:1f.6\n");
    assert_eq!(acpi.len(), 2);
    assert_eq!((acpi[0].device.as_str(), acpi[0].label.as_str()), ("XHC", "XHC"));
    assert!(acpi[0].enabled && !acpi[1].enabled);

    let usb_w = td.0.join("usb-wake");
    for name in ["1-3", "usb1", "1-3:1.0", "bad_id"] {
        let d = usb_w.join(name);
        fs::create_dir_all(d.join("power")).unwrap();
        fs::write(d.join("power/wakeup"), "enabled\n").unwrap();
        fs::write(d.join("idVendor"), "1532\n").unwrap();
        fs::write(d.join("idProduct"), "00c5\n").unwrap();
        fs::write(d.join("product"), "Mouse\u{202E}\tV3\n").unwrap();
    }
    let uw = scan_usb_wakeup_sources_in(&usb_w);
    assert_eq!(uw.len(), 1);
    assert_eq!((uw[0].sys_id.as_str(), uw[0].label.as_str()), ("1-3", "Mouse V3"));
}

#[test]
fn os_conv_rem2_snapper_rail_and_a11y_security_guards() {
    use std::os::unix::fs::symlink;

    for blocked in ["/etc//shadow", "/etc/./shadow", "/etc/shadow/", "/etc/sudoers.d//99-evil", "/etc/sudoers.d", "/etc/\u{202E}shadow", "/"] {
        assert!(validate_restore_target_path(blocked).is_err(), "expected rejection for {blocked:?}");
    }
    let rows = parse_snapper_csv_list("root,/,10,no,no,single,,2026-12-20 08:00:00,\u{202E}root,number,\u{061C}desc\tline\n");
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].user.as_str(), rows[0].description.as_str()), ("root", "desc line"));
    assert_eq!(parse_coredump_filename("core.app\u{202E}bad.1000.boot.123.1797289895000000.zst").unwrap().0, "appbad");

    let td = TempDirGuard::new("rem2");
    let cd = td.0.join("coredump");
    fs::create_dir_all(&cd).unwrap();
    let real_core = cd.join("core.real.1000.boot.12.1000.zst");
    fs::write(&real_core, b"abc").unwrap();
    symlink(&real_core, cd.join("core.sym.1000.boot.13.2000.zst")).unwrap();
    let inv = scan_coredump_dir_in(&cd);
    assert_eq!((inv.entries.len(), inv.entries[0].pid), (1, 12));

    let raw_cfg = RailLayoutConfig {
        capsules: vec![DeclarativeStatusCapsule {
            id: "bidi_cap".into(), label: "\u{202E}A\tB\u{061C}\u{FEFF}".into(), enabled: true,
            interval_secs: 10, hide_when_inactive: false,
            probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu\u{2066}0".into(), warn_c: 85 },
        }],
        ..RailLayoutConfig::default()
    }
    .sanitized();
    assert_eq!(raw_cfg.capsules[0].label, "A B");
    assert!(matches!(&raw_cfg.capsules[0].probe, DeclarativeProbeKind::SysfsThermal { zone_name, .. } if zone_name == "cpu0"));

    let sys = td.0.join("sys");
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "cpu\u{202E}t\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/temp1_input"), "65536000\n").unwrap();
    let ovf = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "ovf".into(), label: "T".into(), enabled: true, interval_secs: 10, hide_when_inactive: false,
            probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu\u{202E}t".into(), warn_c: 85 },
        },
        &sys, &[], false,
    );
    assert!(!ovf.active && !crate::passkey::has_control_or_bidi(&ovf.tooltip));

    let niri = td.0.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    let g4 = td.0.join("gtk4.ini");
    fs::write(&g4, "[Settings]\ngtk-enable-animations-extra=0\n").unwrap();
    let state_p = td.0.join("a11y.json");
    assert!(!probe_accessibility_state_in(&state_p, &niri, Some(&g4)).gtk_animations_disabled);
    fs::write(niri.join("conf/input.kdl"), vec![b' '; 600 * 1024]).unwrap();
    assert!(apply_accessibility_state_in(&state_p, &niri, None, Some(&g4), &AccessibilityPreset::Standard.to_state(), false).is_err());
}

#[test]
fn oobe_all_markers_precedence_and_fail_closed_edge_cases() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    // Every single marker in EXISTING_USER_MARKERS must suppress OOBE when present as a regular file.
    for marker in EXISTING_USER_MARKERS {
        let td = TempDirGuard::new("oobe-marker");
        fs::write(td.0.join(marker), b"{}").unwrap();
        let elig = detect_oobe_eligibility_in(&td.0, false);
        assert_eq!(elig, OobeEligibility::ExistingConfiguredUser, "marker={marker}");
        assert!(!elig.should_auto_present());
    }

    // Symlink or directory named after a marker must NOT count as an existing configured user.
    let td_fake = TempDirGuard::new("oobe-fake-marker");
    let target = td_fake.0.join("real.json");
    fs::write(&target, b"{}").unwrap();
    symlink(&target, td_fake.0.join("appearance.json")).unwrap();
    fs::create_dir_all(td_fake.0.join("language.json")).unwrap();
    assert_eq!(detect_oobe_eligibility_in(&td_fake.0, false), OobeEligibility::FreshFirstRun);
    assert_eq!(load_oobe_state(&td_fake.0), None);
    assert_eq!(oobe_state_path(&td_fake.0), td_fake.0.join(OOBE_STATE_FILENAME));

    // Malformed, oversized (> 16 KiB), directory, and unset-flags oobe.json all fail closed to AlreadySkipped.
    for (tag, kind) in [("malformed", 0_u8), ("oversized", 1), ("dir", 2), ("neither", 3)] {
        let td = TempDirGuard::new(tag);
        let path = oobe_state_path(&td.0);
        match kind {
            0 => fs::write(&path, b"{not json").unwrap(),
            1 => fs::write(&path, vec![b' '; 17 * 1024]).unwrap(),
            2 => fs::create_dir_all(&path).unwrap(),
            _ => fs::write(&path, br#"{"schema_version":1,"completed":false,"skipped":false,"updated_at_unix":0,"app_version":"0.2.0"}"#).unwrap(),
        }
        if kind != 3 {
            assert_eq!(load_oobe_state(&td.0), None, "case={tag}");
        } else {
            assert!(load_oobe_state(&td.0).is_some());
        }
        assert_eq!(detect_oobe_eligibility_in(&td.0, false), OobeEligibility::AlreadySkipped, "case={tag}");
    }

    // Precedence: skip_env > completed > skipped.
    let td_prec = TempDirGuard::new("oobe-prec");
    fs::set_permissions(&td_prec.0, fs::Permissions::from_mode(0o700)).unwrap();
    let both = OobeState { schema_version: OOBE_SCHEMA_VERSION, completed: true, skipped: true, updated_at_unix: 1, app_version: "0.2.0".into() };
    save_oobe_state(&td_prec.0, &both).unwrap();
    assert_eq!(detect_oobe_eligibility_in(&td_prec.0, false), OobeEligibility::AlreadyCompleted);
    assert_eq!(detect_oobe_eligibility_in(&td_prec.0, true), OobeEligibility::SuppressedByEnv);
}

#[test]
fn rail_layout_slugs_validators_sanitization_and_probe_edge_cases() {
    use niridesk_ipc::UiLocale;
    use std::os::unix::fs::symlink;

    // 1. Slug aliases, roundtrips, and labels for RailClockFormat & RailControlSlot.
    for fmt in RailClockFormat::ALL {
        assert_eq!(RailClockFormat::from_slug(fmt.as_slug()), Some(fmt));
        assert!(!fmt.label(UiLocale::ZhCn).is_empty() && !fmt.label(UiLocale::EnUs).is_empty());
    }
    for (raw, want) in [
        (" 24H ", Some(RailClockFormat::Standard24)), ("standard-24", Some(RailClockFormat::Standard24)),
        ("12h", Some(RailClockFormat::Clock12h)), ("clock-12h", Some(RailClockFormat::Clock12h)),
        ("date", Some(RailClockFormat::Date24)), ("date-24", Some(RailClockFormat::Date24)),
        ("compact", Some(RailClockFormat::Compact24)), ("compact-24", Some(RailClockFormat::Compact24)),
        ("bogus", None),
    ] {
        assert_eq!(RailClockFormat::from_slug(raw), want, "clock slug {raw:?}");
    }
    for slot in RailControlSlot::CANONICAL {
        assert_eq!(RailControlSlot::from_slug(slot.as_slug()), Some(slot));
        assert!(!slot.label(UiLocale::ZhCn).is_empty() && !slot.label(UiLocale::EnUs).is_empty());
    }
    for (raw, want) in [
        ("volume", Some(RailControlSlot::Volume)), ("NETWORK", Some(RailControlSlot::Network)),
        ("bluetooth", Some(RailControlSlot::Bluetooth)), ("battery", Some(RailControlSlot::WirelessBattery)),
        ("wireless_battery", Some(RailControlSlot::WirelessBattery)), ("performance", Some(RailControlSlot::PerfMode)),
        ("perf_mode", Some(RailControlSlot::PerfMode)), ("notifications", Some(RailControlSlot::Notifications)),
        ("unknown", None),
    ] {
        assert_eq!(RailControlSlot::from_slug(raw), want, "slot slug {raw:?}");
    }

    // 2. Validator boundaries.
    let id_24 = "a".repeat(24);
    let id_25 = "a".repeat(25);
    assert!(is_valid_capsule_id("a") && is_valid_capsule_id("cap_1-z") && is_valid_capsule_id(&id_24));
    for bad in ["", "A", "a b", "a.b", "../x", id_25.as_str()] {
        assert!(!is_valid_capsule_id(bad), "expected invalid capsule id {bad:?}");
    }
    let unit_128 = "u".repeat(128);
    let unit_129 = "u".repeat(129);
    assert!(is_valid_systemd_unit("foo:bar_1-2.timer") && is_valid_systemd_unit(&unit_128));
    for bad in ["", "   ", "-bad", "a..b", "a/b", "bad unit", "a;id", unit_129.as_str()] {
        assert!(!is_valid_systemd_unit(bad), "expected invalid unit {bad:?}");
    }
    let zone_48 = "z".repeat(48);
    let zone_49 = "z".repeat(49);
    assert!(is_valid_thermal_zone_query("") && is_valid_thermal_zone_query("acpitz 0.1_x-y") && is_valid_thermal_zone_query(&zone_48));
    for bad in ["cpu;id", "cpu/0", "cpu\t0", "cpu\u{202E}", zone_49.as_str()] {
        assert!(!is_valid_thermal_zone_query(bad), "expected invalid zone {bad:?}");
    }

    // 3. Sanitization drops invalid/duplicate IDs and blank labels; clamps warn_c and max_chars; trims strings.
    let cleaned = RailLayoutConfig {
        capsules: vec![
            DeclarativeStatusCapsule { id: "bad id".into(), label: "OK".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 80 } },
            DeclarativeStatusCapsule { id: "empty_lbl".into(), label: "\u{202E}\t\n".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 80 } },
            DeclarativeStatusCapsule { id: " API ".into(), label: "ABCDEFGHIJ".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu".into(), warn_c: 10 } },
            DeclarativeStatusCapsule { id: "api".into(), label: "DUP".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 81 } },
            DeclarativeStatusCapsule { id: "file1".into(), label: "F".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::FileText { path: "  /tmp/x  ".into(), max_chars: 0 } },
            DeclarativeStatusCapsule { id: "svc1".into(), label: "S".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SystemdUnit { unit: "  sshd.service  ".into(), user_bus: true } },
            DeclarativeStatusCapsule { id: "th_hi".into(), label: "T".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "z".repeat(60), warn_c: 200 } },
        ],
        ..RailLayoutConfig::default()
    }
    .sanitized();
    assert_eq!(cleaned.capsules.len(), 4);
    assert_eq!((cleaned.capsules[0].id.as_str(), cleaned.capsules[0].label.as_str()), ("api", "ABCDEFGH"));
    assert!(matches!(cleaned.capsules[0].probe, DeclarativeProbeKind::SysfsThermal { warn_c: 40, .. }));
    assert!(matches!(&cleaned.capsules[1].probe, DeclarativeProbeKind::FileText { path, max_chars: 1 } if path == "/tmp/x"));
    assert!(matches!(&cleaned.capsules[2].probe, DeclarativeProbeKind::SystemdUnit { unit, user_bus: true } if unit == "sshd.service"));
    assert!(matches!(&cleaned.capsules[3].probe, DeclarativeProbeKind::SysfsThermal { zone_name, warn_c: 120 } if zone_name.chars().count() == 48));

    // 4. load_from falls back to default on symlink or oversized (> 128 KiB) file.
    let td = TempDirGuard::new("rail-edge");
    let real_cfg = td.0.join("real.json");
    fs::write(&real_cfg, b"{}").unwrap();
    let sym_cfg = td.0.join("sym.json");
    symlink(&real_cfg, &sym_cfg).unwrap();
    assert_eq!(RailLayoutConfig::load_from(&sym_cfg), RailLayoutConfig::default());
    let big_cfg = td.0.join("big.json");
    fs::write(&big_cfg, vec![b' '; 130 * 1024]).unwrap();
    assert_eq!(RailLayoutConfig::load_from(&big_cfg), RailLayoutConfig::default());

    // 5. Evaluator edge cases: SystemdUnit skipped, thermal range/max/warn/non-thermal_zone, FileText empty/outside/bidi/max_chars.
    let svc_res = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "s".into(), label: "SVC".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SystemdUnit { unit: "pipewire.service".into(), user_bus: true } },
        &td.0, &[], false,
    );
    assert!(!svc_res.active && svc_res.text == "SVC ○" && svc_res.tooltip.contains("(user) · skipped"));
    let sys = td.0.join("sys");
    for (dir, ty, temp) in [("thermal_zone0", "x86_pkg", "60000"), ("thermal_zone1", "x86_pkg", "75000"), ("thermal_zone2", "x86_pkg", "141000"), ("thermal_zone3", "x86_pkg", "-21000"), ("ignore_dir", "x86_pkg", "99000")] {
        let p = sys.join(format!("class/thermal/{dir}"));
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("type"), format!("{ty}\n")).unwrap();
        fs::write(p.join("temp"), format!("{temp}\n")).unwrap();
    }
    let th_max = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "t1".into(), label: "CPU".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "x86_pkg".into(), warn_c: 75 } },
        &sys, &[], false,
    );
    assert!(th_max.active && th_max.warn && th_max.text == "CPU 75°");
    let th_bad = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "t2".into(), label: "CPU".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::SysfsThermal { zone_name: "cpu;evil".into(), warn_c: 75 } },
        &sys, &[], false,
    );
    assert!(!th_bad.active && th_bad.text == "CPU --");

    let safe = td.0.join("safe");
    let outside = td.0.join("outside");
    fs::create_dir_all(&safe).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let empty_f = safe.join("empty.txt");
    let long_f = safe.join("long.txt");
    let out_f = outside.join("secret.txt");
    fs::write(&empty_f, "   \n\t\n").unwrap();
    fs::write(&long_f, "0123456789ABCDEF\n").unwrap();
    fs::write(&out_f, "SECRET\n").unwrap();
    let eval_file = |p: String, max_chars: u8| evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "f".into(), label: "F".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::FileText { path: p, max_chars } },
        &sys, std::slice::from_ref(&safe), false,
    );
    assert!(!eval_file(empty_f.to_string_lossy().into_owned(), 6).active);
    assert_eq!(eval_file(long_f.to_string_lossy().into_owned(), 0).text, "F 0");
    assert_eq!(eval_file(long_f.to_string_lossy().into_owned(), 99).text, "F 0123456789AB");
    for bad in [
        "relative.txt".to_string(),
        out_f.to_string_lossy().into_owned(),
        format!("{}\u{202E}", long_f.display()),
        safe.to_string_lossy().into_owned(),
        format!("/{}", "a".repeat(260)),
    ] {
        let r = eval_file(bad.clone(), 6);
        assert!(!r.active && r.tooltip == "file unavailable or disallowed", "bad path {bad:?}");
    }
    let port0 = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule { id: "p0".into(), label: "P".into(), enabled: true, interval_secs: 10, hide_when_inactive: false, probe: DeclarativeProbeKind::LocalTcpPort { port: 0 } },
        &sys, &[], false,
    );
    assert!(!port0.active && !port0.warn && port0.tooltip == "127.0.0.1:0 · DOWN");
}
