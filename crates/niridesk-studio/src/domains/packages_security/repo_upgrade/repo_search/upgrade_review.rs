//! Upgrade confirmation for the current window. The repository check is
//! advisory. Never present missing tools or stale metadata as a zero count.
//! Display every reported package without creating an unbounded widget tree.

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RepositoryUpdateStatus, SystemUpgradePlan};

fn review_body(
    loc: UiLocale,
    status: RepositoryUpdateStatus,
    count: usize,
    protected: bool,
) -> String {
    let list = match (status, loc) {
        (RepositoryUpdateStatus::Checked, UiLocale::ZhCn) => {
            format!("本次检查发现 {count} 个可用更新。")
        }
        (RepositoryUpdateStatus::Checked, UiLocale::EnUs) => {
            format!("Pending updates in this check — {count}.")
        }
        (RepositoryUpdateStatus::ToolMissing | RepositoryUpdateStatus::FakerootMissing, _) => tr(
            loc,
            "缺少检查工具，无法预览更新清单。",
            "The update preview requires checkupdates and fakeroot.",
        )
        .to_owned(),
        _ => tr(
            loc,
            "无法核实更新清单。",
            "Could not verify the update list.",
        )
        .to_owned(),
    };
    let snapshot = if protected {
        tr(
            loc,
            "将先创建根文件系统快照。若无法确认快照，更新会停止。",
            "A root snapshot is required. If it cannot be verified, the upgrade stops.",
        )
    } else {
        tr(
            loc,
            "本次更新不会创建恢复快照。",
            "No recovery snapshot will be created.",
        )
    };
    let sync = tr(
        loc,
        "授权后会刷新软件源并自动确认全系统更新，实际变更可能包含新增依赖或软件包替换。",
        "Authorization refreshes repositories and accepts a full upgrade, which may include new dependencies or replacements.",
    );
    format!("{list}\n\n{snapshot}\n{sync}")
}

pub(super) fn choose(
    parent: &gtk4::Window,
    plan: SystemUpgradePlan,
    loc: UiLocale,
    on_confirm: impl FnOnce(SystemUpgradePlan) + 'static,
) {
    let protected = plan.snapshot_config().is_some();
    let verified = plan.check_status() == RepositoryUpdateStatus::Checked;
    let heading = if verified {
        tr(loc, "核对系统更新", "Review system upgrade")
    } else {
        tr(
            loc,
            "没有完整清单，仍要更新？",
            "Upgrade without a verified list?",
        )
    };
    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    if let Some(config) = plan.snapshot_config() {
        let label = gtk4::Label::new(Some(&format!("Snapper  ·  {config}  ·  /")));
        label.set_wrap(true);
        label.set_wrap_mode(gtk4::pango::WrapMode::Char);
        label.set_max_width_chars(36);
        label.add_css_class("nd-user-content");
        extra.append(&label);
    }
    if !plan.updates().is_empty() {
        let view = gtk4::TextView::builder()
            .monospace(true)
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .build();
        view.add_css_class("nd-user-content");
        view.buffer().set_text(&plan.updates().join("\n"));
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .min_content_height(72)
            .max_content_height(206)
            .propagate_natural_height(true)
            .child(&view)
            .build();
        extra.append(&scroller);
    }
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(review_body(
            loc,
            plan.check_status(),
            plan.updates().len(),
            protected,
        ))
        .extra_child(&extra)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("upgrade", tr(loc, "授权更新", "Upgrade system"));
    dialog.set_response_appearance(
        "upgrade",
        if protected && verified {
            libadwaita::ResponseAppearance::Suggested
        } else {
            libadwaita::ResponseAppearance::Destructive
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose(
        Some(parent),
        gtk4::gio::Cancellable::NONE,
        move |response| {
            if response == "upgrade" {
                on_confirm(plan);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unverifiable_upgrades_and_unprotected_runs_have_distinct_warnings() {
        use RepositoryUpdateStatus as Status;
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let verified = review_body(locale, Status::Checked, 17, true);
            assert!(verified.contains("17"));
            assert_ne!(verified, review_body(locale, Status::Checked, 17, false));
            for status in [Status::Failed, Status::ToolMissing, Status::FakerootMissing] {
                let text = review_body(locale, status, 0, true);
                assert!(!text.contains('0'));
                assert_eq!(
                    niridesk_design::contains_cjk(&text),
                    locale == UiLocale::ZhCn
                );
            }
        }
    }
}
