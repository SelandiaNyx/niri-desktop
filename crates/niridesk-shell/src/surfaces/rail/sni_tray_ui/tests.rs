//! Unit tests for `sni_tray_ui` standalone menu placement geometry and icon path safety guards.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_ipc::DockEdge;

use super::compute_standalone_tray_menu_placement;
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
