//! Typography `.nd-list` group construction (`UI` and `Monospace` fonts) for Card
//! `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: Widget assembly for the UI interface font row, monospace terminal
//!   font row, font-size spinbuttons (`6..=48 pt`), Pango specimen preview labels, and read-only
//!   tooltips on apply buttons.
//! - **Explicitly does NOT own**: Async probe execution (`snapshot.rs`), signal wiring
//!   (`fonts_actions.rs`), or icon/cursor theme rows (`assets_group.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{build_group_label, build_list, set_pointer};

use super::super::helpers::make_searchable_dropdown;
use super::sanitize::{FONT_SIZE_MAX_PT, FONT_SIZE_MIN_PT};

/// GTK widgets built for the Typography group of Card `"appearance-fonts-themes"`.
pub(super) struct TypographyWidgets {
    pub(super) ui_dd: gtk4::DropDown,
    pub(super) ui_size_spin: gtk4::SpinButton,
    pub(super) ui_specimen: gtk4::Label,
    pub(super) ui_active_badge: gtk4::Label,
    pub(super) apply_ui_btn: gtk4::Button,
    pub(super) mono_dd: gtk4::DropDown,
    pub(super) mono_size_spin: gtk4::SpinButton,
    pub(super) mono_specimen: gtk4::Label,
    pub(super) mono_active_badge: gtk4::Label,
    pub(super) apply_mono_btn: gtk4::Button,
}

/// Build and append the Typography (UI + Monospace font) `.nd-list` group to `body`.
pub(super) fn build_typography_group(
    body: &gtk4::Box,
    loc: UiLocale,
    read_only_mode: bool,
    ro_tip: &str,
) -> TypographyWidgets {
    body.append(&build_group_label(tr(loc, "字体排版", "Typography")));
    let fonts_list = build_list();

    let (ui_row_box, ui_dd, ui_size_spin, ui_specimen, ui_active_badge, apply_ui_btn) =
        build_font_row(
            tr(loc, "桌面界面字体", "Desktop Font"),
            10.0,
            tr(
                loc,
                "预览并保存应用字号偏好。桌面文字大小由主题缩放控制。",
                "Preview and save the app font size. Theme scaling controls desktop text size.",
            ),
            tr(loc, "预览字体", "Review font"),
            "nd-action-primary",
            tr(
                loc,
                "天地玄黄 · 桌面界面字体示例 · 0123456789",
                "The quick brown fox jumps over the lazy dog · 0123456789",
            ),
            "nd-caption",
            true,
            read_only_mode,
            ro_tip,
        );
    fonts_list.append(&ui_row_box);

    let (mono_row_box, mono_dd, mono_size_spin, mono_specimen, mono_active_badge, apply_mono_btn) =
        build_font_row(
            tr(loc, "等宽字体", "Monospace Font"),
            12.0,
            tr(
                loc,
                "设置桌面等宽字体字号 (6–48pt)",
                "Set system monospace font size (6–48 pt)",
            ),
            tr(loc, "预览字体", "Review font"),
            "nd-pill-btn",
            "0123456789 · -> != >= <= { } [ ]",
            "nd-metric-sm",
            false,
            read_only_mode,
            ro_tip,
        );
    fonts_list.append(&mono_row_box);

    body.append(&fonts_list);

    TypographyWidgets {
        ui_dd,
        ui_size_spin,
        ui_specimen,
        ui_active_badge,
        apply_ui_btn,
        mono_dd,
        mono_size_spin,
        mono_specimen,
        mono_active_badge,
        apply_mono_btn,
    }
}

// Two local call sites (UI + monospace rows); passes 10 label/style/read-only parameters to build one font row.
#[allow(clippy::too_many_arguments)]
fn build_font_row(
    title: &str,
    default_size_pt: f64,
    spin_tooltip: &str,
    apply_label: &str,
    apply_css_class: &str,
    specimen_text: &str,
    specimen_css_class: &str,
    wrap_specimen: bool,
    read_only_mode: bool,
    ro_tip: &str,
) -> (
    gtk4::Box,
    gtk4::DropDown,
    gtk4::SpinButton,
    gtk4::Label,
    gtk4::Label,
    gtk4::Button,
) {
    let row_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    row_box.add_css_class("nd-row");

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title_lbl = gtk4::Label::new(Some(title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let active_badge = gtk4::Label::new(Some("…"));
    active_badge.add_css_class("nd-badge");
    active_badge.add_css_class("nd-user-content");
    crate::domains::configure_ellipsize(&active_badge, 22);
    hdr.append(&title_lbl);
    hdr.append(&active_badge);
    row_box.append(&hdr);

    let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    controls.set_hexpand(true);
    let dd = make_searchable_dropdown();
    let size_adj = gtk4::Adjustment::new(
        default_size_pt,
        f64::from(FONT_SIZE_MIN_PT),
        f64::from(FONT_SIZE_MAX_PT),
        1.0,
        2.0,
        0.0,
    );
    let size_spin = gtk4::SpinButton::new(Some(&size_adj), 1.0, 0);
    size_spin.set_width_chars(3);
    size_spin.set_tooltip_text(Some(spin_tooltip));
    set_pointer(&size_spin);

    let apply_btn = gtk4::Button::with_label(apply_label);
    apply_btn.add_css_class(apply_css_class);
    apply_btn.set_sensitive(false);
    set_pointer(&apply_btn);
    if read_only_mode {
        apply_btn.set_tooltip_text(Some(ro_tip));
    }

    controls.append(&dd);
    controls.append(&size_spin);
    controls.append(&apply_btn);
    row_box.append(&controls);

    let specimen = gtk4::Label::new(Some(specimen_text));
    specimen.add_css_class(specimen_css_class);
    specimen.set_halign(gtk4::Align::Start);
    if wrap_specimen {
        specimen.set_xalign(0.0);
        specimen.set_wrap(true);
        specimen.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    } else {
        crate::domains::configure_ellipsize(&specimen, 40);
    }
    row_box.append(&specimen);

    (row_box, dd, size_spin, specimen, active_badge, apply_btn)
}
