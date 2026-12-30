//! Explicit config, snapshot and file pages. Never infer a different
//! selection on a stale callback. A verified config handle, not a sanitized
//! label, is handed back to the backend. Unauthorized rows remain inspectable.

mod direct;

use super::actions::error_text;
use super::sanitize::{
    LABEL_DISPLAY_MAX_CHARS, format_diff_header, format_snapper_tile, sanitize_display_text,
};
use super::{
    Gate,
    layout::{CardLayout, caption},
    pager, status,
};
use crate::domains::{DomainCoordinator, build_list_row, clear_box_children, make_pill_button};
use crate::runtime::StudioRuntime;
use gtk4::{glib::WeakRef, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    SnapperConfig, SnapperFileChange, SnapperInventory, SnapperSnapshotRow, SnapshotIssue,
    SnapshotUndo, probe_snapper_inventory, query_snapper_diff, snapshot_helper_available,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) fn recovery_hint(loc: UiLocale, helper: bool, read_only: bool) -> &'static str {
    if read_only {
        tr(
            loc,
            "当前为只读模式，可以查看文件差异。",
            "Studio is in read-only mode. You can view file changes.",
        )
    } else if !helper {
        tr(
            loc,
            "未找到可信的管理助手，当前只能查看文件差异。",
            "No trusted administrator helper is available. File changes are view-only.",
        )
    } else {
        tr(
            loc,
            "只有受管文件的内容变更可进入恢复检查。新增、删除、权限变更和其他文件仅供查看。",
            "Only content changes to managed files can be checked for recovery. Other files, additions, deletions and permission changes are view-only.",
        )
    }
}

pub(super) struct View {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub loc: UiLocale,
    pub gate: Gate,
    pub undo: RefCell<Option<SnapshotUndo>>,
    pub refresh: WeakRef<gtk4::Button>,
    undo_btn: WeakRef<gtk4::Button>,
    configs: RefCell<Vec<SnapperConfig>>,
    selecting: Cell<bool>,
    dropdown: WeakRef<gtk4::DropDown>,
    cfg_row: WeakRef<gtk4::Box>,
    cfg_scope: WeakRef<gtk4::Label>,
    tile: WeakRef<gtk4::Label>,
    message: WeakRef<gtk4::Label>,
    snapshots: WeakRef<gtk4::Box>,
    diff_header: WeakRef<gtk4::Label>,
    diffs: WeakRef<gtk4::Box>,
}

pub(super) fn wire(
    ui: &CardLayout,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let state = Rc::new(View {
        runtime: runtime.clone(),
        coord: coord.clone(),
        loc,
        gate: Gate::default(),
        undo: RefCell::new(None),
        refresh: ui.refresh.downgrade(),
        undo_btn: ui.undo.downgrade(),
        configs: RefCell::new(Vec::new()),
        selecting: Cell::new(false),
        dropdown: ui.dropdown.downgrade(),
        cfg_row: ui.cfg_row.downgrade(),
        cfg_scope: ui.cfg_scope.downgrade(),
        tile: ui.snap_val.downgrade(),
        message: ui.snap_status.downgrade(),
        snapshots: ui.snapshots.downgrade(),
        diff_header: ui.diff_header.downgrade(),
        diffs: ui.diffs.downgrade(),
    });
    let weak = Rc::downgrade(&state);
    ui.dropdown.connect_selected_item_notify(move |dd| {
        let Some(view) = weak
            .upgrade()
            .filter(|v| !v.selecting.get() && !v.gate.busy.get())
        else {
            return;
        };
        let requested = view.configs.borrow().get(dd.selected() as usize).cloned();
        if requested.is_some() {
            view.load(requested);
        }
    });
    let weak = Rc::downgrade(&state);
    ui.undo.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade() {
            view.review_undo();
        }
    });
    // The button is the sole long-lived owner. No callback retains a widget.
    ui.refresh.connect_clicked(move |_| {
        let requested = state
            .dropdown
            .upgrade()
            .and_then(|dd| state.configs.borrow().get(dd.selected() as usize).cloned());
        state.load(requested);
    });
}

impl View {
    pub fn message(&self, text: &str, error: bool) {
        status(&self.message, text, error);
    }
    fn sensitive(&self, enabled: bool) {
        if let Some(b) = self.refresh.upgrade() {
            b.set_sensitive(enabled);
        }
        if let Some(b) = self.undo_btn.upgrade() {
            let show = self.undo.borrow().is_some() && !self.runtime.read_only_mode;
            b.set_visible(show);
            b.set_sensitive(show && enabled);
        }
        if let Some(list) = self.dropdown.upgrade() {
            list.set_sensitive(enabled);
        }
        for parent in [&self.snapshots, &self.diffs]
            .into_iter()
            .filter_map(WeakRef::upgrade)
        {
            parent.set_sensitive(enabled);
        }
    }
    pub fn begin(&self, work: &str) -> Option<u64> {
        let id = self.gate.start()?;
        self.sensitive(false);
        self.message(work, false);
        Some(id)
    }
    pub fn finish(&self, id: u64) -> bool {
        if !self.gate.finish(id) {
            return false;
        }
        self.sensitive(true);
        true
    }
    pub fn clear_diff(&self) {
        if let Some(header) = self.diff_header.upgrade() {
            header.set_visible(false);
        }
        if let Some(list) = self.diffs.upgrade() {
            clear_box_children(&list);
            list.set_visible(false);
        }
    }
    fn load(self: &Rc<Self>, requested: Option<SnapperConfig>) {
        let Some(id) = self.begin(tr(self.loc, "正在读取快照…", "Loading snapshots…"))
        else {
            return;
        };
        self.clear_diff();
        if let Some(label) = self.cfg_scope.upgrade() {
            label.set_visible(false);
        }
        if let Some(list) = self.snapshots.upgrade() {
            clear_box_children(&list);
            list.set_visible(false);
        }
        if let Some(tile) = self.tile.upgrade() {
            tile.set_text("…");
        }
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { probe_snapper_inventory(requested.as_ref()).await },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.finish(id)) else {
                    return;
                };
                match result {
                    Ok(report) => view.render(report),
                    Err(error) => {
                        if matches!(error, SnapshotIssue::Changed) {
                            view.configs.borrow_mut().clear();
                            if let Some(row) = view.cfg_row.upgrade() {
                                row.set_visible(false);
                            }
                        }
                        view.unavailable(&error);
                    }
                }
            },
        );
    }

    fn unavailable(&self, error: &SnapshotIssue) {
        if let Some(tile) = self.tile.upgrade() {
            tile.set_text(tr(self.loc, "暂不可用", "Unavailable"));
        }
        self.message(error_text(self.loc, error), true);
    }
    fn render(self: &Rc<Self>, report: SnapperInventory) {
        let loc = self.loc;
        let (Some(row), Some(dd), Some(tile), Some(list)) = (
            self.cfg_row.upgrade(),
            self.dropdown.upgrade(),
            self.tile.upgrade(),
            self.snapshots.upgrade(),
        ) else {
            return;
        };
        let Some(selected) = report.selected else {
            self.configs.borrow_mut().clear();
            row.set_visible(false);
            tile.set_text(tr(loc, "没有配置", "No configuration"));
            self.message(
                tr(
                    loc,
                    "未找到可读取的快照配置。",
                    "No accessible snapshot configurations were found.",
                ),
                false,
            );
            return;
        };
        let Some(index) = report.configs.iter().position(|v| v == &selected) else {
            self.unavailable(&SnapshotIssue::Changed);
            return;
        };
        let choices = report
            .configs
            .iter()
            .enumerate()
            .map(|(i, cfg)| super::config_choice(i, cfg.name()))
            .collect::<Vec<_>>();
        // Full selection stays visible below the compact picker. The
        // numeric prefix distinguishes configs with a long common prefix.
        let choices = choices.iter().map(String::as_str).collect::<Vec<_>>();
        if let Some(scope) = self.cfg_scope.upgrade() {
            scope.set_text(&format!("{} · {}", selected.name(), selected.subvolume()));
            scope.set_visible(true);
        }
        self.selecting.set(true);
        dd.set_model(Some(&gtk4::StringList::new(&choices)));
        dd.set_selected(index as u32);
        row.set_visible(choices.len() > 1);
        *self.configs.borrow_mut() = report.configs;
        self.selecting.set(false);
        if let Some(error) = report.issue {
            self.unavailable(&error);
            return;
        }
        tile.set_text(&format_snapper_tile(
            loc,
            selected.name(),
            report.snapshots.len(),
        ));
        if report.snapshots.is_empty() {
            self.message(
                tr(
                    loc,
                    "这个配置没有历史快照。",
                    "This configuration has no snapshots.",
                ),
                false,
            );
            return;
        }
        self.message(tr(loc,"选择快照与当前文件比较。只有能够验证来源和撤销的受管配置可以恢复。","Compare a snapshot with current files. Recovery is limited to managed settings with a verified source and undo."),false);
        let weak = Rc::downgrade(self);
        pager::populate(&list, report.snapshots, 10, loc, move |snap, container| {
            let title = format!(
                "#{} · {}",
                snap.id(),
                sanitize_display_text(snap.description(), LABEL_DISPLAY_MAX_CHARS)
            );
            let kind = match snap.kind() {
                "pre" => tr(loc, "变更前", "Before change"),
                "post" => tr(loc, "变更后", "After change"),
                _ => tr(loc, "独立快照", "Single"),
            };
            let sub = format!("{kind} · {} · {}", snap.date(), snap.config().subvolume());
            let row = build_list_row(Some("document-revert-symbolic"), &title, Some(&sub), false);
            row.title.add_css_class("nd-user-content");
            if let Some(sub) = &row.subtitle {
                sub.add_css_class("nd-user-content");
            }
            let compare = make_pill_button(tr(loc, "查看差异", "Compare"), false);
            let snap = snap.clone();
            let weak = weak.clone();
            compare.connect_clicked(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.compare(snap.clone());
                }
            });
            row.trailing.append(&compare);
            container.append(&row.root);
        });
    }

    fn compare(self: &Rc<Self>, snap: SnapperSnapshotRow) {
        let Some(id) = self.begin(tr(self.loc, "正在比较文件…", "Comparing files…"))
        else {
            return;
        };
        self.clear_diff();
        let weak = Rc::downgrade(self);
        let selected = snap.clone();
        self.coord.spawn_scoped(
            &self.runtime,
            async move {
                query_snapper_diff(&selected)
                    .await
                    .map(|changes| (changes, snapshot_helper_available()))
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.finish(id)) else {
                    return;
                };
                match result {
                    Ok((changes, helper)) => view.show_changes(snap, changes, helper),
                    Err(e) => view.message(error_text(view.loc, &e), true),
                }
            },
        );
    }
    fn show_changes(
        self: &Rc<Self>,
        snap: SnapperSnapshotRow,
        changes: Vec<SnapperFileChange>,
        helper: bool,
    ) {
        let (Some(header), Some(list)) = (self.diff_header.upgrade(), self.diffs.upgrade()) else {
            return;
        };
        let loc = self.loc;
        header.set_text(&format_diff_header(loc, snap.id(), changes.len()));
        header.set_visible(true);
        self.message(
            recovery_hint(loc, helper, self.runtime.read_only_mode),
            false,
        );
        let listed = direct::attach(self, &list, snap.clone());
        let weak = Rc::downgrade(self);
        pager::populate(&listed, changes, 30, loc, move |change, parent| {
            if let Some(view) = weak.upgrade() {
                view.append_change(parent, &snap, change, helper);
            }
        });
    }

    /// Detached pager rows must not submit a review for the previous snapshot.
    fn active_diff_button(&self, button: &gtk4::Button) -> bool {
        button.is_mapped()
            && self
                .diffs
                .upgrade()
                .is_some_and(|list| button.is_ancestor(&list))
    }

    fn append_change(
        self: &Rc<Self>,
        parent: &gtk4::Box,
        snap: &SnapperSnapshotRow,
        change: &SnapperFileChange,
        helper: bool,
    ) {
        let loc = self.loc;
        let label = sanitize_display_text(change.path(), LABEL_DISPLAY_MAX_CHARS);
        let reason = match change.flags().as_bytes().first() {
            _ if change.directly_checked() => tr(
                loc,
                "直接核对发现内容变化",
                "Content change found by direct check",
            ),
            Some(b'+') => tr(loc, "快照后新增", "Added since snapshot"),
            Some(b'-') => tr(loc, "快照后删除", "Removed since snapshot"),
            Some(b't') => tr(loc, "类型变化", "Type changed"),
            _ if change.flags() == "c....." => tr(loc, "内容变化", "Content changed"),
            _ => tr(loc, "属性变化", "Metadata changed"),
        };
        let row = build_list_row(Some("text-x-generic-symbolic"), &label, Some(reason), false);
        row.title.add_css_class("nd-user-content");
        if helper && !self.runtime.read_only_mode && change.managed_content() {
            let button = make_pill_button(tr(loc, "检查恢复", "Review"), false);
            let weak = Rc::downgrade(self);
            let file = change.clone();
            let selected = snap.clone();
            button.connect_clicked(move |button| {
                if let Some(view) = weak.upgrade().filter(|v| v.active_diff_button(button)) {
                    view.review(selected.clone(), file.clone());
                }
            });
            row.trailing.append(&button);
        } else {
            row.trailing.append(&caption(tr(loc, "只读", "Read-only")));
        }
        parent.append(&row.root);
    }
}
