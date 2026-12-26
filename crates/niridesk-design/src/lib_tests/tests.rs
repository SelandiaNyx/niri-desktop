//! OKLab/OKLCH gamut clamping, APCA finiteness, and WCAG floor invariants across all 19 presets.

use crate::*;

#[test]
fn all_19_presets_dark_and_light_oklab_gamut_and_wcag_floor_invariants() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in ColorMode::ALL {
            for eye_care in EyeCareMode::ALL {
                let theme = preset.resolve(mode, eye_care, false);
                let r = &theme.roles;
                let all_colors = [
                    r.surface_sunken,
                    r.background,
                    r.surface_low,
                    r.surface_card,
                    r.surface_high,
                    r.surface_highest,
                    r.ink,
                    r.ink_secondary,
                    r.ink_muted,
                    r.accent,
                    r.accent_hover,
                    r.on_accent,
                    r.accent_container,
                    r.on_accent_container,
                    r.secondary,
                    r.on_secondary,
                    r.secondary_container,
                    r.on_secondary_container,
                    r.success,
                    r.on_success,
                    r.warning,
                    r.on_warning,
                    r.error,
                    r.on_error,
                    r.hairline,
                    r.hairline_strong,
                    r.ansi.normal_black,
                    r.ansi.normal_red,
                    r.ansi.normal_green,
                    r.ansi.normal_yellow,
                    r.ansi.normal_blue,
                    r.ansi.normal_magenta,
                    r.ansi.normal_cyan,
                    r.ansi.normal_white,
                    r.ansi.bright_black,
                    r.ansi.bright_red,
                    r.ansi.bright_green,
                    r.ansi.bright_yellow,
                    r.ansi.bright_blue,
                    r.ansi.bright_magenta,
                    r.ansi.bright_cyan,
                    r.ansi.bright_white,
                ];

                for color in all_colors {
                    let lum = color.relative_luminance();
                    assert!(
                        lum.is_finite() && (0.0..=1.0).contains(&lum),
                        "non-finite or out-of-range luminance {lum} for {} {mode:?} {eye_care:?} {color}",
                        preset.id
                    );
                    let (ok_l, ok_a, ok_b) = color.to_oklab();
                    assert!(
                        ok_l.is_finite()
                            && ok_a.is_finite()
                            && ok_b.is_finite()
                            && (-1e-4..=1.0 + 1e-4).contains(&ok_l)
                            && ok_a.abs() <= 0.5
                            && ok_b.abs() <= 0.5,
                        "OKLab out of bounds ({ok_l}, {ok_a}, {ok_b}) for {} {mode:?} {color}",
                        preset.id
                    );
                    let (lch_l, lch_c, lch_h) = color.to_oklch();
                    assert!(
                        lch_l.is_finite()
                            && lch_c.is_finite()
                            && lch_h.is_finite()
                            && (-1e-4..=1.0 + 1e-4).contains(&lch_l)
                            && (0.0..=0.5).contains(&lch_c)
                            && (0.0..360.0).contains(&lch_h),
                        "OKLCH out of bounds ({lch_l}, {lch_c}, {lch_h}) for {} {mode:?} {color}",
                        preset.id
                    );
                    let roundtrip_lab = Rgb::from_oklab(ok_l, ok_a, ok_b);
                    let roundtrip_lch = Rgb::from_oklch(lch_l, lch_c, lch_h);
                    assert!(roundtrip_lab.delta_e_oklab(color) <= 0.02);
                    assert!(roundtrip_lch.delta_e_oklab(color) <= 0.02);

                    let gamut_clamped = Rgb::from_oklch(lch_l, lch_c + 0.35, lch_h);
                    let (_, clamped_c, clamped_h) = gamut_clamped.to_oklch();
                    assert!(
                        clamped_c.is_finite()
                            && clamped_h.is_finite()
                            && (0.0..=0.5).contains(&clamped_c)
                    );
                }

                // Contrast ratio and APCA finiteness + WCAG floors across semantic pairs.
                for (fg, bg, floor, label) in [
                    (r.ink, r.background, WCAG_AAA_NORMAL, "ink/bg"),
                    (r.ink, r.surface_card, WCAG_AAA_NORMAL, "ink/card"),
                    (r.ink_secondary, r.surface_card, WCAG_AAA_NORMAL, "ink2/card"),
                    (r.ink_muted, r.surface_card, WCAG_AA_NORMAL, "muted/card"),
                    (r.accent, r.surface_card, WCAG_AA_NORMAL, "accent/card"),
                    (r.accent_hover, r.surface_card, WCAG_AA_NORMAL, "accent_hover/card"),
                    (r.secondary, r.surface_card, WCAG_AA_NORMAL, "secondary/card"),
                    (r.on_accent, r.accent, WCAG_AA_NORMAL, "on_accent/accent"),
                    (r.on_secondary, r.secondary, WCAG_AA_NORMAL, "on_secondary/secondary"),
                    (r.on_success, r.success, WCAG_AA_NORMAL, "on_success/success"),
                    (r.on_warning, r.warning, WCAG_AA_NORMAL, "on_warning/warning"),
                    (r.on_error, r.error, WCAG_AA_NORMAL, "on_error/error"),
                    (r.on_accent_container, r.accent_container, WCAG_AAA_NORMAL, "on_accent_ctr"),
                    (
                        r.on_secondary_container,
                        r.secondary_container,
                        WCAG_AAA_NORMAL,
                        "on_secondary_ctr",
                    ),
                ] {
                    let cr = fg.contrast_ratio(bg);
                    assert!(
                        cr.is_finite() && (floor..=21.0).contains(&cr),
                        "{label} contrast {cr:.3} below floor {floor} for {} {mode:?} {eye_care:?}",
                        preset.id
                    );
                    let lc = apca_abs_lc(fg, bg);
                    assert!(lc.is_finite() && (0.0..=110.0).contains(&lc));
                }

                // Bright ANSI chromatic slots also preserve WCAG AAA >= 7.0:1 on background.
                for slot in [
                    r.ansi.bright_red,
                    r.ansi.bright_green,
                    r.ansi.bright_yellow,
                    r.ansi.bright_blue,
                    r.ansi.bright_magenta,
                    r.ansi.bright_cyan,
                ] {
                    let cr = slot.contrast_ratio(r.background);
                    assert!(
                        cr.is_finite() && (WCAG_AAA_NORMAL..=21.0).contains(&cr),
                        "bright ANSI contrast {cr:.3} < 7.0 for {} {mode:?} {eye_care:?}",
                        preset.id
                    );
                }
            }
        }
    }
}
