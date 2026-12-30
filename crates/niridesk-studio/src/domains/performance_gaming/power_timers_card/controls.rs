//! Compact native timer rows. Show the actual stored value even when no
//! preset matches. Keep an undo's effect visible before the user selects it.
//! All widget handles retained by callbacks are weak.

use super::{Action, Status, custom::Editor, format_power_timer_err};
use crate::domains::{build_section_card, make_pill_button, set_pill_active};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PowerTimer, PowerTimersDocument as Document, apps_and_store::MigratedPowerState,
};

type Actions = Vec<(gtk4::Button, Action)>;

pub(super) struct Widgets {
    status: glib::WeakRef<gtk4::Label>,
    fields: Vec<Field>,
    controls: Vec<(Action, glib::WeakRef<gtk4::Button>)>,
    previous: glib::WeakRef<gtk4::Label>,
}

struct Field {
    timer: PowerTimer,
    value: glib::WeakRef<gtk4::Label>,
    editor: Editor,
}

fn name(timer: PowerTimer, l: UiLocale) -> &'static str {
    match timer {
        PowerTimer::Lock => tr(l, "自动锁定屏幕", "Auto screen lock"),
        PowerTimer::Screen => tr(l, "自动关闭显示器", "Turn off display"),
        PowerTimer::Suspend => tr(l, "自动休眠待机", "Auto suspend"),
    }
}

fn never_hint(timer: PowerTimer, l: UiLocale) -> &'static str {
    match timer {
        PowerTimer::Lock => tr(
            l,
            "仅停用空闲时自动锁屏。",
            "Disable only automatic screen locking.",
        ),
        PowerTimer::Screen => tr(
            l,
            "仅停用空闲时自动关闭显示器。",
            "Disable only automatic display power-off.",
        ),
        PowerTimer::Suspend => tr(
            l,
            "仅停用空闲时自动待机。",
            "Disable only automatic suspend.",
        ),
    }
}

fn duration(minutes: u32, l: UiLocale) -> String {
    if minutes == 0 {
        return tr(l, "已停用", "Disabled").into();
    }
    let unit = tr(l, "分钟", "min");
    format!("{minutes} {unit}")
}

fn effect(current: MigratedPowerState, before: MigratedPowerState, l: UiLocale) -> String {
    let parts: Vec<_> = PowerTimer::ALL
        .into_iter()
        .filter(|&timer| timer.minutes(current) != timer.minutes(before))
        .map(|timer| {
            format!(
                "{} → {}",
                name(timer, l),
                duration(timer.minutes(before), l)
            )
        })
        .collect();
    format!("{} · {}", tr(l, "撤销后", "After undo"), parts.join(" · "))
}

pub(super) fn copy(status: Status, l: UiLocale) -> String {
    use std::io::ErrorKind;
    match status {
        Status::Working => tr(l, "正在核对计时器…", "Checking timers…"),
        Status::Ready => tr(
            l,
            "显示保存的偏好。当前会话可能使用其他计时器。",
            "Showing saved preferences. The current session may use different timers.",
        ),
        Status::Reload { saved, queued } => {
            let verb = if saved {
                tr(l, "已保存", "Saved")
            } else {
                tr(l, "已核对设置", "Settings checked")
            };
            let detail = if queued {
                tr(
                    l,
                    "已请求重载，尚未确认当前会话的计时器。",
                    "Reload requested. Active timers are unconfirmed.",
                )
            } else {
                tr(
                    l,
                    "未确认重载。可再次请求或在下次会话加载。",
                    "Reload unconfirmed. Retry or use next session.",
                )
            };
            return format!("{verb} · {detail}");
        }
        Status::Failed(ErrorKind::AlreadyExists | ErrorKind::WouldBlock) => tr(
            l,
            "设置已变动或正被占用，请重新核对。",
            "Settings changed or are busy. Review the values again.",
        ),
        Status::Failed(
            ErrorKind::InvalidData | ErrorKind::PermissionDenied | ErrorKind::FileTooLarge,
        ) => tr(
            l,
            "文件格式或权限不安全，已保护原设置。",
            "Unsafe format or permissions. Existing settings are protected.",
        ),
        Status::Failed(_) => {
            return format_power_timer_err(
                tr(l, "请刷新后再试。", "Refresh to retry."),
                "无法核对计时器设置",
                "Could not verify the timers",
                l,
            )
            .1;
        }
    }
    .to_owned()
}

impl Widgets {
    pub fn connect_custom(&self, save: impl Fn(PowerTimer, u32) + Clone + 'static) {
        for field in &self.fields {
            field.editor.connect_save(save.clone());
        }
    }

    pub fn dismiss_drafts(&self) {
        for field in &self.fields {
            field.editor.dismiss();
        }
    }

    pub fn visible(&self) -> bool {
        self.status.upgrade().is_some_and(|label| label.is_mapped())
    }

    pub fn update(&self, doc: Option<&Document>, status: Status, l: UiLocale, read_only: bool) {
        let current = doc.map(Document::values);
        let previous = doc.and_then(Document::undo_preview);
        if let Some(label) = self.previous.upgrade() {
            let message = current
                .zip(previous)
                .map(|(now, before)| effect(now, before, l));
            label.set_visible(message.is_some() && !read_only);
            label.set_text(message.as_deref().unwrap_or(""));
        }
        if let Some(label) = self.status.upgrade() {
            label.set_text(&copy(status, l));
            if matches!(status, Status::Failed(_)) {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
        }
        for field in &self.fields {
            let minutes = current.map(|values| field.timer.minutes(values));
            if let Some(label) = field.value.upgrade() {
                let value = minutes.map(|m| duration(m, l));
                label.set_text(value.as_deref().unwrap_or(tr(l, "未知", "Unknown")));
            }
            field.editor.update(minutes, status, read_only);
        }
        for (action, weak) in &self.controls {
            let Some(button) = weak.upgrade() else {
                continue;
            };
            let available = match *action {
                Action::Read => true,
                Action::Reload => !read_only && current.is_some(),
                Action::Undo => !read_only && previous.is_some(),
                Action::Set(timer, minutes) => {
                    let same = current.is_some_and(|state| timer.minutes(state) == minutes);
                    set_pill_active(&button, same);
                    !read_only && current.is_some() && !same
                }
            };
            button.set_sensitive(available && status != Status::Working);
        }
    }
}

fn flow(columns: u32) -> gtk4::FlowBox {
    gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(columns)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build()
}

fn caption() -> gtk4::Label {
    let label = gtk4::Label::new(None);
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_natural_wrap_mode(gtk4::NaturalWrapMode::None);
    label.add_css_class("nd-caption");
    label
}

pub(super) fn build(l: UiLocale) -> (gtk4::Box, Widgets, Actions) {
    let (card, _, body) = build_section_card(
        tr(
            l,
            "空闲锁屏、息屏与待机",
            "Idle lock, screen off and suspend",
        ),
        Some(tr(
            l,
            "预设立即保存，自定义时间需点保存。每次保存都会请求重载。“永不休眠”只停用本行。如需先锁屏，请将锁屏时间设得比待机短。",
            "Presets save immediately. Select Save for custom times. Each save requests a reload. Choosing Never turns off only that timer. To lock before suspend, choose a shorter lock delay.",
        )),
    );
    let mut actions = Vec::new();
    let mut fields = Vec::new();
    for timer in PowerTimer::ALL {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let description = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let heading = gtk4::Label::new(Some(name(timer, l)));
        heading.set_xalign(0.0);
        heading.set_width_chars(16);
        description.append(&heading);
        let value = caption();
        description.append(&value);
        row.append(&description);
        let choices = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        choices.set_hexpand(true);
        let options = flow(5);
        choices.append(&options);
        for &minutes in timer.presets() {
            let text = if minutes == 0 {
                tr(l, "永不休眠", "Never").to_owned()
            } else {
                duration(minutes, l)
            };
            let button = make_pill_button(&text, false);
            if minutes == 0 {
                button.set_tooltip_text(Some(never_hint(timer, l)));
            }
            button.update_property(&[gtk4::accessible::Property::Label(&format!(
                "{} {text}",
                name(timer, l)
            ))]);
            options.insert(&button, -1);
            actions.push((button, Action::Set(timer, minutes)));
        }
        fields.push(Field {
            timer,
            value: value.downgrade(),
            editor: Editor::append(timer, name(timer, l), l, &options, &choices),
        });
        row.append(&choices);
        body.append(&row);
    }
    let status = caption();
    let previous = caption();
    body.append(&status);
    body.append(&previous);
    let tools = flow(3);
    for (text, action) in [
        (tr(l, "刷新", "Refresh"), Action::Read),
        (tr(l, "请求重载", "Request reload"), Action::Reload),
        (tr(l, "撤销上次更改", "Undo last change"), Action::Undo),
    ] {
        let button = make_pill_button(text, false);
        tools.insert(&button, -1);
        actions.push((button, action));
    }
    body.append(&tools);
    let controls = actions.iter().map(|(b, a)| (*a, b.downgrade())).collect();
    let widgets = Widgets {
        status: status.downgrade(),
        fields,
        controls,
        previous: previous.downgrade(),
    };
    (card, widgets, actions)
}
