//! Weak GTK handle bundle, non-finite ratio guard, and Bidi/control-safe display sanitizer
//! for `window_rules_ui::composer_ui`.
//!
//! - **Lifecycle invariant**: `WeakComposerWidgets` stores only `glib::WeakRef` handles so
//!   `reset_form_fn`, `btn_cancel_edit`, starter template buttons, and slider callbacks never
//!   form strong GTK reference cycles.
//! - **Safety boundary**: [`sanitize_composer_display_text`] is strictly for rendered status
//!   text; raw `app_id_regex` and `title_regex` values are never mutated so KDL rules stay exact.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY,
};

use super::super::templates_helpers::{WindowRuleTemplate, round_rule_ratio};

pub(super) const DEFAULT_OPACITY_RATIO: f64 = 0.90;
pub(super) const DEFAULT_WIDTH_RATIO: f64 = 0.50;
pub(super) const STATUS_DISPLAY_MAX_CHARS: usize = 256;

/// Bundle of weak GTK references to the composer form controls.
#[derive(Clone)]
pub(super) struct WeakComposerWidgets {
    pub(super) name_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) app_id_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) title_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) workspace_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) floating_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) maximized_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) fullscreen_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) privacy_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) opacity_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) opacity_scale: glib::WeakRef<gtk4::Scale>,
    pub(super) opacity_ro: glib::WeakRef<gtk4::Label>,
    pub(super) width_sw: glib::WeakRef<gtk4::Switch>,
    pub(super) width_scale: glib::WeakRef<gtk4::Scale>,
    pub(super) width_ro: glib::WeakRef<gtk4::Label>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) btn_save_rule: glib::WeakRef<gtk4::Button>,
    pub(super) btn_cancel_edit: glib::WeakRef<gtk4::Button>,
}

/// Reset every composer form field to its default new-rule state if widgets are still alive.
pub(super) fn reset_composer_widgets(weak: &WeakComposerWidgets, loc: UiLocale) {
    if let Some(ne) = weak.name_entry.upgrade() {
        ne.set_text("");
    }
    if let Some(ae) = weak.app_id_entry.upgrade() {
        ae.set_text("");
        ae.remove_css_class("error");
    }
    if let Some(te) = weak.title_entry.upgrade() {
        te.set_text("");
        te.remove_css_class("error");
    }
    if let Some(wse) = weak.workspace_entry.upgrade() {
        wse.set_text("");
    }
    if let Some(fl) = weak.floating_sw.upgrade() {
        fl.set_active(false);
    }
    if let Some(mx) = weak.maximized_sw.upgrade() {
        mx.set_active(false);
    }
    if let Some(fs) = weak.fullscreen_sw.upgrade() {
        fs.set_active(false);
    }
    if let Some(pr) = weak.privacy_sw.upgrade() {
        pr.set_active(false);
    }
    reset_ratio_controls(
        &weak.opacity_sw,
        &weak.opacity_scale,
        &weak.opacity_ro,
        DEFAULT_OPACITY_RATIO,
        "0.90",
    );
    reset_ratio_controls(
        &weak.width_sw,
        &weak.width_scale,
        &weak.width_ro,
        DEFAULT_WIDTH_RATIO,
        "0.50",
    );
    if let Some(b_save) = weak.btn_save_rule.upgrade() {
        b_save.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
    }
    if let Some(b_cancel) = weak.btn_cancel_edit.upgrade() {
        b_cancel.set_visible(false);
    }
}

/// Populate composer controls from a starter template without mutating raw regex patterns.
pub(super) fn apply_template_to_widgets(
    weak: &WeakComposerWidgets,
    tpl: WindowRuleTemplate,
    read_only: bool,
    loc: UiLocale,
) {
    if let Some(ne) = weak.name_entry.upgrade() {
        ne.set_text(tpl.label(loc));
    }
    if let Some(ae) = weak.app_id_entry.upgrade() {
        ae.set_text(tpl.app_id_regex);
    }
    if let Some(te) = weak.title_entry.upgrade() {
        te.set_text(tpl.title_regex.unwrap_or(""));
    }
    if let Some(wse) = weak.workspace_entry.upgrade() {
        wse.set_text(tpl.open_on_workspace.unwrap_or(""));
    }
    if let Some(fl) = weak.floating_sw.upgrade() {
        fl.set_active(tpl.open_floating);
    }
    if let Some(mx) = weak.maximized_sw.upgrade() {
        mx.set_active(tpl.open_maximized);
    }
    if let Some(fs) = weak.fullscreen_sw.upgrade() {
        fs.set_active(tpl.open_fullscreen);
    }
    if let Some(pr) = weak.privacy_sw.upgrade() {
        pr.set_active(tpl.block_out_from_screencast);
    }

    if let Some(op) = tpl.opacity {
        let clamped = sanitize_ratio_for_ui(
            f64::from(op),
            MIN_WINDOW_RULE_OPACITY,
            MAX_WINDOW_RULE_OPACITY,
        );
        enable_ratio_controls(
            &weak.opacity_sw,
            &weak.opacity_scale,
            &weak.opacity_ro,
            clamped,
            read_only,
        );
    } else {
        reset_ratio_controls(
            &weak.opacity_sw,
            &weak.opacity_scale,
            &weak.opacity_ro,
            DEFAULT_OPACITY_RATIO,
            "0.90",
        );
    }

    if let Some(wp) = tpl.default_column_width_proportion {
        let clamped = sanitize_ratio_for_ui(
            f64::from(wp),
            MIN_WINDOW_RULE_COLUMN_PROPORTION,
            MAX_WINDOW_RULE_COLUMN_PROPORTION,
        );
        enable_ratio_controls(
            &weak.width_sw,
            &weak.width_scale,
            &weak.width_ro,
            clamped,
            read_only,
        );
    } else {
        reset_ratio_controls(
            &weak.width_sw,
            &weak.width_scale,
            &weak.width_ro,
            DEFAULT_WIDTH_RATIO,
            "0.50",
        );
    }

    if let Some(b_save) = weak.btn_save_rule.upgrade() {
        b_save.set_label(tr(loc, "校验并添加规则", "Validate & Add Rule"));
    }
    if let Some(b_cancel) = weak.btn_cancel_edit.upgrade() {
        b_cancel.set_visible(false);
    }
}

fn enable_ratio_controls(
    sw_w: &glib::WeakRef<gtk4::Switch>,
    sc_w: &glib::WeakRef<gtk4::Scale>,
    ro_w: &glib::WeakRef<gtk4::Label>,
    val: f32,
    read_only: bool,
) {
    if let Some(sw) = sw_w.upgrade() {
        sw.set_active(true);
    }
    if let Some(sc) = sc_w.upgrade() {
        sc.set_sensitive(!read_only);
        sc.set_value(f64::from(val));
    }
    if let Some(ro_lbl) = ro_w.upgrade() {
        ro_lbl.set_text(&format!("{val:.2}"));
    }
}

fn reset_ratio_controls(
    sw_w: &glib::WeakRef<gtk4::Switch>,
    sc_w: &glib::WeakRef<gtk4::Scale>,
    ro_w: &glib::WeakRef<gtk4::Label>,
    default_val: f64,
    default_text: &str,
) {
    if let Some(sw) = sw_w.upgrade() {
        sw.set_active(false);
    }
    if let Some(sc) = sc_w.upgrade() {
        sc.set_value(default_val);
        sc.set_sensitive(false);
    }
    if let Some(ro_lbl) = ro_w.upgrade() {
        ro_lbl.set_text(default_text);
    }
}

/// Guard non-finite ratios (`NaN` / `±Inf`) and bounds before rounding to 0.01 precision for UI.
///
/// `f64::clamp` propagates `NaN`, so non-finite inputs fall back to `safe_min` before calling
/// [`round_rule_ratio`].
pub(super) fn sanitize_ratio_for_ui(raw: f64, min: f32, max: f32) -> f32 {
    let safe_min = if min.is_finite() { min } else { 0.0 };
    let safe_max = if max.is_finite() && max >= safe_min {
        max
    } else {
        safe_min.max(1.0)
    };
    if !raw.is_finite() {
        return safe_min;
    }
    round_rule_ratio(raw, safe_min, safe_max)
}

fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize status/display text by collapsing whitespace (including `\r`, `\n`, `\t`) BEFORE
/// filtering `is_control()` and Unicode Bidi format characters, and trimming any trailing space
/// immediately before `'…'` when truncated to `max_chars`.
pub(super) fn sanitize_composer_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse `\r`, `\n`, `\t`, and Unicode spaces before `is_control()` so line breaks
        // never fuse adjacent words together in single-line status copy.
        if ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if pending_space {
            if out_len + 1 >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        if out_len >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= max_chars {
            if out.pop().is_some() {
                out_len -= 1;
            } else {
                break;
            }
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}
