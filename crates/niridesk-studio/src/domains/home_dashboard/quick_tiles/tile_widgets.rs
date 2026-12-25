//! GTK tile widget builders for Home Card 2 quick toggles, live subsystem cockpit tiles,
//! and Card 3 (`"home-launchpad"`) plain-language shortcuts.
//!
//! - **Owns**: `sanitize_tile_display_text`, `QuickTileWidgets`, `build_quick_tile`,
//!   `set_tile_state`, `disable_tile_read_only`, `CockpitTileWidgets`, `build_cockpit_tile`,
//!   `apply_cockpit_tile_view`, `format_health_tile_tooltip`, and `build_launchpad_card`.
//! - **Does NOT own**: Pure classifiers (`models_and_classify.rs`) or async probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `safe_icon` fallback resolution, sanitizes raw
//!   names against Bidi/zero-width/BOM/control spoofing before rendering labels or tooltips
//!   (falling back to `"—"` if empty after sanitization), and marks non-empty raw names with
//!   `.nd-user-content`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

use super::super::auto_fixes::deep_link_destination_label;
use super::models_and_classify::{CockpitSignal, CockpitSignalView, LAUNCHPAD, QuickTile};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
};

/// Maximum Unicode scalar count (including `'…'`) for raw text inside tile badges/details.
const TILE_LABEL_MAX_CHARS: usize = 64;
/// Maximum Unicode scalar count (including `'…'`) for raw text inside tile tooltips.
const TILE_TOOLTIP_MAX_CHARS: usize = 160;
/// Locale-neutral placeholder shown when raw untrusted text becomes empty after sanitization.
const EMPTY_RAW_FALLBACK: &str = "—";

/// Returns `true` for Unicode Bidi overrides/isolates/marks, zero-width formatters
/// (`ZWSP`/`ZWNJ`/`ZWJ`/`WJ`), and BOM (`U+FEFF`).
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line tile text: collapse whitespace (incl. `\r`/`\n`/`\t`/`\u{0085}`)
/// *before* filtering `char::is_control()`, strip Bidi/zero-width/BOM marks, trim, and cap to
/// `max_chars` Unicode scalar values with `'…'` (trimming any trailing space before `'…'`) when
/// truncated.
pub(super) fn sanitize_tile_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut out_len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        // Collapse whitespace BEFORE `is_control()` so breaks separate tokens instead of gluing.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        if max_chars == 1 {
            out.clear();
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
        }
        out.push('…');
    }
    out
}

#[derive(Clone)]
pub(super) struct QuickTileWidgets {
    pub btn: gtk4::Button,
    pub badge: gtk4::Label,
}

pub(super) fn build_quick_tile(kind: QuickTile, loc: UiLocale) -> QuickTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let icon = safe_icon(Some(kind.icon_name()), "emblem-system-symbolic");
    icon.set_pixel_size(18);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_halign(gtk4::Align::Start);
    icon.set_hexpand(true);
    let badge = gtk4::Label::new(None);
    badge.add_css_class("nd-badge");
    badge.set_valign(gtk4::Align::Center);
    configure_ellipsize(&badge, 12);
    top.append(&icon);
    top.append(&badge);

    let title = gtk4::Label::new(Some(kind.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);
    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    title_row.append(&title);
    if kind.navigates() {
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(13);
        arrow.add_css_class("nd-quick-tile-arrow");
        title_row.append(&arrow);
    }

    col.append(&top);
    col.append(&title_row);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-quick-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(kind.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(kind.title(loc))]);
    set_pointer(&btn);
    QuickTileWidgets { btn, badge }
}

/// Update a tile's active accent + status badge atomically.
///
/// When `raw` is `true`, untrusted display text is sanitized for both the badge label and tooltip
/// (falling back to `"—"` without `.nd-user-content` if nothing printable remains).
pub(super) fn set_tile_state(
    tile: &QuickTileWidgets,
    active: bool,
    kind: BadgeKind,
    text: &str,
    raw: bool,
) {
    if active {
        tile.btn.add_css_class("active");
    } else {
        tile.btn.remove_css_class("active");
    }
    if raw {
        let safe_label = sanitize_tile_display_text(text, TILE_LABEL_MAX_CHARS);
        if safe_label.is_empty() {
            set_badge_state(&tile.badge, kind, EMPTY_RAW_FALLBACK);
            tile.badge.remove_css_class("nd-user-content");
            tile.badge.set_tooltip_text(None);
        } else {
            let safe_tip = sanitize_tile_display_text(text, TILE_TOOLTIP_MAX_CHARS);
            set_badge_state(&tile.badge, kind, &safe_label);
            tile.badge.add_css_class("nd-user-content");
            tile.badge.set_tooltip_text(Some(&safe_tip));
        }
    } else {
        set_badge_state(&tile.badge, kind, text);
        tile.badge.remove_css_class("nd-user-content");
        tile.badge.set_tooltip_text(None);
    }
}

pub(super) fn disable_tile_read_only(tile: &QuickTileWidgets, loc: UiLocale) {
    tile.btn.set_sensitive(false);
    tile.btn
        .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
}

#[derive(Clone)]
pub(super) struct CockpitTileWidgets {
    pub btn: gtk4::Button,
    pub badge: gtk4::Label,
    pub detail: gtk4::Label,
}

pub(super) fn build_cockpit_tile(signal: CockpitSignal, loc: UiLocale) -> CockpitTileWidgets {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let (icon_pref, icon_fb) = signal.icon_name();
    let icon = safe_icon(Some(icon_pref), icon_fb);
    icon.set_pixel_size(16);
    icon.add_css_class("nd-quick-tile-icon");
    icon.set_valign(gtk4::Align::Center);

    let title = gtk4::Label::new(Some(signal.title(loc)));
    title.add_css_class("nd-row-title");
    title.set_halign(gtk4::Align::Fill);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_single_line_mode(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_width_chars(1);

    let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
    arrow.set_pixel_size(12);
    arrow.add_css_class("nd-quick-tile-arrow");
    arrow.set_valign(gtk4::Align::Center);

    top.append(&icon);
    top.append(&title);
    top.append(&arrow);

    let bottom = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let badge = gtk4::Label::new(None);
    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "检测中", "Probing"));
    badge.add_css_class("nd-tabular");
    badge.set_valign(gtk4::Align::Center);

    let detail = gtk4::Label::new(Some(tr(loc, "正在读取状态…", "Reading state...")));
    detail.add_css_class("nd-caption");
    detail.set_halign(gtk4::Align::Fill);
    detail.set_xalign(0.0);
    detail.set_hexpand(true);
    detail.set_single_line_mode(true);
    detail.set_ellipsize(pango::EllipsizeMode::End);
    detail.set_width_chars(1);

    bottom.append(&badge);
    bottom.append(&detail);

    col.append(&top);
    col.append(&bottom);

    let btn = gtk4::Button::builder().child(&col).build();
    btn.add_css_class("nd-tile");
    btn.set_hexpand(true);
    btn.set_tooltip_text(Some(signal.hint(loc)));
    btn.update_property(&[gtk4::accessible::Property::Label(signal.title(loc))]);
    set_pointer(&btn);

    CockpitTileWidgets { btn, badge, detail }
}

pub(super) fn apply_cockpit_tile_view(tile: &CockpitTileWidgets, view: &CockpitSignalView) {
    if view.detail_is_raw {
        let safe_badge = sanitize_tile_display_text(&view.badge_text, TILE_LABEL_MAX_CHARS);
        let badge_out = if safe_badge.is_empty() { EMPTY_RAW_FALLBACK } else { &safe_badge };
        set_badge_state(&tile.badge, view.badge_kind, badge_out);

        let safe_detail = sanitize_tile_display_text(&view.detail_text, TILE_LABEL_MAX_CHARS);
        if safe_detail.is_empty() {
            tile.detail.set_text(EMPTY_RAW_FALLBACK);
            tile.detail.remove_css_class("nd-user-content");
            tile.detail.set_tooltip_text(None);
        } else {
            let safe_tip = sanitize_tile_display_text(&view.detail_text, TILE_TOOLTIP_MAX_CHARS);
            tile.detail.set_text(&safe_detail);
            tile.detail.add_css_class("nd-user-content");
            tile.detail.set_tooltip_text(Some(&safe_tip));
        }
    } else {
        set_badge_state(&tile.badge, view.badge_kind, &view.badge_text);
        tile.detail.set_text(&view.detail_text);
        tile.detail.remove_css_class("nd-user-content");
        tile.detail.set_tooltip_text(None);
    }
}

/// Pure single-language tooltip for `QuickTile::HealthBackup` showing its live smart target.
pub(in crate::domains::home_dashboard) fn format_health_tile_tooltip(
    target: (StudioTab, &str),
    loc: UiLocale,
) -> String {
    let dest = deep_link_destination_label(target.0, target.1, loc);
    match loc {
        UiLocale::ZhCn => format!("{}（{}）", QuickTile::HealthBackup.hint(loc), dest),
        UiLocale::EnUs => format!("{} ({})", QuickTile::HealthBackup.hint(loc), dest),
    }
}

/// Build Card 3 (`"home-launchpad"`): 2×2 Plain-Language Launchpad.
pub(in crate::domains::home_dashboard) fn build_launchpad_card(
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (lp_card, _lp_actions, lp_body) = build_section_card(
        tr(loc, "快速直达工作台", "Launchpad"),
        Some(tr(
            loc,
            "不知道设置藏在哪？从这里按用途直接进入对应的工作台。",
            "Not sure where a setting lives? Jump straight in by what you want to do.",
        )),
    );
    let lp_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    for (idx, spec) in LAUNCHPAD.iter().enumerate() {
        let (title, desc) = match loc {
            UiLocale::ZhCn => (spec.title_zh, spec.desc_zh),
            UiLocale::EnUs => (spec.title_en, spec.desc_en),
        };
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
        let icon = safe_icon(Some(spec.icon_name), "applications-system-symbolic");
        icon.set_pixel_size(28);
        icon.add_css_class("nd-launch-icon");
        icon.set_valign(gtk4::Align::Center);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        col.set_hexpand(true);
        let t = gtk4::Label::new(Some(title));
        t.add_css_class("nd-section-title");
        t.set_halign(gtk4::Align::Start);
        configure_ellipsize(&t, 24);
        let d = gtk4::Label::new(Some(desc));
        d.add_css_class("nd-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_xalign(0.0);
        d.set_wrap(true);
        col.append(&t);
        col.append(&d);
        let arrow = safe_icon(Some("go-next-symbolic"), "pan-end-symbolic");
        arrow.set_pixel_size(16);
        arrow.set_valign(gtk4::Align::Center);
        row.append(&icon);
        row.append(&col);
        row.append(&arrow);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("nd-launch-card");
        btn.set_hexpand(true);
        btn.set_tooltip_text(Some(desc));
        btn.update_property(&[gtk4::accessible::Property::Label(title)]);
        set_pointer(&btn);
        let coord_c = coord.clone();
        let (tab, card_id) = (spec.tab, spec.card_id);
        btn.connect_clicked(move |_| coord_c.navigate_to(tab, card_id));
        lp_grid.attach(&btn, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
    lp_body.append(&lp_grid);
    lp_card
}

#[cfg(test)]
mod tests {
    use niridesk_design::validate_single_language_copy;
    use niridesk_ipc::{StudioTab, UiLocale};

    use super::{
        TILE_LABEL_MAX_CHARS, TILE_TOOLTIP_MAX_CHARS, format_health_tile_tooltip,
        is_bidi_format_char, sanitize_tile_display_text,
    };

    #[test]
    fn sanitize_strips_bidi_overrides_isolates_zero_width_marks_and_bom() {
        let hostile = concat!(
            "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
            "gpj\u{200B}.\u{200C}e\u{200D}v\u{2060}il",
            "\u{2066}\u{2067}\u{2068}\u{2069}",
            "\u{200E}\u{200F}\u{061C}\u{FEFF}",
        );
        let clean = sanitize_tile_display_text(hostile, TILE_LABEL_MAX_CHARS);
        assert_eq!(clean, "gpj.evil");
        assert!(clean.chars().all(|c| !is_bidi_format_char(c)));
        for ch in [
            '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
            '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}', '\u{FEFF}',
        ] {
            assert!(is_bidi_format_char(ch));
        }
    }

    #[test]
    fn sanitize_excludes_invisible_chars_from_cap_and_truncation() {
        assert_eq!(
            sanitize_tile_display_text("\u{FEFF}ab\u{200B}cd\u{200C}ef\u{200D}\u{2060}", 6),
            "abcdef"
        );
        assert_eq!(
            sanitize_tile_display_text("abcd\u{200B} ef\u{FEFF}gh", 6),
            "abcd…"
        );
    }

    #[test]
    fn sanitize_collapses_whitespace_before_stripping_controls_and_nul() {
        let raw = "  \tHome\r\n\0\x07\u{0085}\u{00A0}\u{3000}WiFi\x1b[31m\x7f\u{009B}\n\tLab  ";
        assert_eq!(sanitize_tile_display_text(raw, TILE_TOOLTIP_MAX_CHARS), "Home WiFi[31m Lab");
        assert_eq!(sanitize_tile_display_text("foo\n\0bar", 32), "foo bar");
        assert_eq!(sanitize_tile_display_text("wg0\0down", 32), "wg0down");
    }

    #[test]
    fn sanitize_returns_empty_when_only_controls_bidi_or_zero_cap() {
        let blank = concat!(
            " \r\n\t\u{0085}\u{00A0}",
            "\u{FEFF}\u{200B}\u{200C}\u{200D}\u{2060}",
            "\u{202E}\u{2066}\u{2069}\u{200E}\u{200F}\u{061C}",
            "\0\x07\x7f ",
        );
        assert_eq!(sanitize_tile_display_text("", 32), "");
        assert_eq!(sanitize_tile_display_text(blank, 32), "");
        assert_eq!(sanitize_tile_display_text("visible", 0), "");
        assert_eq!(sanitize_tile_display_text("\u{202E}\0 ", 1), "");
        assert_eq!(sanitize_tile_display_text("visible", 1), "…");
    }

    #[test]
    fn sanitize_truncates_cjk_utf8_safely_by_scalar_count() {
        assert_eq!(sanitize_tile_display_text("你好世界", 4), "你好世界");
        let cut = sanitize_tile_display_text("你好世界测试", 4);
        assert_eq!(cut, "你好世…");
        assert_eq!(cut.chars().count(), 4);
        assert_eq!(sanitize_tile_display_text("你好 世界", 4), "你好…");
    }

    #[test]
    fn sanitize_trims_trailing_space_and_respects_label_cap() {
        assert_eq!(sanitize_tile_display_text("alpha   \r\n\t  ", 5), "alpha");
        assert_eq!(sanitize_tile_display_text("alpha beta", 6), "alpha…");
        assert_eq!(sanitize_tile_display_text("alpha beta", 7), "alpha…");
        let long_id = "w".repeat(TILE_LABEL_MAX_CHARS + 10);
        let bounded = sanitize_tile_display_text(&long_id, TILE_LABEL_MAX_CHARS);
        assert_eq!(bounded.chars().count(), TILE_LABEL_MAX_CHARS);
        assert!(bounded.ends_with('…'));
    }

    #[test]
    fn health_tile_tooltip_is_strict_single_language() {
        let targets = [
            (StudioTab::ConfigsAudit, "system-audit"),
            (StudioTab::ConfigsAudit, "pacnew-resolver"),
            (StudioTab::ConfigsAudit, "kernel-tunables"),
            (StudioTab::StorageServices, "storage-zram-maint"),
            (StudioTab::PackagesSecurity, "pkg-security"),
        ];
        for loc in UiLocale::ALL {
            for target in targets {
                let tip = format_health_tile_tooltip(target, loc);
                assert!(!tip.is_empty());
                assert_eq!(validate_single_language_copy(loc, &tip), Ok(()));
            }
        }
    }
}
