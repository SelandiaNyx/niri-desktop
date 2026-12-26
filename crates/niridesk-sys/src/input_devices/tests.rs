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

#[test]
fn input_bus_type_mapping_and_device_helpers() {
    let cases = [
        (0x0003, InputBusType::Usb, "usb"),
        (0x0005, InputBusType::Bluetooth, "bluetooth"),
        (0x0011, InputBusType::Ps2, "ps2"),
        (0x0012, InputBusType::Ps2, "ps2"),
        (0x0017, InputBusType::Ps2, "ps2"),
        (0x0018, InputBusType::I2c, "i2c"),
        (0x001c, InputBusType::I2c, "i2c"),
        (0x001d, InputBusType::I2c, "i2c"),
        (0x0006, InputBusType::Virtual, "virtual"),
        (0x0004, InputBusType::Other(0x0004), "other"),
        (0x0020, InputBusType::Other(0x0020), "other"),
    ];
    for (raw, expected, slug) in cases {
        let bus = InputBusType::from_raw(raw);
        assert_eq!(bus, expected, "raw bus 0x{raw:04x}");
        assert_eq!(bus.slug(), slug, "slug for raw bus 0x{raw:04x}");
    }

    let dev = InputDeviceInfo {
        name: "Test".into(),
        bus: InputBusType::Usb,
        vendor_id: 0x00ab,
        product_id: 0x000f,
        version: 0x0100,
        event_handler: "event12".into(),
        handlers: vec!["event12".into()],
        phys: "usb-0/input0".into(),
        sysfs_path: "/devices/usb0".into(),
        category: InputDeviceCategory::Keyboard,
        is_virtual: false,
    };
    assert_eq!(dev.vid_pid(), "00ab:000f");
    assert_eq!(dev.dev_node(), "/dev/input/event12");
}

#[test]
fn proc_input_filters_noise_buses_alsa_case_and_key_thresholds() {
    let fixture = concat!(
        "I: Bus=0003 Vendor=1111 Product=0001 Version=0001\nN: Name=\"Lower Alsa\"\nP: Phys=alsa\nH: Handlers=kbd sysrq event1\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0003 Vendor=1111 Product=0002 Version=0001\nN: Name=\"Mixed Alsa\"\nP: Phys=Alsa\nH: Handlers=kbd sysrq event2\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0001 Vendor=1111 Product=0003 Version=0001\nN: Name=\"PCI Virtual\"\nS: Sysfs=/devices/virtual/input/input3\nH: Handlers=kbd sysrq event3\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0002 Vendor=1111 Product=0004 Version=0001\nN: Name=\"ISAPNP\"\nH: Handlers=kbd sysrq event4\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0010 Vendor=1111 Product=0005 Version=0001\nN: Name=\"ISA\"\nH: Handlers=kbd sysrq event5\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0019 Vendor=1111 Product=0006 Version=0001\nN: Name=\"HOST\"\nH: Handlers=kbd sysrq event6\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0000 Vendor=1111 Product=0007 Version=0001\nN: Name=\"Zero NonVirtual\"\nS: Sysfs=/devices/platform/foo\nH: Handlers=kbd sysrq event7\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0000 Vendor=1111 Product=0008 Version=0001\nN: Name=\"Zero Virtual\"\nS: Sysfs=/devices/virtual/input/input8\nH: Handlers=kbd sysrq event8\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0003 Vendor=1111 Product=0009 Version=0001\nN: Name=\"ABS Only HID\"\nH: Handlers=event9\nB: EV=9\nB: KEY=f0000\n\n",
        "I: Bus=0003 Vendor=1111 Product=0010 Version=0001\nN: Name=\"Kbd Only 3 Core\"\nH: Handlers=kbd event10\nB: EV=2\nB: KEY=70000\n\n",
        "I: Bus=0003 Vendor=1111 Product=0011 Version=0001\nN: Name=\"Kbd Sysrq 2 Core\"\nH: Handlers=kbd sysrq event11\nB: EV=2\nB: KEY=30000\n\n",
        "I: Bus=0003 Vendor=1111 Product=0012 Version=0001\nN: Name=\"No Handler 4 Core\"\nH: Handlers=event12\nB: EV=2\nB: KEY=f0000\n",
    );
    let parsed = parse_proc_bus_input_devices(fixture);
    let summary: Vec<(&str, InputBusType, bool)> = parsed
        .iter()
        .map(|d| (d.event_handler.as_str(), d.bus, d.is_virtual))
        .collect();
    assert_eq!(summary, vec![("event11", InputBusType::Usb, false), ("event12", InputBusType::Usb, false), ("event8", InputBusType::Virtual, true)]);
}

#[test]
fn proc_input_classifies_category_precedence_and_direct_touchscreen() {
    let fixture = concat!(
        "I: Bus=0003 Vendor=2000 Product=0001 Version=0001\nN: Name=\"Huion Drawing Pad\"\nH: Handlers=event1\nB: EV=a\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=2000 Product=0002 Version=0001\nN: Name=\"Wacom Touchpad\"\nH: Handlers=event2\nB: EV=a\nB: KEY=20 0 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=2000 Product=0003 Version=0001\nN: Name=\"Wacom Touchpad\"\nH: Handlers=event3\nB: EV=a\nB: KEY=1 0 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=2000 Product=0004 Version=0001\nN: Name=\"Touchscreen\"\nH: Handlers=event4\nB: PROP=2\nB: EV=a\nB: KEY=400 10000 0 0 0 0\n\n",
        "I: Bus=0018 Vendor=2000 Product=0005 Version=0001\nN: Name=\"Generic Pad\"\nH: Handlers=event5\nB: PROP=8\nB: EV=2\n\n",
        "I: Bus=0018 Vendor=2000 Product=0006 Version=0001\nN: Name=\"Apple Trackpad\"\nH: Handlers=event6\nB: EV=4\n\n",
        "I: Bus=0005 Vendor=2000 Product=0007 Version=0001\nN: Name=\"DualSense\"\nH: Handlers=event7\nB: EV=a\n\n",
        "I: Bus=0003 Vendor=2000 Product=0008 Version=0001\nN: Name=\"Flight Stick\"\nH: Handlers=event8\nB: EV=2\nB: KEY=100000000 0 0 0 0\n\n",
        "I: Bus=0011 Vendor=2000 Product=0009 Version=0001\nN: Name=\"TrackPoint\"\nH: Handlers=mouse0 event9\nB: PROP=20\nB: EV=2\n\n",
        "I: Bus=0003 Vendor=2000 Product=0010 Version=0001\nN: Name=\"NoMouseHandler\"\nH: Handlers=event10\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n",
    );
    let parsed = parse_proc_bus_input_devices(fixture);
    let pairs: Vec<(&str, InputDeviceCategory)> = parsed.iter().map(|d| (d.event_handler.as_str(), d.category)).collect();
    // event4 (INPUT_PROP_DIRECT touchscreen without touchpad keyword) must be excluded.
    assert_eq!(pairs, vec![
        ("event10", InputDeviceCategory::Mouse), ("event9", InputDeviceCategory::Mouse),
        ("event6", InputDeviceCategory::Touchpad), ("event5", InputDeviceCategory::Touchpad), ("event2", InputDeviceCategory::Touchpad),
        ("event7", InputDeviceCategory::Gamepad), ("event8", InputDeviceCategory::Gamepad),
        ("event1", InputDeviceCategory::Tablet), ("event3", InputDeviceCategory::Tablet),
    ]);
}

#[test]
fn proc_input_deduplicates_phys_roots_and_sorts_deterministically() {
    let fixture = concat!(
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"First Mouse\"\nP: Phys=usb-a/input0\nH: Handlers=mouse0 event20\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"Dup Mouse\"\nP: Phys=usb-a/input1\nH: Handlers=mouse1 event21\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"Empty Tail Dup\"\nP: Phys=usb-a/input\nH: Handlers=mouse2 event22\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"NonDigit Tail\"\nP: Phys=usb-a/input0a\nH: Handlers=mouse3 event23\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"Sibling Kbd\"\nP: Phys=usb-a/input2\nH: Handlers=kbd sysrq event24\nB: EV=2\nB: KEY=f0000\n\n",
        "I: Bus=0003 Vendor=1234 Product=5678 Version=0100\nN: Name=\"Other Port\"\nP: Phys=usb-b/input0\nH: Handlers=mouse4 event25\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=0000 Product=0000 Version=0100\nN: Name=\"ZeroVidA\"\nP: Phys=usb-z/input0\nH: Handlers=mouse5 event10\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0003 Vendor=0000 Product=0000 Version=0100\nN: Name=\"ZeroVidB\"\nP: Phys=usb-z/input1\nH: Handlers=mouse6 event2\nB: EV=6\nB: REL=3\nB: KEY=10000 0 0 0 0\n\n",
        "I: Bus=0006 Vendor=0000 Product=0000 Version=0100\nN: Name=\"aaa virt kbd\"\nH: Handlers=kbd sysrq event1\nB: EV=2\nB: KEY=f0000\n",
    );
    let parsed = parse_proc_bus_input_devices(fixture);
    let summary: Vec<(&str, &str)> = parsed.iter().map(|d| (d.event_handler.as_str(), d.name.as_str())).collect();
    assert_eq!(summary, vec![
        ("event24", "Sibling Kbd"), ("event20", "First Mouse"), ("event23", "NonDigit Tail"),
        ("event25", "Other Port"), ("event10", "ZeroVidA"), ("event2", "ZeroVidB"), ("event1", "aaa virt kbd"),
    ]);
}

#[test]
fn proc_input_handles_malformed_lines_quotes_case_and_device_cap() {
    let raw = concat!(
        "\r\nU: Uniq=ignored\r\nrandom junk line\r\n\r\n",
        "i: Bus=0003 Vendor=1111 Product=1111 Version=0001\r\n",
        "H: Handlers=kbd sysrq event0\r\nB: EV=2\r\nB: KEY=f0000\r\n\r\n",
        "I: bus=0003 Vendor=1111 Product=1111 Version=0001\r\n",
        "H: Handlers=kbd sysrq event1\r\nB: EV=2\r\nB: KEY=f0000\r\n\r\n",
        "I: Bus=0003 Vendor=0001 Product=0002 Version=0003\r\n",
        "N: Name=\"A\\\"B\\\\C\\nD\"\r\n",
        "H: Handlers=event event2a event2\r\n",
        "B: EV=6 junk\r\nB: REL=3 bad\r\n",
        "B: KEY=nothex 10000 0 0 0 0\r\n\r\n",
        "I: Bus=0003 Vendor=0001 Product=0003 Version=0003\r\n",
        "N: Name=\"   \u{202E}\x07   \"\r\n",
        "H: Handlers=kbd sysrq event3\r\nB: EV=2\r\nB: KEY=f0000\r\n\r\n",
        "I: Bus=0003 Vendor=0001 Product=0004 Version=0003\r\n",
        "N: Name=\"unterminated\r\n",
        "H: Handlers=kbd sysrq event4\r\nB: EV=2\r\nB: KEY=f0000",
    );
    let parsed = parse_proc_bus_input_devices(raw);
    assert_eq!(parsed.len(), 3);
    // ASCII '"' (0x22) sorts before 'e' (0x65) within Keyboard category.
    assert_eq!(parsed[0].event_handler, "event4");
    assert_eq!(parsed[0].name, "\"unterminated");
    assert_eq!(parsed[1].event_handler, "event3");
    assert_eq!(parsed[1].name, "event3");
    assert_eq!(parsed[2].event_handler, "event2");
    assert_eq!(parsed[2].name, r#"A"B\C\nD"#);

    // UTF-8 char-boundary truncation + post-cap trim.
    assert_eq!(strip_bidi_and_control_capped("   你好", 6), "你");

    // MAX_INPUT_DEVICES = 512 hard cap.
    let mut bulk = String::new();
    for i in 0..520 {
        bulk.push_str(&format!(
            "I: Bus=0003 Vendor=0000 Product=0000 Version=0001\n\
             N: Name=\"Kbd{i}\"\nH: Handlers=kbd sysrq event{i}\nB: EV=2\nB: KEY=f0000\n\n"
        ));
    }
    assert_eq!(parse_proc_bus_input_devices(&bulk).len(), 512);
}

#[test]
fn fcitx5_profile_handles_ordering_fallbacks_malformed_and_utf8_cap() {
    let empty = parse_fcitx5_profile("   \n# comment\n; semicolon\nno-equals\n[Groups/0\n");
    assert_eq!(empty, Fcitx5ProfileSummary::default());

    let long_cjk = "中".repeat(60);
    let raw = format!(
        "[Groups/10]\nName=Ten\nDefault Layout=de\nDefaultIM=im10\n\
         [Groups/10/Items/0]\nName=Rime\n\
         [Groups/10/Items/1]\nLayout=us\n\
         [Groups/2]\nName=Two\nName=\u{202E}\x07   \nDefaultIM=A=B\n\
         [Groups/2/Items/0]\nName=rime\n\
         [Groups/2/Items/1]\nName=Rime\n\
         [OtherSection]\nName=Ignored\n\
         [Groups/alpha]\nDefault Layout=fr\n\
         [Groups/alpha/Items/0]\nName={long_cjk}\n\
         [Groups/0/Extra]\nName=IgnoredNested\n\
         [GroupOrder]\n0=Ten\n"
    );
    let parsed = parse_fcitx5_profile(&raw);
    let names: Vec<&str> = parsed.groups.iter().map(|g| g.group_name.as_str()).collect();
    assert_eq!(names, vec!["Ten", "Two", "alpha"]);
    assert_eq!(parsed.active_group.as_deref(), Some("Ten"));
    assert_eq!(parsed.default_layout.as_deref(), Some("de"));
    assert_eq!(parsed.default_im.as_deref(), Some("im10"));
    assert_eq!(parsed.groups[0].items.len(), 1);
    assert_eq!(parsed.groups[1].default_im.as_deref(), Some("A=B"));
    let expected_cjk = "中".repeat(53);
    assert_eq!(parsed.configured_ims, vec!["Rime", "rime", expected_cjk.as_str()]);
    assert!(expected_cjk.len() <= 160);
}

#[test]
fn fcitx5_pid_probe_handles_uid_cmdline_fallback_and_lowest_pid() {
    let dir = make_temp_dir("fcitx5-edge");
    assert_eq!(probe_fcitx5_pid_in(&dir.join("missing"), Some(1000)), None);

    let proc_root = dir.join("proc");
    fs::create_dir_all(&proc_root).expect("create proc root");
    fs::create_dir_all(proc_root.join("notapid")).expect("create non-pid");
    fs::write(proc_root.join("50"), "regular file").expect("create regular file");

    // Wrong binary name despite prefix match.
    fs::create_dir_all(proc_root.join("90")).expect("create pid 90");
    fs::write(proc_root.join("90/comm"), "fcitx5-wrapper\n").expect("write comm 90");
    fs::write(proc_root.join("90/cmdline"), b"/usr/bin/fcitx5-wrapper\0").expect("write cmd 90");
    fs::write(proc_root.join("90/status"), "Uid:\t1000\t1000\n").expect("write status 90");

    // Renamed `comm` but matching `cmdline` basename (higher PID).
    fs::create_dir_all(proc_root.join("900")).expect("create pid 900");
    fs::write(proc_root.join("900/comm"), "wrapper\n").expect("write comm 900");
    fs::write(proc_root.join("900/cmdline"), b"/usr/bin/fcitx5\0-d\0").expect("write cmd 900");
    fs::write(proc_root.join("900/status"), "Uid:\t1000\t1000\n").expect("write status 900");

    // Matching PID without `status` (skipped when UID requested, matched when UID is None).
    fs::create_dir_all(proc_root.join("120")).expect("create pid 120");
    fs::write(proc_root.join("120/comm"), "fcitx5\n").expect("write comm 120");

    assert_eq!(probe_fcitx5_pid_in(&proc_root, Some(1000)), Some(900));
    assert_eq!(probe_fcitx5_pid_in(&proc_root, Some(2000)), None);
    assert_eq!(probe_fcitx5_pid_in(&proc_root, None), Some(120));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn extended_mime_roles_matrix_and_desktop_id_boundaries() {
    let matrix: &[(ExtendedMimeRole, &[&str], &[&str])] = &[
        (
            ExtendedMimeRole::ImageViewer,
            &["image/png", "image/jpeg", "image/webp", "image/gif"],
            &["Viewer", "Photography", "RasterGraphics"],
        ),
        (
            ExtendedMimeRole::VideoPlayer,
            &["video/mp4", "video/x-matroska", "video/webm"],
            &["Video"],
        ),
        (
            ExtendedMimeRole::AudioPlayer,
            &["audio/mpeg", "audio/flac", "audio/ogg", "audio/wav"],
            &["Audio", "Music"],
        ),
        (
            ExtendedMimeRole::PdfViewer,
            &["application/pdf"],
            &["Viewer", "DocumentViewer"],
        ),
        (
            ExtendedMimeRole::ArchiveManager,
            &[
                "application/zip",
                "application/x-tar",
                "application/x-7z-compressed",
                "application/gzip",
            ],
            &["Archiving", "Compression"],
        ),
    ];
    assert_eq!(matrix.len(), ExtendedMimeRole::ALL.len());
    for &(role, mimes, fallbacks) in matrix {
        assert_eq!(role.primary_mime(), mimes[0]);
        assert_eq!(role.mime_types(), mimes);
        assert_eq!(role.fallback_categories(), fallbacks);
        let mut expected_args = vec!["default", "mpv.desktop"];
        expected_args.extend_from_slice(mimes);
        assert_eq!(
            build_xdg_mime_set_args(role, "  mpv.desktop  ").expect("trimmed valid id"),
            expected_args
        );
    }

    assert_eq!(
        validate_desktop_entry_id("  org.example.App.desktop \t").expect("trimmed"),
        "org.example.App.desktop"
    );
    let exact_255 = format!("{}.desktop", "a".repeat(255 - ".desktop".len()));
    let over_256 = format!("{}.desktop", "a".repeat(256 - ".desktop".len()));
    assert_eq!(validate_desktop_entry_id(&exact_255).expect("255 ok"), exact_255);
    assert!(build_xdg_mime_set_args(ExtendedMimeRole::VideoPlayer, "-h.desktop").is_err());

    for bad in [
        "   ",
        over_256.as_str(),
        "-h.desktop",
        "MPV.DESKTOP",
        "a\\b.desktop",
        "a\0b.desktop",
        "a\nb.desktop",
        "a\rb.desktop",
        "a\tb.desktop",
        "a\x1bb.desktop",
        "a\x7fb.desktop",
        "a\u{0085}b.desktop",
        "a\u{009f}b.desktop",
        "\u{FEFF}app.desktop",
    ] {
        assert!(validate_desktop_entry_id(bad).is_err(), "should reject {bad:?}");
    }
}

#[test]
fn parse_desktop_mime_types_categories_and_candidate_cap() {
    let desktop = concat!(
        "MimeType=text/plain;\n",
        "[desktop entry]\nMimeType=image/bmp;\n",
        "[Desktop Entry]\n# comment\nmimetype=audio/wav;\n",
        "MimeType= Image/PNG ; video/mp4 ; ; image/png ; Application/PDF\n",
        "MimeType=audio/mpeg;\n",
        "[Desktop Action alt]\nMimeType=audio/flac;\n",
    );
    assert_eq!(
        parse_desktop_mime_types(desktop),
        vec!["image/png", "video/mp4", "application/pdf"]
    );

    assert!(categories_match_extended_role(
        &["  viewer ".into()],
        ExtendedMimeRole::ImageViewer
    ));
    assert!(categories_match_extended_role(
        &["rAsTeRgRaPhIcS".into()],
        ExtendedMimeRole::ImageViewer
    ));
    assert!(categories_match_extended_role(
        &["documentviewer".into()],
        ExtendedMimeRole::PdfViewer
    ));
    assert!(categories_match_extended_role(
        &["compression".into()],
        ExtendedMimeRole::ArchiveManager
    ));
    assert!(categories_match_extended_role(
        &["music".into()],
        ExtendedMimeRole::AudioPlayer
    ));
    assert!(!categories_match_extended_role(
        &["Network".into()],
        ExtendedMimeRole::VideoPlayer
    ));

    let dir = make_temp_dir("mime-cap");
    let invalid_utf8 = dir.join("bad.desktop");
    fs::write(&invalid_utf8, [0xff, 0xfe, 0x80]).expect("write invalid utf8");
    assert!(desktop_entry_supports_extended_role(
        &invalid_utf8,
        &["Video".into()],
        ExtendedMimeRole::VideoPlayer
    ));

    let missing = dir.join("missing.desktop");
    let mut apps = vec![("app0.desktop".to_string(), missing.clone(), vec!["Video".into()])];
    for i in 0..18 {
        apps.push((format!("app{i}.desktop"), missing.clone(), vec!["Video".into()]));
    }
    let ids = collect_extended_role_candidate_ids(&apps, ExtendedMimeRole::VideoPlayer);
    assert_eq!(ids.len(), 16);
    assert_eq!(ids[0], "app0.desktop");
    assert_eq!(ids[15], "app15.desktop");

    let _ = fs::remove_dir_all(&dir);
}
