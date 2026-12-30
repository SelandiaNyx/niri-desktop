//! One authorization per reviewed category. Cancel is the default. Only
//! package archives expose names, never a log entry, machine ID or shell text.
use super::{Policy, Request, Review, format_bytes_compact, tr};
use libadwaita::prelude::*;
use std::fmt::Write;

pub(super) fn choose(parent: &gtk4::Window, request: Request, plan: Review, summary: &str) {
    let loc = request.row.meter.loc;
    let (heading, policy) = match plan.policy() {
        Policy::Packages(_) => (
            tr(loc, "清理旧软件包？", "Clean up old package archives?"),
            tr(
                loc,
                "不会卸载软件，旧版本之后可能无法离线回退。",
                "Installed software is kept. Older versions may no longer be available for offline rollback.",
            ),
        ),
        Policy::Journals(_) => (
            tr(loc, "清理过期的归档日志？", "Remove expired archived logs?"),
            tr(
                loc,
                "包含本机系统和所有用户的归档，可能影响历史故障排查。活动日志不受影响。",
                "This includes system and user archives on this computer and may affect troubleshooting. Active logs are kept.",
            ),
        ),
    };
    let warning = tr(
        loc,
        "授权后按当时的内容执行此规则。期间新增的符合条件的文件也会永久删除，结果只统计预览中的文件。无法撤销。",
        "The rule runs after authorization. Newly eligible files may also be permanently removed. The result only counts files in the preview. This cannot be undone.",
    );
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(format!("{summary}\n\n{policy}\n{warning}"))
        .build();
    if let Some(packages) = plan.packages() {
        let mut text = String::new();
        for (file, bytes) in packages {
            let _ = writeln!(
                text,
                "{}   ·   {}",
                file.display(),
                format_bytes_compact(bytes)
            );
        }
        let view = gtk4::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .build();
        view.add_css_class("nd-user-content");
        view.buffer().set_text(&text);
        let list = gtk4::ScrolledWindow::builder()
            .min_content_height(130)
            .max_content_height(240)
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&view)
            .build();
        dialog.set_extra_child(Some(&list));
    }
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("confirm", tr(loc, "授权清理", "Authorize cleanup"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    request.row.dialog.replace(Some(dialog.downgrade()));
    dialog.choose(
        Some(parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            request.row.dialog.borrow_mut().take();
            if response == "confirm" {
                request.apply(plan);
            }
        },
    );
}
