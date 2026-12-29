//! Render a separate, persistent kmod policy. The switch tracks reviewed
//! bytes only and never implies that cameras, calls or the driver were stopped.

use super::*;
use crate::domains::config_write_error_text;
use niridesk_sys::os_convergence::{
    CAMERA_BLOCK_MODPROBE_PATH, CameraEdit, CameraPolicy, CameraRule,
};
use std::cell::RefCell;

fn label(loc: UiLocale, rule: CameraRule) -> &'static str {
    match rule {
        CameraRule::Absent => tr(loc, "规则文件不存在", "Rule file absent"),
        CameraRule::Inactive => tr(
            loc,
            "已保留文件，本规则不限制加载",
            "File retained without a restriction",
        ),
        CameraRule::Restricted => tr(
            loc,
            "已配置限制，不会停止当前设备",
            "Restriction configured. Live devices are unaffected.",
        ),
        CameraRule::Custom => tr(
            loc,
            "文件含自定义内容，保留为只读",
            "Custom file preserved as read-only",
        ),
    }
}

fn review_text(loc: UiLocale, old: CameraRule, new: CameraRule) -> String {
    let impact = if new == CameraRule::Restricted {
        tr(
            loc,
            "限制全系统后续通过 modprobe 加载 uvcvideo，可能影响其他用户的 USB 摄像头。已加载的驱动、内置驱动和其他类型摄像头仍可能可用。",
            "Restrict future uvcvideo loads through modprobe for all users. Loaded or built-in drivers and other camera types may remain usable.",
        )
    } else {
        tr(
            loc,
            "移除此规则对所有用户的限制。不会主动加载驱动或开启摄像头，其他规则仍然适用。",
            "Remove this restriction for all users. No driver will be loaded or camera activated. Other rules still apply.",
        )
    };
    format!(
        "{CAMERA_BLOCK_MODPROBE_PATH}\n\n{} → {}\n\n{impact}",
        label(loc, old),
        label(loc, new)
    )
}

struct Session {
    loc: UiLocale,
    coord: DomainCoordinator,
    runtime: StudioRuntime,
    switch: glib::WeakRef<gtk4::Switch>,
    undo: glib::WeakRef<gtk4::Button>,
    status: Option<glib::WeakRef<gtk4::Label>>,
    policy: RefCell<Option<CameraPolicy>>,
    busy: Cell<bool>,
    rendering: Cell<bool>,
    generation: Cell<u64>,
}

impl Session {
    fn display(&self, message: &str) {
        if let Some(status) = self.status.as_ref().and_then(glib::WeakRef::upgrade) {
            status.set_text(message);
            status.set_tooltip_text(Some(message));
        }
    }

    fn render(&self) {
        let data = self.policy.borrow();
        let policy = data.as_ref();
        let active = policy.is_some_and(|doc| doc.current() == CameraRule::Restricted);
        let next = if active {
            CameraEdit::Lift
        } else {
            CameraEdit::Restrict
        };
        let ready = !self.busy.get() && !self.runtime.read_only_mode;
        let available = policy.is_some_and(|doc| doc.preview(next).is_some());
        if let Some(switch) = self.switch.upgrade() {
            self.rendering.set(true);
            switch.set_active(active);
            switch.set_state(active);
            self.rendering.set(false);
            switch.set_sensitive(ready && available);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_sensitive(
                ready && policy.is_some_and(|doc| doc.preview(CameraEdit::Undo).is_some()),
            );
        }
        let loc = self.loc;
        self.display(match policy {
            None => tr(
                loc,
                "无法读取规则，请检查权限后刷新",
                "Rule unavailable. Check permissions and refresh.",
            ),
            Some(doc) if doc.read_only() && doc.current() != CameraRule::Custom => tr(
                loc,
                "文件权限或归属异常，仅供查看",
                "Unexpected permissions or ownership. Read-only.",
            ),
            Some(doc) if !available && !doc.read_only() => tr(
                loc,
                "开机加载规则冲突或无法核实，暂不能限制",
                "The boot module policy conflicts or cannot be verified.",
            ),
            Some(doc) => label(loc, doc.current()),
        });
    }

    fn reload(self: &Rc<Self>) {
        if self.runtime.read_only_mode || self.busy.replace(true) {
            return;
        }
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        self.render();
        self.display(tr(self.loc, "正在核对规则…", "Checking rule…"));
        let this = Rc::clone(self);
        self.coord
            .spawn_scoped(&self.runtime, CameraPolicy::load(), move |result| {
                if this.generation.get() == generation {
                    this.busy.set(false);
                    *this.policy.borrow_mut() = result.ok();
                    this.render();
                }
            });
    }

    fn review(self: &Rc<Self>, edit: CameraEdit) {
        // GTK may animate the handle before emitting state-set. Put it back
        // immediately even on dismissal, stale callbacks or invalid edits.
        self.render();
        if self.runtime.read_only_mode || self.busy.get() {
            return;
        }
        let Some(policy) = self.policy.borrow().clone() else {
            return;
        };
        let Some(after) = policy.preview(edit) else {
            return;
        };
        let Some(anchor) = self.switch.upgrade() else {
            return;
        };
        let expected = self.generation.get();
        let loc = self.loc;
        let this = Rc::clone(self);
        confirm_destructive(
            Some(&anchor),
            tr(
                loc,
                "确认 USB 摄像头加载规则",
                "Review USB camera loading rule",
            ),
            &review_text(loc, policy.current(), after),
            if edit == CameraEdit::Undo {
                tr(loc, "撤销更改", "Undo change")
            } else {
                tr(loc, "保存规则", "Save rule")
            },
            move || {
                if this.switch.upgrade().is_none()
                    || this.generation.get() != expected
                    || this.busy.replace(true)
                {
                    return;
                }
                this.render();
                this.display(tr(
                    loc,
                    "正在等待授权并核对文件…",
                    "Authorizing and checking the file…",
                ));
                let done = Rc::clone(&this);
                this.coord.spawn_scoped(
                    &this.runtime,
                    async move { policy.apply(edit).await },
                    move |result| {
                        done.busy.set(false);
                        done.coord.toast(match &result {
                            Ok(()) => tr(
                                loc,
                                "已核对规则文件，运行中的驱动未变。",
                                "Rule file verified. Running drivers are unchanged.",
                            ),
                            Err(error) => config_write_error_text(loc, error),
                        });
                        done.reload();
                    },
                );
            },
        );
    }
}

pub(super) fn build(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let list = build_list();
    let row = build_list_row(
        Some("camera-disabled-symbolic"),
        tr(
            loc,
            "限制以后加载 USB 摄像头驱动",
            "Restrict future USB camera driver loads",
        ),
        Some(tr(
            loc,
            "仅预览，不读取或修改系统规则",
            "Preview only. No system rules read or changed.",
        )),
        false,
    );
    let switch = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .sensitive(false)
        .build();
    set_pointer(&switch);
    switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[row
        .title
        .upcast_ref()])]);
    let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo.set_sensitive(false);
    row.trailing.append(&undo);
    row.trailing.append(&switch);
    list.append(&row.root);
    let session = Rc::new(Session {
        loc,
        coord: coord.clone(),
        runtime: runtime.clone(),
        switch: switch.downgrade(),
        undo: undo.downgrade(),
        status: row.subtitle.as_ref().map(ObjectExt::downgrade),
        policy: RefCell::new(None),
        busy: Cell::new(false),
        rendering: Cell::new(false),
        generation: Cell::new(0),
    });
    let context = Rc::clone(&session);
    switch.connect_state_set(move |_, active| {
        if context.rendering.get() {
            return glib::Propagation::Proceed;
        }
        context.review(if active {
            CameraEdit::Restrict
        } else {
            CameraEdit::Lift
        });
        glib::Propagation::Stop
    });
    let context = Rc::clone(&session);
    undo.connect_clicked(move |_| context.review(CameraEdit::Undo));
    (list, Rc::new(move || session.reload()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn camera_review_identifies_the_exact_file_and_direction_in_each_locale() {
        for loc in UiLocale::ALL {
            for (old, new) in [
                (CameraRule::Absent, CameraRule::Restricted),
                (CameraRule::Restricted, CameraRule::Inactive),
                (CameraRule::Restricted, CameraRule::Absent),
            ] {
                let body = review_text(loc, old, new);
                assert!(body.contains(CAMERA_BLOCK_MODPROBE_PATH));
                assert!(body.contains(&format!("{} → {}", label(loc, old), label(loc, new))));
            }
        }
    }
}
