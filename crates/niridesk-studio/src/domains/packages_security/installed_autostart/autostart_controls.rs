//! Shared login toggle and Undo for the application popover and the login list.
//! Only the worker touches XDG files. The UI publishes a fresh scan after a write, even
//! when its originating row has disappeared or the write was rejected after an edit.

mod consent;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, AutostartRestriction, DesktopAppEntry, SystemOpsError,
    autostart::AutostartCreation, scan_autostart_entries_for_locale,
};

use super::autostart_and_pacman::autostart_toggle_toast;
use crate::domains::{coordinator::Feedback, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

#[derive(Default)]
pub(in crate::domains::packages_security) struct AutostartState {
    pub(super) entries: RefCell<Vec<AutostartEntry>>,
    pub(super) changed: crate::runtime::applications::Changes,
    pub(super) ready: Cell<bool>,
    generation: Cell<u64>,
    writing: Cell<bool>,
    pending_rule: RefCell<Option<String>>,
    exact_rule: RefCell<Option<String>>,
    login_tab: glib::WeakRef<gtk4::Button>,
    search: glib::WeakRef<gtk4::SearchEntry>,
    refresh: RefCell<Option<Weak<dyn Fn()>>>,
}

impl AutostartState {
    pub(super) fn set_refresh(&self, callback: Weak<dyn Fn()>) {
        *self.refresh.borrow_mut() = Some(callback);
    }

    pub(super) fn bind_list(&self, button: &gtk4::Button, search: &gtk4::SearchEntry) {
        self.login_tab.set(Some(button));
        self.search.set(Some(search));
        let pending = self.pending_rule.take();
        if let Some(id) = pending {
            self.show_rule(&id);
        }
    }

    /// Follow the exact desktop ID in the same browser. Reuse its normal tab
    /// handler so highlighting, pagination and the search query stay in sync.
    pub(super) fn show_rule(&self, id: &str) {
        let (Some(tab), Some(search)) = (self.login_tab.upgrade(), self.search.upgrade()) else {
            // Application dialogs can also originate on the performance page before
            // the software browser has been built. Deliver once to this window only.
            self.pending_rule.replace(Some(id.to_owned()));
            return;
        };
        search.set_text(id);
        self.exact_rule.replace(Some(id.to_owned()));
        tab.emit_clicked();
    }

    /// A refresh can remove a rule while navigating here. Never substitute a
    /// similarly named application for a missing exact link. Ordinary manual
    /// searches regain fuzzy matching when the query changes.
    pub(super) fn missing_target(&self, rows: &[AutostartEntry], query: &str) -> bool {
        let mut target = self.exact_rule.borrow_mut();
        if target.as_deref() != Some(query) {
            *target = None;
            return false;
        }
        !rows.iter().any(|row| row.desktop_id == query)
    }

    fn render(&self) {
        let callback = self.refresh.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(refresh) = callback {
            refresh();
        }
    }

    pub(in crate::domains::packages_security) fn start_scan(&self) -> u64 {
        let generation = self.generation.get().saturating_add(1);
        self.generation.set(generation);
        generation
    }

    pub(in crate::domains::packages_security) fn publish_scan(
        &self,
        generation: u64,
        rows: Vec<AutostartEntry>,
    ) {
        if !self.writing.get() && generation == self.generation.get() {
            self.ready.set(true);
            *self.entries.borrow_mut() = rows;
            self.changed.emit();
        }
    }

    fn begin_write(&self) -> bool {
        !self.writing.replace(true)
    }

    fn finish_write(&self, rows: Option<Vec<AutostartEntry>>) {
        // Invalidate *both* older scans and scans started during this transaction.
        self.start_scan();
        self.writing.set(false);
        if let Some(rows) = rows {
            self.ready.set(true);
            *self.entries.borrow_mut() = rows;
        }
        self.changed.emit();
    }
}

pub(super) fn restriction_caption(reason: AutostartRestriction, loc: UiLocale) -> &'static str {
    match reason {
        AutostartRestriction::OtherDesktop => {
            tr(loc, "不适用于当前桌面", "Excluded on this desktop")
        }
        AutostartRestriction::MissingExecutable => {
            tr(loc, "缺少所需程序", "Required program missing")
        }
        AutostartRestriction::SkippedByGenerator => {
            tr(loc, "登录服务将跳过此项", "Skipped by the login service")
        }
        AutostartRestriction::MissingType => {
            tr(loc, "缺少应用类型标记", "Missing application type")
        }
        AutostartRestriction::LinkedFile => tr(loc, "软链接，仅供查看", "Linked file, read only"),
        AutostartRestriction::Conditional => tr(
            loc,
            "是否启动取决于登录环境",
            "Startup depends on the session",
        ),
    }
}

#[derive(Clone, Copy)]
enum Action {
    Set(bool),
    Undo,
}

fn failure_message(error: &SystemOpsError, action: Action, loc: UiLocale) -> &'static str {
    match error {
        SystemOpsError::CommandFailed(code) if code == "autostart-history-changed" => tr(
            loc,
            "登录项未改动。备份发生变化，无法确认原撤销记录。",
            "The login rule was kept, but its backup changed. Previous undo history could not be verified.",
        ),
        SystemOpsError::CommandFailed(_) => tr(
            loc,
            "无法确认写入后的登录设置，请先核对刷新后的列表。",
            "Could not verify the saved login setting. Check the refreshed list first.",
        ),
        SystemOpsError::Validation(code) if code == "autostart-launcher-changed" => tr(
            loc,
            "无法核对原启动器。请刷新应用列表后重新打开此应用。",
            "Could not verify the original launcher. Refresh the app list and reopen this app.",
        ),
        SystemOpsError::Validation(code) if code == "autostart-source-changed" => tr(
            loc,
            "登录项、来源或备份已变化。请核对刷新后的列表。",
            "The login rule, its source or its backup changed. Check the refreshed list.",
        ),
        SystemOpsError::Validation(_) if matches!(action, Action::Undo) => tr(
            loc,
            "自启文件已变化或快照无效，已保留当前文件。",
            "The login file changed or its backup is invalid. Kept the current file.",
        ),
        SystemOpsError::Validation(_) => tr(
            loc,
            "自启文件格式或启动命令无效，未改动文件。",
            "Invalid login file or launch command. No changes made.",
        ),
        _ => tr(
            loc,
            "无法安全备份或更新自启文件。请先核对列表和文件权限。",
            "Could not safely back up or update the login file. Check the list and file permissions first.",
        ),
    }
}

pub(super) fn unverified_text(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无法确认登录文件，仅供查看",
        "Unverified login file, read only",
    )
}

fn update_and_scan(
    id: &str,
    seen: Option<&AutostartEntry>,
    app: Option<&DesktopAppEntry>,
    creation: Option<&AutostartCreation>,
    action: Action,
    loc: UiLocale,
) -> (
    Result<Option<AutostartRestriction>, SystemOpsError>,
    Vec<AutostartEntry>,
) {
    let changed = match (seen, action, app, creation) {
        (Some(row), Action::Set(enabled), app, None) => row.set_reviewed(enabled, app),
        (Some(row), Action::Undo, app, None) => row.undo_reviewed(app),
        (None, Action::Set(true), Some(app), Some(preview)) => preview.create_for(app),
        _ => Err(SystemOpsError::Validation(
            "autostart-source-changed".into(),
        )),
    };
    let rows = scan_autostart_entries_for_locale(loc.as_code());
    let verified = changed.and_then(|receipt| {
        let now = rows.iter().find(|row| row.desktop_id == id);
        if !receipt.confirms(&rows)
            || matches!(action, Action::Set(want) if now.is_none_or(|row| row.enabled != want))
        {
            return Err(SystemOpsError::CommandFailed("autostart-readback".into()));
        }
        Ok(now
            .filter(|row| row.enabled)
            .and_then(|row| row.restriction))
    });
    (verified, rows)
}

/// The dialog observes individual state changes. The full login list also
/// needs a render when Undo removes the last definition of an entry.
pub(super) struct LoginControl<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub entry: Option<&'a AutostartEntry>,
    pub app: Option<&'a DesktopAppEntry>,
    pub creation: Option<AutostartCreation>,
    pub from_list: bool,
    pub state: &'a Rc<AutostartState>,
}

impl LoginControl<'_> {
    pub(super) fn append(
        self,
        row: &gtk4::Box,
        label: &gtk4::Label,
        rt: &StudioRuntime,
        feedback: Feedback,
        loc: UiLocale,
    ) {
        let sw = gtk4::Switch::builder()
            .active(self.entry.is_some_and(|e| e.enabled))
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(
            &[label.upcast_ref()],
        )]);
        set_pointer(&sw);
        sw.update_property(&[gtk4::accessible::Property::Description(tr(
            loc,
            "设置下次登录时是否启动",
            "Start at the next login",
        ))]);
        let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
        undo.set_visible(self.entry.is_some_and(|e| e.can_undo));
        undo.update_property(&[gtk4::accessible::Property::Description(tr(
            loc,
            "恢复此应用上次更改前的自启配置",
            "Restore this app’s previous login file",
        ))]);
        row.append(&undo);
        row.append(&sw);
        let linked = self
            .entry
            .is_some_and(|e| e.restriction == Some(AutostartRestriction::LinkedFile));
        let unverified = self.entry.is_some_and(|e| e.review.is_none());
        if rt.read_only_mode || linked || unverified {
            let reason = if linked {
                restriction_caption(AutostartRestriction::LinkedFile, loc)
            } else if unverified {
                unverified_text(loc)
            } else {
                tr(loc, "只读预览模式", "Read-only preview")
            };
            sw.update_property(&[gtk4::accessible::Property::Description(reason)]);
            sw.set_sensitive(false);
            undo.set_sensitive(false);
            return;
        }

        let suppress = Rc::new(Cell::new(false));
        let apply: Rc<dyn Fn(Action)> = {
            let sw = sw.downgrade();
            let undo = undo.downgrade();
            let suppress = Rc::clone(&suppress);
            let state = Rc::clone(self.state);
            let rt = rt.clone();
            let id = self.id.to_owned();
            let title = self.title.to_owned();
            let app = self.app.cloned();
            let creation = self.creation;
            let seen = self.entry.cloned();
            let from_list = self.from_list;
            Rc::new(move |action: Action| {
                let (Some(switch), Some(button)) = (sw.upgrade(), undo.upgrade()) else {
                    return;
                };
                if !feedback.current() || !switch.is_mapped() {
                    return;
                }
                if !state.begin_write() {
                    suppress.set(true);
                    switch.set_active(switch.state());
                    suppress.set(false);
                    feedback.toast(tr(
                        loc,
                        "正在保存自启设置，请稍后重试。",
                        "Saving login settings. Try again shortly.",
                    ));
                    return;
                }
                switch.set_sensitive(false);
                button.set_sensitive(false);
                let (id_bg, app, seen) = (id.clone(), app.clone(), seen.clone());
                let creation = creation.clone();
                let title = title.clone();
                let state = state.clone();
                let done = feedback.clone();
                let hold = gtk4::gio::Application::default().map(|app| app.hold());
                rt.spawn_on_main(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            update_and_scan(
                                &id_bg,
                                seen.as_ref(),
                                app.as_ref(),
                                creation.as_ref(),
                                action,
                                loc,
                            )
                        })
                        .await
                    },
                    move |response| {
                        let _hold = hold;
                        let message = match response {
                            Ok((result, rows)) => {
                                state.finish_write(Some(rows));
                                match result {
                                    Err(err) => failure_message(&err, action, loc).to_owned(),
                                    Ok(Some(reason)) => format!(
                                        "{} · {}",
                                        tr(loc, "已保存登录设置", "Login setting saved"),
                                        restriction_caption(reason, loc)
                                    ),
                                    Ok(None) => match action {
                                        Action::Set(want) => {
                                            autostart_toggle_toast(want, &title, loc)
                                        }
                                        Action::Undo => tr(
                                            loc,
                                            "已恢复上一次自启设置。",
                                            "Restored the previous login setting.",
                                        )
                                        .to_owned(),
                                    },
                                }
                            }
                            Err(_) => {
                                state.finish_write(None);
                                tr(
                                    loc,
                                    "自启任务中断，请刷新列表。",
                                    "Login update interrupted. Refresh the list.",
                                )
                                .to_owned()
                            }
                        };
                        if from_list && done.current() {
                            state.render();
                        }
                        done.toast(&message);
                    },
                );
            })
        };
        let apply = match (self.app, self.entry) {
            (None, Some(entry)) => {
                consent::guard(entry, &sw, self.state, Rc::clone(&suppress), apply, loc)
            }
            _ => apply,
        };
        let on_toggle = Rc::clone(&apply);
        sw.connect_state_set(move |_, want| {
            if suppress.get() {
                return glib::Propagation::Proceed;
            }
            on_toggle(Action::Set(want));
            glib::Propagation::Stop
        });
        undo.connect_clicked(move |_| apply(Action::Undo));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    pub(super) fn sample() -> AutostartEntry {
        AutostartEntry {
            desktop_id: "demo.desktop".into(),
            name: "Sample".into(),
            comment: String::new(),
            icon: None,
            exec: "demo".into(),
            enabled: true,
            restriction: None,
            review: None,
            can_undo: true,
            is_system_provided: false,
            user_override_path: None,
            source_path: "demo.desktop".into(),
        }
    }

    #[test]
    fn missing_login_target_never_substitutes_a_similar_name_or_case_variant() {
        let state = AutostartState::default();
        let rows = [sample()];
        state.exact_rule.replace(Some("Demo.desktop".into()));
        assert!(state.missing_target(&rows, "Demo.desktop"));
        assert!(!state.missing_target(&rows, "dem"));
        assert!(!state.missing_target(&rows, "Demo.desktop"));
        state.exact_rule.replace(Some("demo.desktop".into()));
        assert!(!state.missing_target(&rows, "demo.desktop"));
        assert!(state.missing_target(&[], "demo.desktop"));
    }

    #[test]
    fn autostart_scans_never_revert_newer_rows_or_an_in_flight_write() {
        let state = AutostartState::default();
        let early = state.start_scan();
        let newer = state.start_scan();
        state.publish_scan(newer, vec![sample()]);
        state.publish_scan(early, Vec::new());
        assert_eq!(state.entries.borrow().len(), 1);
        assert!(state.begin_write());
        assert!(!state.begin_write());
        let racing = state.start_scan();
        state.publish_scan(racing, Vec::new());
        assert_eq!(state.entries.borrow().len(), 1);
        state.finish_write(Some(Vec::new()));
        state.publish_scan(racing, vec![sample()]);
        assert!(state.entries.borrow().is_empty());
        assert!(state.begin_write());
    }

    #[test]
    fn autostart_restrictions_and_failures_stay_localized() {
        use AutostartRestriction::*;
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for reason in [
                OtherDesktop,
                MissingExecutable,
                SkippedByGenerator,
                MissingType,
                LinkedFile,
                Conditional,
            ] {
                validate_single_language_copy(loc, restriction_caption(reason, loc)).unwrap();
            }
            for error in [
                SystemOpsError::Validation("external".into()),
                SystemOpsError::Validation("autostart-source-changed".into()),
                SystemOpsError::Validation("autostart-launcher-changed".into()),
                SystemOpsError::CommandFailed("autostart-readback".into()),
                SystemOpsError::CommandFailed("autostart-history-changed".into()),
                SystemOpsError::PermissionDenied("external".into()),
            ] {
                for action in [Action::Undo, Action::Set(false)] {
                    validate_single_language_copy(loc, failure_message(&error, action, loc))
                        .unwrap();
                }
            }
        }
    }
}
