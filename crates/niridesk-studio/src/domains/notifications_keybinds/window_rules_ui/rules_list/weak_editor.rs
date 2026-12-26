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

/// Maximum displayed character count for backend error details shown in status labels and toasts.
pub(super) const MAX_RULE_ERROR_DISPLAY_CHARS: usize = 200;

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark and zero-width/BOM
/// format characters that can reorder or hide glyphs in GTK labels, a11y labels, or dialogs.
const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip control and canonical 17 Bidi/zero-width/BOM formatting chars, collapse whitespace runs,
/// trim, and cap length for safe UI display without mutating raw regexes loaded into the Edit form.
pub(super) fn sanitize_rule_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if is_bidi_or_invisible_format(ch) {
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

/// Sanitize a rule's display title, falling back to the sanitized `app_id_regex` when `name` is
/// empty or contains only whitespace, control, or invisible Bidi/zero-width/BOM characters.
pub(super) fn resolve_rule_display_title(
    name: &str,
    app_id_regex: &str,
    max_chars: usize,
) -> String {
    let clean_name = sanitize_rule_display_text(name, max_chars);
    if !clean_name.is_empty() {
        clean_name
    } else {
        sanitize_rule_display_text(app_id_regex, max_chars)
    }
}

/// Format a localized error prefix with sanitized backend error detail, omitting empty `()`.
pub(super) fn format_error_with_detail(base: &str, detail: &str) -> String {
    let clean = sanitize_rule_display_text(detail, MAX_RULE_ERROR_DISPLAY_CHARS);
    if clean.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({clean})")
    }
}

/// Guard non-finite `f32` ratios (`NaN`/`±Inf` -> `safe_min`) and clamp to `min..=max`.
pub(super) fn clamp_rule_ratio_f32(val: f32, min: f32, max: f32) -> f32 {
    let safe_min = if min.is_finite() { min } else { 0.2 };
    let safe_max = if max.is_finite() && max >= safe_min {
        max
    } else {
        1.0
    };
    if val.is_finite() {
        val.clamp(safe_min, safe_max)
    } else {
        safe_min
    }
}

/// Guard non-finite ratios (`NaN`/`±Inf` -> `min`) and clamp to `min..=max` before updating sliders.
pub(super) fn clamp_rule_ratio(val: f32, min: f32, max: f32) -> f64 {
    f64::from(clamp_rule_ratio_f32(val, min, max))
}
