//! Procfs input device and Fcitx5 profile/PID parser unit tests for `niridesk_sys::input_devices`.
//!
//! - **What this file owns**: Fixture-based tests covering `/proc/bus/input/devices` parsing,
//!   malformed/truncated input handling, device cap enforcement, and Fcitx5 profile + `/proc` PID
//!   diagnostics.
//! - **Safety boundaries**: Strictly read-only / temporary fixture directories; zero live daemon
//!   restarts or system mutations.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;

use super::super::*;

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

    let touchpad = parsed
        .iter()
        .find(|d| d.event_handler == "event14")
        .unwrap();
    assert_eq!(touchpad.category, InputDeviceCategory::Touchpad);
    assert_eq!(touchpad.bus, InputBusType::I2c);
    assert_eq!(touchpad.vid_pid(), "04f3:3128");

    let gamepad = parsed
        .iter()
        .find(|d| d.event_handler == "event20")
        .unwrap();
    assert_eq!(gamepad.category, InputDeviceCategory::Gamepad);
    assert_eq!(gamepad.bus, InputBusType::Bluetooth);
    assert_eq!(gamepad.vid_pid(), "054c:0ce6");

    let tablet = parsed
        .iter()
        .find(|d| d.event_handler == "event22")
        .unwrap();
    assert_eq!(tablet.category, InputDeviceCategory::Tablet);
    assert_eq!(tablet.vid_pid(), "056a:0374");

    let virt = parsed
        .iter()
        .find(|d| d.event_handler == "event99")
        .unwrap();
    assert_eq!(virt.category, InputDeviceCategory::Keyboard);
    assert_eq!(virt.bus, InputBusType::Virtual);
    assert!(virt.is_virtual);
}

#[test]
fn probes_proc_input_fixture_file_and_handles_missing_gracefully() {
    let dir_guard = PrivateStage::in_runtime("proc-input").unwrap();
    let dir = dir_guard.path().to_owned();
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

    let dir_guard = PrivateStage::in_runtime("fcitx5-diag").unwrap();
    let dir = dir_guard.path().to_owned();
    let cfg_root = dir.join("config");
    let proc_root = dir.join("proc");
    fs::create_dir_all(cfg_root.join("fcitx5")).unwrap();
    fs::write(cfg_root.join("fcitx5/profile"), profile_raw).unwrap();

    // Non-matching process (`fcitx5-configtool`) + matching user daemon (`fcitx5`)
    fs::create_dir_all(proc_root.join("120")).unwrap();
    fs::write(proc_root.join("120/comm"), "fcitx5-configto\n").unwrap();
    fs::write(
        proc_root.join("120/cmdline"),
        b"/usr/bin/fcitx5-configtool\0",
    )
    .unwrap();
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
    let names: Vec<&str> = parsed
        .groups
        .iter()
        .map(|g| g.group_name.as_str())
        .collect();
    assert_eq!(names, vec!["Ten", "Two", "alpha"]);
    assert_eq!(parsed.active_group.as_deref(), Some("Ten"));
    assert_eq!(parsed.default_layout.as_deref(), Some("de"));
    assert_eq!(parsed.default_im.as_deref(), Some("im10"));
    assert_eq!(parsed.groups[0].items.len(), 1);
    assert_eq!(parsed.groups[1].default_im.as_deref(), Some("A=B"));
    let expected_cjk = "中".repeat(53);
    assert_eq!(
        parsed.configured_ims,
        vec!["Rime", "rime", expected_cjk.as_str()]
    );
    assert!(expected_cjk.len() <= 160);
}

#[test]
fn fcitx5_pid_probe_filters_uid_ignores_argv_and_rejects_ambiguity() {
    let dir_guard = PrivateStage::in_runtime("fcitx5-edge").unwrap();
    let dir = dir_guard.path().to_owned();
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

    // A forged argv[0] must not be treated as evidence or read.
    fs::create_dir_all(proc_root.join("900")).expect("create pid 900");
    fs::write(proc_root.join("900/comm"), "wrapper\n").expect("write comm 900");
    fs::write(proc_root.join("900/cmdline"), b"/usr/bin/fcitx5\0-d\0").expect("write cmd 900");
    fs::write(proc_root.join("900/status"), "Uid:\t1000\t1000\n").expect("write status 900");

    // Matching PID without `status` (skipped when UID requested, matched when UID is None).
    fs::create_dir_all(proc_root.join("120")).expect("create pid 120");
    fs::write(proc_root.join("120/comm"), "fcitx5\n").expect("write comm 120");

    assert_eq!(probe_fcitx5_pid_in(&proc_root, Some(1000)), None);
    assert_eq!(probe_fcitx5_pid_in(&proc_root, Some(2000)), None);
    assert_eq!(probe_fcitx5_pid_in(&proc_root, None), Some(120));
    fs::write(proc_root.join("900/comm"), "fcitx5\n").expect("set matching name");
    assert_eq!(probe_fcitx5_pid_in(&proc_root, Some(1000)), Some(900));
    assert_eq!(probe_fcitx5_pid_in(&proc_root, None), None);
}
