//! Local account list and per-session membership undo. Public account
//! snapshots are read on workers. Only confirmed, revision-bound reviews
//! can enter the backend. Account refresh never resets locale drafts.

mod actions;
mod copy;
mod rows;
#[cfg(test)]
mod tests;

use super::sanitize::{
    MAX_GROUP_CHARS, MAX_SHELL_CHARS, MAX_USERNAME_CHARS, sanitize_display_text,
    sanitize_field_or_fallback,
};
use crate::domains::{DomainCoordinator, build_list, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
pub(super) use niridesk_sys::os_convergence::MANAGED_DESKTOP_GROUPS as CURATED_GROUPS;
use niridesk_sys::os_convergence::{AccountError, AccountsOverview, GroupError, GroupReview};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(super) fn format_user_row_title(username: &str, uid: u32) -> String {
    let safe_user = sanitize_field_or_fallback(username, MAX_USERNAME_CHARS);
    format!("{safe_user} (UID {uid})")
}

pub(super) fn format_shell_subtitle(shell: &str) -> Option<String> {
    let safe = sanitize_display_text(shell, MAX_SHELL_CHARS);
    if safe.is_empty() { None } else { Some(safe) }
}

pub(super) fn format_group_confirm_body(
    loc: UiLocale,
    username: &str,
    group: &str,
    add: bool,
) -> String {
    let safe_user = sanitize_field_or_fallback(username, MAX_USERNAME_CHARS);
    let safe_group = sanitize_field_or_fallback(group, MAX_GROUP_CHARS);
    match loc {
        UiLocale::ZhCn => {
            if add {
                format!("确认将账户 {safe_user} 加入用户组 {safe_group}？")
            } else {
                format!("确认将账户 {safe_user} 移出用户组 {safe_group}？")
            }
        }
        UiLocale::EnUs => {
            if add {
                format!("Add user {safe_user} to group {safe_group}?")
            } else {
                format!("Remove user {safe_user} from group {safe_group}?")
            }
        }
    }
}

struct Accounts {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    generation: u64,
    source: RefCell<Option<AccountsOverview>>,
    undo: RefCell<Option<GroupReview>>,
    page: Cell<usize>,
    epoch: Cell<u64>,
    busy: Cell<bool>,
    list: glib::WeakRef<gtk4::Box>,
    status: glib::WeakRef<gtk4::Label>,
    undo_btn: glib::WeakRef<gtk4::Button>,
}

impl Accounts {
    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }

    fn begin(&self) -> Option<u64> {
        if self.runtime.read_only_mode
            || self.busy.get()
            || self.generation != self.coord.generation()
        {
            return None;
        }
        let next = self.epoch.get().checked_add(1)?;
        self.epoch.set(next);
        self.busy.set(true);
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(false);
        }
        if let Some(undo) = self.undo_btn.upgrade() {
            undo.set_sensitive(false);
        }
        Some(next)
    }

    fn ready(&self, version: u64) -> bool {
        self.epoch.get() == version
            && self.generation == self.coord.generation()
            && self.list.upgrade().is_some()
    }

    fn finish(self: &Rc<Self>) {
        self.busy.set(false);
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(!self.runtime.read_only_mode);
        }
        if let Some(undo) = self.undo_btn.upgrade() {
            let visible = self.undo.borrow().is_some();
            undo.set_visible(visible);
            undo.set_sensitive(visible && !self.runtime.read_only_mode);
        }
        self.render();
    }

    fn reload(self: &Rc<Self>, report: Option<GroupError>) {
        let Some(ticket) = self.begin() else { return };
        self.message(
            tr(
                self.loc,
                "正在核对本地账户和用户组…",
                "Checking local accounts and groups…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async {
                tokio::task::spawn_blocking(AccountsOverview::open)
                    .await
                    .unwrap_or(Err(GroupError::Policy(AccountError::Unreadable)))
            },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.ready(ticket)) else {
                    return;
                };
                let error = result.as_ref().err().copied().or(report);
                let snapshot = result.ok();
                if !snapshot.as_ref().is_some_and(|current| {
                    state
                        .undo
                        .borrow()
                        .as_ref()
                        .is_some_and(|undo| undo.valid_for(current))
                }) {
                    state.undo.replace(None);
                }
                state.source.replace(snapshot);
                state.finish();
                if let Some(e) = error {
                    state.message(copy::error_text(state.loc, e), true);
                } else if state
                    .source
                    .borrow()
                    .as_ref()
                    .is_some_and(|s| !s.helper_available())
                {
                    state.message(
                        copy::error_text(state.loc, GroupError::MissingHelper),
                        false,
                    );
                } else {
                    state.message(copy::hint(state.loc), false);
                }
            },
        );
    }
}

/// Pure widget construction. The account section can render before
/// any local read and stays usable in the absence of an installed helper.
fn account_widgets(loc: UiLocale) -> (gtk4::Box, gtk4::Label, gtk4::Button, gtk4::Box) {
    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let status = gtk4::Label::builder()
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(60)
        .hexpand(true)
        .build();
    status.set_css_classes(&["nd-caption", "nd-user-content"]);
    let undo = make_pill_button(
        tr(loc, "撤销上次用户组修改", "Undo last group change"),
        false,
    );
    undo.set_halign(gtk4::Align::Start);
    undo.set_visible(false);
    undo.set_sensitive(false);
    let list = build_list();
    root.append(&status);
    root.append(&undo);
    root.append(&list);
    (root, status, undo, list)
}

pub(super) fn build_users_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let (root, status, undo, list) = account_widgets(loc);
    let state = Rc::new(Accounts {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        generation: coord.generation(),
        source: RefCell::default(),
        undo: RefCell::default(),
        page: Cell::new(0),
        epoch: Cell::new(0),
        busy: Cell::new(false),
        list: list.downgrade(),
        status: status.downgrade(),
        undo_btn: undo.downgrade(),
    });
    let weak = Rc::downgrade(&state);
    undo.connect_clicked(move |button| {
        let Some(state) = weak.upgrade() else {
            return;
        };
        let review = state.undo.borrow().clone();
        if let Some(review) = review {
            state.confirm(button, review, true);
        }
    });
    if runtime.read_only_mode {
        list.set_sensitive(false);
        state.message(
            tr(
                loc,
                "只读预览，未读取本地账户。",
                "Read-only preview. Local accounts were not queried.",
            ),
            false,
        );
    }
    (root, Rc::new(move || state.reload(None)))
}
