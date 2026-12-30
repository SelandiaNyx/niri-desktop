//! Presentation and async dispatch. A view only applies results for its
//! current visit. An already dispatched write finishes in the application
//! record even if the user closed the editor in the meantime.

use super::*;
use libadwaita::prelude::AdwDialogExt;

pub(super) fn device_row(
    list: &gtk4::Box,
    loc: UiLocale,
    device: Device,
    value: Result<Preference, Issue>,
    activate: impl Fn() + 'static,
) {
    let status = match value {
        Ok(value) => copy::preference(loc, value),
        Err(_) => tr(loc, "无法读取", "Unavailable"),
    };
    let name = copy::device(loc, device);
    let row = build_list_row(None, name, Some(status), false);
    if let Ok(Preference::Allow | Preference::Deny) = value {
        let change = copy::action(loc, value == Ok(Preference::Deny));
        let button = make_pill_button(change, false);
        let label = format!("{name} · {change}");
        button.update_property(&[gtk4::accessible::Property::Label(&label)]);
        button.connect_clicked(move |_| activate());
        row.trailing.append(&button);
    }
    list.append(&row.root);
    if let Err(why) = value {
        list.append(&caption(copy::issue(loc, why)));
    }
}

impl Panel {
    // The application dialog may outlive the catalog that opened it.
    // Re-publication withdraws every review. A removed or substituted
    // launcher cannot be inspected through the old page.
    fn listed(&self) -> bool {
        self.runtime
            .applications
            .apps
            .try_borrow()
            .is_ok_and(|apps| apps.iter().any(|entry| entry == self.app.as_ref()))
    }

    fn ready(&self, epoch: u64) -> bool {
        !self.runtime.read_only_mode
            && self.visit.epoch.get() == epoch
            && self.feedback.current()
            && self.listed()
            && self.load.upgrade().is_some_and(|button| button.is_mapped())
    }

    fn status(&self, text: &str) {
        if let Some(label) = self.status.upgrade() {
            label.set_text(text);
            label.set_visible(!text.is_empty());
        }
    }

    pub(super) fn reset(&self) {
        self.visit.epoch.set(self.visit.epoch.get().wrapping_add(1));
        self.visit.prompt.withdraw();
        self.visit.report.take();
        self.visit.reading.set(false);
        let busy = self.record.portal.busy();
        let listed = self.listed();
        if let Some(load) = self.load.upgrade() {
            load.set_sensitive(listed && !busy);
        }
        if let Some(rows) = self.rows.upgrade() {
            clear_box_children(&rows);
        }
        self.status(if !listed {
            copy::issue(self.loc, Issue::Launcher)
        } else if busy {
            tr(self.loc, "正在核对更改…", "Verifying change…")
        } else {
            copy::idle(self.loc)
        });
    }

    pub(super) fn inspect(&self) {
        if !self.ready(self.visit.epoch.get())
            || self.visit.reading.get()
            || self.record.portal.busy()
        {
            return;
        }
        self.reset();
        let epoch = self.visit.epoch.get();
        self.visit.reading.set(true);
        self.status(tr(
            self.loc,
            "正在核实应用并读取权限…",
            "Verifying the app and checking permissions…",
        ));
        if let Some(load) = self.load.upgrade() {
            load.set_sensitive(false);
        }
        let app = self.app.as_ref().clone();
        let panel = self.clone();
        self.runtime
            .spawn_on_main(async move { inspect(&app).await }, move |result| {
                if !panel.ready(epoch) {
                    return;
                }
                panel.visit.reading.set(false);
                if let Some(load) = panel.load.upgrade() {
                    load.set_sensitive(true);
                }
                match result {
                    Ok(report) => {
                        panel.status("");
                        panel.render(report);
                    }
                    Err(why) => panel.status(copy::issue(panel.loc, why)),
                }
            });
    }

    fn render(&self, report: Report) {
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        clear_box_children(&rows);
        rows.append(&user_text(report.id()));
        rows.append(&user_text(&source(self.loc, &report)));
        let list = build_list();
        let epoch = self.visit.epoch.get();
        for device in [Device::Camera, Device::Microphone] {
            let panel = self.clone();
            device_row(
                &list,
                self.loc,
                device,
                report.preference(device),
                move || {
                    panel.review(device, false, epoch);
                },
            );
        }
        rows.append(&list);
        if let Some(device) = self.record.portal.undo_device(&report) {
            let button = make_pill_button(
                &format!(
                    "{} · {}",
                    tr(self.loc, "撤销上次更改", "Undo last change"),
                    copy::device(self.loc, device)
                ),
                false,
            );
            button.set_halign(gtk4::Align::Start);
            let panel = self.clone();
            button.connect_clicked(move |_| panel.review(device, true, epoch));
            rows.append(&button);
        }
        *self.visit.report.borrow_mut() = Some(report);
    }

    fn review(&self, device: Device, undo: bool, epoch: u64) {
        if !self.ready(epoch) || self.record.portal.busy() || self.visit.reading.get() {
            return;
        }
        let Some(parent) = self.load.upgrade() else {
            return;
        };
        let result = {
            let current = self.visit.report.borrow();
            let Some(report) = current.as_ref() else {
                return;
            };
            let review = if undo {
                self.record.portal.review_undo(report)
            } else {
                report.review(device)
            };
            review.map(|review| {
                let (dialog, consent) = confirm::Details {
                    id: report.id(),
                    origin: &source(self.loc, report),
                    device: review.device(),
                    allow: review.after() == Preference::Allow,
                    undo: review.restoring(),
                }
                .dialog(self.loc);
                (review, dialog, consent)
            })
        };
        match result {
            Err(why) => {
                self.reset();
                self.status(copy::issue(self.loc, why));
            }
            Ok((review, dialog, consent)) => {
                let panel = self.clone();
                self.visit
                    .prompt
                    .bind(&dialog, consent, move || panel.apply(review, epoch));
                dialog.present(Some(&parent));
            }
        }
    }

    fn apply(&self, review: Review, epoch: u64) {
        if !self.ready(epoch) || !self.record.portal.begin() {
            return;
        }
        // begin() has synchronously invalidated all previous reviews.
        let epoch = self.visit.epoch.get();
        let undo = review.restoring();
        let panel = self.clone();
        // Closing the final window may retire the widgets. Keep only the
        // application alive for this bounded write and its verification.
        let hold = gtk4::gio::Application::default().map(|app| app.hold());
        self.runtime.spawn_on_main(review.submit(), move |result| {
            let _hold = hold;
            let visible = panel.ready(epoch);
            let verified = result.is_ok();
            let history = &panel.record.portal;
            let loc = panel.loc;
            let message = match result {
                Ok(applied) => {
                    history.finish(Ok(applied.undo));
                    if visible { panel.render(applied.report); }
                    if undo {
                        tr(loc,"已核实并恢复原选择。","Previous choice restored and verified.")
                    } else {
                        tr(loc,"更改已核实。本窗口保留该应用最近一次更改的撤销操作。",
                            "Change verified. You can undo this app’s latest change in this window.")
                    }
                }
                Err(why) => {
                    history.finish(Err(why));
                    copy::issue(loc,why)
                }
            };
            if visible {
                panel.status(message);
            } else if panel.feedback.current() {
                // Do not display a permission, installed app name or device
                // identity on a different page.
                panel.feedback.toast(if verified {
                    tr(loc, "先前的门户更改已核实。可返回原应用查看。", "The previous portal change was verified. Return to that app to review it.")
                } else {
                    tr(loc, "先前的门户更改未获确认。请返回原应用重新读取。", "The previous portal change was not confirmed. Return to that app and check again.")
                });
            }
        });
    }
}
