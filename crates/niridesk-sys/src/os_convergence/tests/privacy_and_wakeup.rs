//! Unit tests for `os_convergence` covering media privacy, wakeup sources, accessibility,
//! power endurance, rail layout probes, and related security/sanitization guards.

use std::fs;

use super::super::*;
use super::TempDirGuard;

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
