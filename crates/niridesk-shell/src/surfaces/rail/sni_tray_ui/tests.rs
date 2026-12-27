//! Unit tests for `sni_tray_ui` standalone menu placement geometry, icon path safety guards,
//! signature hashing, and Bidi/control/whitespace text sanitization.
//!
//! Zero-GTK-display test boundary: uses RAII temporary directories keyed by PID + monotonic
//! `AtomicU64` sequence and never mutates process environment or host paths.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{SniIconPixmap, SniItemCategory, SniItemSnapshot, SniItemStatus, SniToolTip};

use super::button::compute_tray_signature;
use super::compute_standalone_tray_menu_placement;
use super::dbusmenu::{is_bidi_format_char, sanitize_tray_text};
use super::icon_resolve::{
    MAX_DYNAMIC_ICON_THEME_PATHS, find_icon_in_theme_path, is_safe_absolute_icon_file,
    is_safe_icon_lookup_name, should_register_icon_theme_path,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{0020}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}',
];

fn all_65_c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-sni-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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
fn standalone_tray_menu_placement_fallback_anchors_and_extreme_bounds() {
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

    // Oversized menu on zero/negative/tiny monitor clamps without negative margins.
    for (mon_w, mon_h) in [(0, 0), (-100, -100), (100, 100)] {
        let tiny = compute_standalone_tray_menu_placement(
            DockEdge::Top,
            mon_w,
            mon_h,
            900,
            900,
            Some((-50, -50)),
        );
        assert_eq!(tiny.margin_top, 6);
        assert_eq!(tiny.margin_left, 8);
    }

    // Sub-minimum menu dimensions clamp up to min (160x44); large positive anchors clamp to max.
    let min_menu = compute_standalone_tray_menu_placement(
        DockEdge::Bottom,
        800,
        600,
        0,
        -10,
        Some((i32::MAX, i32::MAX)),
    );
    assert_eq!(min_menu.margin_bottom, 6);
    assert_eq!(min_menu.margin_left, 800 - 160 - 8);

    let right_huge = compute_standalone_tray_menu_placement(
        DockEdge::Right,
        800,
        600,
        200,
        0,
        Some((0, i32::MAX)),
    );
    assert_eq!(right_huge.margin_right, 6);
    assert_eq!(right_huge.margin_top, 600 - 44 - 8);

    // Minimum safe monitor size (320x240) exact boundary.
    let min_mon =
        compute_standalone_tray_menu_placement(DockEdge::Left, 320, 240, 304, 224, Some((0, 0)));
    assert_eq!(min_mon.margin_left, 6);
    assert_eq!(min_mon.margin_top, 8);

    // Saturating bounds math prevents overflow at `i32::MIN` / `i32::MAX` across all 4 edges.
    for edge in [DockEdge::Top, DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
        for (mon_w, mon_h, menu_w, menu_h, anchor) in [
            (1920, 1080, 200, 200, Some((i32::MIN, i32::MIN))),
            (i32::MAX, i32::MAX, i32::MAX, i32::MAX, Some((i32::MIN, i32::MIN))),
            (i32::MAX, i32::MAX, i32::MAX, i32::MAX, Some((i32::MAX, i32::MAX))),
            (i32::MIN, i32::MIN, i32::MIN, i32::MIN, None),
        ] {
            let p = compute_standalone_tray_menu_placement(edge, mon_w, mon_h, menu_w, menu_h, anchor);
            assert!(p.margin_top >= 0 && p.margin_bottom >= 0 && p.margin_left >= 0 && p.margin_right >= 0);
        }
    }
    let min_left = compute_standalone_tray_menu_placement(DockEdge::Left, 1920, 1080, 200, 200, Some((0, i32::MIN)));
    assert_eq!(min_left.margin_top, 8);
    let min_top = compute_standalone_tray_menu_placement(DockEdge::Top, 1920, 1080, 200, 200, Some((i32::MIN, 0)));
    assert_eq!(min_top.margin_left, 8);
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
        "..",
        "name..",
        "..name",
    ] {
        assert!(
            !is_safe_icon_lookup_name(bad),
            "expected unsafe icon name to be rejected: {bad:?}"
        );
    }

    // Exact 255-byte boundary passes; 256 bytes fails (including multi-byte UTF-8).
    let max_ok = "a".repeat(255);
    let too_long = "a".repeat(256);
    assert!(is_safe_icon_lookup_name(&max_ok));
    assert!(!is_safe_icon_lookup_name(&too_long));
    let utf8_256 = "é".repeat(128);
    assert_eq!(utf8_256.len(), 256);
    assert!(!is_safe_icon_lookup_name(&utf8_256));
    let utf8_254 = "é".repeat(127);
    assert_eq!(utf8_254.len(), 254);
    assert!(is_safe_icon_lookup_name(&utf8_254));

    // All 17 Bidi/invisible format chars and all 65 C0+C1 control chars must be rejected.
    for ch in ALL_17_BIDI {
        assert!(is_bidi_format_char(ch));
        assert!(
            !is_safe_icon_lookup_name(&format!("icon{ch}name")),
            "expected Bidi char to be rejected: U+{:04X}",
            ch as u32
        );
    }
    let mut ctrl_count = 0usize;
    for ch in all_65_c0_c1_controls() {
        ctrl_count += 1;
        assert!(
            !is_safe_icon_lookup_name(&format!("icon{ch}name")),
            "expected control char to be rejected: U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(ctrl_count, 65);

    for ok in ["steam_tray_mono", "fcitx-kbd", "org.fcitx.Fcitx5", "a.b.c"] {
        assert!(
            is_safe_icon_lookup_name(ok),
            "expected valid icon name to be accepted: {ok:?}"
        );
    }

    let root = TempDirGuard::new("traversal");
    let theme_dir = root.path().join("theme");
    fs::create_dir_all(&theme_dir).unwrap();
    fs::write(root.path().join("escape.svg"), "<svg/>").unwrap();
    fs::write(theme_dir.join("ok.svg"), "<svg/>").unwrap();

    assert!(find_icon_in_theme_path(&theme_dir, "../escape").is_none());
    assert!(find_icon_in_theme_path(&theme_dir, "ok\u{202E}").is_none());
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "ok"),
        Some(theme_dir.join("ok.svg"))
    );
}

#[test]
fn find_icon_in_theme_path_extension_priority_subdirs_and_negative_cache() {
    let root = TempDirGuard::new("theme-lookup");
    let theme_dir = root.path().join("theme");
    let sub_dir = theme_dir.join("16x16");
    let xpm_only_sub = theme_dir.join("xpm-sub");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::create_dir_all(&xpm_only_sub).unwrap();

    // Direct lookup priority: svg > png > xpm.
    fs::write(theme_dir.join("prio.xpm"), "/* XPM */").unwrap();
    fs::write(theme_dir.join("prio.png"), b"\x89PNG").unwrap();
    fs::write(theme_dir.join("prio.svg"), "<svg/>").unwrap();
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "prio"),
        Some(theme_dir.join("prio.svg"))
    );

    fs::write(theme_dir.join("png_first.xpm"), "/* XPM */").unwrap();
    fs::write(theme_dir.join("png_first.png"), b"\x89PNG").unwrap();
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "png_first"),
        Some(theme_dir.join("png_first.png"))
    );

    fs::write(theme_dir.join("only_xpm.xpm"), "/* XPM */").unwrap();
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "only_xpm"),
        Some(theme_dir.join("only_xpm.xpm"))
    );

    // Subdirectory lookup finds svg/png, intentionally skips xpm in subdirs.
    fs::write(sub_dir.join("nested.png"), b"\x89PNG").unwrap();
    assert_eq!(
        find_icon_in_theme_path(&theme_dir, "nested"),
        Some(sub_dir.join("nested.png"))
    );
    fs::write(xpm_only_sub.join("nested_xpm.xpm"), "/* XPM */").unwrap();
    assert!(find_icon_in_theme_path(&theme_dir, "nested_xpm").is_none());

    // Missing directory and missing icon return None cleanly.
    assert!(find_icon_in_theme_path(&root.path().join("missing-dir"), "ok").is_none());
    assert!(find_icon_in_theme_path(&theme_dir, "nonexistent").is_none());
}

#[test]
fn safe_absolute_icon_file_checks_extensions_traversal_and_special_names() {
    let root = TempDirGuard::new("abs-ext");
    let svg_file = root.path().join("icon.svg");
    let png_file = root.path().join("icon.PNG");
    let xpm_file = root.path().join("icon.xpm");
    let ico_file = root.path().join("icon.ICO");
    let webp_file = root.path().join("icon.webp");
    let jpg_file = root.path().join("icon.jpg");
    let jpeg_file = root.path().join("icon.JPEG");
    let space_file = root.path().join("my 'icon' & $1.svg");
    let dot_svg = root.path().join(".svg");
    let txt_file = root.path().join("notes.txt");
    let sh_file = root.path().join("run.sh");
    let no_ext = root.path().join("icon");

    for f in [
        &svg_file,
        &png_file,
        &xpm_file,
        &ico_file,
        &webp_file,
        &jpg_file,
        &jpeg_file,
        &space_file,
        &dot_svg,
        &txt_file,
        &sh_file,
        &no_ext,
    ] {
        fs::write(f, "data").unwrap();
    }

    assert!(is_safe_absolute_icon_file("").is_none());
    assert!(is_safe_absolute_icon_file("relative/icon.svg").is_none());
    assert!(is_safe_absolute_icon_file(&format!("{}\0.svg", svg_file.display())).is_none());
    assert!(is_safe_absolute_icon_file(&format!("{}/../icon.svg", root.path().display())).is_none());
    assert!(is_safe_absolute_icon_file(txt_file.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(sh_file.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(no_ext.to_str().unwrap()).is_none());
    // Rust `Path::extension()` returns None for dotfiles named `.svg`.
    assert!(is_safe_absolute_icon_file(dot_svg.to_str().unwrap()).is_none());

    for valid in [
        &svg_file,
        &png_file,
        &xpm_file,
        &ico_file,
        &webp_file,
        &jpg_file,
        &jpeg_file,
        &space_file,
    ] {
        assert_eq!(
            is_safe_absolute_icon_file(valid.to_str().unwrap()),
            Some(valid.as_path()),
            "expected valid image path to pass: {valid:?}"
        );
    }
}

#[test]
fn should_register_icon_theme_path_enforces_cap_dedup_and_dir_checks() {
    let root = TempDirGuard::new("theme-cap");
    let regular_file = root.path().join("not-a-dir.svg");
    fs::write(&regular_file, "<svg/>").unwrap();

    let mut added = HashSet::new();
    assert!(!should_register_icon_theme_path(&mut added, Path::new("relative/dir")));
    assert!(!should_register_icon_theme_path(
        &mut added,
        &root.path().join("nonexistent")
    ));
    assert!(!should_register_icon_theme_path(&mut added, &regular_file));

    let first_dir = root.path().join("theme-0");
    fs::create_dir_all(&first_dir).unwrap();
    let traversal = first_dir.join("..").join("theme-0");
    assert!(!should_register_icon_theme_path(&mut added, &traversal));
    assert!(should_register_icon_theme_path(&mut added, &first_dir));
    // Duplicate registration returns false without growing the set.
    assert!(!should_register_icon_theme_path(&mut added, &first_dir));

    for i in 1..(MAX_DYNAMIC_ICON_THEME_PATHS + 5) {
        let dir = root.path().join(format!("theme-{i}"));
        fs::create_dir_all(&dir).unwrap();
        let accepted = should_register_icon_theme_path(&mut added, &dir);
        assert_eq!(accepted, i < MAX_DYNAMIC_ICON_THEME_PATHS);
    }
    assert_eq!(added.len(), MAX_DYNAMIC_ICON_THEME_PATHS);
}

#[test]
fn safe_absolute_icon_file_validates_symlink_targets_chains_cycles_and_non_files() {
    let root = TempDirGuard::new("symlink-ext");

    let regular_png = root.path().join("regular.png");
    let target_svg = root.path().join("real.svg");
    let secret_txt = root.path().join("secret.txt");
    let dir_named_png = root.path().join("foo.png");
    fs::write(&regular_png, b"\x89PNG").unwrap();
    fs::write(&target_svg, "<svg/>").unwrap();
    fs::write(&secret_txt, "top-secret").unwrap();
    fs::create_dir_all(&dir_named_png).unwrap();

    let valid_link = root.path().join("alias.png");
    let hop_link = root.path().join("chain.webp");
    let secret_link = root.path().join("evil-secret.png");
    let dangling_link = root.path().join("dangling.png");
    let dir_link = root.path().join("dir-alias.png");
    let cycle_a = root.path().join("cycle-a.svg");
    let cycle_b = root.path().join("cycle-b.svg");
    symlink(&target_svg, &valid_link).unwrap();
    symlink(&valid_link, &hop_link).unwrap();
    symlink(&secret_txt, &secret_link).unwrap();
    symlink(root.path().join("missing.png"), &dangling_link).unwrap();
    symlink(&dir_named_png, &dir_link).unwrap();
    symlink(&cycle_b, &cycle_a).unwrap();
    symlink(&cycle_a, &cycle_b).unwrap();

    assert_eq!(
        is_safe_absolute_icon_file(regular_png.to_str().unwrap()),
        Some(regular_png.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(valid_link.to_str().unwrap()),
        Some(valid_link.as_path())
    );
    assert_eq!(
        is_safe_absolute_icon_file(hop_link.to_str().unwrap()),
        Some(hop_link.as_path())
    );
    assert!(is_safe_absolute_icon_file(secret_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dangling_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dir_named_png.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(dir_link.to_str().unwrap()).is_none());
    assert!(is_safe_absolute_icon_file(cycle_a.to_str().unwrap()).is_none());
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
fn tray_signature_reacts_to_every_hashed_field_and_item_order() {
    let base_item = sample_tray_item();
    let empty_sig = compute_tray_signature(&[], 1, UiLocale::ZhCn, 44);
    let sig_base = compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::ZhCn, 44);
    let sig_same = compute_tray_signature(std::slice::from_ref(&base_item), 1, UiLocale::ZhCn, 44);
    assert_eq!(sig_base, sig_same);
    assert_ne!(sig_base, empty_sig);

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
    let mut passive = base_item.clone();
    passive.status = SniItemStatus::Passive;
    let mut relabeled = base_item.clone();
    relabeled.label = Some("中".to_string());
    let mut rethemed = base_item.clone();
    rethemed.icon_theme_path = Some("/opt/icons".to_string());
    let mut remenu = base_item.clone();
    remenu.item_is_menu = true;
    let mut repid = base_item.clone();
    repid.owner_pid = Some(9999);
    let mut retooltip = base_item.clone();
    retooltip.tooltip = Some(SniToolTip {
        icon_name: String::new(),
        title: "Example".to_string(),
        description: "Busy".to_string(),
    });
    let mut pix = base_item.clone();
    pix.icon_pixmap = Some(SniIconPixmap {
        width: 1,
        height: 1,
        rgba8: vec![255, 0, 0, 255],
        cairo_bgra8_premultiplied: vec![0, 0, 255, 255],
    });

    for mutated in [attention, passive, relabeled, rethemed, remenu, repid, retooltip, pix] {
        assert_ne!(
            sig_base,
            compute_tray_signature(&[mutated], 1, UiLocale::ZhCn, 44)
        );
    }

    // Order sensitivity.
    let mut second = base_item.clone();
    second.registered_id = "org.example.Second/SNI".to_string();
    assert_ne!(
        compute_tray_signature(&[base_item.clone(), second.clone()], 1, UiLocale::ZhCn, 44),
        compute_tray_signature(&[second, base_item], 1, UiLocale::ZhCn, 44)
    );
}

#[test]
fn sanitize_tray_text_strips_all_17_bidi_all_65_controls_and_collapses_all_18_ws() {
    let spoofed = "  Quit\u{202E}\u{2066}\u{061C}\u{200E}\u{200F}\0\x1b\n\t Now\u{2069}  ";
    assert_eq!(sanitize_tray_text(spoofed), "Quit Now");
    assert_eq!(sanitize_tray_text("\u{202A}\u{202E}\n\t\0"), "");
    assert_eq!(sanitize_tray_text("中\u{202E}"), "中");
    assert_eq!(sanitize_tray_text("Qu\0\x1bit"), "Quit");

    for ch in ALL_17_BIDI {
        assert_eq!(
            sanitize_tray_text(&format!("a{ch}b")),
            "ab",
            "expected Bidi char stripped: U+{:04X}",
            ch as u32
        );
        assert_eq!(sanitize_tray_text(&ch.to_string()), "");
    }

    let mut ctrl_count = 0usize;
    for ch in all_65_c0_c1_controls() {
        ctrl_count += 1;
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(
            sanitize_tray_text(&format!("a{ch}b")),
            expected,
            "unexpected control handling: U+{:04X}",
            ch as u32
        );
    }
    assert_eq!(ctrl_count, 65);

    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            sanitize_tray_text(&format!("{ws}a{ws}{ws}b{ws}")),
            "a b",
            "expected Unicode WS collapsed: U+{:04X}",
            ws as u32
        );
    }
    // U+3000 IDEOGRAPHIC SPACE is also whitespace and collapses cleanly.
    assert_eq!(sanitize_tray_text("\u{3000}a\u{3000}b\u{3000}"), "a b");

    // 256-scalar cap for ASCII, trailing-space boundary, and multi-byte CJK/emoji.
    let huge = "a".repeat(500);
    assert_eq!(sanitize_tray_text(&huge).chars().count(), 256);
    let spaced = format!("{} b", "x".repeat(255));
    assert_eq!(sanitize_tray_text(&spaced).chars().count(), 255);
    let cjk = "中".repeat(300);
    assert_eq!(sanitize_tray_text(&cjk).chars().count(), 256);
    let emoji = "🦀".repeat(300);
    assert_eq!(sanitize_tray_text(&emoji).chars().count(), 256);
}
