//! DBusMenu layout parsing, Bidi/text sanitization, ARGB pixmap decoding, and icon path safety tests.

use super::super::dbusmenu::*;
use super::super::icon_decode::*;
use super::super::proc_identity::*;
use super::super::*;
use super::TempProcRoot;
use std::collections::HashMap;
use zbus::{Array, Dict, OwnedVariant, Signature, Structure, Variant};

#[test]
fn converts_argb32_network_order_to_rgba8_and_premultiplied_cairo_bgra8() {
    // 2 pixels in network byte order ARGB32:
    // Pixel 0: A=128 (~50.2%), R=200, G=100, B=50
    // Pixel 1: A=255 (opaque), R=57 (0x39), G=197 (0xC5), B=187 (0xBB)
    let argb_be = vec![128, 200, 100, 50, 255, 57, 197, 187];

    let pix = SniIconPixmap::from_argb32_network_order(2, 1, &argb_be).expect("valid 2x1");
    assert_eq!(pix.width, 2);
    assert_eq!(pix.height, 1);

    // Straight RGBA8: [R, G, B, A]
    assert_eq!(pix.rgba8, vec![200, 100, 50, 128, 57, 197, 187, 255]);

    // Premultiplied Cairo BGRA8: [B*a/255, G*a/255, R*a/255, A]
    // 50*128 = 6400 -> (6400+127)/255 = 25
    // 100*128 = 12800 -> (12800+127)/255 = 50
    // 200*128 = 25600 -> (25600+127)/255 = 100
    assert_eq!(
        pix.cairo_bgra8_premultiplied,
        vec![25, 50, 100, 128, 187, 197, 57, 255]
    );

    // Reject malformed / truncated / negative dimensions safely
    assert!(SniIconPixmap::from_argb32_network_order(-1, 16, &argb_be).is_none());
    assert!(SniIconPixmap::from_argb32_network_order(16, 16, &argb_be).is_none());
}

#[test]
fn parses_recursive_dbusmenu_layout_tree_and_mnemonics() {
    assert_eq!(strip_dbusmenu_mnemonic("_Open File__Name"), "Open File_Name");

    // Build nested `(ia{sv}av)` tree using `zbus 6.6` native `Structure`, `Dict`, `Array`
    let make_node = |id: i32,
                     props: Vec<(&str, Variant<'static>)>,
                     children: Vec<Variant<'static>>|
     -> Variant<'static> {
        let mut dict = Dict::new(&Signature::Str, &Signature::Variant);
        for (k, v) in props {
            dict.append(Variant::from(k.to_string()), Variant::Variant(Box::new(v)))
                .unwrap();
        }
        let mut arr = Array::new(&Signature::Variant);
        for child in children {
            arr.append(Variant::Variant(Box::new(child))).unwrap();
        }
        let st = Structure::builder()
            .add_field(id)
            .append_field(Variant::Dict(dict))
            .append_field(Variant::Array(arr))
            .build()
            .unwrap();
        Variant::Structure(st)
    };

    let sub_child = make_node(
        21,
        vec![
            ("label", Variant::from("_Chinese Pinyin".to_string())),
            ("toggle-type", Variant::from("radio".to_string())),
            ("toggle-state", Variant::I32(1)),
        ],
        vec![],
    );
    let submenu = make_node(
        2,
        vec![
            ("label", Variant::from("_Input Method".to_string())),
            ("children-display", Variant::from("submenu".to_string())),
        ],
        vec![sub_child],
    );
    let sep = make_node(
        3,
        vec![("type", Variant::from("separator".to_string()))],
        vec![],
    );
    let quit = make_node(
        4,
        vec![
            ("label", Variant::from("_Quit".to_string())),
            ("enabled", Variant::Bool(true)),
            ("disposition", Variant::from("alert".to_string())),
        ],
        vec![],
    );
    let root_var = make_node(0, vec![], vec![submenu, sep, quit]);

    let tree = parse_dbusmenu_layout_variant(&root_var).expect("parse dbusmenu tree");
    assert_eq!(tree.id, 0);
    assert_eq!(tree.children.len(), 3);
    assert_eq!(tree.children[0].label, "Input Method");
    assert!(tree.children[0].has_submenu);
    assert_eq!(tree.children[0].children.len(), 1);
    assert_eq!(tree.children[0].children[0].id, 21);
    assert_eq!(
        tree.children[0].children[0].toggle_type,
        TrayMenuToggleType::Radio
    );
    assert_eq!(tree.children[0].children[0].toggle_state, Some(true));
    assert!(tree.children[1].is_separator);
    assert_eq!(tree.children[2].label, "Quit");
    assert_eq!(tree.children[2].disposition.as_deref(), Some("alert"));
}

#[test]
fn sni_pixmap_bounds_and_dbusmenu_depth_node_caps_work() {
    // 1. Overflowing, negative, zero, oversized (>512), and truncated pixmaps must be rejected cleanly
    assert!(SniIconPixmap::from_argb32_network_order(0, 16, &[0; 64]).is_none());
    assert!(SniIconPixmap::from_argb32_network_order(-4, 16, &[0; 256]).is_none());
    assert!(SniIconPixmap::from_argb32_network_order(i32::MAX, i32::MAX, &[]).is_none());
    assert!(SniIconPixmap::from_argb32_network_order(513, 16, &vec![0; 513 * 16 * 4]).is_none());
    assert!(SniIconPixmap::from_argb32_network_order(16, 16, &[0; 100]).is_none());

    let valid_24 = SniIconPixmap::from_argb32_network_order(24, 24, &vec![255; 24 * 24 * 4]);
    assert!(valid_24.is_some());

    // 2. DBusMenu recursion depth cap (>16) and total node count cap (512)
    fn make_nested_menu(depth: usize) -> OwnedVariant {
        let children: Vec<OwnedVariant> = if depth == 0 {
            Vec::new()
        } else {
            vec![make_nested_menu(depth - 1)]
        };
        let props: HashMap<String, OwnedVariant> = HashMap::new();
        OwnedVariant::try_from(zbus::Variant::from((
            depth as i32,
            props,
            children,
        )))
        .unwrap()
    }
    let deep_tree = make_nested_menu(24);
    let parsed = parse_dbusmenu_layout_owned(&deep_tree).unwrap();
    let mut cursor = &parsed;
    let mut actual_depth = 0usize;
    while let Some(next) = cursor.children.first() {
        actual_depth += 1;
        cursor = next;
    }
    assert_eq!(actual_depth, MAX_MENU_RECURSION_DEPTH);

    // Wide menu exceeding MAX_MENU_TOTAL_NODES (512) is capped cleanly
    let wide_children: Vec<OwnedVariant> = (1..=600)
        .map(|id| {
            let props: HashMap<String, OwnedVariant> = HashMap::new();
            let empty_children: Vec<OwnedVariant> = Vec::new();
            OwnedVariant::try_from(zbus::Variant::from((id, props, empty_children)))
                .unwrap()
        })
        .collect();
    let root_props: HashMap<String, OwnedVariant> = HashMap::new();
    let top = parse_dbusmenu_top_tuple(0, &root_props, &wide_children);
    assert_eq!(top.children.len(), MAX_MENU_TOTAL_NODES - 1);
}

#[test]
fn sanitizes_bidi_controls_and_caps_menu_tooltip_proc_and_service_fields() {
    let all_bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

    // Whitespace-first single-line & multiline sanitization strips all 17 canonical Bidi chars.
    let dirty_label = format!("  _Open{all_bidi}\r\n\t\x07File__Name  ");
    let clean_single = sanitize_single_line_text(&dirty_label, MAX_MENU_LABEL_CHARS);
    assert_eq!(clean_single, "_Open File__Name");
    assert_eq!(strip_dbusmenu_mnemonic(&clean_single), "Open File_Name");
    for ch in all_bidi.chars() {
        assert!(!clean_single.contains(ch), "leaked {ch:?}");
    }

    let dirty_desc = format!("line1{all_bidi}\t\x07a\r\n  line2  ");
    assert_eq!(
        sanitize_multiline_text(&dirty_desc, MAX_TRAY_TOOLTIP_CHARS),
        "line1 a\nline2"
    );

    // Menu node bounds label length, strips Bidi/control, and rejects traversal icon names.
    let long_label = format!("_{}", "x".repeat(MAX_MENU_LABEL_CHARS + 50));
    let mut props = HashMap::new();
    props.insert(
        "label".to_string(),
        OwnedVariant::try_from(Variant::from(long_label)).unwrap(),
    );
    props.insert(
        "icon-name".to_string(),
        OwnedVariant::try_from(Variant::from("../../etc/passwd".to_string())).unwrap(),
    );
    props.insert(
        "disposition".to_string(),
        OwnedVariant::try_from(Variant::from(format!("alert{all_bidi}\nnow"))).unwrap(),
    );
    let node = parse_dbusmenu_top_tuple(0, &props, &[]);
    assert_eq!(node.raw_label.chars().count(), MAX_MENU_LABEL_CHARS);
    assert_eq!(node.icon_name, None);
    assert_eq!(node.disposition.as_deref(), Some("alert now"));

    // Tooltip extraction & effective_tooltip_text sanitize Bidi/control and icon names.
    let tt_var = OwnedVariant::try_from(Variant::from((
        "../evil.png".to_string(),
        Vec::<(i32, i32, Vec<u8>)>::new(),
        format!("Tray{all_bidi}\nTitle"),
        format!("<b>Line1</b>\r\nLine2{all_bidi}\x07"),
    )))
    .unwrap();
    let tt = extract_sni_tooltip(&tt_var).expect("tooltip parsed");
    assert_eq!(tt.icon_name, "");
    assert_eq!(tt.title, "Tray Title");
    assert_eq!(tt.description, "<b>Line1</b>\nLine2");
    let snap = SniItemSnapshot {
        registered_id: ":1.1/StatusNotifierItem".into(),
        bus_name: ":1.1".into(),
        object_path: "/StatusNotifierItem".into(),
        interface_name: SNI_ITEM_KDE_INTERFACE.into(),
        id: "id".into(),
        title: "title".into(),
        status: SniItemStatus::Active,
        category: SniItemCategory::from_dbus(&format!("Custom{all_bidi}\nCat")),
        icon_name: String::new(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: Some(tt),
        item_is_menu: false,
        menu_path: None,
        owner_pid: None,
        process_name: None,
    };
    assert_eq!(snap.category, SniItemCategory::Other("Custom Cat".into()));
    assert_eq!(snap.effective_tooltip_text(), "Tray Title\nLine1\nLine2");

    // Process identity strips Bidi chars from /proc/<pid>/comm.
    let root = TempProcRoot::new("bidi");
    root.write_pid(200, "app\u{202E}name\u{2066}", &[], None);
    assert_eq!(
        resolve_process_name_from_proc_in(root.path(), 200).as_deref(),
        Some("appname")
    );

    // Service registration rejects Bidi/control/oversize/invalid bus names.
    assert!(parse_sni_service_registration(":1.42/Item\u{202E}", None).is_err());
    assert!(parse_sni_service_registration("/StatusNotifierItem", Some(":1.42\n")).is_err());
    assert!(parse_sni_service_registration("not valid/StatusNotifierItem", None).is_err());
    let huge = format!(":1.42/{}", "a".repeat(MAX_SERVICE_ADDRESS_BYTES));
    assert!(parse_sni_service_registration(&huge, None).is_err());
}

#[test]
fn icon_paths_reject_traversal_non_images_and_symlinks() {
    assert_eq!(sanitize_icon_theme_name("fcitx-kbd").as_deref(), Some("fcitx-kbd"));
    for bad in ["", ".", "..", "a/b", "a\\b", "a..b", "bad\u{202E}", "bad\0"] {
        assert_eq!(sanitize_icon_theme_name(bad), None, "expected reject for {bad:?}");
    }
    assert_eq!(sanitize_sni_icon_name("/etc/passwd"), "");
    assert_eq!(sanitize_sni_icon_name("/usr/../etc/icon.png"), "");
    assert_eq!(sanitize_sni_icon_name("relative/icon.png"), "");
    assert_eq!(sanitize_sni_icon_theme_path("relative/theme"), None);
    assert_eq!(sanitize_sni_icon_theme_path("/usr/../share/icons"), None);

    #[cfg(unix)]
    {
        let root = TempProcRoot::new("sym");
        let real_dir = root.path().join("real_theme");
        let link_dir = root.path().join("link_theme");
        let real_png = real_dir.join("ok.png");
        let link_png = real_dir.join("sym.png");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::write(&real_png, [0_u8; 4]).unwrap();
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        std::os::unix::fs::symlink(&real_png, &link_png).unwrap();

        assert_eq!(
            sanitize_sni_icon_theme_path(real_dir.to_str().unwrap()),
            Some(real_dir.to_str().unwrap().to_string())
        );
        assert_eq!(sanitize_sni_icon_theme_path(link_dir.to_str().unwrap()), None);
        assert_eq!(
            sanitize_sni_icon_name(real_png.to_str().unwrap()),
            real_png.to_str().unwrap()
        );
        assert_eq!(sanitize_sni_icon_name(link_png.to_str().unwrap()), "");
    }
}

#[test]
fn pixmap_array_bounds_candidates_dimensions_and_byte_caps() {
    // Direct conversion caps output at MAX_PIXMAP_BYTES.
    let oversized_raw = vec![0xAA_u8; MAX_PIXMAP_BYTES + 16];
    assert_eq!(argb32_be_to_rgba8_straight(&oversized_raw).len(), MAX_PIXMAP_BYTES);
    assert_eq!(
        argb32_be_to_cairo_bgra8_premultiplied(&oversized_raw).len(),
        MAX_PIXMAP_BYTES
    );
    assert_eq!(checked_pixmap_byte_len(512, 512), Some(MAX_PIXMAP_BYTES));
    assert_eq!(checked_pixmap_byte_len(513, 1), None);
    assert_eq!(checked_pixmap_byte_len(i32::MAX, 2), None);

    // Build > MAX_PIXMAP_CANDIDATES entries plus invalid/oversized entries.
    let mut items: Vec<(i32, i32, Vec<u8>)> = vec![
        (513, 1, vec![0; 513 * 4]),
        (2, 2, vec![0; 4]),
        (1, 1, vec![255, 10, 20, 30]),
    ];
    for _ in 0..(MAX_PIXMAP_CANDIDATES + 4) {
        items.push((1, 1, vec![255, 1, 2, 3]));
    }
    let arr_var = OwnedVariant::try_from(Variant::from(items)).unwrap();
    let extracted = extract_sni_pixmap_array(&arr_var).expect("pixmap array extracted");
    // First 16 candidates examined; 2 invalid dropped -> 14 valid kept.
    assert_eq!(extracted.len(), MAX_PIXMAP_CANDIDATES - 2);
    assert_eq!(extracted[0], (1, 1, vec![255, 10, 20, 30]));
}
