//! Shared login toggle and Undo for the application popover and the login list.
//! Only the worker touches XDG files. The UI publishes a fresh scan after a write, even
//! when its originating row has disappeared or the write was rejected after an edit.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, AutostartRestriction, DesktopAppEntry, SystemOpsError,
    scan_autostart_entries_for_locale, set_app_autostart, undo_app_autostart,
};

use super::autostart_and_pacman::autostart_toggle_toast;
use crate::domains::{DomainCoordinator, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

#[derive(Default)]
pub(in crate::domains::packages_security) struct AutostartState {
    pub(super) entries: RefCell<Vec<AutostartEntry>>,
    generation: Cell<u64>,
    writing: Cell<bool>,
    refresh: RefCell<Option<Weak<dyn Fn()>>>,
}

impl AutostartState {
    pub(super) fn set_refresh(&self, callback: Weak<dyn Fn()>) {
        *self.refresh.borrow_mut() = Some(callback);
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
            *self.entries.borrow_mut() = rows;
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
            *self.entries.borrow_mut() = rows;
        }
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
    }
}

#[derive(Clone, Copy)]
enum Action {
    Set(bool),
    Undo,
}

fn failure_message(error: &SystemOpsError, action: Action, loc: UiLocale) -> &'static str {
    match error {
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
            "无法安全备份或更新自启文件。请检查文件权限后重试。",
            "Could not safely back up or update the login file. Check its permissions and try again.",
        ),
    }
}

/// The optional callback refreshes the popover and its row in place. The list needs a
/// full render instead, because Undo can remove the last definition of an entry.
pub(super) struct LoginControl<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub entry: Option<&'a AutostartEntry>,
    pub app: Option<&'a DesktopAppEntry>,
    pub state: &'a Rc<AutostartState>,
    pub refresh_popover: Option<Rc<dyn Fn()>>,
}

impl LoginControl<'_> {
    pub(super) fn append(
        self,
        row: &gtk4::Box,
        label: &gtk4::Label,
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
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
        sw.set_tooltip_text(Some(tr(
            loc,
            "设置下次登录时是否启动",
            "Start at the next login",
        )));
        let undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
        undo.set_visible(self.entry.is_some_and(|e| e.can_undo));
        undo.set_tooltip_text(Some(tr(
            loc,
            "恢复此应用上次更改前的自启配置",
            "Restore this app’s previous login file",
        )));
        row.append(&undo);
        row.append(&sw);
        let linked = self
            .entry
            .is_some_and(|e| e.restriction == Some(AutostartRestriction::LinkedFile));
        if rt.read_only_mode || linked {
            let reason = if linked {
                restriction_caption(AutostartRestriction::LinkedFile, loc)
            } else {
                tr(loc, "只读预览模式", "Read-only preview")
            };
            sw.set_tooltip_text(Some(reason));
            sw.set_sensitive(false);
            undo.set_sensitive(false);
            return;
        }

        let suppress = Rc::new(Cell::new(false));
        let apply = {
            let sw = sw.downgrade();
            let undo = undo.downgrade();
            let suppress = Rc::clone(&suppress);
            let state = Rc::clone(self.state);
            let rt = rt.clone();
            let coord = coord.clone();
            let id = self.id.to_owned();
            let title = self.title.to_owned();
            let app = self.app.cloned();
            let refresh = self.refresh_popover;
            Rc::new(move |action: Action| {
                let (Some(switch), Some(button)) = (sw.upgrade(), undo.upgrade()) else {
                    return;
                };
                if !state.begin_write() {
                    suppress.set(true);
                    switch.set_active(switch.state());
                    suppress.set(false);
                    coord.toast(tr(
                        loc,
                        "正在保存自启设置，请稍后重试。",
                        "Saving login settings. Try again shortly.",
                    ));
                    return;
                }
                switch.set_sensitive(false);
                button.set_sensitive(false);
                let (id_bg, app) = (id.clone(), app.clone());
                let (id, title) = (id.clone(), title.clone());
                let (sw, undo) = (sw.clone(), undo.clone());
                let (state, suppress) = (Rc::clone(&state), Rc::clone(&suppress));
                let done = coord.clone();
                let refresh = refresh.clone();
                coord.spawn_scoped(
                    &rt,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let result = match action {
                                Action::Set(want) => {
                                    set_app_autostart(&id_bg, want, app.as_ref()).map(|_| ())
                                }
                                Action::Undo => undo_app_autostart(&id_bg),
                            };
                            (result, scan_autostart_entries_for_locale(loc.as_code()))
                        })
                        .await
                    },
                    move |response| {
                        let message = match response {
                            Ok((result, rows)) => {
                                state.finish_write(Some(rows));
                                match result {
                                    Err(err) => failure_message(&err, action, loc).to_owned(),
                                    Ok(()) => match action {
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
                        if let (Some(sw), Some(undo), Some(sync)) =
                            (sw.upgrade(), undo.upgrade(), refresh)
                        {
                            let entry = state
                                .entries
                                .borrow()
                                .iter()
                                .find(|e| e.desktop_id == id)
                                .cloned();
                            let active = entry.as_ref().is_some_and(|e| e.enabled);
                            suppress.set(true);
                            sw.set_active(active);
                            sw.set_state(active);
                            suppress.set(false);
                            sw.set_sensitive(!entry.as_ref().is_some_and(|e| {
                                e.restriction == Some(AutostartRestriction::LinkedFile)
                            }));
                            undo.set_visible(entry.is_some_and(|e| e.can_undo));
                            undo.set_sensitive(true);
                            sync();
                        } else {
                            state.render();
                        }
                        done.toast(&message);
                    },
                );
            })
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

    fn sample() -> AutostartEntry {
        AutostartEntry {
            desktop_id: "demo.desktop".into(),
            name: "Sample".into(), comment: String::new(), icon: None, exec: "demo".into(),
            enabled: true, restriction: None, can_undo: true, is_system_provided: false,
            user_override_path: None, source_path: "demo.desktop".into(),
        }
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
            for reason in [OtherDesktop, MissingExecutable, SkippedByGenerator, MissingType, LinkedFile] {
                validate_single_language_copy(loc, restriction_caption(reason, loc)).unwrap();
            }
            for error in [SystemOpsError::Validation("external".into()), SystemOpsError::PermissionDenied("external".into())] {
                for action in [Action::Undo, Action::Set(false)] {
                    validate_single_language_copy(loc, failure_message(&error, action, loc)).unwrap();
                }
            }
        }
    }
}
