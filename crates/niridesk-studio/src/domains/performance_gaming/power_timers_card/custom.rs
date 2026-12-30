//! One inline minutes editor per idle timer. Drafts never reach the worker
//! until Save or Enter. Only weak widget handles are retained by signals.

use super::Status;
use crate::domains::{make_pill_button, set_pill_active};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::PowerTimer;
use std::{cell::Cell, rc::Rc};

fn parse(text: &str) -> Option<u32> {
    // Zero is the explicit Never action. Reject fractions, signs and overflow
    // rather than treating incomplete input as permission to disable a timer.
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse()
        .ok()
        .filter(|n| (1..=PowerTimer::MAX_MINUTES).contains(n))
}

#[derive(Clone)]
pub(super) struct Editor {
    timer: PowerTimer,
    saved: Rc<Cell<Option<u32>>>,
    toggle: glib::WeakRef<gtk4::Button>,
    form: glib::WeakRef<gtk4::Box>,
    entry: glib::WeakRef<gtk4::Entry>,
    warning: glib::WeakRef<gtk4::Label>,
    save: glib::WeakRef<gtk4::Button>,
}

impl Editor {
    pub fn append(
        timer: PowerTimer,
        title: &str,
        loc: UiLocale,
        options: &gtk4::FlowBox,
        choices: &gtk4::Box,
    ) -> Self {
        let button = |text: &str| {
            let pill = make_pill_button(text, false);
            pill.update_property(&[gtk4::accessible::Property::Label(&format!(
                "{title} · {text}"
            ))]);
            pill
        };
        let toggle = button(tr(loc, "自定义", "Custom"));
        options.insert(&toggle, -1);
        let form = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let entry = gtk4::Entry::new();
        entry.set_width_chars(7);
        entry.set_max_width_chars(9);
        // A fixed character limit could silently truncate a pasted number
        // into a valid but unintended timeout. Validate the entire string.
        entry.set_input_purpose(gtk4::InputPurpose::Digits);
        entry.set_placeholder_text(Some(&format!("1–{}", PowerTimer::MAX_MINUTES)));
        entry.add_css_class("nd-tabular");
        let unit = tr(loc, "分钟", "minutes");
        entry.update_property(&[gtk4::accessible::Property::Label(&format!(
            "{title} · {unit}"
        ))]);
        let save = button(tr(loc, "保存", "Save"));
        let cancel = button(tr(loc, "取消", "Cancel"));
        line.append(&entry);
        line.append(&gtk4::Label::new(Some(unit)));
        line.append(&save);
        line.append(&cancel);
        let range = tr(
            loc,
            "请输入整数分钟，范围为",
            "Enter whole minutes in the range",
        );
        let warning = gtk4::Label::new(Some(&format!("{range} 1–{}", PowerTimer::MAX_MINUTES)));
        warning.set_xalign(0.0);
        warning.set_wrap(true);
        warning.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
        warning.add_css_class("nd-caption");
        warning.add_css_class("error");
        form.append(&line);
        form.append(&warning);
        choices.append(&form);
        let this = Self {
            timer,
            saved: Default::default(),
            toggle: toggle.downgrade(),
            form: form.downgrade(),
            entry: entry.downgrade(),
            warning: warning.downgrade(),
            save: save.downgrade(),
        };
        this.dismiss();
        let owner = this.clone();
        toggle.connect_clicked(move |button| {
            if button.is_sensitive() {
                owner.toggle();
            }
        });
        let owner = this.clone();
        cancel.connect_clicked(move |_| owner.dismiss());
        let owner = this.clone();
        entry.connect_changed(move |entry| owner.validate(entry));
        let weak = save.downgrade();
        entry.connect_activate(move |_| {
            if let Some(button) = weak.upgrade()
                && button.is_sensitive()
                && button.is_mapped()
            {
                button.emit_clicked();
            }
        });
        this
    }

    pub fn connect_save(&self, submit: impl Fn(PowerTimer, u32) + 'static) {
        let Some(save) = self.save.upgrade() else {
            return;
        };
        let owner = self.clone();
        save.connect_clicked(move |button| {
            if button.is_sensitive()
                && button.is_mapped()
                && let Some(entry) = owner.entry.upgrade()
                && let Some(minutes) = parse(&entry.text())
                && owner.saved.get().is_some_and(|old| old != minutes)
            {
                submit(owner.timer, minutes);
            }
        });
    }

    fn validate(&self, entry: &gtk4::Entry) {
        let text = entry.text();
        let parsed = parse(&text);
        if let Some(warning) = self.warning.upgrade() {
            warning.set_visible(parsed.is_none() && !text.is_empty());
        }
        if let Some(save) = self.save.upgrade() {
            save.set_sensitive(parsed.is_some() && parsed != self.saved.get());
        }
    }

    fn expand(&self, open: bool) {
        if let Some(form) = self.form.upgrade() {
            form.set_visible(open);
        }
        if let Some(button) = self.toggle.upgrade() {
            button.update_state(&[gtk4::accessible::State::Expanded(Some(open))]);
        }
    }

    pub fn dismiss(&self) {
        self.expand(false);
    }

    fn toggle(&self) {
        let (Some(saved), Some(entry), Some(form)) =
            (self.saved.get(), self.entry.upgrade(), self.form.upgrade())
        else {
            return;
        };
        if form.get_visible() {
            self.dismiss();
            return;
        }
        let initial = if saved == 0 {
            String::new()
        } else {
            saved.to_string()
        };
        entry.set_text(&initial);
        self.validate(&entry);
        self.expand(true);
        entry.grab_focus();
        entry.select_region(0, -1);
    }

    pub fn update(&self, minutes: Option<u32>, status: Status, read_only: bool) {
        // A save in a different row leaves an unrelated draft alone. A changed
        // value or a rejected revision must not silently rebase that draft.
        if self.saved.replace(minutes) != minutes
            || read_only
            || matches!(status, Status::Failed(_))
        {
            self.dismiss();
        }
        let enabled = minutes.is_some() && !read_only && status != Status::Working;
        if let Some(button) = self.toggle.upgrade() {
            button.set_sensitive(enabled);
            set_pill_active(
                &button,
                minutes.is_some_and(|n| !self.timer.presets().contains(&n)),
            );
        }
        if let Some(form) = self.form.upgrade() {
            form.set_sensitive(enabled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_policy_custom_input_never_rounds_or_disables() {
        for raw in [
            "",
            "0",
            "000",
            "+3",
            "-1",
            "1.5",
            "1e3",
            "9 ",
            " 9",
            "７",
            "71583",
            "715821",
            "4294967296",
        ] {
            assert_eq!(parse(raw), None, "{raw:?}");
        }
        assert_eq!(parse("1"), Some(1));
        assert_eq!(parse("0007"), Some(7));
        assert_eq!(parse("71582"), Some(PowerTimer::MAX_MINUTES));
    }
}
