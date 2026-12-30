//! Shared lease for a single capacity or removable-media request. A
//! missing or unmapped button cannot start work after a confirmation.
//! Dropping a dialog or callback releases its local busy flag.

use super::*;
use libadwaita::prelude::*;
use niridesk_sys::system_ops::storage_and_packages::StorageIssue;

pub(super) struct Request {
    pub ctx: Context,
    button: glib::WeakRef<gtk4::Button>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.ctx.busy.set(false);
        if !self.ctx.current() {
            return;
        }
        if let Some(btn) = self.button.upgrade() {
            btn.set_sensitive(true);
        }
        if let Some(btn) = self.ctx.button.upgrade() {
            btn.set_sensitive(true);
        }
    }
}

impl Request {
    pub fn begin(ctx: &Context, button: &gtk4::Button) -> Option<Rc<Self>> {
        if ctx.rt.read_only_mode
            || !ctx.current()
            || !button.is_mapped()
            || !button.is_sensitive()
            || ctx.busy.replace(true)
        {
            return None;
        }
        button.set_sensitive(false);
        if let Some(btn) = ctx.button.upgrade() {
            btn.set_sensitive(false);
        }
        Some(Rc::new(Self {
            ctx: ctx.clone(),
            button: button.downgrade(),
        }))
    }

    pub fn active(&self) -> bool {
        self.ctx.current()
            && !self.ctx.rt.read_only_mode
            && self.button.upgrade().is_some_and(|b| b.is_mapped())
    }

    pub fn choose(
        self: &Rc<Self>,
        dialog: libadwaita::AlertDialog,
        run: impl FnOnce(Rc<Self>, &str) + 'static,
    ) {
        if !self.active() {
            return;
        }
        let Some(root) = self
            .button
            .upgrade()
            .and_then(|b| b.root())
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let held = Rc::clone(self);
        dialog.choose(Some(&root), gtk4::gio::Cancellable::NONE, move |answer| {
            if answer != "cancel" && held.active() {
                run(held, answer.as_str());
            }
        });
    }

    pub fn finish(self: Rc<Self>, note: &str, refresh: bool) {
        if !self.ctx.current() {
            return;
        }
        self.ctx.show(note);
        let update = self.ctx.refresh.upgrade().and_then(|s| s.borrow().clone());
        // The caller transfers the decision lease to this callback.
        // Invalidate old buttons before a new passive inventory arrives.
        drop(self);
        if refresh && let Some(update) = update {
            update();
        }
    }

    pub fn failed(self: Rc<Self>, issue: StorageIssue) {
        use StorageIssue::*;
        let loc = self.ctx.loc;
        let note = match issue {
            Protected => tr(
                loc,
                "该分区由系统管理、存在其他挂载点或无法安全识别，已停止操作。",
                "This volume is managed, has other mounts or could not be verified. No action taken.",
            ),
            Changed => tr(
                loc,
                "设备或挂载已变更，已停止操作并更新列表。",
                "The device or mount changed. Stopped and refreshed the list.",
            ),
            Unavailable => tr(
                loc,
                "无法核查设备、挂载信息或本机磁盘服务。",
                "Device, mount information or local disk service unavailable.",
            ),
            Unconfirmed => tr(
                loc,
                "无法确认操作结果，正在重新核查挂载状态。请勿直接拔出设备。",
                "Result unconfirmed. Rechecking mounts. Keep the device connected.",
            ),
            Rejected => tr(
                loc,
                "系统未完成请求，设备可能正在使用或需要授权。",
                "The request did not complete. The device may be busy or need authorization.",
            ),
        };
        self.finish(note, matches!(issue, Changed | Unconfirmed | Rejected));
    }
}

pub(super) fn dialog(
    loc: UiLocale,
    heading: &str,
    detail: &str,
    target: &str,
) -> libadwaita::AlertDialog {
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(detail)
        .build();
    let label = gtk4::Label::new(Some(target));
    label.add_css_class("nd-user-content");
    label.set_wrap(true);
    label.set_wrap_mode(pango::WrapMode::Char);
    label.set_max_width_chars(40);
    dialog.set_extra_child(Some(&label));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}
