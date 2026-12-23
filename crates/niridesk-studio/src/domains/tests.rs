//! Unit tests for `niridesk_studio::domains` (coordinator, app index, search scoring, scroll math).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::{StudioTab, UiLocale};

use super::coordinator::*;
use super::*;

    #[test]
    fn settled_scroll_math_clamps_to_content_bounds_and_centers_subtab_pills() {
        assert_eq!(compute_settled_scroll_y(0.0, 1200.0, 600.0), 0.0);
        assert_eq!(compute_settled_scroll_y(10.0, 1200.0, 600.0), 0.0);
        assert_eq!(compute_settled_scroll_y(420.0, 1200.0, 600.0), 404.0);
        assert_eq!(compute_settled_scroll_y(950.0, 1200.0, 600.0), 600.0);
        assert_eq!(compute_settled_scroll_y(250.0, 400.0, 600.0), 0.0);

        // Subtab pill horizontal centering
        assert_eq!(compute_centered_pill_x(0.0, 120.0, 600.0, 700.0), 0.0);
        assert_eq!(compute_centered_pill_x(40.0, 120.0, 1000.0, 500.0), 0.0);
        assert_eq!(compute_centered_pill_x(440.0, 120.0, 1000.0, 500.0), 250.0);
        assert_eq!(compute_centered_pill_x(880.0, 120.0, 1000.0, 500.0), 500.0);
    }

    #[test]
    fn coordinator_unwraps_viewport_handles_hidden_cards_and_audits_ancestors() {
        if !crate::init_adw_test_display() {
            return;
        }
        let toast_overlay = libadwaita::ToastOverlay::new();
        let overlay_host = gtk4::Overlay::new();
        toast_overlay.set_child(Some(&overlay_host));
        let win = gtk4::Window::new();
        win.set_child(Some(&toast_overlay));
        let coord = DomainCoordinator::new(toast_overlay, overlay_host.clone(), StudioTab::Home);

        let (scroller, page) = create_domain_scroller();
        overlay_host.set_child(Some(&scroller));
        let content_root = resolve_scroll_content_root(&scroller)
            .expect("ScrolledWindow must unwrap GtkViewport to its Clamp child");
        assert!(
            content_root.is::<libadwaita::Clamp>(),
            "resolved root must be Clamp, not GtkViewport"
        );

        let visible_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        visible_card.add_css_class("nd-domain-card");
        page.append(&visible_card);

        let hidden_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        hidden_card.add_css_class("nd-domain-card");
        hidden_card.set_visible(false);
        page.append(&hidden_card);

        // Even when the top-level GtkWindow has not been presented (`!visible_card.is_visible()`),
        // `is_card_visible_within_scroller` only rejects widgets actually hidden inside `scroller`.
        assert!(!visible_card.is_visible());
        assert!(is_card_visible_within_scroller(
            visible_card.upcast_ref(),
            &scroller
        ));
        assert!(!is_card_visible_within_scroller(
            hidden_card.upcast_ref(),
            &scroller
        ));

        coord.register_card("visible-test-card", &scroller, &visible_card);
        coord.register_card("hidden-test-card", &scroller, &hidden_card);

        assert_eq!(
            coord.registered_card_ids(),
            vec!["hidden-test-card", "visible-test-card"]
        );
        assert!(coord.card_belongs_to_ancestor("visible-test-card", &scroller));
        let unrelated = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        assert!(!coord.card_belongs_to_ancestor("visible-test-card", &unrelated));

        // Hidden card emits toast cleanly without flashing or panicking.
        for loc in UiLocale::ALL {
            coord.set_locale(loc);
            let msg = tr(
                loc,
                "当前设备未检测到对应硬件，该模块已自动隐藏",
                "Hardware not detected on this machine; section hidden.",
            );
            assert_eq!(validate_single_language_copy(loc, msg), Ok(()));
            coord.scroll_and_flash_card("hidden-test-card");
            assert!(!hidden_card.has_css_class("jump-flash"));
        }

        // Visible card acquires jump-flash and unmounts cleanly on rebuild.
        coord.scroll_and_flash_card("visible-test-card");
        assert!(visible_card.has_css_class("jump-flash"));

        // Card inside a collapsed `build_disclosure` keeps its parent chain & auto-expands before visibility checks.
        let folded_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        folded_card.add_css_class("nd-domain-card");
        let exp = build_disclosure("Advanced", Some("1"), false, &folded_card);
        page.append(&exp);
        assert!(!is_disclosure_expanded(&exp));
        coord.register_card("folded-test-card", &scroller, &folded_card);
        assert!(
            coord.card_belongs_to_ancestor("folded-test-card", &page),
            "collapsed build_disclosure must preserve full GTK parent chain"
        );
        coord.scroll_and_flash_card("folded-test-card");
        assert!(
            is_disclosure_expanded(&exp),
            "scroll_and_flash_card must auto-expand ancestor disclosure Revealer"
        );
        assert!(folded_card.has_css_class("jump-flash"));

        // SegmentedControl suppresses `on_select` during programmatic `set_active`.
        let fires = Rc::new(Cell::new(0_u32));
        let fires_c = Rc::clone(&fires);
        let seg = build_segmented(
            &[(1_u8, "One", None), (2_u8, "Two", Some("Second"))],
            1,
            move |_| fires_c.set(fires_c.get() + 1),
        );
        seg.set_active(2);
        assert_eq!(fires.get(), 0, "programmatic set_active must not fire callback");

        coord.clear_for_rebuild();
        assert!(coord.registered_card_ids().is_empty());
        win.close();
    }
