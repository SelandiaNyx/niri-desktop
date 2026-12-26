//! Unit and live read-only tests for all 6 Wave E-1 `os_convergence` backends.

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
    let csv = "\
config,subvolume,number,default,active,type,pre-number,date,user,cleanup,description
root,/,42,no,no,pre,,2026-12-20 08:00:00,root,number,pacman -Syu
root,/,43,no,no,post,42,2026-12-20 08:02:10,root,number,pacman post
";
    let rows = parse_snapper_csv_list(csv);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, 43);
    assert_eq!(rows[0].pre_id, Some(42));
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

    // Coredump filenames with colons and trailing dashes in `comm`
    let p1 = parse_coredump_filename(
        "core.binder:93_2.1000.7efb9ab93f2443618ba6295b05dae92b.2314.1797289895000000.zst",
    )
    .unwrap();
    assert_eq!(p1, ("binder:93_2".into(), 1000, 2314, 1797289895000000));
    let p2 = parse_coredump_filename(
        "core.niridesk_shell-.1000.d051a9286f85432a9a0eaf55f348f77d.36267.1797768944000000.zst",
    )
    .unwrap();
    assert_eq!(p2.0, "niridesk_shell-");
    assert_eq!(p2.2, 36267);

    let _live = scan_coredump_dir();
}

#[test]
fn users_libc_wheel_guard_fprintd_pam_and_locale_vconsole() {
    let users = list_regular_users_and_groups();
    assert!(!users.is_empty(), "expected at least 1 regular user via libc");

    // Hard lockout guard: refuse removing last wheel admin
    assert!(build_group_membership_polkit_args("alice", "wheel", false, 1).is_err());
    assert!(build_group_membership_polkit_args("alice", "wheel", false, 2).is_ok());
    assert!(build_group_membership_polkit_args("alice", "root", true, 2).is_err());
    assert_eq!(
        build_group_membership_polkit_args("alice", "video", true, 1).unwrap(),
        ["usermod", "-aG", "video", "--", "alice"]
    );

    // Idempotent PAM patcher
    let base = "#%PAM-1.0\nauth include system-auth\naccount include system-auth\n";
    let on = patch_pam_fprintd_text(base, true);
    let on2 = patch_pam_fprintd_text(&on, true);
    assert_eq!(on, on2);
    assert!(on.contains("pam_fprintd.so # niridesk-fprintd"));
    let off = patch_pam_fprintd_text(&on, false);
    assert!(!off.contains("pam_fprintd.so"));

    // Lossless locale.conf / vconsole.conf rendering
    let rendered = render_kv_conf_lossless(
        "# System locale\nLANG=en_US.UTF-8\nLC_TIME=en_GB.UTF-8\n",
        &[("LANG", "zh_CN.UTF-8")],
    )
    .unwrap();
    assert!(rendered.contains("LANG=zh_CN.UTF-8"));
    assert!(rendered.contains("LC_TIME=en_GB.UTF-8"));
    assert!(rendered.contains("# System locale"));
    assert!(render_kv_conf_lossless("", &[("LANG", "en_US;rm -rf /")]).is_err());

    let td = TempDirGuard::new("etc");
    fs::write(td.0.join("locale.conf"), "LANG=en_US.UTF-8\n").unwrap();
    fs::write(td.0.join("vconsole.conf"), "KEYMAP=us\nFONT=ter-v16n\n").unwrap();
    let parsed = read_system_locale_vconsole_in(&td.0);
    assert_eq!(parsed.lang, "en_US.UTF-8");
    assert_eq!(parsed.keymap, "us");
    assert_eq!(parsed.console_font, "ter-v16n");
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
    assert_eq!(devs[0].bus, "Thunderbolt");
    assert_eq!(devs[0].id_tag, "…cafe"); // full UUID redacted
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
    assert_eq!(mics[0].pid, 4242);
    assert_eq!(mics[0].comm, "firefox");

    assert!(render_camera_block_conf().contains("blacklist uvcvideo"));
    let _snap = probe_media_privacy_snapshot().await;
}

#[tokio::test]
async fn cups_ipp_encode_parse_and_missing_socket_graceful() {
    let req = encode_ipp_request(0x4002, 42, &[]);
    assert_eq!(req[0], 2);
    assert_eq!(req[1], 0);
    assert_eq!(u16::from_be_bytes([req[2], req[3]]), 0x4002);
    assert_eq!(*req.last().unwrap(), 0x03);

    // Synthetic IPP response carrying 1 printer with marker-level 75%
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
    assert_eq!(parsed.status_code, 0);
    assert_eq!(parsed.request_id, 42);
    assert_eq!(parsed.groups.len(), 1);
    assert!(validate_cups_printer_name("Office_Laser-1").is_ok());
    assert!(validate_cups_printer_name("../bad").is_err());

    let missing = probe_cups_snapshot_at(&PathBuf::from("/nonexistent/cups.sock")).await;
    assert!(!missing.cups_available);
    assert!(missing.printers.is_empty());
}

#[test]
fn acpi_and_usb_wakeup_parsers_and_rule_renderers() {
    let sample = "\
Device\tS-state\t  Status   Sysfs node
XHC\t  S3\t*enabled   pci:0000:00:14.0
GLAN\t  S4\t*disabled  pci:0000:00:1f.6
";
    let acpi = parse_proc_acpi_wakeup(sample);
    assert_eq!(acpi.len(), 2);
    assert_eq!(acpi[0].device, "XHC");
    assert!(acpi[0].enabled);
    assert!(!acpi[1].enabled);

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

    let udev = render_usb_wakeup_udev_rules(&[("1532".into(), "00c5".into())]).unwrap();
    assert!(udev.contains("ATTR{idVendor}==\"1532\""));
    assert!(render_usb_wakeup_udev_rules(&[("bad!".into(), "00c5".into())]).is_err());

    let tf = render_acpi_wakeup_tmpfiles(&["XHC".into()]).unwrap();
    assert!(tf.contains("w- /proc/acpi/wakeup - - - - XHC"));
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
    fs::write(
        niri_dir.join("conf/input.kdl"),
        "cursor {\n    xcursor-theme \"Adwaita\"\n    xcursor-size 24\n}\n",
    )
    .unwrap();

    let init = probe_accessibility_state_in(&state_path, &niri_dir, Some(&gtk4));
    assert_eq!(init.cursor_size, 24);
    assert!(!init.gtk_animations_disabled);
    assert!(!init.has_baseline);

    let hc = AccessibilityPreset::HighContrastLarge.to_state();
    assert!(hc.high_contrast && hc.cursor_size == 48 && hc.reduced_motion);
    let applied = apply_accessibility_state_in(
        &state_path,
        &niri_dir,
        Some(&gtk3),
        Some(&gtk4),
        &hc,
        false,
    )
    .unwrap();
    assert!(applied.has_baseline);
    assert_eq!(applied.matching_preset(), Some(AccessibilityPreset::HighContrastLarge));
    let g4_after = fs::read_to_string(&gtk4).unwrap();
    assert!(g4_after.contains("gtk-enable-animations=0"));
    assert!(g4_after.contains("gtk-cursor-theme-size=48"));
    let input_after = fs::read_to_string(niri_dir.join("conf/input.kdl")).unwrap();
    assert!(input_after.contains("xcursor-size 48"));
}

#[test]
fn power_endurance_probes_energy_charge_desktop_d3cold_and_tmpfiles() {
    // 1. Laptop with energy_* (µWh/µW) discharging battery + ACPI profile + suspended dGPU hwmon
    let td = TempDirGuard::new("pwr-energy");
    let sys = td.0.join("sys");
    let proc = td.0.join("proc");
    fs::create_dir_all(sys.join("class/power_supply/BAT0")).unwrap();
    fs::create_dir_all(sys.join("class/power_supply/AC")).unwrap();
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::create_dir_all(sys.join("class/hwmon/hwmon1/device/power")).unwrap();
    fs::create_dir_all(sys.join("firmware/acpi")).unwrap();
    fs::create_dir_all(sys.join("module/pcie_aspm/parameters")).unwrap();
    fs::create_dir_all(sys.join("class/scsi_host/host0")).unwrap();
    fs::create_dir_all(sys.join("devices/system/cpu/cpu0/cpufreq")).unwrap();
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

    // Active package rail (12 W) vs suspended dGPU rail (MUST be skipped!)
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
    assert_eq!(bat.capacity_percent, 50);
    assert!((bat.power_watts.unwrap() - 10.0).abs() < 0.01);
    assert!((bat.health_percent.unwrap() - 80.0).abs() < 0.1);
    assert_eq!(bat.cycle_count, Some(120));
    assert_eq!(bat.estimated_minutes, Some(150));
    assert_eq!(snap.power_rails.len(), 1, "suspended dGPU hwmon must be skipped");
    assert_eq!(snap.pcie_aspm_policy.as_deref(), Some("default"));
    assert_eq!(snap.nmi_watchdog_enabled, Some(false));
    assert!(validate_platform_profile("low-power", &snap.platform_profile_choices).is_ok());
    assert!(validate_platform_profile("turbo;evil", &snap.platform_profile_choices).is_err());

    let tf = render_power_tune_tmpfiles_conf(PowerSavingPreset::MaxEndurance, &sys);
    assert!(tf.contains("powersupersave"));
    assert!(tf.contains("min_power"));
    assert!(tf.contains("energy_performance_preference"));

    // 2. Laptop with charge_* (µAh × µV) charging battery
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
    let snap2 = probe_power_endurance_in(&sys2, &proc, &td2.0.join("missing.conf"));
    let b2 = snap2.battery.expect("BAT1 present");
    assert_eq!(b2.estimated_minutes, Some(60));
    assert!((b2.power_watts.unwrap() - 24.0).abs() < 0.01);

    // 3. Desktop with zero batteries degrades cleanly
    let td3 = TempDirGuard::new("pwr-desktop");
    let snap3 = probe_power_endurance_in(&td3.0.join("sys"), &proc, &td3.0.join("missing.conf"));
    assert!(snap3.battery.is_none());
}

#[test]
fn rail_layout_config_sanitizes_persists_formats_clock_and_probes_safely() {
    use std::net::TcpListener;
    use std::os::unix::fs::symlink;

    use niridesk_ipc::UiLocale;

    // 1. Corrupt / missing config falls back to defaults.
    let td = TempDirGuard::new("rail-layout");
    let cfg_path = td.0.join("rail-layout.json");
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), RailLayoutConfig::default());
    fs::write(&cfg_path, "{broken json").unwrap();
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), RailLayoutConfig::default());

    // 2. Sanitization deduplicates control order, repairs missing slots, and caps capsules to 4.
    let raw = RailLayoutConfig {
        clock_format: RailClockFormat::Clock12h,
        show_lunar_in_clock: true,
        show_workspaces: false,
        end_controls_order: vec![
            RailControlSlot::Notifications,
            RailControlSlot::Volume,
            RailControlSlot::Notifications,
        ],
        capsules: (0..6)
            .map(|i| DeclarativeStatusCapsule {
                id: format!("cap_{i}"),
                label: format!("L{i}"),
                enabled: true,
                interval_secs: if i == 0 { 1 } else { 999 },
                hide_when_inactive: false,
                probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 + i },
            })
            .collect(),
        ..RailLayoutConfig::default()
    };
    let saved = raw.save_to(&cfg_path).unwrap();
    assert_eq!(saved.end_controls_order.len(), RailControlSlot::CANONICAL.len());
    assert_eq!(saved.end_controls_order[0], RailControlSlot::Notifications);
    assert_eq!(saved.end_controls_order[1], RailControlSlot::Volume);
    assert_eq!(saved.capsules.len(), MAX_DECLARATIVE_CAPSULES);
    assert_eq!(saved.capsules[0].interval_secs, MIN_CAPSULE_INTERVAL_SECS);
    assert_eq!(saved.capsules[1].interval_secs, MAX_CAPSULE_INTERVAL_SECS);
    assert_eq!(RailLayoutConfig::load_from(&cfg_path), saved);

    // 3. Clock formatting across all 4 styles x lunar x locales.
    for fmt in RailClockFormat::ALL {
        for show_lunar in [false, true] {
            let zh = format_rail_clock(2026, 12, 22, 2, 16, 42, UiLocale::ZhCn, fmt, show_lunar);
            let en = format_rail_clock(2026, 12, 22, 2, 16, 42, UiLocale::EnUs, fmt, show_lunar);
            assert!(!zh.inline_text.is_empty());
            assert!(
                !en.inline_text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "EnUs inline must contain zero CJK characters: {}",
                en.inline_text
            );
            assert!(
                !en.tooltip_date.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "EnUs tooltip must contain zero CJK characters: {}",
                en.tooltip_date
            );
            assert!(
                !zh.inline_text.chars().any(|c| c.is_ascii_alphabetic()),
                "ZhCn inline must have no stray Latin letters: {}",
                zh.inline_text
            );
            if show_lunar {
                assert!(zh.tooltip_date.contains("农历"));
                assert!(en.tooltip_date.contains("L11/"));
            }
        }
    }

    // 4. LocalTcpPort live loopback listener + closed port.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let live_port = listener.local_addr().unwrap().port();
    let up_cap = DeclarativeStatusCapsule {
        id: "api".into(),
        label: "API".into(),
        enabled: true,
        interval_secs: 10,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::LocalTcpPort { port: live_port },
    };
    let up_res = evaluate_declarative_capsule_in(&up_cap, &td.0, &[], false);
    assert!(up_res.active);
    drop(listener);

    // Guard against another parallel test coincidentally binding the exact released ephemeral port.
    let mut closed_confirmed = !evaluate_declarative_capsule_in(&up_cap, &td.0, &[], false).active;
    if !closed_confirmed {
        for _ in 0..3 {
            let probe = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = probe.local_addr().unwrap().port();
            drop(probe);
            let closed_cap = DeclarativeStatusCapsule {
                probe: DeclarativeProbeKind::LocalTcpPort { port },
                ..up_cap.clone()
            };
            if !evaluate_declarative_capsule_in(&closed_cap, &td.0, &[], false).active {
                closed_confirmed = true;
                break;
            }
        }
    }
    assert!(closed_confirmed);

    let zero_cap = DeclarativeStatusCapsule {
        probe: DeclarativeProbeKind::LocalTcpPort { port: 0 },
        ..up_cap
    };
    assert!(!evaluate_declarative_capsule_in(&zero_cap, &td.0, &[], false).active);

    // 5. SysfsThermal reads mock hwmon and flags warning threshold.
    let sys = td.0.join("sys");
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "k10temp\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/temp1_input"), "88000\n").unwrap();
    let therm_cap = DeclarativeStatusCapsule {
        id: "cpu_t".into(),
        label: "CPU".into(),
        enabled: true,
        interval_secs: 10,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::SysfsThermal {
            zone_name: "k10temp".into(),
            warn_c: 85,
        },
    };
    let therm_res = evaluate_declarative_capsule_in(&therm_cap, &sys, &[], false);
    assert!(therm_res.active);
    assert!(therm_res.warn);
    assert!(therm_res.text.contains("88°"));

    // 6. FileText allows safe regular file under allowlist, truncates >128B, rejects traversal & symlink.
    let safe_dir = td.0.join("safe");
    fs::create_dir_all(&safe_dir).unwrap();
    let real_file = safe_dir.join("status.txt");
    fs::write(&real_file, format!("OK-{}\n", "X".repeat(200))).unwrap();
    let link_file = safe_dir.join("link.txt");
    symlink(&real_file, &link_file).unwrap();

    let ok_file = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "f1".into(),
            label: "F".into(),
            enabled: true,
            interval_secs: 10,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::FileText {
                path: real_file.to_string_lossy().into_owned(),
                max_chars: 6,
            },
        },
        &sys,
        std::slice::from_ref(&safe_dir),
        false,
    );
    assert!(ok_file.active);
    assert_eq!(ok_file.text, "F OK-XXX");

    let sym_file = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "f2".into(),
            label: "F".into(),
            enabled: true,
            interval_secs: 10,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::FileText {
                path: link_file.to_string_lossy().into_owned(),
                max_chars: 6,
            },
        },
        &sys,
        std::slice::from_ref(&safe_dir),
        false,
    );
    assert!(!sym_file.active);

    let trav_file = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "f3".into(),
            label: "F".into(),
            enabled: true,
            interval_secs: 10,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::FileText {
                path: format!("{}/../safe/status.txt", safe_dir.display()),
                max_chars: 6,
            },
        },
        &sys,
        &[safe_dir],
        false,
    );
    assert!(!trav_file.active);

    // 7. SystemdUnit validation rejects flag injection / path traversal.
    assert!(is_valid_systemd_unit("docker.service"));
    assert!(is_valid_systemd_unit("pipewire@1000.service"));
    assert!(!is_valid_systemd_unit("--force"));
    assert!(!is_valid_systemd_unit("../etc/passwd"));
}

#[test]
fn read_system_locale_vconsole_degrades_on_oversized_files() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-locale-oversize-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("locale.conf"), vec![b'A'; 260 * 1024]).unwrap();
    std::fs::write(dir.join("vconsole.conf"), vec![b'B'; 260 * 1024]).unwrap();

    let got = users_biometrics_locale::read_system_locale_vconsole_in(&dir);
    assert!(got.lang.is_empty());
    assert!(got.keymap.is_empty());
    assert!(got.console_font.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn os_conv_security_bidi_utf8_nonfinite_and_traversal_guards() {
    // 1. firmware_usb_trust: multi-byte UTF-8 UUID redaction never panics & Bidi stripped.
    let td = TempDirGuard::new("sec-trust");
    let tb = td.0.join("tb/0-1");
    fs::create_dir_all(&tb).unwrap();
    fs::write(tb.join("authorized"), "1\n").unwrap();
    fs::write(tb.join("device_name"), "\u{202E}Dock\t\nPro\x07\u{200B}\n").unwrap();
    fs::write(tb.join("vendor_name"), "\u{FEFF}Acme\u{061C}\n").unwrap();
    fs::write(tb.join("unique_id"), "a1b2-ééé\u{202E}\n").unwrap();
    let devs = scan_bus_trust_devices_in(&td.0.join("tb"), &td.0.join("usb"));
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].name, "Dock Pro");
    assert_eq!(devs[0].vendor, "Acme");
    assert_eq!(devs[0].id_tag, "…-ééé");

    // 2. media_privacy: rejects non-numeric video*/card* & strips Bidi from names/comm.
    let v4l2 = td.0.join("v4l2");
    fs::create_dir_all(v4l2.join("video0")).unwrap();
    fs::create_dir_all(v4l2.join("video_bogus")).unwrap();
    fs::write(v4l2.join("video0/name"), "Cam\t\u{202E}HD\x07\n").unwrap();
    fs::write(v4l2.join("video_bogus/name"), "ShouldSkip\n").unwrap();
    assert_eq!(scan_v4l2_cameras_in(&v4l2), vec!["Cam HD"]);

    let asound = td.0.join("asound");
    fs::create_dir_all(asound.join("card0/pcm0c/sub0")).unwrap();
    fs::create_dir_all(asound.join("card_x/pcm0c/sub0")).unwrap();
    fs::write(
        asound.join("card0/pcm0c/sub0/status"),
        "state: RUNNING\nowner_pid: 77\n",
    )
    .unwrap();
    fs::write(
        asound.join("card_x/pcm0c/sub0/status"),
        "state: RUNNING\nowner_pid: 77\n",
    )
    .unwrap();
    let proc_dir = td.0.join("proc");
    fs::create_dir_all(proc_dir.join("77")).unwrap();
    fs::write(proc_dir.join("77/comm"), "rec\u{202E}\x1bapp\n").unwrap();
    let mics = scan_alsa_capture_in(&asound, &proc_dir);
    assert_eq!(mics.len(), 1);
    assert_eq!(mics[0].comm, "recapp");

    // 3. power_endurance: non-finite intermediate overflow and negative energy become None.
    let sys = td.0.join("pwr/sys");
    let proc_pwr = td.0.join("pwr/proc");
    fs::create_dir_all(sys.join("class/power_supply/BAT0")).unwrap();
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/power_supply/BAT0/type"), "Battery\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/status"), "Discharging\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/voltage_now"), "1e305\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/charge_now"), "1e305\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/charge_full"), "1e305\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/charge_full_design"), "1e305\n").unwrap();
    fs::write(sys.join("class/power_supply/BAT0/current_now"), "1e305\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "cpu\u{202E}pkg\t\n").unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/power1_average"), "15000000\n").unwrap();
    let psnap = probe_power_endurance_in(&sys, &proc_pwr, &td.0.join("missing.conf"));
    let bat = psnap.battery.expect("BAT0 present");
    assert!(bat.energy_now_wh.is_none());
    assert!(bat.energy_full_wh.is_none());
    assert!(bat.energy_design_wh.is_none());
    assert!(bat.power_watts.is_none());
    assert!(bat.health_percent.is_none());
    assert!(bat.estimated_minutes.is_none());
    assert_eq!(psnap.power_rails[0].label, "cpupkg");

    // Negative direct energy is rejected as None.
    fs::write(sys.join("class/power_supply/BAT0/energy_now"), "-5000000\n").unwrap();
    let psnap2 = probe_power_endurance_in(&sys, &proc_pwr, &td.0.join("missing.conf"));
    assert!(psnap2.battery.unwrap().energy_now_wh.is_none());

    // 4. wakeup_sources: PCI traversal blocked, invalid USB sys_ids skipped, Bidi stripped.
    let acpi = parse_proc_acpi_wakeup(
        "XHC\u{202E}\tS3\t*enabled\tpci:../../../../etc\nGLAN\tS4\tnot_enabled\tpci:0000:00:1f.6\n",
    );
    assert_eq!(acpi.len(), 2);
    assert_eq!(acpi[0].device, "XHC");
    assert_eq!(acpi[0].label, "XHC");
    assert!(acpi[0].enabled);
    assert!(!acpi[1].enabled);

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
    assert_eq!(uw[0].sys_id, "1-3");
    assert_eq!(uw[0].label, "Mouse V3");
}

#[test]
fn os_conv_rem2_snapper_rail_and_a11y_security_guards() {
    use std::os::unix::fs::symlink;

    // 1. snapper_coredump: normalized protected path checks & Bidi rejection.
    for blocked in [
        "/etc//shadow",
        "/etc/./shadow",
        "/etc/shadow/",
        "/etc/sudoers.d//99-evil",
        "/etc/sudoers.d",
        "/etc/\u{202E}shadow",
        "/",
    ] {
        assert!(
            validate_restore_target_path(blocked).is_err(),
            "expected rejection for {blocked:?}"
        );
    }
    let rows = parse_snapper_csv_list(
        "root,/,10,no,no,single,,2026-12-20 08:00:00,\u{202E}root,number,\u{061C}desc\tline\n",
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].user, "root");
    assert_eq!(rows[0].description, "desc line");

    let (comm, _, _, _) = parse_coredump_filename(
        "core.app\u{202E}bad.1000.boot.123.1797289895000000.zst",
    )
    .unwrap();
    assert_eq!(comm, "appbad");

    let td = TempDirGuard::new("rem2");
    let cd = td.0.join("coredump");
    fs::create_dir_all(&cd).unwrap();
    let real_core = cd.join("core.real.1000.boot.12.1000.zst");
    let sym_core = cd.join("core.sym.1000.boot.13.2000.zst");
    fs::write(&real_core, b"abc").unwrap();
    symlink(&real_core, &sym_core).unwrap();
    let inv = scan_coredump_dir_in(&cd);
    assert_eq!(inv.entries.len(), 1);
    assert_eq!(inv.entries[0].pid, 12);

    // 2. rail_layout: canonical 17-char Bidi stripping, thermal i16 overflow guard, tooltip sanitize.
    let raw_cfg = RailLayoutConfig {
        capsules: vec![DeclarativeStatusCapsule {
            id: "bidi_cap".into(),
            label: "\u{202E}A\tB\u{061C}\u{FEFF}".into(),
            enabled: true,
            interval_secs: 10,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::SysfsThermal {
                zone_name: "cpu\u{2066}0".into(),
                warn_c: 85,
            },
        }],
        ..RailLayoutConfig::default()
    }
    .sanitized();
    assert_eq!(raw_cfg.capsules[0].label, "A B");
    assert!(matches!(
        &raw_cfg.capsules[0].probe,
        DeclarativeProbeKind::SysfsThermal { zone_name, .. } if zone_name == "cpu0"
    ));

    let sys = td.0.join("sys");
    fs::create_dir_all(sys.join("class/hwmon/hwmon0")).unwrap();
    fs::write(sys.join("class/hwmon/hwmon0/name"), "cpu\u{202E}t\n").unwrap();
    // 65_536_000 / 1000 == 65_536 which wraps to 0 as i16 without checked conversion.
    fs::write(sys.join("class/hwmon/hwmon0/temp1_input"), "65536000\n").unwrap();
    let ovf = evaluate_declarative_capsule_in(
        &DeclarativeStatusCapsule {
            id: "ovf".into(),
            label: "T".into(),
            enabled: true,
            interval_secs: 10,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::SysfsThermal {
                zone_name: "cpu\u{202E}t".into(),
                warn_c: 85,
            },
        },
        &sys,
        &[],
        false,
    );
    assert!(!ovf.active);
    assert!(!crate::passkey::has_control_or_bidi(&ovf.tooltip));

    // 3. accessibility: exact key match in settings.ini and refuse clobbering oversized input.kdl.
    let niri = td.0.join("niri");
    fs::create_dir_all(niri.join("conf")).unwrap();
    let g4 = td.0.join("gtk4.ini");
    fs::write(&g4, "[Settings]\ngtk-enable-animations-extra=0\n").unwrap();
    let state_p = td.0.join("a11y.json");
    let probed = probe_accessibility_state_in(&state_p, &niri, Some(&g4));
    assert!(!probed.gtk_animations_disabled);

    fs::write(niri.join("conf/input.kdl"), vec![b' '; 600 * 1024]).unwrap();
    assert!(
        apply_accessibility_state_in(
            &state_p,
            &niri,
            None,
            Some(&g4),
            &AccessibilityPreset::Standard.to_state(),
            false,
        )
        .is_err()
    );
}
