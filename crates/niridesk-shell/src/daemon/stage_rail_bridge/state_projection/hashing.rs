//! Deterministic FNV-1a content hashing, SNI tray icon selection, and desktop-entry matching
//! for `niridesk-stage` metadata projection.
//!
//! All helpers here are pure and allocation-free (except `to_ascii_lowercase` on `app_id`) so
//! Stage GPU texture slots invalidate reliably on icon state changes without touching pixel buffers.

use std::path::Path;

use niridesk_design::Rgb;
use niridesk_sys::{DesktopAppEntry, SniItemSnapshot, SniItemStatus};

pub(in crate::daemon::stage_rail_bridge) const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

#[inline]
pub(in crate::daemon::stage_rail_bridge) fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Deterministic non-zero 64-bit FNV-1a content hash for an SNI tray item's active visual icon.
///
/// Captures icon name, attention icon, theme search path, pixmap dimensions/bytes, and status so
/// icon state transitions (e.g. Fcitx5 Chinese/English toggle, Clash proxy icon change, Steam
/// badge) immediately invalidate Stage's GPU texture slot and trigger a single `NeedTrayIcon`.
pub(crate) fn compute_tray_icon_hash(item: &SniItemSnapshot) -> u64 {
    let preferred_name = preferred_sni_icon_name(item);
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, &[item.status as u8, 0xff]);
    h = fnv1a_update(h, preferred_name.as_bytes());
    h = fnv1a_update(h, &[0xfe]);
    if let Some(ref tp) = item.icon_theme_path {
        h = fnv1a_update(h, tp.as_bytes());
    }
    h = fnv1a_update(h, &[0xfd]);
    if let Some(ref pix) = item.icon_pixmap {
        h = fnv1a_update(h, &pix.width.to_le_bytes());
        h = fnv1a_update(h, &pix.height.to_le_bytes());
        h = fnv1a_update(h, &pix.rgba8);
    }
    h = fnv1a_update(h, &[0xfc]);
    if let Some(ref lbl) = item.label {
        h = fnv1a_update(h, lbl.as_bytes());
    }
    if h == 0 { 1 } else { h }
}

/// Select the active SNI icon name (preferring `attention_icon_name` when `NeedsAttention`).
pub(in crate::daemon::stage_rail_bridge) fn preferred_sni_icon_name(item: &SniItemSnapshot) -> &str {
    if item.status == SniItemStatus::NeedsAttention {
        item.attention_icon_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&item.icon_name)
    } else {
        item.icon_name.as_str()
    }
    .trim()
}

/// Return `true` when an SNI tray item has neither an icon name nor visible pixmap pixels and
/// carries only a short (<= 3 char) inline text label (e.g. IME mode glyph `"中"`).
pub(super) fn is_text_only_tray_item(item: &SniItemSnapshot) -> bool {
    let preferred = preferred_sni_icon_name(item);
    if !preferred.is_empty() {
        return false;
    }
    let has_visible_pixmap = item
        .icon_pixmap
        .as_ref()
        .is_some_and(|p| p.width > 0 && p.height > 0 && sni_pixmap_has_visible_pixels(&p.rgba8));
    if has_visible_pixmap {
        return false;
    }
    item.label.as_deref().is_some_and(|raw| {
        let mut count = 0_usize;
        let mut pending_space = false;
        for ch in raw.chars() {
            // Check whitespace BEFORE `is_control()` so `\r`/`\n`/`\t`/`\x0B`/`\x0C` separate
            // tokens instead of gluing characters, matching `sanitize_projected_text`.
            if ch.is_whitespace() {
                if count > 0 {
                    pending_space = true;
                }
                continue;
            }
            if ch.is_control() || super::sanitize::is_bidi_or_zero_width(ch) {
                continue;
            }
            if pending_space {
                count += 1;
                pending_space = false;
            }
            count += 1;
            if count > 3 {
                return false;
            }
        }
        count > 0
    })
}

/// Return `true` if any RGBA8 pixel carries alpha above the visibility threshold (`> 8`).
pub(in crate::daemon::stage_rail_bridge) fn sni_pixmap_has_visible_pixels(rgba8: &[u8]) -> bool {
    rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 8)
}

/// Resolve a running window's `app_id` against indexed `.desktop` entries, prioritizing exact
/// desktop stem / `StartupWMClass` matches before last-segment and executable basename fallbacks.
pub(crate) fn match_desktop_app_for_stage<'a>(
    app_id: &str,
    apps: &'a [DesktopAppEntry],
) -> Option<&'a DesktopAppEntry> {
    let norm = app_id.trim();
    if norm.is_empty() {
        return None;
    }
    let last_seg = norm.rsplit('.').next().unwrap_or(norm);
    apps.iter()
        .find(|a| {
            let stem = a
                .desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(&a.desktop_id);
            stem.eq_ignore_ascii_case(norm)
                || a.startup_wm_class
                    .as_deref()
                    .is_some_and(|wm| wm.eq_ignore_ascii_case(norm))
        })
        .or_else(|| {
            apps.iter().find(|a| {
                let stem = a
                    .desktop_id
                    .strip_suffix(".desktop")
                    .unwrap_or(&a.desktop_id);
                stem.eq_ignore_ascii_case(last_seg)
                    || a.exec_argv
                        .first()
                        .and_then(|bin| Path::new(bin).file_name())
                        .and_then(|s| s.to_str())
                        .is_some_and(|b| {
                            b.eq_ignore_ascii_case(norm) || b.eq_ignore_ascii_case(last_seg)
                        })
            })
        })
}

/// Deterministic non-zero FNV-1a hash identifying a running app group's icon slot.
pub(super) fn compute_app_icon_hash(app_id: &str, icon_spec: Option<&str>, fallback_ink: Rgb) -> u64 {
    let mut h = FNV1A_OFFSET_BASIS;
    h = fnv1a_update(h, b"stage-app-icon-v1\0");
    h = fnv1a_update(h, app_id.to_ascii_lowercase().as_bytes());
    h = fnv1a_update(h, &[0xfe]);
    if let Some(ic) = icon_spec {
        h = fnv1a_update(h, ic.as_bytes());
    } else {
        h = fnv1a_update(h, &[fallback_ink.r, fallback_ink.g, fallback_ink.b]);
    }
    if h == 0 { 1 } else { h }
}
