//! Outer `"config-backups-history"` card builder and cycle-free async reload wiring via
//! [`WeakBackupWidgets`].
//!
//! - **Owns**: building the section card, list render loop, expandable footer, background
//!   directory loader, and `ConfigsAuditHooks::refresh_backup_archive` registration.
//! - **Does NOT own**: preview panel (`preview_panel.rs`), per-row widget layout (`row_build.rs`),
//!   or copy formatters (`helpers.rs`).
//! - **Cycle-free invariant**: Replaces strong widget captures inside `trigger_load` and
//!   `render_fn` with `glib::WeakRef` handles so tearing down the card releases every widget
//!   immediately (even before `trigger_slot` or cross-card hooks are cleared).

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{StoredConfigBackupItem, list_all_config_backups};

use super::super::snapshots_card::{INITIAL_BACKUP_CAP, MAX_FETCH_BACKUPS};
use super::helpers::{
    format_backup_count_badge, format_backup_footer_note, format_backup_load_error,
    format_backup_refresh_error,
};
use super::preview_panel::build_preview_panel;
use super::row_build::{BackupRowCtx, build_backup_row};
use crate::domains::configs_audit::{BoolTriggerSlot, ConfigsAuditHooks};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    make_pill_button, set_badge_state,
};
use crate::runtime::StudioRuntime;

type WeakRenderSlot = Rc<RefCell<Option<Weak<dyn Fn()>>>>;

/// Weak handles to mutable widgets inside `"config-backups-history"`.
/// Captured by signal, render, and async callbacks to eliminate strong GTK reference cycles.
#[derive(Clone)]
pub(super) struct WeakBackupWidgets {
    pub(super) list_box: glib::WeakRef<gtk4::Box>,
    pub(super) count_badge: glib::WeakRef<gtk4::Label>,
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) preview_panel: glib::WeakRef<gtk4::Box>,
    pub(super) prev_path_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) prev_buf: glib::WeakRef<gtk4::TextBuffer>,
}

#[derive(Clone)]
struct BackupArchiveState {
    items: Rc<RefCell<Vec<StoredConfigBackupItem>>>,
    load_error: Rc<RefCell<Option<String>>>,
    show_all: Rc<Cell<bool>>,
    probed_once: Rc<Cell<bool>>,
}

/// Build Card `"config-backups-history"` inspecting `$XDG_STATE_HOME/niridesk/config-backups/`.
pub(in crate::domains::configs_audit) fn build_config_backups_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(loc, "单文件配置历史备份归档", "Config Backup History Archive"),
        Some(tr(
            loc,
            "集中浏览编辑器保存、内核调优、模块策略与 pacnew 处理前自动留存的历史备份，支持内容预览与按需清理。",
            "Browse local .bak backups created before config edits, kernel tuning, module updates, and .pacnew resolutions.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Loading...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新备份", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取本地配置备份目录…",
        "Loading local configuration backup archive...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(150)
        .max_content_height(260)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    let (preview_panel, prev_path_lbl, prev_buf) = build_preview_panel(loc);
    body.append(&preview_panel);

    let widgets = WeakBackupWidgets {
        list_box: list_box.downgrade(),
        count_badge: count_badge.downgrade(),
        refresh_btn: refresh_btn.downgrade(),
        preview_panel: preview_panel.downgrade(),
        prev_path_lbl: prev_path_lbl.downgrade(),
        prev_buf: prev_buf.downgrade(),
    };
    let state = BackupArchiveState {
        items: Rc::new(RefCell::new(Vec::new())),
        load_error: Rc::new(RefCell::new(None)),
        show_all: Rc::new(Cell::new(false)),
        probed_once: Rc::new(Cell::new(false)),
    };

    let trigger_slot: BoolTriggerSlot = Rc::new(RefCell::new(None));
    let row_ctx = BackupRowCtx {
        rt: runtime.clone(),
        coord: coord.clone(),
        widgets: widgets.clone(),
        trig_weak: Rc::downgrade(&trigger_slot),
        loc,
        ro_tip,
    };

    let self_render_slot: WeakRenderSlot = Rc::new(RefCell::new(None));
    let render_fn: Rc<dyn Fn()> = {
        let widgets_r = widgets.clone();
        let state_r = state.clone();
        let ctx_r = row_ctx;
        let self_r = Rc::clone(&self_render_slot);
        let render_rc: Rc<dyn Fn()> = Rc::new(move || {
            render_backup_archive(&widgets_r, &state_r, &ctx_r, &self_r);
        });
        *self_render_slot.borrow_mut() = Some(Rc::downgrade(&render_rc));
        render_rc
    };

    let trigger_load: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_l = coord.clone();
        let widgets_l = widgets;
        let state_l = state;
        let r_fn = Rc::clone(&render_fn);

        Rc::new(move |notify_toast: bool| {
            if let Some(btn) = widgets_l.refresh_btn.upgrade() {
                btn.set_sensitive(false);
            }
            let widgets_done = widgets_l.clone();
            let state_done = state_l.clone();
            let r_done = Rc::clone(&r_fn);
            let coord_done = coord_l.clone();
            coord_l.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(|| list_all_config_backups(MAX_FETCH_BACKUPS))
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn) = widgets_done.refresh_btn.upgrade() {
                        btn.set_sensitive(true);
                    }
                    state_done.probed_once.set(true);
                    match res {
                        Ok(items) => {
                            *state_done.load_error.borrow_mut() = None;
                            *state_done.items.borrow_mut() = items;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新本地配置备份历史列表。",
                                    "Refreshed config backup archive.",
                                ));
                            }
                        }
                        Err(err) => {
                            *state_done.load_error.borrow_mut() = Some(err.clone());
                            r_done();
                            coord_done.toast(&format_backup_refresh_error(&err, loc));
                        }
                    }
                },
            );
        })
    };

    *trigger_slot.borrow_mut() = Some(Rc::clone(&trigger_load));
    {
        let slot_clear = Rc::clone(&trigger_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    {
        let tl_hook = Rc::clone(&trigger_load);
        *hooks.refresh_backup_archive.borrow_mut() = Some(Rc::new(move || tl_hook(false)));
    }
    {
        let tl = Rc::clone(&trigger_load);
        refresh_btn.connect_clicked(move |_| tl(true));
    }
    trigger_load(false);

    card
}

fn render_backup_archive(
    widgets: &WeakBackupWidgets,
    state: &BackupArchiveState,
    ctx: &BackupRowCtx,
    self_render: &WeakRenderSlot,
) {
    let (Some(lb), Some(cnt_b), Some(pp)) = (
        widgets.list_box.upgrade(),
        widgets.count_badge.upgrade(),
        widgets.preview_panel.upgrade(),
    ) else {
        return;
    };
    let loc = ctx.loc;

    clear_box_children(&lb);
    if !state.probed_once.get() {
        return;
    }
    if let Some(ref err_msg) = *state.load_error.borrow() {
        pp.set_visible(false);
        set_badge_state(&cnt_b, BadgeKind::Err, tr(loc, "读取失败", "Load Failed"));
        let msg = format_backup_load_error(err_msg, loc);
        let err_lbl = gtk4::Label::new(Some(&msg));
        err_lbl.add_css_class("nd-caption");
        err_lbl.add_css_class("nd-user-content");
        err_lbl.add_css_class("error");
        err_lbl.set_halign(gtk4::Align::Start);
        err_lbl.set_wrap(true);
        err_lbl.set_xalign(0.0);
        lb.append(&err_lbl);
        return;
    }

    let list = state.items.borrow().clone();
    let capped_at_fetch = list.len() >= MAX_FETCH_BACKUPS;
    cnt_b.set_text(&format_backup_count_badge(list.len(), capped_at_fetch, loc));

    if list.is_empty() {
        pp.set_visible(false);
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "当前暂无单文件配置备份记录，修改配置或处理 pacnew 后将自动留存于此。",
            "No single-file config backups recorded yet; edits and .pacnew actions archive here automatically.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        lb.append(&empty);
        return;
    }

    let expanded = state.show_all.get();
    let display_cap = if expanded {
        list.len()
    } else {
        INITIAL_BACKUP_CAP
    };

    let backups_list = build_list();
    for item in list.iter().take(display_cap) {
        backups_list.append(&build_backup_row(item, ctx));
    }
    lb.append(&backups_list);

    if list.len() > INITIAL_BACKUP_CAP || capped_at_fetch {
        let foot = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let note_txt = format_backup_footer_note(list.len(), expanded, capped_at_fetch, loc);
        let note = gtk4::Label::new(Some(&note_txt));
        note.add_css_class("nd-caption");
        note.set_hexpand(true);
        note.set_halign(gtk4::Align::Start);
        foot.append(&note);
        if list.len() > INITIAL_BACKUP_CAP {
            let toggle_btn = make_pill_button(
                if expanded {
                    tr(loc, "收起列表", "Show Less")
                } else {
                    tr(loc, "显示全部", "Show All")
                },
                false,
            );
            let sa = Rc::clone(&state.show_all);
            let sr = Rc::clone(self_render);
            toggle_btn.connect_clicked(move |_| {
                sa.set(!sa.get());
                // Drop `RefCell` borrow before invoking so re-entrant teardown never panics.
                let f = sr.borrow().as_ref().and_then(Weak::upgrade);
                if let Some(f) = f {
                    f();
                }
            });
            foot.append(&toggle_btn);
        }
        lb.append(&foot);
    }
}
