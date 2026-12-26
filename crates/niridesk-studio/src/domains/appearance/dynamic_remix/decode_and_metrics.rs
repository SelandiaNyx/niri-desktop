//! Bounded wallpaper `Pixbuf` RGBA decoding, contrast shield formatting, and seed normalization.
//!
//! What this file owns:
//! - Safe conversion of 1-channel grayscale, 2-channel gray+alpha, 3-channel RGB, and 4-channel
//!   RGBA `gdk_pixbuf::Pixbuf` rows into tightly packed RGBA bytes (eliminating the previous
//!   `n_channels().max(3)` out-of-bounds read/panic on grayscale wallpapers).
//! - Pre-decode `64 MiB` regular-file bound guarding against unbounded image loads.
//! - Formatting WCAG 2.1 + APCA `Lc` badges and normalizing 5 candidate seed colors.
//!
//! What this file does NOT own: GTK widget construction (`card_build.rs`) or signal wiring
//! (`wiring.rs`).

use std::path::Path;

use niridesk_design::{
    ContrastShieldReport, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL, compute_contrast_shield,
};
use niridesk_ipc::UiLocale;

use crate::runtime::ActiveThemeConfig;

pub(super) const DEFAULT_FALLBACK_SEEDS: [&str; 5] = [
    "#39c5bb", "#5b8def", "#e06c75", "#d19a66", "#7ec699",
];

/// Hard pre-decode regular-file ceiling (`64 MiB`) guarding `Pixbuf::from_file_at_scale`.
const MAX_WALLPAPER_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

/// Format the live contrast shield readout combining WCAG 2.1 ratio and APCA `0.0.98G-4g` `Lc`.
pub(in crate::domains::appearance) fn format_contrast_shield_badge(
    cfg: &ActiveThemeConfig,
) -> String {
    format_contrast_shield_badge_from_report(&compute_contrast_shield(&cfg.resolved), cfg.locale)
}

/// Clamp contrast telemetry metrics into a finite non-negative range before display or integer
/// cast, normalizing IEEE-754 `-0.0` to `+0.0` so formatted readouts never render `"-0.0"`.
pub(super) fn clamp_metric_non_neg(val: f64, max: f64) -> f64 {
    if !val.is_finite() || !max.is_finite() || max <= 0.0 {
        return 0.0;
    }
    let clamped = val.clamp(0.0, max);
    if clamped == 0.0 { 0.0 } else { clamped }
}

pub(super) fn format_contrast_shield_badge_from_report(
    report: &ContrastShieldReport,
    locale: UiLocale,
) -> String {
    // Report the weakest audited surface (`min_wcag_ratio` / `min_apca_abs_lc`) so the badge
    // numbers always agree with the worst-case tier classification (`all_pass_aaa`/`all_pass_aa`).
    let wcag = clamp_metric_non_neg(report.min_wcag_ratio, 21.0);
    let lc = clamp_metric_non_neg(report.min_apca_abs_lc, 120.0).round() as u32;
    let all_wcag_finite = report.min_wcag_ratio.is_finite()
        && report.tiers().iter().all(|t| t.wcag_ratio.is_finite());
    let tier = if all_wcag_finite && report.all_pass_aaa && wcag >= WCAG_AAA_NORMAL {
        "WCAG AAA"
    } else if all_wcag_finite && report.all_pass_aa && wcag >= WCAG_AA_NORMAL {
        "WCAG AA"
    } else {
        match locale {
            UiLocale::ZhCn => "对比度偏低",
            UiLocale::EnUs => "Low Contrast",
        }
    };
    format!("{tier} {wcag:.1}:1 · APCA Lc {lc}")
}

pub(super) fn format_tier_metric_text(
    label: &str,
    wcag: f64,
    apca_lc: f64,
    passes_aaa: bool,
) -> String {
    let safe_wcag = clamp_metric_non_neg(wcag, 21.0);
    let safe_lc = clamp_metric_non_neg(apca_lc, 120.0).round() as u32;
    // Use locale-neutral tier tokens (`AAA`, `AA`, `< AA`, `--`) so both `zh_CN` and `en_US`
    // pass `validate_single_language_copy` without needing a locale parameter here.
    let mark = if !wcag.is_finite() {
        "--"
    } else if passes_aaa && safe_wcag >= WCAG_AAA_NORMAL {
        "AAA"
    } else if safe_wcag >= WCAG_AA_NORMAL {
        "AA"
    } else {
        "< AA"
    };
    format!("{label} {mark} {safe_wcag:.1}:1 · Lc {safe_lc}")
}

pub(super) fn normalized_five_seeds(seeds: &[String]) -> [Rgb; 5] {
    let mut out = [Rgb::hex("#39c5bb"); 5];
    for (idx, slot) in out.iter_mut().enumerate() {
        let parsed = seeds
            .get(idx)
            .and_then(|s| Rgb::from_hex(s).ok())
            .unwrap_or_else(|| Rgb::hex(DEFAULT_FALLBACK_SEEDS[idx]));
        *slot = parsed;
    }
    out
}

/// Convert packed 8-bit `gdk_pixbuf` pixel rows (`1`, `2`, `3`, or `4` channels) into tightly
/// packed RGBA bytes with overflow-checked bounds validation.
pub(super) fn pixbuf_channels_to_rgba(
    raw: &[u8],
    w: usize,
    h: usize,
    channels: usize,
    rowstride: usize,
) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || !matches!(channels, 1..=4) {
        return None;
    }
    let row_bytes = w.checked_mul(channels)?;
    if rowstride < row_bytes {
        return None;
    }
    let required = rowstride.checked_mul(h - 1)?.checked_add(row_bytes)?;
    if raw.len() < required {
        return None;
    }
    let rgba_cap = w.checked_mul(h)?.checked_mul(4)?;
    let mut rgba = Vec::with_capacity(rgba_cap);
    for y in 0..h {
        let row = &raw[y * rowstride..y * rowstride + row_bytes];
        match channels {
            1 => {
                for &luma in row {
                    rgba.extend_from_slice(&[luma, luma, luma, 255]);
                }
            }
            2 => {
                for chunk in row.as_chunks::<2>().0 {
                    let luma = chunk[0];
                    rgba.extend_from_slice(&[luma, luma, luma, chunk[1]]);
                }
            }
            3 => {
                for chunk in row.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
                }
            }
            4 => {
                rgba.extend_from_slice(row);
            }
            _ => return None,
        }
    }
    Some(rgba)
}

pub(super) fn decode_wallpaper_rgba_for_studio(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_WALLPAPER_IMAGE_BYTES {
        return None;
    }
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 128, 72, true).ok()?;
    if pb.bits_per_sample() != 8 {
        return None;
    }
    let w = usize::try_from(pb.width()).ok()?;
    let h = usize::try_from(pb.height()).ok()?;
    let channels = usize::try_from(pb.n_channels()).ok()?;
    let rowstride = usize::try_from(pb.rowstride()).ok()?;
    // SAFETY: Reading immutable pixel slice while `pb` remains live.
    let raw = unsafe { pb.pixels() };
    let rgba = pixbuf_channels_to_rgba(raw, w, h, channels, rowstride)?;
    Some((rgba, u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}
