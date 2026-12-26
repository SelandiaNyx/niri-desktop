//! Shared helpers, preview CSS formatter, and live miniature terminal preview frame for
//! `"appearance-terminal"`.
//!
//! - **What this file owns**: `FEATURED_TERMINALS`, `ProbedTerminalBundle`, `RefreshHook`,
//!   `format_terminal_preview_css`, `apply_terminal_font_attrs`, `cursor_glyph`,
//!   `make_searchable_mono_dropdown`, `format_opacity_badge`, `format_preview_meta_badge`,
//!   `read_seg_idx`, `TerminalPreviewWidgets`, and `build_terminal_preview`.
//! - **Does NOT own**: Control grid rows (`controls_grid.rs`), switcher tiles
//!   (`snapshot_and_tiles.rs`), or Apply/Reset orchestration (`card.rs`).
//! - **Safety boundaries**: Registers a display-scoped `gtk4::CssProvider` cleaned up cleanly
//!   inside `preview_frame.connect_destroy`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FontCatalogSnapshot, TerminalCursorShape, TerminalKind, TerminalStudioPrefs,
    TerminalStudioState,
};

use crate::domains::{configure_ellipsize, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) const FEATURED_TERMINALS: [TerminalKind; 5] = [
    TerminalKind::Alacritty,
    TerminalKind::Foot,
    TerminalKind::Kitty,
    TerminalKind::Ghostty,
    TerminalKind::WezTerm,
];

#[derive(Debug, Clone)]
pub(super) struct ProbedTerminalBundle {
    pub(super) state: TerminalStudioState,
    pub(super) fonts: FontCatalogSnapshot,
}

pub(super) type RefreshHook = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) struct TerminalPreviewWidgets {
    pub(super) frame: gtk4::Box,
    pub(super) title_lbl: gtk4::Label,
    pub(super) deco_badge: gtk4::Label,
    pub(super) meta_badge: gtk4::Label,
    pub(super) pad_box: gtk4::Box,
    pub(super) lines: Vec<gtk4::Label>,
    pub(super) css: gtk4::CssProvider,
}

pub(super) fn finite_clamp_f32(val: f32, min: f32, max: f32, fallback: f32) -> f32 {
    let (lo, hi) = match (min.is_finite(), max.is_finite()) {
        (true, true) if min <= max => (min, max),
        (true, true) => (max, min),
        (true, false) => (min, min),
        (false, true) => (max, max),
        (false, false) => {
            return if fallback.is_finite() {
                fallback
            } else if val.is_finite() {
                val
            } else {
                0.0
            };
        }
    };
    if val.is_finite() {
        val.clamp(lo, hi)
    } else if fallback.is_finite() {
        fallback.clamp(lo, hi)
    } else {
        lo
    }
}

pub(super) fn format_terminal_preview_css(
    theme: &ResolvedTheme,
    opacity: f32,
    show_bar: bool,
) -> String {
    let r = &theme.roles;
    let g = &theme.geometry;
    let bg = r.surface_sunken;
    let alpha = finite_clamp_f32(opacity, 0.40, 1.00, 0.94);
    let bar_bg = r.surface_card;
    let border = r.hairline_strong;
    let ink = r.ink;
    let muted = r.ink_muted;
    let rad = g.control_radius_px;
    let bar_border = if show_bar {
        format!("border-bottom: 1px solid {border};")
    } else {
        "border-bottom: 1px dashed transparent;".to_string()
    };

    format!(
        r#"
.nd-terminal-preview {{
  background-color: {bar_bg};
  border: 1px solid {border};
  border-radius: {rad}px;
  padding: 0;
}}

.nd-terminal-preview-bar {{
  background-color: {bar_bg};
  color: {muted};
  {bar_border}
  border-top-left-radius: {rad}px;
  border-top-right-radius: {rad}px;
  padding: 5px 10px;
}}

.nd-terminal-preview-body {{
  background-color: rgba({bg_r}, {bg_g}, {bg_b}, {alpha:.2});
  color: {ink};
  border-bottom-left-radius: {rad}px;
  border-bottom-right-radius: {rad}px;
}}
"#,
        bg_r = bg.r,
        bg_g = bg.g,
        bg_b = bg.b,
    )
}

pub(super) fn apply_terminal_font_attrs(label: &gtk4::Label, family: &str, size_pt: f32) {
    let fam = if family.trim().is_empty() {
        "monospace"
    } else {
        family.trim()
    };
    let mut desc = pango::FontDescription::new();
    desc.set_family(fam);
    let safe_pt = finite_clamp_f32(size_pt, 8.0, 28.0, 11.5);
    let scaled = ((safe_pt * pango::SCALE as f32).round() as i32).max(1);
    desc.set_size(scaled);
    let attrs = pango::AttrList::new();
    attrs.insert(pango::AttrFontDesc::new(&desc));
    label.set_attributes(Some(&attrs));
}

pub(super) fn cursor_glyph(shape: TerminalCursorShape) -> &'static str {
    match shape {
        TerminalCursorShape::Block => "█",
        TerminalCursorShape::Beam => "▏",
        TerminalCursorShape::Underline => "_",
    }
}

pub(super) fn make_searchable_mono_dropdown() -> gtk4::DropDown {
    let expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let dd = gtk4::DropDown::new(Option::<gtk4::StringList>::None, Some(expr));
    dd.add_css_class("nd-user-content");
    dd.set_enable_search(true);
    dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    dd.set_hexpand(true);
    dd.set_sensitive(false);
    set_pointer(&dd);
    dd
}

pub(super) fn format_opacity_badge(opacity: f32) -> String {
    let pct = (finite_clamp_f32(opacity, 0.40, 1.00, 0.94) * 100.0).round() as u32;
    format!("{pct}%")
}

/// Initial placeholder badge label for preview decoration mode (aligned with `card::preview_sync`).
pub(super) fn initial_preview_deco_label(loc: UiLocale) -> &'static str {
    tr(loc, "无边框", "Borderless")
}

pub(super) fn format_preview_meta_badge(prefs: &TerminalStudioPrefs) -> String {
    let pct = (finite_clamp_f32(prefs.opacity, 0.40, 1.00, 0.94) * 100.0).round() as u32;
    let pt = format!("{:.1}", finite_clamp_f32(prefs.font_size_pt, 8.0, 28.0, 11.5));
    let pt_clean = pt.trim_end_matches('0').trim_end_matches('.');
    format!("{pct}% · {pt_clean}pt")
}

pub(super) fn read_seg_idx(container: &gtk4::Box) -> usize {
    let mut idx = 0_usize;
    let mut child = container.first_child();
    while let Some(w) = child {
        if let Some(tb) = w.downcast_ref::<gtk4::ToggleButton>()
            && tb.is_active()
        {
            return idx;
        }
        idx += 1;
        child = w.next_sibling();
    }
    0
}

pub(super) fn build_terminal_preview(
    runtime: &StudioRuntime,
    loc: UiLocale,
) -> TerminalPreviewWidgets {
    let preview_frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_frame.add_css_class("nd-inset");
    preview_frame.add_css_class("nd-terminal-preview");
    preview_frame.set_hexpand(true);

    let preview_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    preview_bar.add_css_class("nd-terminal-preview-bar");
    preview_bar.set_valign(gtk4::Align::Center);

    let dots_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    dots_box.set_valign(gtk4::Align::Center);
    for cls in ["err", "warn", "ok"] {
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("nd-status-dot");
        dot.add_css_class(cls);
        dots_box.append(&dot);
    }

    let preview_title_lbl = gtk4::Label::new(Some("user@archlinux — zsh"));
    preview_title_lbl.add_css_class("nd-caption");
    preview_title_lbl.add_css_class("nd-user-content");
    preview_title_lbl.set_hexpand(true);
    preview_title_lbl.set_halign(gtk4::Align::Center);
    configure_ellipsize(&preview_title_lbl, 36);

    let preview_deco_badge = gtk4::Label::new(Some(initial_preview_deco_label(loc)));
    preview_deco_badge.add_css_class("nd-badge");

    let preview_meta_badge = gtk4::Label::new(Some("94% · 11.5pt"));
    preview_meta_badge.add_css_class("nd-badge");
    preview_meta_badge.add_css_class("nd-tabular");
    preview_meta_badge.add_css_class("nd-user-content");

    preview_bar.append(&dots_box);
    preview_bar.append(&preview_title_lbl);
    preview_bar.append(&preview_deco_badge);
    preview_bar.append(&preview_meta_badge);

    let preview_body = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    preview_body.add_css_class("nd-terminal-preview-body");
    preview_body.set_hexpand(true);

    let preview_pad_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    preview_pad_box.set_margin_start(12);
    preview_pad_box.set_margin_end(12);
    preview_pad_box.set_margin_top(8);
    preview_pad_box.set_margin_bottom(8);

    let line1 = gtk4::Label::new(Some("~/niridesk main *"));
    let line2 = gtk4::Label::new(Some("$ ls -la --color"));
    let line3 = gtk4::Label::new(Some("drwxr-xr-x  src/  Cargo.toml  README.md"));
    let line4 = gtk4::Label::new(Some("$ cargo check -p niridesk-studio"));
    let line5 = gtk4::Label::new(Some("Finished dev [unoptimized] · 0 warnings  ▏"));

    let preview_lines = vec![line1, line2, line3, line4, line5];
    for lbl in &preview_lines {
        lbl.add_css_class("nd-user-content");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        preview_pad_box.append(lbl);
    }

    preview_body.append(&preview_pad_box);
    preview_frame.append(&preview_bar);
    preview_frame.append(&preview_body);

    // Install widget-scoped CssProvider for `.nd-terminal-preview*` (cleaned up on destroy)
    let preview_css = gtk4::CssProvider::new();
    if let Some(display) = gdk4::Display::default() {
        let init_theme = runtime.theme_state.borrow().resolved.clone();
        preview_css.load_from_string(&format_terminal_preview_css(&init_theme, 0.94, false));
        gtk4::style_context_add_provider_for_display(
            &display,
            &preview_css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 20,
        );
        let prov_cleanup = preview_css.clone();
        preview_frame.connect_destroy(move |_| {
            if let Some(d) = gdk4::Display::default() {
                gtk4::style_context_remove_provider_for_display(&d, &prov_cleanup);
            }
        });
    }

    TerminalPreviewWidgets {
        frame: preview_frame,
        title_lbl: preview_title_lbl,
        deco_badge: preview_deco_badge,
        meta_badge: preview_meta_badge,
        pad_box: preview_pad_box,
        lines: preview_lines,
        css: preview_css,
    }
}
