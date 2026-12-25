//! Focused unit tests for `domains::widgets_kit` submodules (`badges_dialogs`, `icons_text`,
//! `layout_frames`, and `section_cards`).
//!
//! Responsibilities:
//! - Verify badge CSS class swapping, icon size clamping and fallback handling, ellipsize setup,
//!   clamp dimensions, scroller policies, `DomainFrame` sub-tab wiring, and card/header layouts
//!   on `crate::run_on_adw_test_thread`.
//!
//! Does NOT present blocking modal `AlertDialog` windows, touch host config files, or use D-Bus.

use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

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
