//! Selected installation and its effective permissions. Completions replace
//! the presentation atomically. Buttons always refer to the review that built
//! the visible inspector, never to a later selection with the same app ID.

mod header_actions;
mod permissions_grid;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAppInfo, FlatpakError, FlatpakPermissions, FlatpakReview};
use std::rc::Rc;

use super::View;
use super::helpers::note;
use crate::domains::clear_box_children;

pub(super) struct Details<'a> {
    pub app: &'a FlatpakAppInfo,
    pub permissions: &'a FlatpakPermissions,
    pub can_reset: bool,
    pub editable: bool,
    pub redo: Option<bool>,
    pub peer_count: usize,
}

impl View {
    pub(super) fn render_review(self: &Rc<Self>, review: Rc<FlatpakReview>) {
        if self.selected.borrow().as_ref() != Some(review.app()) {
            return;
        }
        *self.review.borrow_mut() = Some(review.clone());
        self.render_details(&Details {
            app: review.app(),
            permissions: review.permissions(),
            editable: review.editable(),
            can_reset: review.can_reset(),
            redo: review.undo_is_redo(),
            peer_count: review.peers().len(),
        });
    }

    pub(super) fn render_details(self: &Rc<Self>, data: &Details<'_>) {
        let Some(host) = self.inspector.upgrade() else {
            return;
        };
        clear_box_children(&host);
        let loc = self.loc;
        host.append(&header_actions::build_app_header_card(self, data));
        if !data.editable {
            host.append(&note(tr(loc,"无法安全保存此应用的自定义权限。仍可查看生效的权限。","The custom settings cannot be edited safely. You can still inspect effective permissions.")));
        } else if data.peer_count > 1 {
            let n = data.peer_count;
            let msg = match loc {
                UiLocale::ZhCn => format!("权限更改会影响当前用户的全部 {n} 个同名安装。"),
                UiLocale::EnUs => {
                    format!("Changes affect all {n} installations of this app for your account.")
                }
            };
            host.append(&note(&msg));
        }
        host.append(&permissions_grid::grid(self, data));
        for (title, raw) in [
            (
                tr(loc, "实际生效的权限", "Effective permissions"),
                &data.permissions.raw_effective,
            ),
            (
                tr(loc, "本人设置的权限", "My permission overrides"),
                &data.permissions.raw_overrides,
            ),
        ] {
            if !raw.is_empty() {
                host.append(&permissions_grid::disclosure(title, raw))
            }
        }
    }
}

pub(super) fn error_text(error: FlatpakError, loc: UiLocale) -> &'static str {
    use FlatpakError::*;
    match error {
        Missing => tr(
            loc,
            "缺少所需的系统工具，请刷新安装列表。",
            "A required system tool is missing. Refresh the app list.",
        ),
        Unsupported => tr(
            loc,
            "无法核实安装来源或所选权限，请刷新后重新选择。",
            "The installation or permission could not be verified. Refresh and select it again.",
        ),
        Unavailable => tr(
            loc,
            "未能读取安装信息，请刷新后重试。",
            "Installation details are unavailable. Refresh to retry.",
        ),
        Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Denied => tr(
            loc,
            "未获授权或系统工具无法执行，请核实权限后重试。",
            "Authorization or execution failed. Check permissions and retry.",
        ),
        Timeout => tr(
            loc,
            "操作超时，请先刷新并核实当前状态。",
            "The operation timed out. Refresh and check the current state.",
        ),
        Failed => tr(
            loc,
            "命令未成功完成，请核实当前状态后重试。",
            "The command failed. Check the current state before retrying.",
        ),
        Changed => tr(
            loc,
            "安装或权限已变化，请核对刷新后的状态再操作。",
            "The installation or permissions changed. Check the refreshed state before trying again.",
        ),
        Busy => tr(
            loc,
            "其他操作正在保存设置，请稍后重试。",
            "Another change is being saved. Try again shortly.",
        ),
        UnsafeOverride => tr(
            loc,
            "无法安全备份或修改此应用的权限，请刷新。",
            "Unable to back up or change these permissions safely. Refresh to retry.",
        ),
        CannotUndo => tr(
            loc,
            "上次快照已失效，未覆盖现有设置。",
            "The last snapshot no longer matches. Current settings were preserved.",
        ),
        Readback => tr(
            loc,
            "未能核实结果，请刷新并检查状态，避免重复操作。",
            "The result could not be verified. Refresh and check before repeating the action.",
        ),
        RolledBack => tr(
            loc,
            "未能核实权限变化，已恢复原来的设置。",
            "The permission change could not be verified. Previous settings were restored.",
        ),
        Partial => tr(
            loc,
            "仅部分安装位置完成了更新，请刷新并核对各版本。",
            "Only some installations finished updating. Refresh and check their versions.",
        ),
    }
}
