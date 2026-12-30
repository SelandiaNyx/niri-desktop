//! Shared widget helpers and state handles for Card `"appearance-fonts-themes"`.
//!
//! - **What this file owns**: `CURSOR_SIZE_PRESETS`, `apply_pango_font_preview`,
//!   `populate_dropdown_with_selection`, `make_searchable_dropdown`, and [`FontsCardRefs`].
//! - **Explicitly does NOT own**: Card layout (`fonts_card.rs`), signal wiring (`fonts_actions.rs`),
//!   or ecosystem sync (`ecosystem_card.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;

use crate::domains::widgets_kit::build_compact_dropdown;

pub(super) const CURSOR_SIZE_PRESETS: [u32; 4] = [20, 24, 32, 48];

pub(super) fn apply_pango_font_preview(label: &gtk4::Label, family: &str, size_pt: u32) {
    if family.trim().is_empty() {
        label.set_attributes(None);
        return;
    }
    let attrs = gtk4::pango::AttrList::new();
    let mut desc = gtk4::pango::FontDescription::new();
    desc.set_family(family);
    desc.set_size((size_pt.clamp(6, 48) as i32) * gtk4::pango::SCALE);
    attrs.insert(gtk4::pango::AttrFontDesc::new(&desc));
    label.set_attributes(Some(&attrs));
}

pub(super) fn populate_dropdown_with_selection(
    dd: &gtk4::DropDown,
    items: &[String],
    active: &str,
    empty_label: &str,
) -> Vec<String> {
    if items.is_empty() {
        let model = gtk4::StringList::new(&[empty_label]);
        dd.set_model(Some(&model));
        dd.set_selected(0);
        dd.set_sensitive(false);
        return Vec::new();
    }
    // An unresolved manual preference belongs in the badge, never in
    // the set of choices that the catalog claims to have found.
    let list = items.to_vec();
    let refs: Vec<&str> = list.iter().map(String::as_str).collect();
    let model = gtk4::StringList::new(&refs);
    dd.set_model(Some(&model));
    if let Some(pos) = list.iter().position(|x| x == active) {
        dd.set_selected(pos as u32);
    } else {
        dd.set_selected(0);
    }
    dd.set_sensitive(true);
    list
}

pub(super) fn make_searchable_dropdown() -> gtk4::DropDown {
    let expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let dd = build_compact_dropdown(&[], 22);
    dd.set_expression(Some(expr));
    dd.add_css_class("nd-user-content");
    dd.set_enable_search(true);
    dd.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    dd.set_hexpand(true);
    dd.set_sensitive(false);
    dd
}

/// Bundled GTK widget handles and state caches passed from `fonts_card` to `fonts_actions`.
pub(super) struct FontsCardRefs {
    pub(super) refresh_btn: gtk4::Button,
    pub(super) status_lbl: gtk4::Label,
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
    pub(super) icon_dd: gtk4::DropDown,
    pub(super) icon_meta_lbl: gtk4::Label,
    pub(super) icon_active_badge: gtk4::Label,
    pub(super) apply_icon_btn: gtk4::Button,
    pub(super) cursor_dd: gtk4::DropDown,
    pub(super) cursor_size_spin: gtk4::SpinButton,
    pub(super) cursor_active_badge: gtk4::Label,
    pub(super) apply_cursor_btn: gtk4::Button,
    pub(super) apply_size_btn: gtk4::Button,
    pub(super) size_pills: Rc<RefCell<Vec<(u32, gtk4::Button)>>>,
    pub(super) ui_font_list: Rc<RefCell<Vec<String>>>,
    pub(super) mono_font_list: Rc<RefCell<Vec<String>>>,
    pub(super) icon_id_list: Rc<RefCell<Vec<String>>>,
    pub(super) icon_meta_map: Rc<RefCell<Vec<(String, String)>>>,
    pub(super) cursor_id_list: Rc<RefCell<Vec<String>>>,
    pub(super) updating_ui: Rc<Cell<bool>>,
}
