//! Focused unit tests for `domains::widgets_kit` submodules (`badges_dialogs`, `icons_text`,
//! `layout_frames`, and `section_cards`).
//!
//! Responsibilities:
//! - Verify badge CSS class swapping, icon size clamping and fallback handling, ellipsize setup,
//!   clamp dimensions, scroller policies, `DomainFrame` sub-tab wiring, and card/header layouts
//!   on `crate::run_on_adw_test_thread`.
//! - Exercise pure-Rust badge, dialog cancel-label, icon fallback, sanitization, and boundary
//!   helpers with zero GTK display initialization (empty, whitespace, Bidi, CJK, and extremes).
//!
//! Does NOT present blocking modal `AlertDialog` windows, touch host config files, or use D-Bus.

use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

use super::badges_dialogs::{BADGE_VARIANT_CLASSES, badge_css_class, confirm_cancel_label};
use super::icons_text::{
    FALLBACK_ICON_NAME, ICON_EXTENSIONS, ICON_MAX_PX, ICON_MIN_PX, clamp_icon_pixel_size,
    normalize_ellipsize_max_chars, normalize_preferred_app_icon, resolve_app_icon_theme_name,
    resolve_safe_icon_name,
};
use super::*;
use crate::domains::coordinator::DomainCoordinator;

#[test]
fn set_badge_state_replaces_sibling_classes_atomically() {
    crate::run_on_adw_test_thread(|| {
        let lbl = gtk4::Label::new(None);
        set_badge_state(&lbl, BadgeKind::Accent, "Ready");
        assert!(lbl.has_css_class("nd-badge"));
        assert!(lbl.has_css_class("nd-badge-accent"));
        assert_eq!(lbl.text().as_str(), "Ready");

        set_badge_state(&lbl, BadgeKind::Ok, "OK");
        assert!(!lbl.has_css_class("nd-badge-accent"));
        assert!(lbl.has_css_class("nd-badge-ok"));
        assert_eq!(lbl.text().as_str(), "OK");

        set_badge_state(&lbl, BadgeKind::Warn, "Warn");
        assert!(!lbl.has_css_class("nd-badge-ok"));
        assert!(lbl.has_css_class("nd-badge-warn"));

        set_badge_state(&lbl, BadgeKind::Err, "Err");
        assert!(!lbl.has_css_class("nd-badge-warn"));
        assert!(lbl.has_css_class("nd-badge-err"));

        set_badge_state(&lbl, BadgeKind::Neutral, "Idle");
        assert!(lbl.has_css_class("nd-badge"));
        assert!(!lbl.has_css_class("nd-badge-accent"));
        assert!(!lbl.has_css_class("nd-badge-ok"));
        assert!(!lbl.has_css_class("nd-badge-warn"));
        assert!(!lbl.has_css_class("nd-badge-err"));
        assert_eq!(lbl.text().as_str(), "Idle");
    });
}

#[test]
fn icons_pointer_and_ellipsize_contracts() {
    crate::run_on_adw_test_thread(|| {
        let btn = gtk4::Button::new();
        set_pointer(&btn);
        assert_eq!(btn.cursor().and_then(|c| c.name()).as_deref(), Some("pointer"));

        let fallback = safe_icon(Some(""), "dialog-information-symbolic");
        assert!(fallback.icon_name().is_some());

        let small = app_icon_widget(Some("/nonexistent/icon.png"), "dialog-information-symbolic", 4);
        assert_eq!(small.pixel_size(), 16);
        assert_eq!(small.valign(), gtk4::Align::Center);

        let large = app_icon_widget(None, "dialog-information-symbolic", 200);
        assert_eq!(large.pixel_size(), 64);

        let lbl = gtk4::Label::new(Some("Long text"));
        configure_ellipsize(&lbl, 24);
        assert!(lbl.is_single_line_mode());
        assert_eq!(lbl.ellipsize(), pango::EllipsizeMode::End);
        assert_eq!(lbl.max_width_chars(), 24);

        let unconstrained = gtk4::Label::new(Some("Unconstrained"));
        configure_ellipsize(&unconstrained, 0);
        assert!(unconstrained.is_single_line_mode());
        assert_eq!(unconstrained.max_width_chars(), -1);
    });
}

#[test]
fn scrollers_and_domain_frame_wire_clamp_context_bar_and_initial_subtab() {
    crate::run_on_adw_test_thread(|| {
        assert_eq!(STUDIO_CLAMP_MAX_PX, 1120);
        assert_eq!(STUDIO_CLAMP_TIGHTEN_PX, 900);

        let (domain_scroller, domain_page) = create_domain_scroller();
        assert!(domain_scroller.has_css_class("nd-studio-viewport"));
        assert_eq!(
            domain_scroller.policy(),
            (gtk4::PolicyType::Never, gtk4::PolicyType::Automatic)
        );
        assert!(domain_page.has_css_class("nd-domain-page"));
        let clamped = domain_scroller
            .child()
            .and_then(|c| c.downcast::<gtk4::Viewport>().ok())
            .and_then(|vp| vp.child())
            .and_then(|c| c.downcast::<libadwaita::Clamp>().ok());
        assert!(clamped.is_some());
        if let Some(clamp) = clamped {
            assert_eq!(clamp.maximum_size(), STUDIO_CLAMP_MAX_PX);
            assert_eq!(clamp.tightening_threshold(), STUDIO_CLAMP_TIGHTEN_PX);
        }

        let (subtab_scroller, subtab_page) = create_subtab_scroller();
        assert!(subtab_scroller.has_css_class("nd-studio-viewport"));
        assert!(!subtab_page.has_css_class("nd-domain-page"));
        let inner = subtab_scroller
            .child()
            .and_then(|c| c.downcast::<gtk4::Viewport>().ok())
            .and_then(|vp| vp.child());
        assert_eq!(inner, Some(subtab_page.clone().upcast::<gtk4::Widget>()));

        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(toast_overlay, overlay_host, StudioTab::Home);
        let tab_a = gtk4::Label::new(Some("A")).upcast::<gtk4::Widget>();
        let tab_b = gtk4::Label::new(Some("B")).upcast::<gtk4::Widget>();
        let frame = build_domain_frame(
            "2 active",
            &[
                ("alpha", "Alpha", "view-grid-symbolic", tab_a),
                ("beta", "Beta", "preferences-system-symbolic", tab_b),
            ],
            &coord,
        );
        assert!(frame.outer_scroller.has_css_class("nd-studio-viewport"));
        assert_eq!(
            frame.outer_scroller.policy(),
            (gtk4::PolicyType::Never, gtk4::PolicyType::Never)
        );
        assert!(frame.pane.container.has_css_class("nd-subtab-workspace"));
        assert!(frame.pane.stack.child_by_name("alpha").is_some());
        assert!(frame.pane.stack.child_by_name("beta").is_some());
        assert_eq!(frame.pane.stack.visible_child_name().as_deref(), Some("alpha"));
        assert_eq!(frame.status_badge.text().as_str(), "2 active");
        assert_eq!(frame.status_badge.max_width_chars(), 30);
        assert_eq!(frame.status_badge.tooltip_text().as_deref(), Some("2 active"));
        assert!(frame.context_actions.first_child().is_none());
        (frame.pane.switch_to)("beta");
        assert_eq!(frame.pane.stack.visible_child_name().as_deref(), Some("beta"));
    });
}

#[test]
fn headers_empty_state_hero_and_section_card_contracts() {
    crate::run_on_adw_test_thread(|| {
        let (home_hdr, home_badge) = build_home_header("Home", "Overview subtitle", "Live");
        assert!(home_hdr.has_css_class("nd-home-header"));
        assert!(home_badge.has_css_class("nd-badge-accent"));
        assert_eq!(home_badge.text().as_str(), "Live");
        assert_eq!(home_hdr.last_child(), Some(home_badge.upcast::<gtk4::Widget>()));

        let empty = build_empty_state("dialog-information-symbolic", "Empty", "Nothing here");
        assert!(empty.has_css_class("nd-empty-state"));
        assert!(empty.hexpands());

        let (hero, hero_badge) = build_domain_hero("SYSTEM", "Display", "Subtitle", "60 Hz");
        assert!(hero.has_css_class("nd-domain-hero"));
        assert!(hero_badge.has_css_class("nd-badge-accent"));
        assert_eq!(hero_badge.text().as_str(), "60 Hz");

        let (card, actions, body) = build_section_card("Card Title", Some("Card subtitle"));
        assert!(card.has_css_class("nd-domain-card"));
        assert!(actions.first_child().is_none());
        assert!(body.first_child().is_none());
        let title_lbl = card
            .first_child()
            .and_then(|hdr| hdr.first_child())
            .and_then(|col| col.first_child())
            .and_then(|w| w.downcast::<gtk4::Label>().ok());
        assert_eq!(title_lbl.as_ref().and_then(|l| l.tooltip_text()).as_deref(), Some("Card Title"));
        let sub_lbl = title_lbl
            .and_then(|l| l.next_sibling())
            .and_then(|w| w.downcast::<gtk4::Label>().ok());
        assert!(sub_lbl.as_ref().is_some_and(|l| l.wraps()));
        assert_eq!(
            sub_lbl.map(|l| l.natural_wrap_mode()),
            Some(gtk4::NaturalWrapMode::None)
        );

        let (no_sub_card, _, _) = build_section_card("Compact", None);
        let no_sub_count = no_sub_card
            .first_child()
            .and_then(|hdr| hdr.first_child())
            .and_then(|col| col.first_child())
            .map(|l| l.next_sibling().is_some());
        assert_eq!(no_sub_count, Some(false));
    });
}

#[test]
fn pure_badge_css_class_mapping_and_variant_invariants() {
    let cases = [
        (BadgeKind::Neutral, None),
        (BadgeKind::Accent, Some("nd-badge-accent")),
        (BadgeKind::Ok, Some("nd-badge-ok")),
        (BadgeKind::Warn, Some("nd-badge-warn")),
        (BadgeKind::Err, Some("nd-badge-err")),
    ];
    for (kind, expected) in cases {
        let copied = kind;
        assert_eq!(copied, kind);
        assert_eq!(badge_css_class(kind), expected);
        if let Some(cls) = expected {
            assert!(BADGE_VARIANT_CLASSES.contains(&cls));
            assert!(cls.starts_with("nd-badge-"));
            assert_ne!(cls, "nd-badge");
        }
    }
    assert_eq!(BADGE_VARIANT_CLASSES.len(), 4);
    for (idx, cls) in BADGE_VARIANT_CLASSES.iter().enumerate() {
        assert!(!BADGE_VARIANT_CLASSES[idx + 1..].contains(cls));
    }
}

#[test]
fn pure_confirm_cancel_label_handles_empty_ascii_bidi_and_cjk() {
    let cancel_cases = [
        ("", ""),
        ("   \t\n", "\r\n "),
        ("Delete item", "Delete"),
        ("Delete", "حذف"),
        ("حذف الملف", "מחק"),
        ("\u{202E}evil\u{202C}", "ok"),
        ("\u{2066}Confirm\u{2069}", "\u{200F}Apply\u{200E}"),
        ("⚠️ 100%", "OK ✓"),
    ];
    for (heading, accept) in cancel_cases {
        assert_eq!(
            confirm_cancel_label(heading, accept),
            "Cancel",
            "expected English cancel label for ({heading:?}, {accept:?})"
        );
    }

    let cjk_cases = [
        ("删除配置", "Delete"),
        ("Confirm", "应用"),
        ("确认重置", "重置"),
        ("ひらがな", "OK"),
        ("カタカナ", "OK"),
        ("한국어", "OK"),
        ("Fullwidth！", "OK"),
        ("\u{200F}删除\u{200E}", "OK"),
        ("\u{20000}", "OK"),
        ("Confirm", "\u{3400}"),
    ];
    for (heading, accept) in cjk_cases {
        assert_eq!(
            confirm_cancel_label(heading, accept),
            "取消",
            "expected CJK cancel label for ({heading:?}, {accept:?})"
        );
    }
}

#[test]
fn pure_icon_pixel_size_ellipsize_and_clamp_boundaries() {
    assert_eq!(ICON_MIN_PX, 16);
    assert_eq!(ICON_MAX_PX, 64);
    assert_eq!(clamp_icon_pixel_size(i32::MIN), 16);
    assert_eq!(clamp_icon_pixel_size(-100), 16);
    assert_eq!(clamp_icon_pixel_size(0), 16);
    assert_eq!(clamp_icon_pixel_size(15), 16);
    assert_eq!(clamp_icon_pixel_size(16), 16);
    assert_eq!(clamp_icon_pixel_size(32), 32);
    assert_eq!(clamp_icon_pixel_size(64), 64);
    assert_eq!(clamp_icon_pixel_size(65), 64);
    assert_eq!(clamp_icon_pixel_size(200), 64);
    assert_eq!(clamp_icon_pixel_size(i32::MAX), 64);

    assert_eq!(normalize_ellipsize_max_chars(i32::MIN), None);
    assert_eq!(normalize_ellipsize_max_chars(-1), None);
    assert_eq!(normalize_ellipsize_max_chars(0), None);
    assert_eq!(normalize_ellipsize_max_chars(1), Some(1));
    assert_eq!(normalize_ellipsize_max_chars(24), Some(24));
    assert_eq!(normalize_ellipsize_max_chars(30), Some(30));
    assert_eq!(normalize_ellipsize_max_chars(i32::MAX), Some(i32::MAX));

    assert_eq!(STUDIO_CLAMP_TIGHTEN_PX, 900);
    assert_eq!(STUDIO_CLAMP_MAX_PX, 1120);
}

#[test]
fn pure_normalize_preferred_app_icon_handles_empty_whitespace_bidi_and_cjk() {
    assert_eq!(normalize_preferred_app_icon(None), None);
    assert_eq!(normalize_preferred_app_icon(Some("")), None);
    assert_eq!(normalize_preferred_app_icon(Some("   \t\n\r  ")), None);
    assert_eq!(
        normalize_preferred_app_icon(Some("  firefox  ")),
        Some("firefox")
    );
    assert_eq!(
        normalize_preferred_app_icon(Some("  /usr/share/pixmaps/app icon.png \n")),
        Some("/usr/share/pixmaps/app icon.png")
    );
    assert_eq!(
        normalize_preferred_app_icon(Some("  应用图标.png  ")),
        Some("应用图标.png")
    );
    assert_eq!(
        normalize_preferred_app_icon(Some(" \u{202E}icon\u{202C} ")),
        Some("\u{202E}icon\u{202C}")
    );
}

#[test]
fn pure_resolve_safe_icon_name_fallback_order_and_edge_cases() {
    let mut probes = Vec::new();
    let hit = resolve_safe_icon_name(Some("preferred-sym"), "fallback-sym", |name| {
        probes.push(name.to_string());
        name == "preferred-sym"
    });
    assert_eq!(hit, "preferred-sym");
    assert_eq!(probes, vec!["preferred-sym"]);

    let mut probes = Vec::new();
    let empty_pref = resolve_safe_icon_name(Some(""), "fallback-sym", |name| {
        probes.push(name.to_string());
        name == "fallback-sym"
    });
    assert_eq!(empty_pref, "fallback-sym");
    assert_eq!(probes, vec!["fallback-sym"]);

    let mut probes = Vec::new();
    let none_pref = resolve_safe_icon_name(None, "fallback-sym", |name| {
        probes.push(name.to_string());
        name == "fallback-sym"
    });
    assert_eq!(none_pref, "fallback-sym");
    assert_eq!(probes, vec!["fallback-sym"]);

    let miss_all = resolve_safe_icon_name(Some("missing"), "also-missing", |_| false);
    assert_eq!(miss_all, FALLBACK_ICON_NAME);
    assert_eq!(FALLBACK_ICON_NAME, "emblem-system-symbolic");

    let cjk_miss = resolve_safe_icon_name(Some("缺失图标"), "", |_| false);
    assert_eq!(cjk_miss, FALLBACK_ICON_NAME);

    let bidi_hit = resolve_safe_icon_name(
        Some("\u{202E}rtl-icon\u{202C}"),
        "fallback-sym",
        |name| name == "\u{202E}rtl-icon\u{202C}",
    );
    assert_eq!(bidi_hit, "\u{202E}rtl-icon\u{202C}");
}

#[test]
fn pure_resolve_app_icon_theme_name_case_extension_and_probe_order() {
    for ext in ICON_EXTENSIONS {
        assert!(ext.starts_with('.'));
        assert_eq!(ext, ext.to_ascii_lowercase());
        let name = format!("demo{ext}");
        let resolved = resolve_app_icon_theme_name(&name, |candidate| candidate == "demo");
        assert_eq!(resolved.as_deref(), Some("demo"));
    }

    let mut probes = Vec::new();
    let exact = resolve_app_icon_theme_name("Steam", |name| {
        probes.push(name.to_string());
        name == "Steam"
    });
    assert_eq!(exact.as_deref(), Some("Steam"));
    assert_eq!(probes, vec!["Steam"]);

    let mut probes = Vec::new();
    let lower = resolve_app_icon_theme_name("Steam", |name| {
        probes.push(name.to_string());
        name == "steam"
    });
    assert_eq!(lower.as_deref(), Some("steam"));
    assert_eq!(probes, vec!["Steam", "steam"]);

    let mut probes = Vec::new();
    let stem_lower = resolve_app_icon_theme_name("MyApp.png", |name| {
        probes.push(name.to_string());
        name == "myapp"
    });
    assert_eq!(stem_lower.as_deref(), Some("myapp"));
    assert_eq!(probes, vec!["MyApp.png", "myapp.png", "MyApp", "myapp"]);

    let mut probes = Vec::new();
    let no_dup = resolve_app_icon_theme_name("steam.png", |name| {
        probes.push(name.to_string());
        false
    });
    assert_eq!(no_dup, None);
    assert_eq!(probes, vec!["steam.png", "steam"]);

    // Case-sensitive `strip_suffix`: uppercase `.PNG` falls back via lowercase full name.
    let upper_ext_full =
        resolve_app_icon_theme_name("Foo.PNG", |name| name == "foo.png");
    assert_eq!(upper_ext_full.as_deref(), Some("foo.png"));
    let upper_ext_stem = resolve_app_icon_theme_name("Foo.PNG", |name| name == "foo");
    assert_eq!(upper_ext_stem, None);

    // Empty, bare extension, CJK, and Bidi inputs never panic on miss.
    for edge in ["", ".png", "图标.svg", "\u{202E}app\u{202C}.ico"] {
        assert_eq!(resolve_app_icon_theme_name(edge, |_| false), None);
    }
}
