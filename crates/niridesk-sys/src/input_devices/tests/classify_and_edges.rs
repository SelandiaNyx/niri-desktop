//! Input classification, deduplication, bidi sanitization, and [`ExtendedMimeRole`] unit tests.
//!
//! - **What this file owns**: Isolated tests covering bus mapping, category precedence, phys-root
//!   deduplication, bidi/control sanitization, and `.desktop` MIME role validation and matching.
//! - **Safety boundaries**: Strictly read-only / temporary fixture directories; zero live daemon
//!   restarts or system mutations.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;

use super::super::*;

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

    let dir_guard = PrivateStage::in_runtime("mime-desktop").unwrap();
    let dir = dir_guard.path().to_owned();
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

    let dir_guard = PrivateStage::in_runtime("mime-cap").unwrap();
    let dir = dir_guard.path().to_owned();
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
}
