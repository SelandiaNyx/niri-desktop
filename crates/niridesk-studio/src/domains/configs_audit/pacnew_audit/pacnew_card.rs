//! Registered package audit card. Automatic and manual scans are metadata only.
//! One operation at a time; closing a preview, paging or rescanning revokes
//! outstanding confirmations. The scan button owns the controller. Its rows,
//! children and asynchronous callbacks only retain weak references back.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PacScanReport, scan_pac_files};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use super::super::ConfigsAuditHooks;
use super::helpers::format_pac_count_badge;
use super::pacnew_rows::build_pacnew_entry_row;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_empty_state, build_list, build_section_card,
    clear_box_children, make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

// A hostile tree must not request thousands of GTK widgets in one frame.
const PAGE_SIZE: usize = 20;

#[derive(Default)]
pub(super) struct Gate {
    epoch: Cell<u64>,
    busy: Cell<bool>,
}

impl Gate {
    pub(super) fn advance(&self) -> u64 {
        let next = self.epoch.get().wrapping_add(1);
        self.epoch.set(next);
        next
    }
    pub(super) fn idle(&self) -> bool {
        !self.busy.get()
    }
    pub(super) fn current(&self, ticket: u64) -> bool {
        self.idle() && self.epoch.get() == ticket
    }
    fn start(&self) -> Option<u64> {
        if self.busy.replace(true) {
            None
        } else {
            Some(self.advance())
        }
    }
    fn complete(&self, ticket: u64) -> bool {
        self.epoch.get() == ticket && self.busy.replace(false)
    }
}

pub(super) struct PacnewRowCtx {
    pub rt: StudioRuntime,
    pub coord: DomainCoordinator,
    pub hooks: ConfigsAuditHooks,
    pub loc: UiLocale,
    pub gate: Gate,
    pub panel: gtk4::Box,
    pub undo_bar: gtk4::Box,
    pub meta: gtk4::Label,
    count: gtk4::Label,
    list: gtk4::Box,
    scan: gtk4::glib::WeakRef<gtk4::Button>,
}

impl PacnewRowCtx {
    fn sensitive(&self, enabled: bool) {
        if let Some(button) = self.scan.upgrade() {
            button.set_sensitive(enabled)
        }
        self.list.set_sensitive(enabled);
        self.undo_bar.set_sensitive(enabled);
        self.panel.set_sensitive(enabled);
    }

    pub(super) fn begin(&self) -> Option<u64> {
        let ticket = self.gate.start()?;
        self.sensitive(false);
        Some(ticket)
    }

    pub(super) fn finish(&self, ticket: u64) -> bool {
        if !self.gate.complete(ticket) {
            return false;
        }
        self.sensitive(true);
        true
    }

    pub(super) fn clear_preview(&self) {
        self.gate.advance();
        self.panel.set_visible(false);
        clear_box_children(&self.panel);
    }

    fn refresh(self: &Rc<Self>) {
        if !self.gate.idle() {
            return;
        }
        self.clear_preview();
        let Some(ticket) = self.begin() else { return };
        let loc = self.loc;
        clear_box_children(&self.list);
        set_badge_state(
            &self.count,
            BadgeKind::Neutral,
            tr(loc, "扫描中…", "Scanning…"),
        );
        self.meta.set_text(tr(
            loc,
            "正在检查目录项，不读取配置内容。",
            "Checking directory entries without opening configuration files.",
        ));
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async move {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(scan_pac_files),
                )
                .await
                .ok()
                .and_then(Result::ok)
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|view| view.finish(ticket)) else {
                    return;
                };
                if let Some(report) = result {
                    view.page(&Rc::new(report), 0);
                } else {
                    set_badge_state(&view.count, BadgeKind::Err, tr(loc, "结果未知", "Unknown"));
                    view.meta.set_text(tr(
                        loc,
                        "扫描失败或超时，无法确认是否有候选文件。",
                        "The scan failed or timed out. The file count is unknown.",
                    ));
                }
            },
        );
    }

    fn page(self: &Rc<Self>, report: &Rc<PacScanReport>, start: usize) {
        if !self.gate.idle() {
            return;
        }
        self.clear_preview();
        clear_box_children(&self.list);
        let loc = self.loc;
        let total = report.entries.len();
        let (badge, kind) = if report.incomplete() {
            (
                tr(loc, "部分结果", "Partial scan").to_owned(),
                BadgeKind::Warn,
            )
        } else {
            format_pac_count_badge(total, loc)
        };
        set_badge_state(&self.count, kind, &badge);
        if total == 0 && report.incomplete() {
            self.meta.set_text(tr(loc,
                "部分目录不可访问或超出扫描范围，候选文件数量未知。",
                "Some directories were inaccessible or outside the scan limits. The file count is unknown."));
            return;
        }
        let scanned = report.scanned_entries;
        let note = tr(
            loc,
            "已达到扫描上限或有项目不可访问，实际数量可能更多。",
            "Some locations were inaccessible or outside the scan limits. There may be more files.",
        );
        let extra = if report.incomplete() { note } else { "" };
        let summary = if loc.is_zh() {
            format!("已检查 {scanned} 个目录项，发现 {total} 个候选文件。{extra}")
        } else {
            format!("Checked {scanned} entries and found {total} candidate files. {extra}")
        };
        self.meta.set_text(summary.trim_end());
        if total == 0 {
            self.list.append(&build_empty_state(
                "emblem-ok-symbolic",
                tr(loc, "未发现候选文件", "No candidate files found"),
                tr(
                    loc,
                    "软件包升级留下的配置文件将显示在此处。",
                    "Configuration files left by package changes will appear here.",
                ),
            ));
            return;
        }
        let end = (start + PAGE_SIZE).min(total);
        let rows = build_list();
        for entry in &report.entries[start..end] {
            rows.append(&build_pacnew_entry_row(entry, self));
        }
        self.list.append(&rows);
        if total > PAGE_SIZE {
            let bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            for (title, index, enabled) in [
                (
                    tr(loc, "上一页", "Previous"),
                    start.saturating_sub(PAGE_SIZE),
                    start > 0,
                ),
                (tr(loc, "下一页", "Next"), end, end < total),
            ] {
                let button = make_pill_button(title, false);
                button.set_sensitive(enabled);
                let weak = Rc::downgrade(self);
                let report = Rc::clone(report);
                button.connect_clicked(move |button| {
                    if enabled
                        && button.is_mapped()
                        && button.is_sensitive()
                        && let Some(view) = weak.upgrade()
                    {
                        view.page(&report, index);
                    }
                });
                bar.append(&button);
            }
            bar.append(&gtk4::Label::new(Some(&format!(
                "{}–{end} / {total}",
                start + 1
            ))));
            self.list.append(&bar);
        }
    }
}

pub(in super::super) fn build_pacnew_resolver_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, view) = assemble(runtime, coord, hooks, loc);
    view.refresh();
    card
}

/// Build the static frame separately from the initial metadata scan so
/// widget tests can exercise real controls using only synthetic entries.
fn assemble(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> (gtk4::Box, Rc<PacnewRowCtx>) {
    let (card, actions, body) = build_section_card(
        tr(loc, "软件包配置变更", "Package configuration changes"),
        Some(tr(
            loc,
            "扫描只统计文件。普通项可按需对比，敏感项不读取。仅少数受管配置可在审阅和授权后增补，原候选文件会保留。",
            "Scans only count files. Compare public files on request. Protected files stay closed. A few managed files allow reviewed additions with authorization. Candidates are kept.",
        )),
    );
    let count = gtk4::Label::new(None);
    count.add_css_class("nd-badge");
    count.add_css_class("nd-tabular");
    let scan = make_pill_button(tr(loc, "重新扫描", "Rescan"), false);
    actions.append(&count);
    actions.append(&scan);
    let meta = gtk4::Label::new(None);
    meta.add_css_class("nd-caption");
    meta.set_xalign(0.0);
    meta.set_wrap(true);
    let panel = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    panel.add_css_class("nd-inset");
    let undo_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    undo_bar.set_visible(false);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    for widget in [&undo_bar, &panel, &list] {
        widget.set_hexpand(true);
    }
    body.append(&meta);
    body.append(&undo_bar);
    body.append(&panel);
    body.append(&list);
    let view = Rc::new(PacnewRowCtx {
        rt: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
        gate: Gate::default(),
        panel,
        undo_bar,
        meta,
        count,
        list,
        scan: scan.downgrade(),
    });
    let weak = Rc::downgrade(&view);
    card.connect_unmap(move |_| {
        // Navigating away also revokes any outstanding confirmation. Never
        // discard the callback of a write that has already been submitted.
        if let Some(view) = weak.upgrade().filter(|v| v.gate.idle()) {
            view.clear_preview();
        }
    });
    let controller = Rc::clone(&view);
    scan.connect_clicked(move |_| controller.refresh());
    (card, view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::{PacFileAccess, PacFileEntry, PacFileKind};

    fn mock_report() -> Rc<PacScanReport> {
        let mut report = PacScanReport {
            truncated_by_limit: true,
            ..Default::default()
        };
        for i in 0..PAGE_SIZE + 1 {
            let live = format!("synthetic-{}-{i}", "a".repeat(192));
            let candidate = format!("{live}.pacnew");
            let access = match i {
                0 => PacFileAccess::Compare,
                1 => PacFileAccess::CandidateOnly,
                2 => PacFileAccess::Unavailable,
                _ => PacFileAccess::Protected,
            };
            report.entries.push(PacFileEntry {
                kind: PacFileKind::Pacnew,
                pac_path: candidate.clone().into(),
                live_path: live.clone().into(),
                relative_pac_path: candidate,
                relative_live_path: live,
                access,
            });
        }
        Rc::new(report)
    }

    fn children(widget: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
        let mut out = Vec::new();
        let mut current = widget.first_child();
        while let Some(child) = current {
            current = child.next_sibling();
            out.push(child);
        }
        out
    }

    #[test]
    fn synthetic_rows_are_bounded_bilingual_and_release_the_controller() {
        crate::run_on_adw_test_thread(|| {
            let overlay = gtk4::Overlay::new();
            let coord = DomainCoordinator::new(
                libadwaita::ToastOverlay::new(),
                overlay.clone(),
                niridesk_ipc::StudioTab::ConfigsAudit,
            );
            let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
            let report = mock_report();
            for loc in UiLocale::ALL {
                let hooks = ConfigsAuditHooks::new(gtk4::Label::new(None));
                let (card, view) = assemble(&runtime, &coord, &hooks, loc);
                let partial = Rc::new(PacScanReport {
                    skipped_unreadable_dirs: 1,
                    ..Default::default()
                });
                view.page(&partial, 0);
                assert!(!view.meta.text().contains('0'));
                assert!(view.list.first_child().is_none());
                view.page(&report, 0);
                assert_eq!(
                    view.count.text().as_str(),
                    tr(loc, "部分结果", "Partial scan")
                );
                let rows = children(&view.list.first_child().unwrap());
                assert_eq!(rows.len(), PAGE_SIZE);
                for (i, row) in rows.iter().enumerate() {
                    let buttons = children(row)
                        .into_iter()
                        .filter(|w| w.is::<gtk4::Button>())
                        .count();
                    assert_eq!(buttons, usize::from(i < 2));
                }
                let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
                eprintln!("Package review {loc:?} {width}px, {} rows", rows.len());
                assert!(width <= 728);
                assert!(!view.panel.is_visible());
                assert!(!view.undo_bar.is_visible());
                let ticket = view.begin().unwrap();
                assert!(!view.list.is_sensitive());
                assert!(view.finish(ticket));
                assert!(view.list.is_sensitive());
                view.page(&report, PAGE_SIZE);
                assert_eq!(children(&view.list.first_child().unwrap()).len(), 1);
                let weak = Rc::downgrade(&view);
                let root = card.downgrade();
                drop(view);
                drop(card);
                assert!(root.upgrade().is_none());
                assert!(weak.upgrade().is_none());
            }
        });
    }

    #[test]
    fn stale_confirmation_and_late_completion_cannot_unlock_a_new_request() {
        let gate = Gate::default();
        let first = gate.start().unwrap();
        assert!(gate.start().is_none());
        assert!(!gate.current(first));
        assert!(!gate.complete(first.wrapping_add(1)));
        assert!(!gate.idle());
        assert!(gate.complete(first));
        assert!(!gate.complete(first));
        let dialog = gate.advance();
        assert!(gate.current(dialog));
        gate.advance();
        assert!(!gate.current(dialog));
        let next = gate.start().unwrap();
        assert!(!gate.complete(first));
        assert!(!gate.idle());
        assert!(gate.complete(next));
        assert!(!gate.current(dialog));
    }
}
