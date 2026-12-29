//! One confirmation for one immutable membership transition. Critical
//! grants and revocations require an extra acknowledgement. Replayed,
//! unmounted or obsolete dialogs cannot invoke a helper. Undo is subject
//! to the same authorization, identity and postcondition checks.

use super::{Accounts, copy, format_group_confirm_body};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{GroupError, GroupReview};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn confirmation(
    loc: UiLocale,
    prompt: &str,
    group: &str,
    undo: bool,
) -> (libadwaita::AlertDialog, gtk4::CheckButton) {
    let heading = if undo {
        tr(
            loc,
            "撤销上次用户组修改？",
            "Undo the last membership change?",
        )
    } else {
        tr(loc, "修改用户组权限？", "Change group access?")
    };
    let child = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let summary = gtk4::Label::builder()
        .label(prompt)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.)
        .max_width_chars(37)
        .build();
    summary.set_css_classes(&["nd-user-content", "nd-inset"]);
    child.append(&summary);
    let hint=gtk4::Label::builder().label(tr(loc,
        "授权时会核对账户。已有进程可能保留原权限，请在下次登录后核对。",
        "Authorization verifies the account. Existing processes can keep previous access. Check again after signing in."))
        .wrap(true).xalign(0.).max_width_chars(38).build();
    hint.add_css_class("nd-caption");
    child.append(&hint);
    let acknowledgement = gtk4::CheckButton::new();
    let caption = tr(
        loc,
        "我已核对目标账户，并了解这项权限的影响。",
        "I checked the account and understand the effect of this access.",
    );
    let label = gtk4::Label::builder()
        .label(caption)
        .wrap(true)
        .xalign(0.)
        .max_width_chars(32)
        .build();
    acknowledgement.set_child(Some(&label));
    acknowledgement.update_property(&[gtk4::accessible::Property::Label(caption)]);
    let sensitive = copy::sensitive(group);
    acknowledgement.set_visible(sensitive);
    child.append(&acknowledgement);
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(copy::effect(loc, group))
        .extra_child(&child)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("confirm", tr(loc, "继续授权", "Authorize"));
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance(
        "confirm",
        if sensitive {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    if sensitive {
        dialog.set_response_enabled("confirm", false);
        let weak = dialog.downgrade();
        acknowledgement.connect_toggled(move |item| {
            if let Some(dialog) = weak.upgrade() {
                dialog.set_response_enabled("confirm", item.is_active());
            }
        });
    }
    (dialog, acknowledgement)
}

impl Accounts {
    pub(super) fn confirm(self: &Rc<Self>, button: &gtk4::Button, review: GroupReview, undo: bool) {
        if !button.is_sensitive()
            || !button.is_mapped()
            || !self
                .source
                .borrow()
                .as_ref()
                .is_some_and(|s| review.valid_for(s))
        {
            return;
        }
        let Some(epoch) = self.begin() else { return };
        let loc = self.loc;
        let question =
            format_group_confirm_body(loc, review.username(), review.group(), review.add());
        let prompt = format!(
            "{question}\nUID {}   ·   GID {}",
            review.uid(),
            review.gid()
        );
        let (dialog, check) = confirmation(loc, &prompt, review.group(), undo);
        let needs_ack = copy::sensitive(review.group());
        let check = check.downgrade();
        let anchor = button.downgrade();
        let weak = Rc::downgrade(self);
        let slot = RefCell::new(Some(review));
        dialog.connect_response(None, move |_, response| {
            let Some(state) = weak.upgrade().filter(|s| s.ready(epoch)) else {
                return;
            };
            let Some(review) = slot.take() else {
                return;
            };
            if response != "confirm"
                || state.runtime.read_only_mode
                || !anchor.upgrade().is_some_and(|b| b.is_mapped())
                || (needs_ack && !check.upgrade().is_some_and(|b| b.is_active()))
                || !state
                    .source
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| review.valid_for(s))
            {
                state.finish();
                return;
            }
            state.commit(review, undo, epoch);
        });
        dialog.present(Some(button));
    }

    fn commit(self: &Rc<Self>, review: GroupReview, undo: bool, epoch: u64) {
        let loc = self.loc;
        self.message(
            tr(
                loc,
                "授权后将核对用户组变更…",
                "Waiting for authorization and membership verification…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        let username = review.username().to_owned();
        let group = review.group().to_owned();
        let add = review.add();
        self.coord
            .spawn_scoped(&self.runtime, review.apply(), move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.ready(epoch)) else {
                    return;
                };
                match result {
                    Ok(updated) => {
                        state.source.replace(Some(updated.snapshot));
                        state.undo.replace(if undo { None } else { updated.undo });
                        state.finish();
                        let action = if add {
                            tr(loc, "已加入", "Joined")
                        } else {
                            tr(loc, "已移出", "Left")
                        };
                        let verified = tr(
                            loc,
                            "已核对本机记录。新权限通常在下次登录后生效。",
                            "Local records verified. Changes usually apply at next sign-in.",
                        );
                        state.message(&format!("{username} · {action} {group}\n{verified}"), false);
                    }
                    Err(GroupError::Cancelled) => {
                        state.finish();
                        state.message(copy::error_text(loc, GroupError::Cancelled), false);
                    }
                    Err(error) => {
                        // A partial/late write cannot generate an undo receipt.
                        // Discard the old revision and independently read again.
                        state.source.replace(None);
                        state.undo.replace(None);
                        state.busy.set(false);
                        state.reload(Some(error));
                    }
                }
            });
    }
}
