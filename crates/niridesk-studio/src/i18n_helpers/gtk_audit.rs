//! GTK4 stock `gettext("gtk40")` chrome synchronization and recursive single-language widget
//! tree copy auditor used by `niridesk-studio --self-test`.

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::{CopyViolation, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

/// Synchronize GTK4's internal stock `gettext("gtk40")` child widgets (`GtkSearchEntry` clear
/// icon tooltip, `GtkDropDown` popover search placeholder & empty `(None)` label, `GtkWindowControls`
/// tooltips) with Studio's active `UiLocale` without calling thread-unsafe `setlocale`/`setenv`.
pub fn localize_gtk_stock_chrome(root: &gtk4::Widget, locale: UiLocale) {
    localize_gtk_stock_chrome_recursive(root, locale);
}

fn translate_gtk_stock_str(text: &str, locale: UiLocale) -> Option<&'static str> {
    match text.trim() {
        "Clear Entry" | "清除条目" => Some(tr(locale, "清除条目", "Clear Entry")),
        "(None)" | "（无）" => Some(tr(locale, "（无）", "(None)")),
        "Search…" | "Search..." | "搜索…" => Some(tr(locale, "搜索…", "Search…")),
        "Show Text" | "显示文本" => Some(tr(locale, "显示文本", "Show Text")),
        "Hide Text" | "隐藏文本" => Some(tr(locale, "隐藏文本", "Hide Text")),
        "Close" | "关闭" => Some(tr(locale, "关闭", "Close")),
        "Dismiss" | "拒绝" | "忽略" => Some(tr(locale, "忽略", "Dismiss")),
        "Minimize" | "最小化" => Some(tr(locale, "最小化", "Minimize")),
        "Maximize" | "最大化" => Some(tr(locale, "最大化", "Maximize")),
        "Restore" | "还原" => Some(tr(locale, "还原", "Restore")),
        "Caps Lock is on" | "大写锁定已开启" => {
            Some(tr(locale, "大写锁定已开启", "Caps Lock is on"))
        }
        _ => None,
    }
}

fn localize_gtk_stock_chrome_recursive(widget: &gtk4::Widget, locale: UiLocale) {
    if let Some(tip) = widget.tooltip_text()
        && let Some(mapped) = translate_gtk_stock_str(&tip, locale)
        && tip.as_str() != mapped
    {
        widget.set_tooltip_text(Some(mapped));
    }
    if let Some(search) = widget.downcast_ref::<gtk4::SearchEntry>()
        && let Some(ph) = search.placeholder_text()
        && let Some(mapped) = translate_gtk_stock_str(&ph, locale)
        && ph.as_str() != mapped
    {
        search.set_placeholder_text(Some(mapped));
    }
    if let Some(entry) = widget.downcast_ref::<gtk4::Entry>()
        && let Some(ph) = entry.placeholder_text()
        && let Some(mapped) = translate_gtk_stock_str(&ph, locale)
        && ph.as_str() != mapped
    {
        entry.set_placeholder_text(Some(mapped));
    }
    if let Some(lbl) = widget.downcast_ref::<gtk4::Label>() {
        let txt = lbl.text();
        if let Some(mapped) = translate_gtk_stock_str(&txt, locale)
            && txt.as_str() != mapped
        {
            lbl.set_text(mapped);
        }
    }

    let mut child_opt = widget.first_child();
    while let Some(child) = child_opt {
        localize_gtk_stock_chrome_recursive(&child, locale);
        child_opt = child.next_sibling();
    }
}

/// Violation record emitted by [`audit_widget_tree_single_language`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WidgetCopyViolation {
    pub widget_type: String,
    pub field: &'static str,
    pub text: String,
    pub violation: CopyViolation,
}

/// Recursively walk EVERY widget under `root` (`gtk4::Label`, `gtk4::Button`, `gtk4::ToggleButton`,
/// `gtk4::CheckButton`, `gtk4::Entry`, `gtk4::SearchEntry`, `gtk4::PasswordEntry`, `gtk4::DropDown`,
/// `libadwaita::PreferencesGroup`, `libadwaita::PreferencesRow`, `libadwaita::ActionRow`,
/// `libadwaita::ExpanderRow`, `gtk4::Window` title, and `tooltip_text`) and validate every
/// non-empty string against `niridesk_design::validate_single_language_copy(locale, text)`.
///
/// Returns `(checked_strings_count, violations)`.
pub fn audit_widget_tree_single_language(
    root: &gtk4::Widget,
    locale: UiLocale,
) -> (usize, Vec<WidgetCopyViolation>) {
    let mut checked = 0_usize;
    let mut violations = Vec::new();
    walk_widget_copy_recursive(root, locale, &mut checked, &mut violations);
    (checked, violations)
}

fn check_str_field(
    widget: &gtk4::Widget,
    locale: UiLocale,
    field: &'static str,
    opt_text: Option<glib::GString>,
    checked: &mut usize,
    violations: &mut Vec<WidgetCopyViolation>,
) {
    let Some(gstr) = opt_text else {
        return;
    };
    let text = gstr.trim();
    if text.is_empty() {
        return;
    }
    *checked += 1;
    if let Err(violation) = validate_single_language_copy(locale, text) {
        violations.push(WidgetCopyViolation {
            widget_type: widget.type_().name().to_string(),
            field,
            text: text.to_string(),
            violation,
        });
    }
}

fn walk_widget_copy_recursive(
    widget: &gtk4::Widget,
    locale: UiLocale,
    checked: &mut usize,
    violations: &mut Vec<WidgetCopyViolation>,
) {
    // Skip dynamic user-owned media filenames / Workshop titles / directory paths
    // so genuine user filenames display verbatim without being overwritten by generic placeholders.
    if widget.has_css_class("nd-user-content") {
        return;
    }

    check_str_field(
        widget,
        locale,
        "tooltip_text",
        widget.tooltip_text(),
        checked,
        violations,
    );

    if let Some(win) = widget.downcast_ref::<gtk4::Window>() {
        check_str_field(widget, locale, "window.title", win.title(), checked, violations);
    }
    if let Some(lbl) = widget.downcast_ref::<gtk4::Label>() {
        check_str_field(
            widget,
            locale,
            "label.text",
            Some(lbl.text()),
            checked,
            violations,
        );
    }
    if let Some(btn) = widget.downcast_ref::<gtk4::Button>() {
        check_str_field(widget, locale, "button.label", btn.label(), checked, violations);
    }
    if let Some(chk) = widget.downcast_ref::<gtk4::CheckButton>() {
        check_str_field(
            widget,
            locale,
            "check_button.label",
            chk.label(),
            checked,
            violations,
        );
    }
    if let Some(entry) = widget.downcast_ref::<gtk4::Entry>() {
        check_str_field(
            widget,
            locale,
            "entry.placeholder_text",
            entry.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(search) = widget.downcast_ref::<gtk4::SearchEntry>() {
        check_str_field(
            widget,
            locale,
            "search_entry.placeholder_text",
            search.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(pwd) = widget.downcast_ref::<gtk4::PasswordEntry>() {
        check_str_field(
            widget,
            locale,
            "password_entry.placeholder_text",
            pwd.placeholder_text(),
            checked,
            violations,
        );
    }
    if let Some(dd) = widget.downcast_ref::<gtk4::DropDown>()
        && let Some(model) = dd.model()
        && let Ok(str_list) = model.downcast::<gtk4::StringList>()
    {
        for i in 0..str_list.n_items() {
            check_str_field(
                widget,
                locale,
                "dropdown.item",
                str_list.string(i),
                checked,
                violations,
            );
        }
    }
    if let Some(group) = widget.downcast_ref::<libadwaita::PreferencesGroup>() {
        check_str_field(
            widget,
            locale,
            "preferences_group.title",
            Some(group.title()),
            checked,
            violations,
        );
        check_str_field(
            widget,
            locale,
            "preferences_group.description",
            group.description(),
            checked,
            violations,
        );
    }
    if let Some(pref_row) = widget.downcast_ref::<libadwaita::PreferencesRow>() {
        check_str_field(
            widget,
            locale,
            "preferences_row.title",
            Some(pref_row.title()),
            checked,
            violations,
        );
    }
    if let Some(act_row) = widget.downcast_ref::<libadwaita::ActionRow>() {
        check_str_field(
            widget,
            locale,
            "action_row.subtitle",
            act_row.subtitle(),
            checked,
            violations,
        );
    }
    if let Some(exp_row) = widget.downcast_ref::<libadwaita::ExpanderRow>() {
        check_str_field(
            widget,
            locale,
            "expander_row.subtitle",
            Some(exp_row.subtitle()),
            checked,
            violations,
        );
    }

    let mut child_opt = widget.first_child();
    while let Some(child) = child_opt {
        walk_widget_copy_recursive(&child, locale, checked, violations);
        child_opt = child.next_sibling();
    }
}
