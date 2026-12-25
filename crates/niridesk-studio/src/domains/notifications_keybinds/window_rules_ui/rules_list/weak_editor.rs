//! Weak GTK editor handle bundle, Bidi-safe display text sanitizer, and finite ratio clamp
//! for `window_rules_ui::rules_list`.

use gtk4::prelude::*;

use crate::domains::notifications_keybinds::window_rules_ui::composer_ui::RulesComposerUi;

#[derive(Clone)]
pub(super) struct WeakRuleEditorHandles {
    pub list_weak: glib::WeakRef<gtk4::Box>,
    pub badge_weak: glib::WeakRef<gtk4::Label>,
    pub builder_disc: glib::WeakRef<gtk4::Box>,
    pub name_entry: glib::WeakRef<gtk4::Entry>,
    pub app_id_entry: glib::WeakRef<gtk4::Entry>,
    pub title_entry: glib::WeakRef<gtk4::Entry>,
    pub workspace_entry: glib::WeakRef<gtk4::Entry>,
    pub floating_sw: glib::WeakRef<gtk4::Switch>,
    pub maximized_sw: glib::WeakRef<gtk4::Switch>,
    pub fullscreen_sw: glib::WeakRef<gtk4::Switch>,
    pub privacy_sw: glib::WeakRef<gtk4::Switch>,
    pub opacity_sw: glib::WeakRef<gtk4::Switch>,
    pub opacity_scale: glib::WeakRef<gtk4::Scale>,
    pub opacity_ro: glib::WeakRef<gtk4::Label>,
    pub width_sw: glib::WeakRef<gtk4::Switch>,
    pub width_scale: glib::WeakRef<gtk4::Scale>,
    pub width_ro: glib::WeakRef<gtk4::Label>,
    pub status_lbl: glib::WeakRef<gtk4::Label>,
    pub btn_save_rule: glib::WeakRef<gtk4::Button>,
    pub btn_cancel_edit: glib::WeakRef<gtk4::Button>,
}

impl WeakRuleEditorHandles {
    pub(super) fn from_composer_ui(ui: &RulesComposerUi) -> Self {
        Self {
            list_weak: ui.rules_list_box.downgrade(),
            badge_weak: ui.count_badge.downgrade(),
            builder_disc: ui.builder_disc.downgrade(),
            name_entry: ui.name_entry.downgrade(),
            app_id_entry: ui.app_id_entry.downgrade(),
            title_entry: ui.title_entry.downgrade(),
            workspace_entry: ui.workspace_entry.downgrade(),
            floating_sw: ui.floating_sw.downgrade(),
            maximized_sw: ui.maximized_sw.downgrade(),
            fullscreen_sw: ui.fullscreen_sw.downgrade(),
            privacy_sw: ui.privacy_sw.downgrade(),
            opacity_sw: ui.opacity_sw.downgrade(),
            opacity_scale: ui.opacity_scale.downgrade(),
            opacity_ro: ui.opacity_ro.downgrade(),
            width_sw: ui.width_sw.downgrade(),
            width_scale: ui.width_scale.downgrade(),
            width_ro: ui.width_ro.downgrade(),
            status_lbl: ui.status_lbl.downgrade(),
            btn_save_rule: ui.btn_save_rule.downgrade(),
            btn_cancel_edit: ui.btn_cancel_edit.downgrade(),
        }
    }
}

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Strip control and Unicode Bidi formatting chars, collapse whitespace runs, trim, and cap length
/// for safe UI display without mutating raw regexes loaded back into the Edit form.
pub(super) fn sanitize_rule_display_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        // Collapse whitespace (`\r`, `\n`, `\t`, `\x0B`, `\x0C`, `\u{0085}`, Unicode spaces)
        // BEFORE filtering `is_control()` so line breaks/tabs separate tokens instead of gluing.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Guard non-finite ratios (`NaN`/`±Inf` -> `min`) and clamp to `min..=max` before updating sliders.
pub(super) fn clamp_rule_ratio(val: f32, min: f32, max: f32) -> f64 {
    let safe_min = if min.is_finite() { min } else { 0.1 };
    let safe_max = if max.is_finite() && max >= safe_min {
        max
    } else {
        1.0
    };
    let v = if val.is_finite() {
        val.clamp(safe_min, safe_max)
    } else {
        safe_min
    };
    f64::from(v)
}
