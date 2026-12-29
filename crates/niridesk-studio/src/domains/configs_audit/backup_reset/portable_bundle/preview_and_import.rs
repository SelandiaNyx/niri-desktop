//! Nonblocking inspect, single-scope confirmation and verified completion.
//! The backend plan owns both the archive and destination versions. This
//! module never turns a saved filename into write authority. It deliberately
//! does not restart the session, issue live power changes or send broad IPC.

use super::{
    copy_and_sanitize as copy, dialog,
    widgets_and_export::{View, label},
};
use crate::domains::make_pill_button;
use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    PortableBundleAction as Action, PortableBundleItem as Item, PortableBundlePreview as Plan,
    PortableBundleStatus as Status, PortableScope as Scope, is_portable_bundle_allowlisted,
};
use std::{path::PathBuf, rc::Rc};

pub(super) fn format_bundle_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 项文件")
    } else if count == 1 {
        "1 File".to_owned()
    } else {
        format!("{count} Files")
    }
}

pub(super) fn row(item: &Item, l: UiLocale) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let group = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    let category = item
        .scope
        .map(Scope::category)
        .or_else(|| item.legacy.and_then(is_portable_bundle_allowlisted));
    let caption = format!(
        "{} · {}",
        copy::label(item, l),
        copy::format_bundle_category_badge(category, l)
    );
    let title = label(&caption);
    title.add_css_class("nd-row-title");
    if item.legacy.is_some() {
        title.add_css_class("nd-user-content");
    }
    group.append(&title);
    group.append(&label(copy::reason(item, l)));
    row.append(&group);
    row
}

impl View {
    pub fn inspect(self: &Rc<Self>, ticket: u64, action: Action, path: PathBuf) {
        let l = self.loc;
        self.message(
            tr(l, "正在核对文件与设置…", "Checking files and settings…"),
            false,
        );
        self.selection.replace(Some((action, path.clone())));
        let show = self.clone();
        self.coord.spawn_scoped(
            &self.rt,
            Plan::inspect(self.rt.niri_root_config.clone(), action, path),
            move |result| {
                if show.gate.token(ticket).is_none() {
                    return;
                }
                show.busy(false);
                match result {
                    Err(_) => show.message(copy::blocked(action, false, l), true),
                    Ok(plan) => show.list(ticket, plan),
                }
            },
        );
    }

    fn list(self: &Rc<Self>, ticket: u64, plan: Plan) {
        let l = self.loc;
        let Some(rows) = self.rows.upgrade() else {
            return;
        };
        let mut count = 0;
        let mut kdl = false;
        for item in plan.items() {
            let line = row(item, l);
            if let Some(scope) = item.scope
                && item.status == Status::Ready
            {
                count += 1;
                kdl |= matches!(
                    scope,
                    Scope::Desktop
                        | Scope::Input
                        | Scope::Layout
                        | Scope::Animation
                        | Scope::DisplayColors
                );
                if plan.action() != Action::Export {
                    let review = make_pill_button(tr(l, "查看更改", "Review"), false);
                    let view = self.clone();
                    let plan = plan.clone();
                    review
                        .connect_clicked(move |_| view.confirm(ticket, plan.clone(), Some(scope)));
                    line.append(&review);
                }
            }
            rows.append(&line);
        }
        let summary = if plan.action() == Action::Undo {
            if l.is_zh() {
                format!("可撤销 {count} 项")
            } else {
                format!("Undo available for {count} groups")
            }
        } else {
            let number = if plan.action() == Action::Export {
                count
            } else {
                plan.items().len()
            };
            let files = format_bundle_count_badge(number, l);
            let details = copy::format_bundle_preview_summary(count, plan.payload_bytes(), kdl, l);
            format!(
                "{} {} · {files}\n{details}",
                tr(l, "格式版本", "Format version"),
                plan.version()
            )
        };
        if let Some(header) = self.summary.upgrade() {
            header.set_text(&summary);
        }
        if let Some(panel) = self.panel.upgrade() {
            panel.set_visible(true);
        }
        self.message(match plan.action(){
            Action::Export=>copy::excluded(l),
            Action::Import=>tr(l,
                "只导入你信任的设置。每次确认一项，本机会保留该项最近一次导入的撤销记录。",
                "Import only settings you trust. Confirm one group at a time. The last import of each group can be undone."),
            Action::Undo=>tr(l,
                "只撤销与上次导入结果完全相符的项目，不需要原迁移包。",
                "Only unchanged imports can be undone. The original bundle is not needed."),
        },false);
        if plan.action() == Action::Export && count > 0 {
            let button = make_pill_button(tr(l, "核对并导出", "Review and export"), true);
            let view = self.clone();
            button.connect_clicked(move |_| view.confirm(ticket, plan.clone(), None));
            // Place the action before the scrollable list of all 13 statuses.
            rows.prepend(&button);
        }
    }

    fn confirm(self: &Rc<Self>, ticket: u64, plan: Plan, scope: Option<Scope>) {
        let Some(cancelled) = self.gate.token(ticket) else {
            return;
        };
        if self.gate.busy.get() {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let l = self.loc;
        let action = plan.action();
        let dialog = dialog::build(action, plan.items(), scope, self.rt.read_only_mode, l);
        let called = self.clone();
        self.busy(true);
        dialog.choose(
            Some(&window),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                if called.gate.token(ticket).is_none() {
                    return;
                }
                if response != "apply" || called.rt.read_only_mode || called.window().is_none() {
                    called.busy(false);
                    return;
                }
                // The active editor can contain unsaved text. Refuse a conflicting
                // edit, and never discard text that appeared while saving.
                let niri = matches!(
                    scope,
                    Some(
                        Scope::Input
                            | Scope::Desktop
                            | Scope::Layout
                            | Scope::Animation
                            | Scope::DisplayColors
                    )
                );
                if niri && called.coord.editor_dirty.get() {
                    called.message(
                        tr(
                            l,
                            "请先处理编辑器中的未保存更改。",
                            "Resolve unsaved editor changes first.",
                        ),
                        true,
                    );
                    called.busy(false);
                    return;
                }
                called.message(
                    tr(l, "正在保存并核对结果…", "Saving and verifying the result…"),
                    false,
                );
                let done = called.clone();
                called.coord.spawn_scoped(
                    &called.rt,
                    async move {
                        match scope {
                            Some(s) => plan.apply(s, cancelled).await,
                            None => plan.export(cancelled).await.map(|_| ()),
                        }
                    },
                    move |result| {
                        if done.gate.token(ticket).is_none() {
                            return;
                        }
                        done.gate.invalidate();
                        done.clear(action == Action::Export && result.is_ok());
                        done.busy(false);
                        if result.is_err() {
                            done.message(copy::blocked(action, true, l), true);
                            return;
                        }
                        if scope == Some(Scope::Appearance) {
                            done.rt.reload_saved_appearance();
                        }
                        if niri && !done.coord.editor_dirty.get() {
                            done.hooks.trigger_reload_active_editor();
                        }
                        done.message(
                            match action {
                                Action::Export => tr(
                                    l,
                                    "已新建迁移包并核对文件。",
                                    "Bundle created and verified.",
                                ),
                                Action::Import => tr(
                                    l,
                                    "已核对并保存这一项。可继续核对其他项目，或撤销导入。",
                                    "Saved and verified. Review another group or undo the import.",
                                ),
                                Action::Undo => tr(
                                    l,
                                    "已恢复导入前的内容并核对结果。",
                                    "Previous contents restored and verified.",
                                ),
                            },
                            false,
                        );
                    },
                );
            },
        );
    }
}
