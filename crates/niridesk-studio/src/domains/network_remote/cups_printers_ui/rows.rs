//! Separate queue health, default and job visibility. An unverified
//! default must not hide other controls. Rows display only operational
//! state and the safe queue name, never document titles or account names.

use super::*;
use crate::domains::{ListRow, build_list_row};

pub(super) struct QueueView<'a> {
    pub(super) name: &'a str,
    pub(super) state: PrinterState,
    pub(super) accepting: bool,
    pub(super) queued: Option<u32>,
    pub(super) marker: Option<u8>,
    pub(super) default: bool,
}

impl QueueView<'_> {
    pub(super) fn row(&self, loc: UiLocale) -> ListRow {
        let (kind, state) = match self.state {
            PrinterState::Idle => (BadgeKind::Ok, tr(loc, "空闲", "Idle")),
            PrinterState::Printing => (BadgeKind::Accent, tr(loc, "打印中", "Printing")),
            PrinterState::Paused => (BadgeKind::Warn, tr(loc, "已暂停", "Paused")),
            PrinterState::Stopped => (BadgeKind::Warn, tr(loc, "已停止", "Stopped")),
        };
        let mut text = Vec::new();
        if self.default {
            text.push(tr(loc, "系统默认", "System default").into());
        }
        text.push(
            if self.accepting {
                tr(loc, "接收作业", "Accepting jobs")
            } else {
                tr(loc, "不接收新作业", "Not accepting jobs")
            }
            .to_string(),
        );
        text.push(if let Some(count) = self.queued {
            format!("{} {count}", tr(loc, "队列作业数", "Jobs"))
        } else {
            tr(loc, "作业数未知", "Job count unknown").to_string()
        });
        if let Some(level) = self.marker {
            text.push(format!(
                "{} {level}%",
                tr(loc, "耗材最低余量", "Lowest supply")
            ));
        }
        let row = build_list_row(
            Some("printer-symbolic"),
            self.name,
            Some(&text.join(" · ")),
            false,
        );
        row.title.add_css_class("nd-user-content");
        let badge = gtk4::Label::new(None);
        set_badge_state(&badge, kind, state);
        row.trailing.append(&badge);
        row
    }
}

pub(super) fn job_row(loc: UiLocale, queue: &str, id: u32, state: PrintJobState) -> ListRow {
    let details = format!(
        "{} #{id} · {}",
        tr(loc, "我的作业", "My job"),
        copy::job_state(loc, state)
    );
    let row = build_list_row(
        Some("document-print-symbolic"),
        queue,
        Some(&details),
        false,
    );
    row.title.add_css_class("nd-user-content");
    row
}

impl Card {
    fn button(
        &self,
        row: &ListRow,
        action: Option<CupsAction>,
        request: Result<PrintRequest, PrintError>,
        epoch: u64,
    ) {
        let button = make_pill_button(copy::title(self.loc, action), false);
        match request {
            Ok(request) => {
                let card = self.clone();
                button.connect_clicked(move |button| {
                    if button.is_mapped() && button.is_sensitive() {
                        card.review(request.clone(), false, epoch);
                    }
                });
            }
            Err(issue) => {
                button.set_sensitive(false);
                let text = copy::issue(self.loc, issue);
                button.set_tooltip_text(Some(text));
                button.update_property(&[gtk4::accessible::Property::Description(text)]);
            }
        }
        row.trailing.append(&button);
    }

    fn queues(&self, rows: &gtk4::Box, data: &CupsSnapshot, epoch: u64) {
        let loc = self.loc;
        if data.partial() {
            rows.append(&caption(tr(
                loc,
                "已略过无法确认归属的队列、临时队列或远端队列。",
                "Unverified, temporary or remote queues were skipped.",
            )));
        }
        if data.printers().is_empty() {
            if !data.partial() {
                rows.append(&caption(tr(
                    loc,
                    "没有可用的本机打印队列。",
                    "No local print queues available.",
                )));
            }
            return;
        }
        if !data.helper_available() {
            rows.append(&caption(copy::issue(loc, PrintError::MissingHelper)));
        }
        if data.default_issue().is_some() {
            rows.append(&caption(copy::issue(loc, CupsIssue::NoDefault.into())));
        } else if !data.printers().iter().any(|p| data.is_default(p)) {
            rows.append(&caption(tr(
                loc,
                "当前没有系统默认打印机。",
                "No system default printer is set.",
            )));
        }
        for printer in data.printers() {
            let item = QueueView {
                name: printer.name(),
                state: printer.state(),
                accepting: printer.accepting(),
                queued: printer.queued(),
                marker: printer.marker(),
                default: data.is_default(printer),
            };
            let row = item.row(loc);
            let add = |action| {
                self.button(
                    &row,
                    Some(action),
                    data.queue_request(printer, action),
                    epoch,
                )
            };
            if !item.default {
                add(CupsAction::SetDefault);
            }
            match item.state {
                PrinterState::Idle | PrinterState::Printing => add(CupsAction::Pause),
                PrinterState::Paused => add(CupsAction::Resume),
                // A generic stopped state may indicate a physical fault.
                // There is no "resume" control on such a device.
                PrinterState::Stopped => {}
            }
            rows.append(&row.root);
        }
    }

    fn jobs(&self, rows: &gtk4::Box, data: &CupsSnapshot, epoch: u64) {
        if data.printers().is_empty() {
            return;
        }
        let loc = self.loc;
        let title = caption(tr(loc, "我的未完成作业", "My unfinished jobs"));
        title.set_margin_top(8);
        rows.append(&title);
        if let Some(issue) = data.jobs_issue() {
            rows.append(&caption(if issue == CupsIssue::Incomplete {
                tr(
                    loc,
                    "部分作业无法核实，未在此显示。",
                    "Some jobs could not be verified and are hidden.",
                )
            } else {
                copy::issue(loc, issue.into())
            }));
        } else if data.jobs().is_empty() {
            rows.append(&caption(tr(
                loc,
                "这些队列中没有本人的未完成作业。",
                "You have no unfinished jobs in these queues.",
            )));
        }
        for job in data.jobs() {
            let row = job_row(loc, job.queue(), job.id(), job.state());
            self.button(&row, None, data.cancel_request(job), epoch);
            rows.append(&row.root);
        }
    }

    pub(super) fn render(&self, data: &CupsSnapshot, epoch: u64) {
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        let loc = self.loc;
        if let Some(button) = self.refresh.upgrade() {
            button.set_label(tr(loc, "刷新", "Refresh"));
        }
        if data.partial() || data.default_issue().is_some() || data.jobs_issue().is_some() {
            self.status(BadgeKind::Warn, tr(loc, "信息不全", "Partial"));
        } else {
            self.status(BadgeKind::Ok, tr(loc, "已读取", "Loaded"));
        }
        let valid = self
            .state
            .undo
            .borrow()
            .as_ref()
            .map(|request| request.undo_valid(data));
        if let Some(available) = valid {
            if available {
                if let Some(button) = self.undo.upgrade() {
                    button.set_visible(true);
                }
            } else {
                self.state.undo.borrow_mut().take();
                rows.append(&caption(tr(
                    loc,
                    "状态或授权条件已变化，已停用上次撤销。",
                    "The state or authorization changed. The last undo is no longer available.",
                )));
            }
        }
        self.queues(&rows, data, epoch);
        self.jobs(&rows, data, epoch);
    }
}
