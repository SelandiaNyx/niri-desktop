//! Offline pure unit tests for `wallpapers::gallery::card_shell`.
//!
//! - **Covers**: Bidi/control stripping on display paths, `$HOME` prefix compaction edge cases,
//!   default pagination limit sanity, and single-language copy purity of per-wallpaper fit choices.
//! - **Does NOT require**: GTK display initialization or host filesystem access.

use std::path::Path;

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::inspector_pane::{DEFAULT_VISIBLE_LIMIT, build_item_fit_choices};
use super::toolbar::{format_fixed_dir_display, sanitize_path_display};

#[test]
fn sanitize_path_display_strips_bidi_and_control_chars() {
    let dirty = "/home/alice/\u{202E}gpj.wall\u{2066}\u{2069}\u{200E}\u{200F}\u{061C}\n\x07\x7f";
    assert_eq!(sanitize_path_display(dirty), "/home/alice/gpj.wall");
    assert_eq!(
        sanitize_path_display("/home/alice/Pictures/Wallpapers"),
        "/home/alice/Pictures/Wallpapers"
    );
}

#[test]
fn format_fixed_dir_display_compacts_home_and_guards_edge_cases() {
    let wp = Path::new("/home/alice/Pictures/Wallpapers");
    assert_eq!(
        format_fixed_dir_display(wp, Some(Path::new("/home/alice"))),
        "~/Pictures/Wallpapers"
    );
    assert_eq!(
        format_fixed_dir_display(Path::new("/home/alice"), Some(Path::new("/home/alice"))),
        "~"
    );
    assert_eq!(
        format_fixed_dir_display(Path::new("/srv/wallpapers"), Some(Path::new("/home/alice"))),
        "/srv/wallpapers"
    );
    assert_eq!(format_fixed_dir_display(wp, None), "/home/alice/Pictures/Wallpapers");
    assert_eq!(
        format_fixed_dir_display(wp, Some(Path::new("/"))),
        "/home/alice/Pictures/Wallpapers"
    );
    assert_eq!(
        format_fixed_dir_display(wp, Some(Path::new(""))),
        "/home/alice/Pictures/Wallpapers"
    );
    assert_eq!(
        format_fixed_dir_display(
            Path::new("/home/alice/\u{202E}Wallpapers\r\n"),
            Some(Path::new("/home/alice")),
        ),
        "~/Wallpapers"
    );
}

#[test]
fn item_fit_choices_cover_all_modes_with_pure_single_language_copy() {
    assert_eq!(DEFAULT_VISIBLE_LIMIT, 72);
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        let choices = build_item_fit_choices(loc);
        assert_eq!(choices[0].0, None);
        assert_eq!(choices[1].0, Some(WallpaperFitMode::Auto));
        assert_eq!(choices[2].0, Some(WallpaperFitMode::Contain));
        assert_eq!(choices[3].0, Some(WallpaperFitMode::Cover));
        assert_eq!(choices[4].0, Some(WallpaperFitMode::Stretch));
        assert_eq!(choices[5].0, Some(WallpaperFitMode::Center));
        for (_, label) in choices {
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, label),
                Ok(())
            );
        }
    }
}
