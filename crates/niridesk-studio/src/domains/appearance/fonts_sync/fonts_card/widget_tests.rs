//! Exercise the two real groups under GTK, with long synthetic names and
//! the largest allowed type size. No discovery or desktop initialization.

use super::super::helpers::{apply_pango_font_preview, populate_dropdown_with_selection};
use super::*;

#[test]
fn appearance_object_font_groups_keep_large_specimens_and_names_compact() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let body = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let fonts = build_typography_group(&body, loc, false, "");
            let themes = build_assets_group(&body, loc, false, "");
            let long = "W".repeat(126);
            for dd in [
                &fonts.ui_dd,
                &fonts.mono_dd,
                &themes.icon_dd,
                &themes.cursor_dd,
            ] {
                let candidates = populate_dropdown_with_selection(
                    dd,
                    std::slice::from_ref(&long),
                    "missing",
                    "none",
                );
                assert_eq!(candidates.as_slice(), std::slice::from_ref(&long));
                assert!(dd.enables_search());
                assert_eq!(dd.selected(), 0);
            }
            for badge in [
                &fonts.ui_active_badge,
                &fonts.mono_active_badge,
                &themes.icon_active_badge,
            ] {
                badge.set_text(&long);
                assert!(badge.has_css_class("nd-user-content"));
            }
            for preview in [&fonts.ui_specimen, &fonts.mono_specimen] {
                apply_pango_font_preview(preview, "Monospace", 48);
            }
            let width = body.measure(gtk4::Orientation::Horizontal, -1).0;
            eprintln!("APPEARANCE_FONTS_GTK_COMPLETED {loc:?} {width}");
            assert!(width <= 660, "{width}");
        }
    });
}
