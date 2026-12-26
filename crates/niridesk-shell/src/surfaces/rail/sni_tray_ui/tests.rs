//! Unit tests for `sni_tray_ui` standalone menu placement geometry and icon path safety guards.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{SniIconPixmap, SniItemCategory, SniItemSnapshot, SniItemStatus, SniToolTip};

use super::button::compute_tray_signature;
use super::compute_standalone_tray_menu_placement;
use super::dbusmenu::sanitize_tray_text;
use super::icon_resolve::{
    MAX_DYNAMIC_ICON_THEME_PATHS, find_icon_in_theme_path, is_safe_absolute_icon_file,
    is_safe_icon_lookup_name, should_register_icon_theme_path,
};

fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("niridesk-sni-{tag}-{}-{nanos}", std::process::id()))
}

#[test]
fn standalone_tray_menu_uses_crisp_bridge_gap_centers_on_icon_and_clamps_to_monitor() {
    // Top rail on 4K@1.25x (3072x1728 logical), Steam icon near x=2630, menu 240x360.
    let top = compute_standalone_tray_menu_placement(
        DockEdge::Top,
        3072,
        1728,
        240,
        360,
        Some((2630, 24)),
    );
    assert!(top.anchor_top && top.anchor_left && !top.anchor_bottom && !top.anchor_right);
    // Must NEVER double-count rail_w on top of exclusive_zone=0: strictly 6px bridge gap!
    assert_eq!(top.margin_top, 6);
    assert_eq!(top.margin_left, 2630 - 120);

    // Rightmost icon near edge on 1366x768 laptop must clamp cleanly inside monitor bounds.
    let top_edge = compute_standalone_tray_menu_placement(
        DockEdge::Top,
        1366,
        768,
        260,
        300,
        Some((1350, 20)),
    );
    assert_eq!(top_edge.margin_top, 6);
    assert_eq!(top_edge.margin_left, 1366 - 260 - 8);

    // Bottom rail preserves 6px bridge gap above bottom rail and centers on icon.
    let bottom = compute_standalone_tray_menu_placement(
        DockEdge::Bottom,
        1920,
        1080,
        220,
        280,
        Some((1600, 24)),
    );
    assert!(bottom.anchor_bottom && bottom.anchor_left && !bottom.anchor_top);
    assert_eq!(bottom.margin_bottom, 6);
    assert_eq!(bottom.margin_left, 1600 - 110);

    // Left & Right vertical rails preserve 6px perpendicular gap and clamp vertically.
    let left = compute_standalone_tray_menu_placement(
        DockEdge::Left,
        1920,
        1080,
        220,
        400,
        Some((24, 960)),
    );
    assert!(left.anchor_left && left.anchor_top && !left.anchor_right);
    assert_eq!(left.margin_left, 6);
    assert_eq!(left.margin_top, 1080 - 400 - 8);

    let right = compute_standalone_tray_menu_placement(
        DockEdge::Right,
        1920,
        1080,
        220,
        200,
        Some((24, 300)),
    );
    assert!(right.anchor_right && right.anchor_top && !right.anchor_left);
    assert_eq!(right.margin_right, 6);
    assert_eq!(right.margin_top, 282);
}

#[test]
fn rejects_path_traversal_and_unsafe_icon_lookup_names() {
    for bad in [
        "",
        ".",
        "..",
        "../etc/passwd",
        "../escape",
        "a/b",
        "a\\b",
        "foo\0bar",
        "bad\nname",
        "a..b",
        "bidi\u{202E}name",
    ] {
        assert!(
            !is_safe_icon_lookup_name(bad),
            "expected unsafe icon name to be rejected: {bad:?}"
        );
    }
    let too_long = "a".repeat(256);
    assert!(!is_safe_icon_lookup_name(&too_long));

    for ok in ["steam_tray_mono", "fcitx-kbd", "org.fcitx.Fcitx5"] {
        assert!(
            is_safe_icon_lookup_name(ok),
            "expected valid icon name to be accepted: {ok:?}"
        );
    }

    let root = unique_temp_dir("traversal");
    let theme_dir = root.join("theme");
    fs::create_dir_all(&theme_dir).unwrap();
    fs::write(root.join("escape.svg"), "<svg/>").unwrap();
    fs::write(theme_dir.join("ok.svg"), "<svg/>").unwrap();

    assert!(find_icon_in_theme_path(&theme_dir, "../escape").is_none());
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "ok"),
        Some(theme_dir.join("ok.svg"))
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn safe_absolute_icon_file_requires_absolute_image_extension_and_bounds_theme_paths() {
    let root = unique_temp_dir("abs-and-cap");
    fs::create_dir_all(&root).unwrap();

    let svg_file = root.join("icon.svg");
    let png_file = root.join("icon.PNG");
    let txt_file = root.join("notes.txt");
    let sh_file = root.join("run.sh");
    fs::write(&svg_file, "<svg/>").unwrap();
    fs::write(&png_file, b"\x89PNG").unwrap();
    fs::write(&txt_file, "hello").unwrap();
    fs::write(&sh_file, "#!/bin/sh\n").unwrap();

    assert!(is_safe_absolute_icon_file("relative/icon.svg").is_none());
    assert!(is_safe_absolute_icon_file(txt_file.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(sh_file.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(&format!("{}/../icon.svg", root.display())).is_none());
    assert_eq!(
        is_safe_absolute_icon_file(svg_file.to_str().unwrap()),
        Some(svg_file.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(png_file.to_str().unwrap()),
        Some(png_file.as_path())
    );

    let mut added = HashSet::new();
    assert!(!should_register_icon_theme_path(
        &mut added,
        std::path::Path::new("relative/dir")
    ));
    assert!(!should_register_icon_theme_path(
        &mut added,
        &root.join("nonexistent")
    ));
    for i in 0..(MAX_DYNAMIC_ICON_THEME_PATHS + 5) {
        let dir = root.join(format!("theme-{i}"));
        fs::create_dir_all(&dir).unwrap();
        let accepted = should_register_icon_theme_path(&mut added, &dir);
        assert_eq!(accepted, i < MAX_DYNAMIC_ICON_THEME_PATHS);
    }
    assert_eq!(added.len(), MAX_DYNAMIC_ICON_THEME_PATHS);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn safe_absolute_icon_file_validates_symlink_targets_and_rejects_non_files() {
    use std::os::unix::fs::symlink;

    let root = unique_temp_dir("symlink-ext");
    fs::create_dir_all(&root).unwrap();

    let regular_png = root.join("regular.png");
    let target_svg = root.join("real.svg");
    let secret_txt = root.join("secret.txt");
    let dir_named_png = root.join("foo.png");
    fs::write(&regular_png, b"\x89PNG").unwrap();
    fs::write(&target_svg, "<svg/>").unwrap();
    fs::write(&secret_txt, "top-secret").unwrap();
    fs::create_dir_all(&dir_named_png).unwrap();

    let valid_link = root.join("alias.png");
    let secret_link = root.join("evil-secret.png");
    let passwd_link = root.join("evil-passwd.png");
    let dangling_link = root.join("dangling.png");
    let dir_link = root.join("dir-alias.png");
    symlink(&target_svg, &valid_link).unwrap();
    symlink(&secret_txt, &secret_link).unwrap();
    symlink("/etc/passwd", &passwd_link).unwrap();
    symlink(root.join("missing.png"), &dangling_link).unwrap();
    symlink(&dir_named_png, &dir_link).unwrap();

    assert_eq!(
        is_safe_absolute_icon_file(regular_png.to_str().unwrap()),
        Some(regular_png.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(valid_link.to_str().unwrap()),
        Some(valid_link.as_path())
    );
    assert!(is_safe_absolute_icon_file(secret_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(passwd_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dangling_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dir_named_png.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dir_link.to_str().unwrap()).is_none());

    let _ = fs::remove_dir_all(&root);
}

fn sample_tray_item() -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: "org.example.App/StatusNotifierItem".to_string(),
        bus_name: "org.example.App".to_string(),
        object_path: "/StatusNotifierItem".to_string(),
        interface_name: "org.kde.StatusNotifierItem".to_string(),
        id: "example".to_string(),
        title: "Example".to_string(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: "example-symbolic".to_string(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: Some(SniToolTip {
            icon_name: String::new(),
            title: "Example".to_string(),
            description: "Ready".to_string(),
        }),
        item_is_menu: false,
        menu_path: Some("/MenuBar".to_string()),
        owner_pid: Some(4242),
        process_name: Some("example".to_string()),
    }
}

#[test]
fn tray_signature_reacts_to_status_locale_rail_width_and_pixmap_changes() {
    let base_item = sample_tray_item();
    let sig_base = compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::ZhCn, 44);
    let sig_same = compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::ZhCn, 44);
    assert_eq!(sig_base, sig_same);

    assert_ne!(
        sig_base,
        compute_tray_signature(std::slice::from_ref(&base_item), 2, UiLocale::ZhCn, 44)
    );
    assert_ne!(
        sig_base,
        compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::EnUs, 44)
    );
    assert_ne!(
        sig_base,
        compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::ZhCn, 52)
    );

    let mut attention = base_item.clone();
    attention.status = SniItemStatus::NeedsAttention;
    assert_ne!(
        sig_base,
        compute_tray_signature(&[attention], 1, UiLocale::ZhCn, 44)
    );

    let mut pix = base_item;
    pix.icon_pixmap = Some(SniIconPixmap {
        width: 1,
        height: 1,
        rgba8: vec![255, 0, 0, 255],
        cairo_bgra8_premultiplied: vec![0, 0, 255, 255],
    });
    assert_ne!(
        sig_base,
        compute_tray_signature(&[pix], 1, UiLocale::ZhCn, 44)
    );
}

#[test]
fn standalone_tray_menu_placement_fallback_anchors_and_tiny_monitor_clamp() {
    // When `anchor_xy` is None, all four edges still place cleanly inside monitor bounds.
    let top_fb = compute_standalone_tray_menu_placement(DockEdge::Top, 1280, 720, 240, 300, None);
    assert_eq!(top_fb.margin_top, 6);
    assert_eq!(top_fb.margin_left, 1280 - 240 - 8);

    let bottom_fb =
        compute_standalone_tray_menu_placement(DockEdge::Bottom, 1280, 720, 240, 300, None);
    assert_eq!(bottom_fb.margin_bottom, 6);
    assert_eq!(bottom_fb.margin_left, 1280 - 240 - 8);

    let left_fb = compute_standalone_tray_menu_placement(DockEdge::Left, 1280, 720, 240, 300, None);
    assert_eq!(left_fb.margin_left, 6);
    assert_eq!(left_fb.margin_top, 102);

    let right_fb =
        compute_standalone_tray_menu_placement(DockEdge::Right, 1280, 720, 240, 300, None);
    assert_eq!(right_fb.margin_right, 6);
    assert_eq!(right_fb.margin_top, 102);

    // Oversized menu on tiny monitor clamps without negative margins.
    let tiny = compute_standalone_tray_menu_placement(
        DockEdge::Top,
        100,
        100,
        900,
        900,
        Some((-50, -50)),
    );
    assert_eq!(tiny.margin_top, 6);
    assert_eq!(tiny.margin_left, 8);
}

#[test]
fn sanitize_tray_text_strips_bidi_and_control_chars() {
    let spoofed = "  Quit\u{202E}\u{2066}\u{061C}\u{200E}\u{200F}\0\x1b\n\t Now\u{2069}  ";
    assert_eq!(sanitize_tray_text(spoofed), "Quit Now");
    assert_eq!(sanitize_tray_text("\u{202A}\u{202E}\n\t\0"), "");
    assert_eq!(sanitize_tray_text("中\u{202E}"), "中");
    assert_eq!(sanitize_tray_text("Qu\0\x1bit"), "Quit");
    let huge = "a".repeat(500);
    assert_eq!(sanitize_tray_text(&huge).chars().count(), 256);
    let spaced = format!("{} b", "x".repeat(255));
    assert_eq!(sanitize_tray_text(&spaced).chars().count(), 255);
}
