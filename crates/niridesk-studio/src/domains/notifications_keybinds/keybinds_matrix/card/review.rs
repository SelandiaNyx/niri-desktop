//! Two cancellation-first dialogs. The first reviews the exact one-file
//! change. The second authorizes newly executable lock-screen shortcuts,
//! including undo. Neither pass exposes argv without an explicit reveal.

use super::{Change, Item, View, caption};
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::rc::Rc;

fn user_line(text: &str) -> gtk4::Label {
    let label = caption(text);
    label.add_css_class("nd-user-content");
    label
}

fn describe(l: UiLocale, item: &Item) -> String {
    let locked = if item.allow_when_locked {
        tr(l, "锁屏可用", "While locked")
    } else {
        tr(l, "仅解锁后", "Unlocked only")
    };
    let title = if item.title.is_empty() {
        tr(l, "自定义命令", "Custom command")
    } else {
        &item.title
    };
    format!(
        "{}  ·  {}  ·  {}  ·  {} {}",
        item.chord,
        title,
        locked,
        item.argument_count(),
        tr(l, "个参数", "arguments")
    )
}

/// Create the label on demand. A collapsed disclosure must contain no
/// command text, including in hidden accessibility or tooltip properties.
fn section(host: &gtk4::Box, l: UiLocale, heading: &str, item: &Item) {
    host.append(&caption(heading));
    host.append(&user_line(&describe(l, item)));
    let details = gtk4::Expander::builder()
        .label(tr(l, "查看程序和参数", "Show program and arguments"))
        .build();
    let item = item.clone();
    details.connect_expanded_notify(move |details| {
        if details.is_expanded() {
            let text = item.command_for_editor().replace('\t', "\\t");
            let command = user_line(&text);
            command.add_css_class("nd-tabular");
            details.set_child(Some(&command));
        } else {
            details.set_child(gtk4::Widget::NONE);
        }
    });
    host.append(&details);
}

fn dialog(l: UiLocale, change: &Change, lock: bool) -> libadwaita::AlertDialog {
    let deleting = change.after().is_none();
    let heading = if lock {
        tr(
            l,
            "允许锁屏时执行这条命令？",
            "Allow this command while locked?",
        )
    } else if change.undoing() {
        tr(l, "撤销上次快捷键修改？", "Undo the last shortcut change?")
    } else if deleting {
        tr(l, "删除这条快捷键？", "Remove this shortcut?")
    } else {
        tr(l, "保存这条快捷键？", "Save this shortcut?")
    };
    let body = if lock {
        tr(
            l,
            "任何能接触设备的人都可能在无需解锁的情况下运行这条命令。请核对程序和参数。",
            "Anyone with access to the device could run this command without unlocking it. Check the program and arguments.",
        )
    } else if change.removes_file() {
        tr(
            l,
            "将移除上次创建的快捷键文件。其他配置保持不变。",
            "This removes the shortcut file created by the last save. Other files stay intact.",
        )
    } else if change.requires_locked_consent() {
        tr(
            l,
            "校验已通过。下一步还需单独授权锁屏执行。",
            "Validation passed. Running while locked requires separate approval next.",
        )
    } else {
        tr(
            l,
            "校验已通过。只修改下列文件，不会试运行命令。",
            "Validation passed. Only the file below will change. No command will be run.",
        )
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    if !lock {
        let path = change
            .linked_destination()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| {
                if change.legacy() {
                    "conf/local.kdl".to_owned()
                } else {
                    "conf/custom-binds.kdl".to_owned()
                }
            });
        content.append(&user_line(&path));
        if let Some(before) = change.before() {
            section(&content, l, tr(l, "当前", "Current"), before)
        }
    }
    if let Some(after) = change.after() {
        section(&content, l, tr(l, "更改后", "After the change"), after)
    }
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_width(270)
        .max_content_height(300)
        .propagate_natural_height(true)
        .child(&content)
        .build();
    dialog.set_extra_child(Some(&scroll));
    dialog.add_response("cancel", tr(l, "取消", "Cancel"));
    let action = if lock {
        tr(l, "允许锁屏执行", "Allow while locked")
    } else if change.requires_locked_consent() {
        tr(l, "继续核对", "Continue review")
    } else if change.undoing() {
        tr(l, "撤销", "Undo")
    } else if deleting {
        tr(l, "删除", "Remove")
    } else {
        tr(l, "保存", "Save")
    };
    dialog.add_response("apply", action);
    dialog.set_response_appearance(
        "apply",
        if lock || deleting || change.undoing() {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

impl View {
    pub(super) fn confirm(self: &Rc<Self>, ticket: u64, change: Change, lock: bool) {
        let Some(window) = self
            .status
            .upgrade()
            .and_then(|s| s.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            self.set_busy(false);
            return;
        };
        let modal = dialog(self.loc, &change, lock);
        self.dialog.replace(Some(modal.downgrade()));
        let owner = self.clone();
        modal.choose(Some(&window), gtk4::gio::Cancellable::NONE, move |choice| {
            owner.dialog.borrow_mut().take();
            if !owner.current(ticket) {
                return;
            }
            if choice != "apply" || owner.rt.read_only_mode {
                owner.set_busy(false);
                owner.message(
                    tr(
                        owner.loc,
                        "已取消，未修改配置。",
                        "Cancelled. No changes made.",
                    ),
                    false,
                );
                return;
            }
            if lock {
                owner.commit(ticket, change.confirm_locked_execution());
            } else if change.requires_locked_consent() {
                owner.confirm(ticket, change, true);
            } else {
                owner.commit(ticket, change);
            }
        });
    }
}
