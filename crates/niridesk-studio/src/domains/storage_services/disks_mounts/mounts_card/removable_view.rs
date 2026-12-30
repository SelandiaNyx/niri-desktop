//! An explicit review may activate the system disk service. Only the
//! next confirmation can mount or unmount a single verified filesystem.
//! Nothing here takes a device name as authority or promises safe ejection.

use super::{
    Context,
    grouping::*,
    review::{Request, dialog},
};
use crate::domains::{build_list, build_list_row, clear_box_children, set_pointer};
use crate::i18n_helpers::format_bytes_compact;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::StorageOverview;
use niridesk_sys::system_ops::storage_and_packages::{MediaAction, RemovableReview};
use std::rc::Rc;

fn inspect_dialog(loc: UiLocale, target: &str) -> libadwaita::AlertDialog {
    let dialog = dialog(
        loc,
        tr(loc, "核查移动分区？", "Review this volume?"),
        tr(
            loc,
            "核查会联系系统磁盘服务，可能启动服务并唤醒其他磁盘。此步只读取分区信息，挂载或卸载前还会确认。",
            "Review contacts the system disk service. It may start the service and wake other drives. Mounting or unmounting requires a separate confirmation.",
        ),
        target,
    );
    dialog.add_response("check", tr(loc, "核查", "Review"));
    dialog
}

fn action_dialog(
    loc: UiLocale,
    target: &str,
    mounted: bool,
    read_only: bool,
) -> libadwaita::AlertDialog {
    if mounted {
        let dialog = dialog(
            loc,
            tr(loc, "卸载这个分区？", "Unmount this volume?"),
            tr(
                loc,
                "请先关闭正在使用的文件。系统可能要求授权。仅卸载这个分区，同一磁盘上的其他分区可能仍在使用。",
                "Close open files first. Authorization may be required. Other partitions on this drive may still be in use afterwards.",
            ),
            target,
        );
        dialog.add_response("unmount", tr(loc, "卸载分区", "Unmount"));
        dialog.set_response_appearance("unmount", libadwaita::ResponseAppearance::Destructive);
        return dialog;
    }
    let details = if read_only {
        tr(
            loc,
            "此分区仅支持只读访问。系统可能要求授权。挂载时会请求禁用程序执行、设备文件和提权位。",
            "Only read-only access is available. Authorization may be required. Mount options request disabled execution, device files and set-ID bits.",
        )
    } else {
        tr(
            loc,
            "建议只读访问。读写模式允许更改和删除文件。系统可能要求授权。挂载时会请求禁用程序执行、设备文件和提权位。",
            "Read-only access is recommended. Read-write access allows changing or deleting files. Authorization may be required. Mount options request disabled execution, device files and set-ID bits.",
        )
    };
    let dialog = dialog(
        loc,
        tr(
            loc,
            "如何挂载这个分区？",
            "How should this volume be mounted?",
        ),
        details,
        target,
    );
    dialog.add_response("ro", tr(loc, "只读挂载", "Read only"));
    if !read_only {
        dialog.add_response("rw", tr(loc, "读写挂载", "Read and write"));
        dialog.set_response_appearance("rw", libadwaita::ResponseAppearance::Destructive);
    }
    dialog
}

fn decide(req: Rc<Request>, review: RemovableReview) {
    if !req.active() {
        let loc = req.ctx.loc;
        req.finish(
            tr(
                loc,
                "核查已结束，未更改挂载状态。",
                "Review finished. Mount state unchanged.",
            ),
            false,
        );
        return;
    }
    let loc = req.ctx.loc;
    let mut target = format!(
        "{}\n{}",
        format_removable_display_name(review.label(), &review.device()),
        review.filesystem()
    );
    if let Some(path) = review.mountpoint() {
        target.push('\n');
        target.push_str(path);
    }
    let dialog = action_dialog(
        loc,
        &target,
        review.mountpoint().is_some(),
        review.read_only(),
    );
    req.ctx.show(tr(
        loc,
        "已核查，尚未更改挂载状态。",
        "Review complete. Mount state unchanged.",
    ));
    req.choose(dialog, move |req, answer| {
        let action = match answer {
            "unmount" => MediaAction::Unmount,
            "ro" => MediaAction::MountReadOnly,
            "rw" => MediaAction::MountReadWrite,
            _ => return,
        };
        let work = req.ctx.clone();
        work.show(tr(loc, "正在等待系统处理…", "Waiting for the system…"));
        work.coord
            .spawn_scoped(&work.rt, review.apply(action), move |result| match result {
                Ok(()) => {
                    let note = match action {
                        MediaAction::Unmount => tr(
                            loc,
                            "已卸载此分区。其他分区可能仍在使用。",
                            "Volume unmounted. Other partitions may still be in use.",
                        ),
                        MediaAction::MountReadOnly => {
                            tr(loc, "已只读挂载此分区。", "Volume mounted read-only.")
                        }
                        MediaAction::MountReadWrite => {
                            tr(loc, "已读写挂载此分区。", "Volume mounted read-write.")
                        }
                    };
                    req.finish(note, true);
                }
                Err(issue) => req.failed(issue),
            });
    });
}

pub(super) fn populate(container: &gtk4::Box, view: &StorageOverview, ctx: &Context) {
    clear_box_children(container);
    let loc = ctx.loc;
    if view.removable_drives.is_empty() {
        let note = if view.removable_available {
            tr(
                loc,
                "未检测到可识别的移动分区。连接设备后请刷新列表。",
                "No identifiable removable volumes. Refresh the list after connecting a drive.",
            )
        } else {
            tr(
                loc,
                "移动分区信息不可用，请刷新列表。",
                "Removable volume information unavailable. Refresh the list.",
            )
        };
        let label = gtk4::Label::new(Some(note));
        label.add_css_class("nd-caption");
        label.set_xalign(0.);
        label.set_wrap(true);
        container.append(&label);
        return;
    }
    let list = build_list();
    for drive in &view.removable_drives {
        let query = drive.query();
        let title = format_removable_display_name(&drive.label, &drive.block_device);
        let state = if query.is_none() {
            tr(loc, "受保护或无法识别", "Protected or unverified")
        } else if let Some(point) = &drive.mountpoint {
            point
        } else {
            tr(loc, "未挂载", "Unmounted")
        };
        let mut meta = vec![format_bytes_compact(drive.size_bytes)];
        if !drive.fstype.is_empty() {
            meta.push(sanitize_display_text(
                &drive.fstype,
                MAX_DISPLAY_FIELD_CHARS,
            ));
        }
        meta.push(sanitize_display_text(state, MAX_DISPLAY_PATH_CHARS));
        let row = build_list_row(
            Some("drive-removable-media-symbolic"),
            &title,
            Some(&meta.join(" · ")),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        let button = gtk4::Button::with_label(tr(loc, "核查", "Review"));
        button.add_css_class("nd-pill-btn");
        set_pointer(&button);
        button.set_sensitive(query.is_some() && !ctx.rt.read_only_mode);
        row.trailing.append(&button);
        list.append(&row.root);
        if let Some(query) = query
            && !ctx.rt.read_only_mode
        {
            let ctx = ctx.clone();
            button.connect_clicked(move |btn| {
                let Some(req) = Request::begin(&ctx, btn) else {
                    return;
                };
                let query = query.clone();
                req.choose(inspect_dialog(loc, &query.device()), move |req, answer| {
                    if answer != "check" {
                        return;
                    }
                    let work = req.ctx.clone();
                    work.show(tr(loc, "正在核查分区…", "Reviewing volume…"));
                    work.coord.spawn_scoped(
                        &work.rt,
                        query.inspect(),
                        move |result| match result {
                            Ok(review) => decide(req, review),
                            Err(issue) => req.failed(issue),
                        },
                    );
                });
            });
        }
    }
    container.append(&list);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checking_a_volume_never_mounts_it_and_each_decision_defaults_to_cancel() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let target = "Archive (/dev/test)\nexfat";
                let review = inspect_dialog(loc, target);
                assert!(review.has_response("check"));
                assert!(review.body().contains(tr(loc, "唤醒", "wake")));
                let ro = action_dialog(loc, target, false, true);
                let rw = action_dialog(loc, target, false, false);
                let mounted = action_dialog(loc, target, true, false);
                for (dialog, actions) in [
                    (&review, [false, false, false]),
                    (&ro, [true, false, false]),
                    (&rw, [true, true, false]),
                    (&mounted, [false, false, true]),
                ] {
                    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                    assert_eq!(dialog.close_response().as_str(), "cancel");
                    for (idx, id) in ["ro", "rw", "unmount"].iter().enumerate() {
                        assert_eq!(dialog.has_response(id), actions[idx]);
                    }
                    let label = dialog
                        .extra_child()
                        .unwrap()
                        .downcast::<gtk4::Label>()
                        .unwrap();
                    assert!(label.has_css_class("nd-user-content"));
                    assert_eq!(label.text().as_str(), target);
                    assert_eq!(
                        niridesk_design::validate_single_language_copy(loc, &dialog.body()),
                        Ok(())
                    );
                }
            }
        });
    }
}
