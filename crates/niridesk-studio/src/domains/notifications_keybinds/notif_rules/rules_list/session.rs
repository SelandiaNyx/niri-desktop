//! Bind the rule list to its exact SQLite revision. GTK retains small
//! handles and renders one page. Editing, raw-row reconstruction, opening
//! SQLite and undo all run off the main loop. A failed shell reload never
//! asks the user to save the same change twice.

use std::cell::{Cell, RefCell};
use std::io::ErrorKind;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::system_ops::notification_rules::NotificationRulesSnapshot as Snapshot;
use niridesk_sys::{
    NotificationRule, NotificationRuleEngine, StateStore, SystemOpsError, default_state_db_path,
};

use super::super::helpers::{format_persist_feedback_message, rule_action_label};
use super::NotifRulesUi;
use super::row_actions::{delete_rule_by_id, toggle_rule_by_id};
use super::sanitize::{RuleListCtx, sanitize_rule_display_text};
use crate::domains::{confirm_destructive, make_pill_button};

const PAGE_SIZE: usize = 24;

pub(super) struct Session {
    pub(super) source: RefCell<Option<Snapshot>>,
    pub(super) generation: Cell<u64>,
    page: Cell<usize>,
    stale: Cell<bool>,
    form: glib::WeakRef<gtk4::Box>,
    list: glib::WeakRef<gtk4::Box>,
    message: glib::WeakRef<gtk4::Label>,
    reload: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
}

impl Session {
    pub(super) fn new(ui: &NotifRulesUi<'_>, loc: UiLocale) -> Self {
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let reload = make_pill_button(tr(loc, "重新载入", "Reload"), false);
        let undo = make_pill_button(tr(loc, "撤销上次修改", "Undo last change"), false);
        bar.append(&reload);
        bar.append(&undo);
        let message = gtk4::Label::new(None);
        message.set_xalign(0.0);
        message.set_wrap(true);
        message.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        message.add_css_class("nd-caption");
        ui.body.insert_child_after(&bar, Some(ui.rules_status_lbl));
        ui.body.insert_child_after(&message, Some(&bar));
        Self {
            source: RefCell::default(),
            generation: Cell::new(0),
            page: Cell::new(0),
            stale: Cell::new(false),
            form: ui.form.downgrade(),
            list: ui.rules_list_box.downgrade(),
            message: message.downgrade(),
            reload: reload.downgrade(),
            undo: undo.downgrade(),
        }
    }

    pub(super) fn page_range(&self, total: usize) -> Range<usize> {
        let last = total.saturating_sub(1) / PAGE_SIZE;
        let page = self.page.get().min(last);
        self.page.set(page);
        let start = page * PAGE_SIZE;
        start..(start + PAGE_SIZE).min(total)
    }

    fn show(&self, text: &str, error: bool) {
        if let Some(label) = self.message.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    fn availability(&self, writable: bool, ro: bool, busy: bool) {
        if let Some(form) = self.form.upgrade() {
            form.set_sensitive(writable);
        }
        if let Some(list) = self.list.upgrade() {
            list.set_sensitive(writable || ro);
        }
        if let Some(reload) = self.reload.upgrade() {
            reload.set_sensitive(!ro && !busy);
        }
        if let Some(undo) = self.undo.upgrade() {
            undo.set_sensitive(
                writable
                    && self
                        .source
                        .borrow()
                        .as_ref()
                        .is_some_and(|s| s.undo_rules().is_some()),
            );
        }
    }
}

pub(super) enum Edit {
    Add(Box<NotificationRule>),
    Toggle(String, bool),
    Move(String, fn(&mut [NotificationRule], &str) -> bool),
    Delete(String),
}

enum Job {
    Open,
    Reload,
    Save(Snapshot, Edit),
    Undo(Snapshot),
}

impl Job {
    fn apply(
        self,
        store: &mut StateStore,
        legacy: &std::path::Path,
    ) -> Result<Snapshot, SystemOpsError> {
        match self {
            Self::Open | Self::Reload => Snapshot::open(store, Some(legacy)),
            Self::Undo(snapshot) => snapshot.undo(store),
            Self::Save(snapshot, edit) => {
                let mut next = snapshot.rules().to_vec();
                let found = match edit {
                    Edit::Add(item) => {
                        next.push(*item);
                        true
                    }
                    Edit::Toggle(id, enabled) => toggle_rule_by_id(&mut next, &id, enabled),
                    Edit::Move(id, mutate) => mutate(&mut next, &id),
                    Edit::Delete(id) => delete_rule_by_id(&mut next, &id),
                };
                if !found {
                    return Err(SystemOpsError::Io(ErrorKind::AlreadyExists.into()));
                }
                snapshot.save(store, &next)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Changed,
    Invalid,
    Unavailable,
}

impl Failure {
    fn classify(error: SystemOpsError) -> Self {
        match error {
            SystemOpsError::Io(e) if e.kind() == ErrorKind::AlreadyExists => Self::Changed,
            SystemOpsError::Validation(_) | SystemOpsError::Json(_) => Self::Invalid,
            _ => Self::Unavailable,
        }
    }

    fn text(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Changed => tr(
                loc,
                "通知规则已在别处修改。请重新载入并核对。",
                "Rules changed elsewhere. Reload and review them.",
            ),
            Self::Invalid => tr(
                loc,
                "规则格式或内容无效，请核对后再试。",
                "Invalid rule data. Check the rules before trying again.",
            ),
            Self::Unavailable => tr(
                loc,
                "无法确认通知规则的存储状态，请重新载入。",
                "Could not verify the stored rules. Reload and check them.",
            ),
        }
    }
}

/// Keep names, regexes and database errors out of generic status messages.
/// The confirmation is the one place where the affected title is needed.
fn undo_summary(
    loc: UiLocale,
    current: &[NotificationRule],
    target: &[NotificationRule],
) -> String {
    let index = current
        .iter()
        .zip(target)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| current.len().min(target.len()));
    let describe = |item: Option<&NotificationRule>| {
        let Some(rule) = item else {
            return tr(loc, "无", "None").to_owned();
        };
        let name = sanitize_rule_display_text(&rule.name, 48);
        let action = if rule.enabled {
            rule_action_label(rule.action, loc)
        } else {
            tr(loc, "已停用", "Disabled")
        };
        format_persist_feedback_message(action, &name)
    };
    let old = describe(current.get(index));
    let new = describe(target.get(index));
    let (a, b, n) = (current.len(), target.len(), index + 1);
    if loc.is_zh() {
        format!(
            "将恢复上次修改前的规则和顺序，从 {a} 条变为 {b} 条。\n首个变化在第 {n} 条，{old} → {new}。"
        )
    } else {
        format!(
            "Restore the previous rule order and change the count from {a} to {b}.\nFirst difference at rule {n}, {old} → {new}."
        )
    }
}

impl RuleListCtx {
    pub(super) fn can_edit(&self) -> bool {
        !self.runtime.read_only_mode
            && !self.busy.get()
            && !self.session.stale.get()
            && self.session.source.borrow().is_some()
            && self.session.list.upgrade().is_some()
    }

    fn controls(&self) {
        self.session.availability(
            self.can_edit(),
            self.runtime.read_only_mode,
            self.busy.get(),
        );
        self.validate_if_alive();
    }

    pub(super) fn wire_session(&self) {
        let loc = self.loc;
        if self.runtime.read_only_mode {
            self.controls();
            self.session
                .show(tr(loc, "只读预览模式", "Read-only preview"), false);
            return;
        }
        if let Some(reload) = self.session.reload.upgrade() {
            let ctx = self.clone();
            reload.connect_clicked(move |_| {
                ctx.run(
                    Job::Reload,
                    tr(loc, "已重新载入通知规则。", "Notification rules reloaded."),
                    || {},
                );
            });
        }
        if let Some(undo) = self.session.undo.upgrade() {
            let ctx = self.clone();
            undo.connect_clicked(move |button| {
                if !ctx.can_edit() {
                    return;
                }
                let Some(source) = ctx.session.source.borrow().clone() else {
                    return;
                };
                let Some(previous) = source.undo_rules() else {
                    return;
                };
                let body = undo_summary(loc, source.rules(), previous);
                let token = ctx.session.generation.get();
                let next = ctx.clone();
                confirm_destructive(
                    Some(button),
                    tr(loc, "撤销上次通知规则修改？", "Undo the last rule change?"),
                    &body,
                    tr(loc, "撤销", "Undo"),
                    move || {
                        if next.can_edit() && next.session.generation.get() == token {
                            next.run(
                                Job::Undo(source),
                                tr(
                                    loc,
                                    "已恢复之前的通知规则。",
                                    "Previous notification rules restored.",
                                ),
                                || {},
                            );
                        }
                    },
                );
            });
        }
        self.run(Job::Open, "", || {});
    }

    pub(super) fn edit(
        &self,
        change: Edit,
        success: &'static str,
        committed: impl FnOnce() + 'static,
    ) {
        if !self.can_edit() {
            return;
        }
        let Some(snapshot) = self.session.source.borrow().clone() else {
            return;
        };
        self.run(Job::Save(snapshot, change), success, committed);
    }

    fn run(&self, job: Job, success: &'static str, committed: impl FnOnce() + 'static) {
        if self.runtime.read_only_mode || self.busy.replace(true) {
            return;
        }
        let token = self.session.generation.get().saturating_add(1);
        self.session.generation.set(token);
        self.controls();
        let loc = self.loc;
        self.session.show(
            tr(loc, "正在核对通知规则…", "Checking notification rules…"),
            false,
        );
        let lock = Arc::clone(&self.runtime.notif_write_lock);
        let socket = self.runtime.socket_path.clone();
        let request_refresh = !matches!(job, Job::Open);
        let change = matches!(job, Job::Undo(_) | Job::Save(_, _));
        let added = matches!(job, Job::Save(_, Edit::Add(_)));
        let ctx = self.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                let _writer = lock.lock().await;
                let updated = tokio::task::spawn_blocking(move || {
                    let mut store = StateStore::open_wal(default_state_db_path())
                        .map_err(|_| Failure::Unavailable)?;
                    job.apply(&mut store, &NotificationRuleEngine::default_json_path())
                        .map_err(Failure::classify)
                })
                .await
                .map_err(|_| Failure::Unavailable)??;
                let active = !request_refresh
                    || matches!(
                        IpcClient::send_oneshot_with_timeout(
                            &socket,
                            DaemonRequest::ReloadNotificationRules,
                            Duration::from_millis(1500)
                        )
                        .await,
                        Ok(DaemonResponse::Ack { .. })
                    );
                Ok::<_, Failure>((updated, active))
            },
            move |result| {
                if ctx.session.generation.get() != token || ctx.session.list.upgrade().is_none() {
                    return;
                }
                ctx.busy.set(false);
                let (message, error) = match result {
                    Ok((updated, active)) => {
                        let legacy = updated.from_legacy_file();
                        if added {
                            ctx.session
                                .page
                                .set(updated.rules().len().saturating_sub(1) / PAGE_SIZE);
                        }
                        *ctx.session.source.borrow_mut() = Some(updated);
                        ctx.session.stale.set(false);
                        committed();
                        if active && legacy {
                            (tr(loc, "这些规则来自旧配置。保存后将使用本地数据库，旧文件保持原样。",
                                "Loaded older rules. Saving switches to the local database and leaves the old file intact."), false)
                        } else if active {
                            (success, false)
                        } else if change {
                            (
                                tr(
                                    loc,
                                    "规则已保存，桌面尚未确认应用。请重新载入。",
                                    "Rules saved. Reload to confirm that the desktop applied them.",
                                ),
                                true,
                            )
                        } else {
                            (
                                tr(
                                    loc,
                                    "已读取规则，桌面尚未确认应用。",
                                    "Rules loaded. The desktop has not confirmed the update.",
                                ),
                                true,
                            )
                        }
                    }
                    Err(failure) => {
                        ctx.session
                            .stale
                            .set(!change || failure != Failure::Invalid);
                        (failure.text(loc), true)
                    }
                };
                ctx.controls();
                ctx.rebuild_if_alive();
                ctx.session.show(message, error);
                if request_refresh && !message.is_empty() {
                    ctx.coord.toast(message);
                }
            },
        );
    }

    pub(super) fn append_navigation(&self, list: &gtk4::Box, total: usize) {
        if total <= PAGE_SIZE {
            return;
        }
        let loc = self.loc;
        let page = self.session.page.get();
        let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let pages = total.div_ceil(PAGE_SIZE);
        for (label, next) in [
            (tr(loc, "上一页", "Previous"), page.checked_sub(1)),
            (
                tr(loc, "下一页", "Next"),
                (page + 1 < pages).then_some(page + 1),
            ),
        ] {
            let button = make_pill_button(label, false);
            button.set_sensitive(next.is_some());
            if let Some(next) = next {
                let ctx = self.clone();
                button.connect_clicked(move |_| {
                    if !ctx.busy.get() {
                        ctx.session.page.set(next);
                        ctx.rebuild_if_alive();
                    }
                });
            }
            bar.append(&button);
        }
        let count = gtk4::Label::new(Some(&format!("{} / {pages}", page + 1)));
        count.add_css_class("nd-caption");
        bar.append(&count);
        list.append(&bar);
    }
}

#[cfg(test)]
mod tests;
