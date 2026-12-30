//! Confirmation is tied to a single reviewed object. Withdraw the old
//! dialog before replacing it and consume any response, including a
//! dismissal. No display text is ever parsed into an operation.

use super::*;
use libadwaita::prelude::*;

#[derive(Default)]
pub(super) struct Prompt(Rc<RefCell<Option<glib::WeakRef<libadwaita::AlertDialog>>>>);

impl Prompt {
    pub(super) fn withdraw(&self) {
        let pending = self.0.borrow_mut().take().and_then(|d| d.upgrade());
        if let Some(dialog) = pending
            && dialog.is_mapped()
        {
            dialog.force_close();
        }
    }

    pub(super) fn bind(
        &self,
        dialog: &libadwaita::AlertDialog,
        callback: impl FnOnce(&str) + 'static,
    ) {
        self.withdraw();
        *self.0.borrow_mut() = Some(dialog.downgrade());
        let weak = Rc::downgrade(&self.0);
        let callback = RefCell::new(Some(callback));
        dialog.connect_response(None, move |target, response| {
            let Some(once) = callback.borrow_mut().take() else {
                return;
            };
            let Some(slot) = weak.upgrade() else { return };
            let current = slot.borrow().as_ref().and_then(glib::WeakRef::upgrade);
            if current.as_ref() == Some(target) {
                slot.borrow_mut().take();
                once(response);
            }
        });
    }
}

pub(super) struct Details<'a> {
    pub(super) name: &'a str,
    pub(super) action: Option<CupsAction>,
    pub(super) job: Option<(u32, PrintJobState)>,
    pub(super) previous: Option<&'a str>,
    pub(super) restorable: bool,
}

impl<'a> From<&'a PrintRequest> for Details<'a> {
    fn from(request: &'a PrintRequest) -> Self {
        Self {
            name: request.name(),
            action: request.action(),
            job: request.job().map(|job| (job.id(), job.state())),
            previous: request.previous_default(),
            restorable: request.default_restorable(),
        }
    }
}

pub(super) struct Consent(glib::WeakRef<gtk4::CheckButton>);

impl Consent {
    pub(super) fn ready(&self) -> bool {
        self.0.upgrade().is_some_and(|check| check.is_active())
    }
}

fn identity(container: &gtk4::Box, label: &str, name: &str) {
    container.append(&caption(label));
    let value = caption(name);
    value.add_css_class("nd-user-content");
    container.append(&value);
}

pub(super) fn safe(loc: UiLocale, action: Option<CupsAction>) -> &'static str {
    if action.is_none() {
        tr(loc, "保留作业", "Keep job")
    } else {
        tr(loc, "取消", "Cancel")
    }
}

impl Details<'_> {
    pub(super) fn dialog(&self, loc: UiLocale, undo: bool) -> (libadwaita::AlertDialog, Consent) {
        let action = self.action;
        let extra = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
        identity(&extra, tr(loc, "本机队列", "Local queue"), self.name);
        if let Some((id, state)) = self.job {
            extra.append(&caption(&format!(
                "{} #{id} · {}",
                tr(loc, "我的作业", "My job"),
                copy::job_state(loc, state)
            )));
        }
        if action == Some(CupsAction::SetDefault) {
            if let Some(old) = self.previous {
                identity(
                    &extra,
                    tr(loc, "当前系统默认", "Current system default"),
                    old,
                );
            } else {
                extra.append(&caption(tr(
                    loc,
                    "当前没有系统默认打印机。",
                    "No system default printer is set.",
                )));
            }
            if !undo {
                extra.append(&caption(if self.restorable {
                    tr(loc,"两个队列均保持原状时可撤销。","Undo requires both queues to remain unchanged.")
                } else {
                    tr(loc,"无法自动恢复原有默认设置，此次更改不可撤销。","The previous default cannot be restored automatically. This change has no undo.")
                }));
            }
        }
        if undo {
            extra.append(&caption(tr(
                loc,
                "撤销后不再保留可重复执行的操作。",
                "Undo uses the last saved change. It cannot be replayed.",
            )));
        }
        let irreversible = !undo && action == Some(CupsAction::SetDefault) && !self.restorable;
        let label = if irreversible {
            tr(
                loc,
                "我了解更改影响其他账户且无法撤销，同意申请系统授权。",
                "I understand this affects other accounts, has no undo and requires system authorization.",
            )
        } else {
            copy::consent(loc, action)
        };
        let check = gtk4::CheckButton::new();
        check.set_child(Some(&caption(label)));
        check.update_property(&[gtk4::accessible::Property::Label(label)]);
        extra.append(&check);
        let heading = if undo {
            tr(loc, "撤销队列更改", "Undo queue change")
        } else {
            copy::title(loc, action)
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(copy::effect(loc, action, undo))
            .extra_child(&extra)
            .build();
        dialog.add_response("cancel", safe(loc, action));
        dialog.add_response("confirm", copy::title(loc, action));
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_enabled("confirm", false);
        dialog.set_response_appearance(
            "confirm",
            if action.is_none() || irreversible {
                libadwaita::ResponseAppearance::Destructive
            } else {
                libadwaita::ResponseAppearance::Suggested
            },
        );
        let weak = dialog.downgrade();
        check.connect_toggled(move |check| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("confirm", check.is_active());
            }
        });
        (dialog, Consent(check.downgrade()))
    }
}
