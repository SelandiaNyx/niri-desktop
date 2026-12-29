//! Bounded account rows and exact primary/supplementary membership pills.
//! Keep homogeneous flow widths and existing styling. No NSS lookup,
//! file access or privileged work on the GTK thread.

use super::super::super::identity_account::set_flow_children_unfocusable;
use super::{Accounts, CURATED_GROUPS, copy, format_shell_subtitle, format_user_row_title};
use crate::domains::{build_empty_state, build_list_row, clear_box_children, make_pill_button};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{AccountsOverview, GroupError, ManagedUserAccount, Membership};
use std::rc::Rc;

const PAGE_SIZE: usize = 6;

pub(super) fn group_button(
    loc: UiLocale,
    group: &str,
    name: &str,
    membership: Option<Membership>,
    error: Option<GroupError>,
) -> gtk4::Button {
    let member = matches!(
        membership,
        Some(Membership::Primary | Membership::Supplementary)
    );
    let button = make_pill_button(group, member);
    button.add_css_class("nd-user-content");
    let state = match membership {
        Some(Membership::Primary) => tr(loc, "主组", "Primary group"),
        Some(Membership::Supplementary) => tr(loc, "附加组成员", "Supplementary member"),
        Some(Membership::Absent) => tr(loc, "非成员", "Not a member"),
        None => tr(loc, "不可用", "Unavailable"),
    };
    let help = error.map_or_else(|| copy::effect(loc, group), |e| copy::error_text(loc, e));
    let label = format!("{name} · {group} · {state}");
    button.update_property(&[
        gtk4::accessible::Property::Label(&label),
        gtk4::accessible::Property::Description(help),
    ]);
    button.set_tooltip_text(Some(&format!("{state}\n{help}")));
    button.set_sensitive(
        error.is_none()
            && matches!(
                membership,
                Some(Membership::Absent | Membership::Supplementary)
            ),
    );
    button
}

impl Accounts {
    pub(super) fn render(self: &Rc<Self>) {
        let Some(list) = self.list.upgrade() else {
            return;
        };
        clear_box_children(&list);
        let Some(snapshot) = self.source.borrow().clone() else {
            return;
        };
        let users = snapshot.users();
        let loc = self.loc;
        if users.is_empty() {
            list.append(&build_empty_state(
                "system-users-symbolic",
                tr(loc, "没有符合条件的本地账户", "No eligible local accounts"),
                tr(
                    loc,
                    "服务账户、远程账户和禁止登录的账户不在此处管理。",
                    "Service, remote and non-login accounts are excluded.",
                ),
            ));
            return;
        }
        let count = users.len().div_ceil(PAGE_SIZE);
        let page = self.page.get().min(count - 1);
        self.page.set(page);
        for user in users.iter().skip(page * PAGE_SIZE).take(PAGE_SIZE) {
            list.append(&self.row(user, &snapshot));
        }
        if count > 1 {
            let pager = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            pager.set_halign(gtk4::Align::Center);
            for (target, caption, enabled) in [
                (
                    page.saturating_sub(1),
                    tr(loc, "上一页", "Previous"),
                    page > 0,
                ),
                (page + 1, tr(loc, "下一页", "Next"), page + 1 < count),
            ] {
                let button = make_pill_button(caption, false);
                button.set_sensitive(enabled);
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(state) = weak.upgrade().filter(|s| !s.busy.get()) {
                        state.page.set(target);
                        state.render();
                    }
                });
                pager.append(&button);
                if target <= page {
                    pager.append(&gtk4::Label::new(Some(&format!("{} / {count}", page + 1))));
                }
            }
            list.append(&pager);
        }
    }

    fn row(self: &Rc<Self>, user: &ManagedUserAccount, snapshot: &AccountsOverview) -> gtk4::Box {
        let pills = pill_flow();
        for &group in CURATED_GROUPS {
            let membership = snapshot.membership(&user.username, group).ok();
            let add = membership == Some(Membership::Absent);
            let error = snapshot.check(&user.username, group, add).err();
            let button = group_button(self.loc, group, &user.username, membership, error);
            if error.is_none() {
                let weak = Rc::downgrade(self);
                let username = user.username.clone();
                let ticket = self.epoch.get();
                button.connect_clicked(move |button| {
                    let Some(state) = weak.upgrade().filter(|s| s.ready(ticket) && !s.busy.get())
                    else {
                        return;
                    };
                    let Some(source) = state.source.borrow().clone() else {
                        return;
                    };
                    match source.review(&username, group, add) {
                        Ok(review) => state.confirm(button, review, false),
                        Err(error) => state.message(copy::error_text(state.loc, error), true),
                    }
                });
            }
            pills.insert(&button, -1);
        }
        account_row(user, &pills)
    }
}

pub(super) fn account_row(user: &ManagedUserAccount, pills: &gtk4::FlowBox) -> gtk4::Box {
    let title = format_user_row_title(&user.username, user.uid);
    let shell = format_shell_subtitle(&user.shell);
    let row = build_list_row(
        Some("avatar-default-symbolic"),
        &title,
        shell.as_deref(),
        false,
    );
    row.title.add_css_class("nd-user-content");
    if let Some(label) = row.subtitle.as_ref() {
        label.add_css_class("nd-user-content");
    }
    set_flow_children_unfocusable(pills);
    let column = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    column.append(&row.root);
    column.append(pills);
    column
}

pub(super) fn pill_flow() -> gtk4::FlowBox {
    // A common column width prevents GTK from underestimating the last
    // line and overlapping the following account or fingerprint controls.
    gtk4::FlowBox::builder()
        .homogeneous(true)
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(4)
        .column_spacing(4)
        .row_spacing(4)
        .halign(gtk4::Align::Fill)
        .build()
}
