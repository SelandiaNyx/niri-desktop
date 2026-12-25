//! Focused unit tests for `routing_card::sanitize`: non-finite volume/gain clamping respecting
//! over-amplification bounds and whitespace-first Bidi/control display sanitization.

use niridesk_ipc::UiLocale;

use super::sanitize::{
    MASTER_BASE_MAX_PERCENT, MASTER_OVERAMP_MAX_PERCENT, MIC_MAX_PERCENT, clamp_level_percent,
    format_device_display_name, master_max_percent, sanitize_display_text,
};

#[test]
fn level_clamping_handles_non_finite_and_respects_overamp_bounds() {
    assert_eq!(master_max_percent(false), MASTER_BASE_MAX_PERCENT);
    assert_eq!(master_max_percent(true), MASTER_OVERAMP_MAX_PERCENT);

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -15.4] {
        assert_eq!(clamp_level_percent(bad, master_max_percent(false)), 0);
        assert_eq!(clamp_level_percent(bad, master_max_percent(true)), 0);
        assert_eq!(clamp_level_percent(bad, MIC_MAX_PERCENT), 0);
    }

    assert_eq!(clamp_level_percent(99.6, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(false)), 100);
    assert_eq!(clamp_level_percent(132.4, master_max_percent(true)), 132);
    assert_eq!(clamp_level_percent(210.0, master_max_percent(true)), 150);
    assert_eq!(clamp_level_percent(145.0, MIC_MAX_PERCENT), 120);
}

#[test]
fn device_display_sanitization_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("hello", 1), "…");

    // Collapse CR/LF/TAB and non-control Unicode whitespace BEFORE dropping controls/Bidi marks.
    let nasty = "  USB\r\n\t\u{00A0}\u{202E}Headset\u{2066}\x07\x1b \u{200F}Pro\u{061C}  ";
    assert_eq!(sanitize_display_text(nasty, 64), "USB Headset Pro");

    // Truncation must trim trailing space immediately before '…'.
    assert_eq!(sanitize_display_text("Alpha Beta", 7), "Alpha…");

    // Control-only or Bidi-only descriptions must fall back cleanly to pure single-language labels.
    let empty_after_sanitize = "\u{202E}\u{2066}\r\n\t\x00\u{200E}";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        let out_lbl = format_device_display_name(empty_after_sanitize, false, 0, loc);
        let in_lbl = format_device_display_name(empty_after_sanitize, true, 1, loc);
        assert!(!out_lbl.is_empty());
        assert!(!in_lbl.is_empty());
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, &out_lbl),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, &in_lbl),
            Ok(())
        );
    }

    assert_eq!(
        format_device_display_name("WH-1000XM5\nStereo", false, 0, UiLocale::EnUs),
        "WH-1000XM5 Stereo"
    );
}
