//! Immutable, selectable review. Display absolute mounted paths and the
//! exact EFI identifiers, never a user-editable command or kernel options.

use gtk4::prelude::*;
use libadwaita::prelude::AlertDialogExt;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::BootChange;

fn item(rows: &gtk4::Box, caption: &str, value: &str) {
    let key = gtk4::Label::builder()
        .xalign(0.0)
        .label(caption)
        .wrap(true)
        .build();
    key.add_css_class("nd-caption");
    rows.append(&key);
    let label = gtk4::Label::builder()
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .xalign(0.0)
        .selectable(true)
        .label(value)
        .build();
    label.add_css_class("nd-user-content");
    rows.append(&label);
}

pub(super) fn dialog(loc: UiLocale, plan: &BootChange) -> libadwaita::AlertDialog {
    let title = if plan.undo() {
        tr(
            loc,
            "还原上一次默认启动项？",
            "Restore the previous default?",
        )
    } else {
        tr(loc, "更改默认启动项？", "Change the default boot entry?")
    };
    let body = if plan.restores_file_default() {
        tr(
            loc,
            "授权后移除上次写入的固件选择，恢复引导配置中的原默认项。不会修改启动文件或立即重启。",
            "Authorization removes the firmware override and restores the original selection from the boot configuration. Boot files stay unchanged and the system will not restart now.",
        )
    } else if plan.overrides_file_default() {
        tr(
            loc,
            "授权后在固件中指定默认项，优先于原有引导配置。下次启动生效，不会修改启动文件或立即重启。",
            "Authorization sets a firmware default that takes precedence over the boot configuration. It takes effect on the next boot. Boot files stay unchanged and the system will not restart now.",
        )
    } else {
        tr(
            loc,
            "授权后替换固件中的默认选择，下次启动生效。不会修改启动文件或立即重启。",
            "Authorization replaces the firmware default for subsequent boots. Boot files stay unchanged and the system will not restart now.",
        )
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(body)
        .build();
    let rows = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let entry = plan.target();
    item(
        &rows,
        tr(loc, "原默认标识", "Previous default ID"),
        plan.original(),
    );
    item(&rows, tr(loc, "目标标识", "Target ID"), &entry.id);
    item(&rows, tr(loc, "菜单标题", "Menu title"), &entry.title);
    if let Some(version) = &entry.version {
        item(&rows, tr(loc, "版本", "Version"), version);
    }
    let path = |file: &str| format!("{}{}", plan.volume(), file);
    item(
        &rows,
        tr(loc, "内核镜像", "Kernel image"),
        &path(&entry.linux),
    );
    for initrd in &entry.initrds {
        item(
            &rows,
            tr(loc, "初始内存盘", "Initial RAM disk"),
            &path(initrd),
        );
    }
    let pane = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(120)
        .max_content_height(260)
        .propagate_natural_height(true)
        .child(&rows)
        .build();
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("apply", tr(loc, "授权并应用", "Authorize and apply"));
    dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}
