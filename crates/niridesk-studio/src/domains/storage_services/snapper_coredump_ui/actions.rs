//! Recovery review and commit. Keep a single opaque, validated proposal
//! until the dialog answers once. Closing, hiding or rebuilding the card
//! invalidates the confirmation. Never replay a write on an uncertain result.

use super::{
    sanitize::{format_error_toast, format_restore_confirm_body},
    snapper_list::View,
};
use crate::domains::config_write_error_text;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    SnapperFileChange, SnapperSnapshotRow, SnapshotIssue, SnapshotRestore, SnapshotUndo,
    prepare_snapshot_restore,
};
use std::cell::RefCell;
use std::rc::Rc;

pub(in crate::domains::storage_services) fn error_text(
    loc: UiLocale,
    error: &SnapshotIssue,
) -> &'static str {
    use SnapshotIssue::*;
    match error {
        Cancelled => tr(
            loc,
            "已取消授权，未创建快照。",
            "Authorization cancelled. No snapshot was created.",
        ),
        AuthFailed => tr(
            loc,
            "未获授权或无法启动快照工具。",
            "Authorization failed or the snapshot tool could not start.",
        ),
        InvalidDescription => tr(
            loc,
            "快照说明可能包含私密信息或不支持的字符。请修改后再试。",
            "The description may contain private information or unsupported characters. Edit it and try again.",
        ),
        CreateUnconfirmed => tr(
            loc,
            "创建结果无法核实，可能已创建快照。请重新读取后再决定是否重试。",
            "A snapshot may have been created. Reload and check the result before trying again.",
        ),
        Missing => tr(
            loc,
            "未安装快照工具。",
            "The snapshot tool is not installed.",
        ),
        Unavailable => tr(
            loc,
            "无法读取快照。可能缺少权限，或快照服务不可用。",
            "Snapshots are unavailable. Access may be restricted or the service may be unavailable.",
        ),
        ListUnavailable => tr(
            loc,
            "无法读取所选卷的快照列表。请检查读取权限和快照服务状态。",
            "Cannot list snapshots for this volume. Check read access and the snapshot service.",
        ),
        InvalidReport => tr(
            loc,
            "快照清单或文件路径不完整，无法安全比较。",
            "The snapshot report or file paths could not be verified.",
        ),
        TimedOut => tr(
            loc,
            "读取超时，请重新加载快照。",
            "Reading timed out. Reload the snapshots.",
        ),
        Changed => tr(
            loc,
            "快照、文件或撤销记录已变更，请刷新并重新检查。",
            "The snapshot, file or undo record changed. Refresh and review again.",
        ),
        Protected => tr(
            loc,
            "该变更无法完整预览或安全撤销，仅供查看。",
            "This change cannot be fully previewed or safely undone. It is view-only.",
        ),
        UnverifiedSource => tr(
            loc,
            "无法确认只读快照来自当前子卷，或文件权限不允许安全读取。仅供查看。",
            "The read-only snapshot could not be linked to this volume or the files could not be safely read. View only.",
        ),
        Private => tr(
            loc,
            "配置可能含有私密信息，已停止预览与恢复。",
            "The file may contain private information. Preview and recovery are unavailable.",
        ),
        Config(e) => config_write_error_text(loc, e),
    }
}

enum Edit {
    Recover(Box<SnapshotRestore>),
    Undo(SnapshotUndo, String),
}

impl Edit {
    fn description(&self, loc: UiLocale) -> String {
        match self {
            Self::Recover(plan) => {
                let source = plan.snapshot();
                let mut description = format!(
                    "{} · {}\n{}",
                    source.config().name(),
                    source.config().subvolume(),
                    format_restore_confirm_body(loc, source.id(), plan.path())
                );
                if plan.directly_checked() {
                    description.push('\n');
                    description.push_str(tr(
                        loc,
                        "快照清单未列出此文件。以上差异来自直接核对。",
                        "The snapshot list omitted this file. This comparison came from a direct check.",
                    ));
                }
                description
            }
            Self::Undo(plan, _) => format!(
                "{}\n{}",
                tr(
                    loc,
                    "恢复上次写入前的文件内容。",
                    "Restore the file as it was before the last write."
                ),
                plan.path()
            ),
        }
    }
    fn diff(&self) -> &str {
        match self {
            Self::Recover(edit) => edit.diff(),
            Self::Undo(_, diff) => diff,
        }
    }
    async fn commit(self) -> Result<Option<SnapshotUndo>, SnapshotIssue> {
        match self {
            Self::Recover(plan) => plan.apply().await.map(Some),
            Self::Undo(plan, _) => plan.apply().await.map(|()| None),
        }
    }
}

pub(super) fn review_pane(loc: UiLocale, text: &str, description: &str) -> gtk4::Box {
    let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let desc = super::layout::caption(description);
    desc.set_max_width_chars(40);
    desc.set_selectable(true);
    desc.add_css_class("nd-user-content");
    extra.append(&desc);
    let field = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .cursor_visible(false)
        .wrap_mode(gtk4::WrapMode::Char)
        .build();
    field.set_css_classes(&["nd-inset", "nd-user-content"]);
    field.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "配置差异",
        "Configuration changes",
    ))]);
    field.buffer().set_text(text);
    let scroller = gtk4::ScrolledWindow::builder()
        .min_content_height(108)
        .max_content_height(242)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .child(&field)
        .build();
    extra.append(&scroller);
    extra
}

impl View {
    pub fn review(self: &Rc<Self>, snapshot: SnapperSnapshotRow, file: SnapperFileChange) {
        self.prepare(async move {
            prepare_snapshot_restore(&snapshot, &file)
                .await
                .map(|plan| Edit::Recover(Box::new(plan)))
        });
    }
    pub fn review_undo(self: &Rc<Self>) {
        let Some(receipt) = self.undo.borrow().clone() else {
            return;
        };
        self.prepare(async move {
            let diff = receipt.preview().await?;
            Ok(Edit::Undo(receipt, diff))
        });
    }

    fn prepare(
        self: &Rc<Self>,
        task: impl Future<Output = Result<Edit, SnapshotIssue>> + Send + 'static,
    ) {
        if self.runtime.read_only_mode {
            return;
        }
        let Some(id) = self.begin(tr(
            self.loc,
            "正在核对文件和撤销条件…",
            "Checking the file and undo requirements…",
        )) else {
            return;
        };
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.runtime, task, move |result| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            match result {
                Ok(edit) => view.confirm(id, edit),
                Err(e) => {
                    view.finish(id);
                    view.message(error_text(view.loc, &e), true);
                }
            }
        });
    }

    fn cancel(&self, id: u64) {
        if self.finish(id) {
            self.message(
                tr(
                    self.loc,
                    "已取消，文件未更改。",
                    "Cancelled. The file is unchanged.",
                ),
                false,
            );
        }
    }

    fn confirm(self: &Rc<Self>, id: u64, edit: Edit) {
        let Some(anchor) = self.refresh.upgrade().filter(|b| b.is_mapped()) else {
            self.cancel(id);
            return;
        };
        let loc = self.loc;
        let undo = matches!(edit, Edit::Undo(..));
        let heading = if undo {
            tr(loc, "撤销这次恢复？", "Undo this restore?")
        } else {
            tr(
                loc,
                "从快照恢复文件？",
                "Restore this file from the snapshot?",
            )
        };
        let extra = review_pane(loc, edit.diff(), &edit.description(loc));
        let dialog=libadwaita::AlertDialog::builder().heading(heading)
            .body(tr(loc,"只更改此文件。写入需要管理员授权，生效时间取决于系统何时重新加载配置。","Only this file changes. Administrator authorization is required. The settings take effect when the system reloads them."))
            .extra_child(&extra).build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "confirm",
            if undo {
                tr(loc, "授权撤销", "Authorize undo")
            } else {
                tr(loc, "授权恢复", "Authorize restore")
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        let once = RefCell::new(Some(edit));
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            let Some(edit) = once.take() else {
                return;
            };
            if response == "confirm"
                && !view.runtime.read_only_mode
                && view.coord.generation() == generation
                && view.refresh.upgrade().is_some_and(|b| b.is_mapped())
            {
                view.apply(id, edit);
            } else {
                view.cancel(id);
            }
        });
        dialog.present(Some(&anchor));
    }

    fn apply(self: &Rc<Self>, id: u64, edit: Edit) {
        let loc = self.loc;
        self.message(
            tr(
                loc,
                "正在请求授权并核对写入结果…",
                "Requesting authorization and verifying the result…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(&self.runtime,edit.commit(),move |result|{
            let Some(view)=weak.upgrade().filter(|v|v.gate.current(id)) else{return;};
            let (text,error)=match result {
                Ok(receipt)=>{
                    let restored=receipt.is_some();
                    *view.undo.borrow_mut()=receipt;
                    view.clear_diff();
                    let message=if restored{
                        tr(loc,"文件已恢复并核对。可撤销这次恢复，或重新比较快照。","File restored and verified. Undo this restore or compare the snapshot again.")
                    }else{
                        tr(loc,"已撤销恢复并核对文件。","Restore undone and file verified.")
                    };
                    (message,false)
                }
                Err(error)=>{
                    view.clear_diff();
                    (error_text(loc,&error),true)
                }
            };
            view.finish(id);
            view.message(text,error);
            view.coord.toast(&format_error_toast(text,loc));
        });
    }
}
