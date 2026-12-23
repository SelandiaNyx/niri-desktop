//! Unit tests for `niridesk_studio::window`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::{StudioTab, UiLocale};

use super::ctrl_k_jump::tab_for_digit_shortcut;
use super::nav_history::{
    MAX_NAV_HISTORY, NAV_LAYOUT, NavEntry, NavHistory, format_back_button_tooltip,
};

    use super::*;

    #[test]
    fn digit_shortcuts_map_all_ten_studio_domains() {
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_1), Some(StudioTab::Appearance));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::KP_2), Some(StudioTab::Wallpapers));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_5), Some(StudioTab::NetworkRemote));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_9), Some(StudioTab::NotificationsKeybinds));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::_0), Some(StudioTab::ConfigsAudit));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::KP_0), Some(StudioTab::ConfigsAudit));
        assert_eq!(tab_for_digit_shortcut(gdk4::Key::a), None);
    }

    #[test]
    fn grouped_nav_layout_lists_every_page_exactly_once_with_home_first() {
        assert_eq!(NAV_LAYOUT[0], NavEntry::Page(StudioTab::Home));
        for tab in StudioTab::ALL {
            let hits = NAV_LAYOUT
                .iter()
                .filter(|e| **e == NavEntry::Page(tab))
                .count();
            assert_eq!(hits, 1, "{tab:?} must appear exactly once in the rail");
            assert_eq!(domain_descriptor(tab).tab, tab);
            for loc in UiLocale::ALL {
                let tip = match loc {
                    UiLocale::ZhCn => format!(
                        "{}（快捷键 {}）",
                        domain_descriptor(tab).title(loc),
                        tab_shortcut_label(tab)
                    ),
                    UiLocale::EnUs => format!(
                        "{} ({})",
                        domain_descriptor(tab).title(loc),
                        tab_shortcut_label(tab)
                    ),
                };
                validate_single_language_copy(loc, &tip)
                    .unwrap_or_else(|e| panic!("rail tooltip {tip:?} ({loc}) -> {e}"));
            }
        }
        let headers: Vec<NavGroup> = NAV_LAYOUT
            .iter()
            .filter_map(|e| match e {
                NavEntry::Header(g) => Some(*g),
                NavEntry::Page(_) => None,
            })
            .collect();
        assert_eq!(
            headers,
            vec![NavGroup::Everyday, NavGroup::ConnectPerf, NavGroup::System]
        );
        for g in headers {
            for loc in UiLocale::ALL {
                validate_single_language_copy(loc, g.title(loc)).unwrap();
            }
        }
        // No header may sit directly after another header or at the very end.
        for pair in NAV_LAYOUT.windows(2) {
            assert!(!matches!(pair, [NavEntry::Header(_), NavEntry::Header(_)]));
        }
        assert!(matches!(NAV_LAYOUT[NAV_LAYOUT.len() - 1], NavEntry::Page(_)));
    }

    #[test]
    fn nav_history_tracks_back_forward_dedups_bounds_and_formats_single_language_tips() {
        let mut h = NavHistory::new(StudioTab::Home);
        assert!(!h.can_go_back());
        assert!(!h.can_go_forward());
        assert_eq!(h.len(), 1);

        // Consecutive identical pushes deduplicate cleanly.
        h.push(StudioTab::Home, None);
        assert_eq!(h.len(), 1);

        h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
        h.push(StudioTab::ConfigsAudit, Some("pacnew-resolver".into()));
        assert_eq!(h.len(), 2);
        assert!(h.can_go_back());
        assert!(!h.can_go_forward());

        let prev = h.go_back().expect("must return to Home");
        assert_eq!(prev.tab, StudioTab::Home);
        assert_eq!(prev.card_id, None);
        assert!(!h.can_go_back());
        assert!(h.can_go_forward());

        // Replay guard ignores pushes during Back/Forward transitions.
        h.replaying = true;
        h.push(StudioTab::Appearance, None);
        h.replaying = false;
        assert_eq!(h.len(), 2);

        let fwd = h.go_forward().expect("must step forward to pacnew-resolver");
        assert_eq!(fwd.tab, StudioTab::ConfigsAudit);
        assert_eq!(fwd.card_id.as_deref(), Some("pacnew-resolver"));

        // Navigating to a new page after going back truncates stale forward tail.
        let _ = h.go_back();
        h.push(StudioTab::PerformanceGaming, Some("perf-device-tree".into()));
        assert!(!h.can_go_forward());
        assert_eq!(h.len(), 2);

        // Bounded capacity <= MAX_NAV_HISTORY (32)
        for i in 0..48 {
            let tab = StudioTab::ALL[i % StudioTab::ALL.len()];
            h.push(tab, Some(format!("card-{i}")));
        }
        assert_eq!(h.len(), MAX_NAV_HISTORY);

        // Back button tooltips pass strict single-language validation for all 11 tabs.
        for loc in UiLocale::ALL {
            let none_tip = format_back_button_tooltip(None, loc);
            assert_eq!(validate_single_language_copy(loc, &none_tip), Ok(()));
            for tab in StudioTab::ALL {
                let tip = format_back_button_tooltip(Some(tab), loc);
                assert_eq!(validate_single_language_copy(loc, &tip), Ok(()));
            }
        }
    }
