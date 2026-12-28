//! Native repository install review. Keep the complete list selectable, without
//! creating one GTK widget per dependency. Nothing is installed on Enter or Escape.

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::InstallPlan;

use crate::i18n_helpers::format_bytes_compact;

fn summary(packages: usize, dependencies: usize, bytes: u64, loc: UiLocale) -> String {
    let size = format_bytes_compact(bytes);
    match loc {
        UiLocale::ZhCn => format!(
            "将安装 {packages} 个软件包和 {dependencies} 个新依赖，安装包合计 {size}。不会主动更新系统。"
        ),
        UiLocale::EnUs => format!(
            "Install {packages} selected and {dependencies} new dependencies. Archives total {size}. This will not run a system update."
        ),
    }
}

pub(super) fn choose(
    parent: &gtk4::Window,
    plan: InstallPlan,
    loc: UiLocale,
    on_confirm: impl FnOnce(InstallPlan) + 'static,
) {
    use std::fmt::Write;

    let targets = plan.targets();
    let selected = targets.iter().take_while(|t| t.requested).count();
    let mut text = String::new();
    for (index, target) in targets.iter().enumerate() {
        if index == selected {
            text.push('\n');
            text.push_str(tr(loc, "需要的依赖", "Required dependencies"));
            text.push('\n');
        }
        let _ = writeln!(
            text,
            "{}/{}   {}   ·   {}",
            target.repository,
            target.name,
            target.version,
            format_bytes_compact(target.archive_bytes)
        );
    }
    let label = gtk4::Label::builder()
        .label(text.trim_end())
        .xalign(0.0)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(40)
        .build();
    label.add_css_class("nd-user-content");
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .max_content_height(265)
        .propagate_natural_height(true)
        .child(&label)
        .build();
    let dialog = libadwaita::AlertDialog::builder()
        .heading(tr(loc, "确认安装清单", "Review installation"))
        .body(summary(
            selected,
            targets.len() - selected,
            plan.archive_bytes(),
            loc,
        ))
        .extra_child(&scroller)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("install", tr(loc, "授权安装", "Install"));
    dialog.set_response_appearance("install", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose(
        Some(parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "install" {
                on_confirm(plan);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_separates_new_dependencies_from_selected_and_cached_downloads() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let msg = summary(3, 23, 1024 * 1024, loc);
            for token in ["3", "23", "1.0MiB"] {
                assert!(msg.contains(token));
            }
            assert_eq!(niridesk_design::contains_cjk(&msg), loc == UiLocale::ZhCn);
            assert!(!msg.contains("下载") && !msg.contains("download"));
        }
    }
}
