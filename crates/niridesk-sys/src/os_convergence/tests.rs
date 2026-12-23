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
