//! Unit tests for `niridesk_sys::input_devices` (procfs parser, Fcitx5 diagnostics, MIME roles).
//!
//! - **What this file owns**: Isolated fixture-based tests covering `/proc/bus/input/devices`
//!   classification and deduplication, `~/.config/fcitx5/profile` + mock `/proc` probing, and
//!   [`ExtendedMimeRole`] validation and `.desktop` matching.
//! - **Safety boundaries**: Strictly read-only / temporary fixture directories; zero live daemon
//!   restarts or system mutations.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

fn make_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!(
        "niridesk-input-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn parses_real_input_devices_and_filters_acpi_and_alsa_noise() {
    let fixture = r#"
I: Bus=0019 Vendor=0000 Product=0001 Version=0000
N: Name="Power Button"
P: Phys=LNXPWRBN/button/input0
S: Sysfs=/devices/platform/LNXPWRBN:00/input/input2
H: Handlers=kbd event2
B: PROP=0
B: EV=3
B: KEY=8000 10000000000000 0

I: Bus=0000 Vendor=0000 Product=0000 Version=0000
N: Name="HDA Intel PCH HDMI/DP,pcm=3"
P: Phys=ALSA
S: Sysfs=/devices/pci0000:00/sound/card1/input16
H: Handlers=event16
B: PROP=0
B: EV=21
B: SW=140

I: Bus=0003 Vendor=0416 Product=5021 Version=0110
N: Name="Maxsun USB_HID"
P: Phys=usb-0000:80:14.0-8/input0
S: Sysfs=/devices/pci0000:80/usb3/3-8/input/input9
H: Handlers=event9
B: PROP=0
B: EV=9

I: Bus=0003 Vendor=36f9 Product=d000 Version=0111
N: Name="C-Media Electronics Inc. XIBERIA S21 MAX"
P: Phys=usb-0000:80:14.0-9.3/input4
S: Sysfs=/devices/pci0000:80/usb3/3-9/input/input12
H: Handlers=kbd event12
B: PROP=0
B: EV=13
B: KEY=40 0 0 0 0 0 0 1000000000 c000000000000 0

I: Bus=0003 Vendor=2dc8 Product=5209 Version=0111
N: Name="8BitDo Retro 108 Keyboard"
P: Phys=usb-0000:80:14.0-5/input1
S: Sysfs=/devices/pci0000:80/usb3/3-5/input/input8
H: Handlers=sysrq kbd leds event8
B: PROP=0
B: EV=12001f
B: KEY=3f00733fff 0 0 483ffff17aff32d bfd4444600000000 1 130ff38b17d007 ffff7bfad941dfff ffbeffdfffefffff fffffffffffffffe

I: Bus=0003 Vendor=1532 Product=00c5 Version=0111
N: Name="Razer DeathAdder V3 HyperSpeed"
P: Phys=usb-0000:80:14.0-10.4/input0
S: Sysfs=/devices/pci0000:80/usb3/3-10/input/input33
H: Handlers=event3 mouse0
B: PROP=0
B: EV=17
B: KEY=3f0000 0 0 0 0
B: REL=903

I: Bus=0003 Vendor=1532 Product=00c5 Version=0111
N: Name="Razer DeathAdder V3 HyperSpeed Mouse"
P: Phys=usb-0000:80:14.0-10.4/input1
S: Sysfs=/devices/pci0000:80/usb3/3-10/input/input34
H: Handlers=event5 mouse2
B: PROP=0
B: EV=17
B: KEY=3f0000 0 0 0 0
B: REL=903

I: Bus=0018 Vendor=04f3 Product=3128 Version=0100
N: Name="ELAN071A:00 04F3:3128 Touchpad"
P: Phys=i2c-ELAN071A:00
S: Sysfs=/devices/platform/AMDI0010:01/i2c-1/input/input14
H: Handlers=mouse1 event14
B: PROP=5
B: EV=1b
B: KEY=e520 10000 0 0 0 0

I: Bus=0011 Vendor=0001 Product=0001 Version=ab41
N: Name="AT Translated Set 2 keyboard"
P: Phys=isa0060/serio0/input0
S: Sysfs=/devices/platform/i8042/serio0/input/input4
H: Handlers=sysrq kbd event4 leds
B: PROP=0
B: EV=120013
B: KEY=402000000 3803078f800d001 feffffdfffefffff fffffffffffffffe

I: Bus=0005 Vendor=054c Product=0ce6 Version=0100
N: Name="Wireless Controller"
P: Phys=6c:2f:80:90:a3:7a
S: Sysfs=/devices/pci0000:00/bluetooth/hci0/input20
H: Handlers=event20 js0
B: PROP=0
B: EV=20001b
B: KEY=7cdb000000000000 0 0 0 0

I: Bus=0003 Vendor=056a Product=0374 Version=0108
N: Name="Wacom Intuos S Pen"
P: Phys=usb-0000:00:14.0-2/input0
S: Sysfs=/devices/pci0000:00/usb1/input/input22
H: Handlers=mouse3 event22
B: PROP=0
B: EV=1b
B: KEY=1c01 0 0 0 0 0

I: Bus=0006 Vendor=0000 Product=0000 Version=0000
N: Name="ydotool virtual device"
P: Phys=
S: Sysfs=/devices/virtual/input/input99
H: Handlers=sysrq kbd event99
B: PROP=0
B: EV=120013
B: KEY=fffffffffffffffe
"#;

    let parsed = parse_proc_bus_input_devices(fixture);
    assert_eq!(
        parsed.len(),
        7,
        "expected 6 physical + 1 virtual device, got {parsed:?}"
    );

    let kb_usb = parsed.iter().find(|d| d.event_handler == "event8").unwrap();
    assert_eq!(kb_usb.category, InputDeviceCategory::Keyboard);
    assert_eq!(kb_usb.bus, InputBusType::Usb);
    assert_eq!(kb_usb.vid_pid(), "2dc8:5209");
    assert!(!kb_usb.is_virtual);

    let kb_ps2 = parsed.iter().find(|d| d.event_handler == "event4").unwrap();
    assert_eq!(kb_ps2.category, InputDeviceCategory::Keyboard);
    assert_eq!(kb_ps2.bus, InputBusType::Ps2);

    let mouse = parsed.iter().find(|d| d.vid_pid() == "1532:00c5").unwrap();
    assert_eq!(mouse.category, InputDeviceCategory::Mouse);
    assert_eq!(mouse.bus, InputBusType::Usb);
    assert_eq!(mouse.dev_node(), "/dev/input/event3");

    let touchpad = parsed.iter().find(|d| d.event_handler == "event14").unwrap();
    assert_eq!(touchpad.category, InputDeviceCategory::Touchpad);
    assert_eq!(touchpad.bus, InputBusType::I2c);
    assert_eq!(touchpad.vid_pid(), "04f3:3128");

    let gamepad = parsed.iter().find(|d| d.event_handler == "event20").unwrap();
    assert_eq!(gamepad.category, InputDeviceCategory::Gamepad);
    assert_eq!(gamepad.bus, InputBusType::Bluetooth);
    assert_eq!(gamepad.vid_pid(), "054c:0ce6");

    let tablet = parsed.iter().find(|d| d.event_handler == "event22").unwrap();
    assert_eq!(tablet.category, InputDeviceCategory::Tablet);
    assert_eq!(tablet.vid_pid(), "056a:0374");

    let virt = parsed.iter().find(|d| d.event_handler == "event99").unwrap();
    assert_eq!(virt.category, InputDeviceCategory::Keyboard);
    assert_eq!(virt.bus, InputBusType::Virtual);
    assert!(virt.is_virtual);
}

#[test]
fn probes_proc_input_fixture_file_and_handles_missing_gracefully() {
    let dir = make_temp_dir("proc-input");
    let missing = dir.join("missing");
    assert!(probe_input_devices_from(&missing).is_empty());

    let file = dir.join("devices");
    fs::write(
        &file,
        "I: Bus=0003 Vendor=046d Product=c077 Version=0111\nN: Name=\"Logitech Mouse\"\nP: Phys=usb-1/input0\nH: Handlers=mouse0 event1\nB: EV=17\nB: KEY=70000 0 0 0 0\nB: REL=903\n",
    )
    .unwrap();
    let list = probe_input_devices_from(&file);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].category, InputDeviceCategory::Mouse);
    assert_eq!(list[0].vid_pid(), "046d:c077");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_fcitx5_profile_and_probes_mock_proc_diagnostics() {
    let profile_raw = r#"
[Groups/0]
# Group Name
Name=默认
# Layout
Default Layout=us
# Default Input Method
DefaultIM=rime

[Groups/0/Items/0]
Name=keyboard-us
# Layout=

[Groups/0/Items/1]
Name=rime
Layout=us

[Groups/1]
Name=日本語
Default Layout=jp
DefaultIM=mozc

[Groups/1/Items/0]
Name=mozc

[GroupOrder]
0=默认
1=日本語
"#;
    let parsed = parse_fcitx5_profile(profile_raw);
    assert_eq!(parsed.active_group.as_deref(), Some("默认"));
    assert_eq!(parsed.default_layout.as_deref(), Some("us"));
    assert_eq!(parsed.default_im.as_deref(), Some("rime"));
    assert_eq!(parsed.configured_ims, vec!["keyboard-us", "rime", "mozc"]);
    assert_eq!(parsed.groups.len(), 2);
    assert_eq!(parsed.groups[0].items[1].layout.as_deref(), Some("us"));

    let dir = make_temp_dir("fcitx5-diag");
    let cfg_root = dir.join("config");
    let proc_root = dir.join("proc");
    fs::create_dir_all(cfg_root.join("fcitx5")).unwrap();
    fs::write(cfg_root.join("fcitx5/profile"), profile_raw).unwrap();

    // Non-matching process (`fcitx5-configtool`) + matching user daemon (`fcitx5`)
    fs::create_dir_all(proc_root.join("120")).unwrap();
    fs::write(proc_root.join("120/comm"), "fcitx5-configto\n").unwrap();
    fs::write(proc_root.join("120/cmdline"), b"/usr/bin/fcitx5-configtool\0").unwrap();
    fs::write(
        proc_root.join("120/status"),
        "Name:\tfcitx5-configto\nUid:\t1000\t1000\t1000\t1000\n",
    )
    .unwrap();

    fs::create_dir_all(proc_root.join("456")).unwrap();
    fs::write(proc_root.join("456/comm"), "fcitx5\n").unwrap();
    fs::write(proc_root.join("456/cmdline"), b"/usr/bin/fcitx5\0-d\0").unwrap();
    fs::write(
        proc_root.join("456/status"),
        "Name:\tfcitx5\nUid:\t1000\t1000\t1000\t1000\n",
    )
    .unwrap();

    let diag = probe_fcitx5_diagnostics_in(&cfg_root, &proc_root, Some(1000));
    assert!(diag.profile_exists);
    assert_eq!(diag.running_pid, Some(456));
    assert_eq!(
        diag.profile.configured_ims,
        vec!["keyboard-us", "rime", "mozc"]
    );

    // Missing profile & wrong UID degrades gracefully
    let empty_cfg = dir.join("missing-cfg");
    let diag_missing = probe_fcitx5_diagnostics_in(&empty_cfg, &proc_root, Some(2000));
    assert!(!diag_missing.profile_exists);
    assert_eq!(diag_missing.running_pid, None);
    assert!(diag_missing.profile.configured_ims.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn extended_mime_roles_validate_args_and_match_desktop_files() {
    assert_eq!(ExtendedMimeRole::ImageViewer.primary_mime(), "image/png");
    assert_eq!(ExtendedMimeRole::VideoPlayer.primary_mime(), "video/mp4");
    assert_eq!(ExtendedMimeRole::AudioPlayer.primary_mime(), "audio/mpeg");
    assert_eq!(
        ExtendedMimeRole::PdfViewer.primary_mime(),
        "application/pdf"
    );
    assert_eq!(
        ExtendedMimeRole::ArchiveManager.primary_mime(),
        "application/zip"
    );

    let args = build_xdg_mime_set_args(ExtendedMimeRole::PdfViewer, "org.pwmt.zathura.desktop")
        .expect("valid desktop id");
    assert_eq!(
        args,
        vec!["default", "org.pwmt.zathura.desktop", "application/pdf"]
    );

    for bad in [
        "",
        "firefox",
        "../evil.desktop",
        "a/b.desktop",
        "bad\nid.desktop",
    ] {
        assert!(
            validate_desktop_entry_id(bad).is_err(),
            "expected invalid desktop ID rejection for {bad:?}"
        );
    }

    let dir = make_temp_dir("mime-desktop");
    let chrome_desktop = dir.join("com.google.Chrome.desktop");
    fs::write(
        &chrome_desktop,
        "[Desktop Entry]\nType=Application\nName=Google Chrome\nCategories=Network;WebBrowser;\nMimeType=text/html;application/pdf;\n\n[Desktop Action new-window]\nMimeType=image/png;\n",
    )
    .unwrap();

    assert!(desktop_entry_supports_extended_role(
        &chrome_desktop,
        &["Network".into(), "WebBrowser".into()],
        ExtendedMimeRole::PdfViewer
    ));
    // Must ignore `[Desktop Action ...]` MimeType so Chrome isn't falsely treated as ImageViewer!
    assert!(!desktop_entry_supports_extended_role(
        &chrome_desktop,
        &["Network".into(), "WebBrowser".into()],
        ExtendedMimeRole::ImageViewer
    ));

    let ark_desktop = dir.join("org.kde.ark.desktop");
    fs::write(
        &ark_desktop,
        "[Desktop Entry]\nType=Application\nName=Ark\nCategories=Qt;KDE;Utility;Archiving;\n",
    )
    .unwrap();
    assert!(desktop_entry_supports_extended_role(
        &ark_desktop,
        &["Qt".into(), "KDE".into(), "Utility".into(), "Archiving".into()],
        ExtendedMimeRole::ArchiveManager
    ));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sanitizes_bidi_controls_and_bounds_proc_input_and_desktop_ids() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert!(validate_desktop_entry_id(".desktop").is_err());
    for ch in bidi_all.chars() {
        let bad = format!("app{ch}.desktop");
        assert!(validate_desktop_entry_id(&bad).is_err(), "bidi U+{:04X}", ch as u32);
    }

    let huge_prefix = "0 ".repeat(80);
    let raw = format!(
        "I: Bus=0003 Vendor=046d Product=c077 Version=0111\n\
         N: Name=\"Key{bidi_all}\x1bboard\"\n\
         P: Phys=usb-1\u{202E}/input0\n\
         S: Sysfs=/devices/usb1\x07\n\
         H: Handlers=kbd sysrq event7 {}\n\
         B: EV=120013\n\
         B: KEY={huge_prefix}fffffffffffffffe\n",
        (0..40).map(|i| format!("extra{i}")).collect::<Vec<_>>().join(" ")
    );
    let list = parse_proc_bus_input_devices(&raw);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Keyboard");
    assert_eq!(list[0].phys, "usb-1/input0");
    assert_eq!(list[0].sysfs_path, "/devices/usb1");
    assert_eq!(list[0].handlers.len(), 32);

    let profile = parse_fcitx5_profile(&format!(
        "[Groups/0]\nName=默认{bidi_all}\x07\n[Groups/0/Items/0]\nName=ri\u{202E}me\n"
    ));
    assert_eq!(profile.active_group.as_deref(), Some("默认"));
    assert_eq!(profile.configured_ims, vec!["rime"]);
}
