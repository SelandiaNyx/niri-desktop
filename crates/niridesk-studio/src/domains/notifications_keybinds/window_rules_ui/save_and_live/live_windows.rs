//! Companion Card 2 (`"niri-live-windows"`) — live running Niri window picker that lets users
//! populate exact `^app_id$` regexes without opening a terminal.
//!
//! - **Lifecycle invariant**: `render_live_windows`, `fetch_live_windows`, and each row's
//!   `pick_btn.connect_clicked` closure hold only `glib::WeakRef` widget handles so tearing down
//!   the card releases all GTK widgets without reference cycles.
//! - **Safety boundary**: `app_id`, `title`, tooltip, rule display name, and status/toast text
//!   are sanitized against control/Bidi chars; `escape_exact_regex_anchor` receives the raw
//!   `app_id` so exact Niri regex matching is never altered. In `read_only_mode`, Fill Rule
//!   buttons remain insensitive with `ro_tip` and unconnected.

use std::{cell::Cell, rc::Rc};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriWindow, validate_window_rule_regex};

use super::super::composer_ui::RulesComposerUi;
use super::super::templates_helpers::{
    escape_exact_regex_anchor, format_live_windows_badge, format_picked_window_status,
};
use super::sanitize::{
    WINDOW_APP_ID_MAX_CHARS, WINDOW_TITLE_MAX_CHARS, filter_and_sort_live_windows,
    sanitize_display_text,
};
use crate::domains::{
    DomainCoordinator, build_empty_state, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_disclosure_expanded,
};
use crate::runtime::StudioRuntime;

/// Weak GTK handles to the composer widgets populated when a user picks a running window.
#[derive(Clone)]
struct WeakLiveFormTargets {
    name_entry: glib::WeakRef<gtk4::Entry>,
    app_id_entry: glib::WeakRef<gtk4::Entry>,
    title_entry: glib::WeakRef<gtk4::Entry>,
    workspace_entry: glib::WeakRef<gtk4::Entry>,
    btn_save_rule: glib::WeakRef<gtk4::Button>,
    btn_cancel_edit: glib::WeakRef<gtk4::Button>,
    status_lbl: glib::WeakRef<gtk4::Label>,
    builder_disc: glib::WeakRef<gtk4::Box>,
}

impl WeakLiveFormTargets {
    fn from_composer_ui(ui: &RulesComposerUi) -> Self {
        Self {
            name_entry: ui.name_entry.downgrade(),
            app_id_entry: ui.app_id_entry.downgrade(),
            title_entry: ui.title_entry.downgrade(),
            workspace_entry: ui.workspace_entry.downgrade(),
            btn_save_rule: ui.btn_save_rule.downgrade(),
            btn_cancel_edit: ui.btn_cancel_edit.downgrade(),
            status_lbl: ui.status_lbl.downgrade(),
            builder_disc: ui.builder_disc.downgrade(),
        }
    }
}

// Single internal call site (`live_windows.rs`); passes 10 distinct window/form/runtime handles directly.
#[allow(clippy::too_many_arguments)]
fn build_live_window_row(
    win: NiriWindow,
    targets: &WeakLiveFormTargets,
    edit_id: &Rc<std::cell::RefCell<Option<String>>>,
    save_busy: &Rc<std::cell::Cell<bool>>,
    validate_live: &Rc<dyn Fn()>,
    reset_form_fn: &Rc<dyn Fn()>,
    coord: &DomainCoordinator,
    ro: bool,
    ro_tip: &'static str,
    loc: UiLocale,
) -> gtk4::Box {
    let raw_app_id = win.app_id.unwrap_or_default();
    let display_app_id = sanitize_display_text(&raw_app_id, WINDOW_APP_ID_MAX_CHARS);
    let clean_title = sanitize_display_text(
        win.title.as_deref().unwrap_or("").trim(),
        WINDOW_TITLE_MAX_CHARS,
    );

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.set_hexpand(true);

    let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let id_lbl = gtk4::Label::new(Some(&display_app_id));
    id_lbl.add_css_class("nd-row-title");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 38);
    title_row.append(&id_lbl);

    if win.is_floating {
        let fl_b = gtk4::Label::new(Some(tr(loc, "悬浮", "Floating")));
        fl_b.add_css_class("nd-badge");
        fl_b.add_css_class("nd-badge-accent");
        title_row.append(&fl_b);
    }
    if win.is_focused {
        let foc_b = gtk4::Label::new(Some(tr(loc, "当前焦点", "Focused")));
        foc_b.add_css_class("nd-badge");
        foc_b.add_css_class("nd-badge-ok");
        title_row.append(&foc_b);
    }
    col.append(&title_row);

    if !clean_title.is_empty() {
        let t_lbl = gtk4::Label::new(Some(&clean_title));
        t_lbl.add_css_class("nd-caption");
        t_lbl.add_css_class("nd-user-content");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_tooltip_text(Some(&clean_title));
        configure_ellipsize(&t_lbl, 56);
        col.append(&t_lbl);
    }

    let pick_btn = make_pill_button(tr(loc, "填入规则", "Fill Rule"), false);
    pick_btn.set_valign(gtk4::Align::Center);
    // A GTK entry cannot represent embedded NUL or multiline text. Refuse
    // an inexact sample instead of populating a different application ID.
    let pattern = (raw_app_id.len() <= 512 && raw_app_id.trim() == raw_app_id)
        .then(|| escape_exact_regex_anchor(&raw_app_id))
        .filter(|pattern| validate_window_rule_regex(pattern).is_ok());
    if ro || pattern.is_none() {
        pick_btn.set_sensitive(false);
        pick_btn.set_tooltip_text(Some(if ro {
            ro_tip
        } else {
            tr(
                loc,
                "应用标识无法安全填入，请手动输入匹配条件。",
                "Cannot fill this app ID safely. Enter the match manually.",
            )
        }));
    } else {
        let targets_c = targets.clone();
        let eid_c = Rc::clone(edit_id);
        let busy_c = Rc::clone(save_busy);
        let val_c = Rc::clone(validate_live);
        let rst_c = Rc::clone(reset_form_fn);
        let coord_c = coord.clone();
        pick_btn.connect_clicked(move |button| {
            let Some(pattern) = pattern.as_ref() else {
                return;
            };
            if busy_c.get() || !button.is_mapped() || !button.is_sensitive() {
                return;
            }
            rst_c();
            if let Some(disc) = targets_c.builder_disc.upgrade() {
                set_disclosure_expanded(&disc, true);
            }
            *eid_c.borrow_mut() = None;
            if let Some(ne) = targets_c.name_entry.upgrade() {
                ne.set_text(&display_app_id);
            }
            if let Some(te) = targets_c.title_entry.upgrade() {
                te.set_text("");
            }
            if let Some(wse) = targets_c.workspace_entry.upgrade() {
                wse.set_text("");
            }
            if let Some(bs) = targets_c.btn_save_rule.upgrade() {
                bs.set_label(tr(loc, "检查新规则", "Review new rule"));
            }
            if let Some(bc) = targets_c.btn_cancel_edit.upgrade() {
                bc.set_visible(false);
            }
            if let Some(ae) = targets_c.app_id_entry.upgrade() {
                // Keep exact raw app_id when constructing the anchored regex.
                ae.set_text(pattern);
                val_c();
                let _ = ae.grab_focus();
            } else {
                val_c();
            }
            let msg = format_picked_window_status(&display_app_id, loc);
            if let Some(st) = targets_c.status_lbl.upgrade() {
                st.remove_css_class("error");
                st.add_css_class("nd-user-content");
                st.set_text(&msg);
            }
            coord_c.toast(tr(
                loc,
                "已填入应用标识，尚未保存。",
                "App ID filled in. Nothing has been saved.",
            ));
        });
    }

    row.append(&col);
    row.append(&pick_btn);
    row
}

/// Build the `"niri-live-windows"` companion card that lists live Niri windows for 1-click sampling.
pub(in super::super) fn build_live_windows_card(
    ui: &RulesComposerUi,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ro_tip = ui.ro_tip;
    let (live_card, live_hdr, live_body) = build_section_card(
        tr(
            loc,
            "当前运行窗口一键取样",
            "Pick from Running Niri Windows",
        ),
        Some(tr(
            loc,
            "选择窗口填入应用标识。仅修改草稿，保存前可继续调整。",
            "Choose a window to fill in its app ID. You can adjust the draft before saving.",
        )),
    );
    live_card.set_vexpand(true);
    live_body.set_vexpand(true);

    let live_count_badge = gtk4::Label::new(Some(&format_live_windows_badge(0, loc)));
    live_count_badge.add_css_class("nd-badge");
    live_count_badge.add_css_class("nd-tabular");
    let live_refresh_btn = make_pill_button(tr(loc, "刷新窗口列表", "Refresh Windows"), false);
    live_hdr.append(&live_count_badge);
    live_hdr.append(&live_refresh_btn);

    let live_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    live_list_box.set_hexpand(true);
    live_list_box.set_vexpand(true);
    let live_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(180)
        .hexpand(true)
        .vexpand(true)
        .child(&live_list_box)
        .build();
    live_body.append(&live_scroll);

    if runtime.read_only_mode {
        live_refresh_btn.set_sensitive(false);
        live_count_badge.set_text(ro_tip);
        return live_card;
    }

    let render_live_windows: Rc<dyn Fn(Option<Vec<NiriWindow>>)> = {
        let list_weak = live_list_box.downgrade();
        let badge_weak = live_count_badge.downgrade();
        let targets = WeakLiveFormTargets::from_composer_ui(ui);
        let edit_id = Rc::clone(&ui.editing_rule_id);
        let busy_r = Rc::clone(&ui.save_busy);
        let val_fn = Rc::clone(&ui.validate_live);
        let rst_fn = Rc::clone(&ui.reset_form_fn);
        let coord_p = coord.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |res: Option<Vec<NiriWindow>>| {
            let (Some(list_w), Some(badge_w)) = (list_weak.upgrade(), badge_weak.upgrade()) else {
                return;
            };
            clear_box_children(&list_w);
            match res {
                Some(raw_windows) => {
                    let windows = filter_and_sort_live_windows(raw_windows);
                    badge_w.set_text(&format_live_windows_badge(windows.len(), loc));
                    if windows.is_empty() {
                        let empty = build_empty_state(
                            "preferences-system-windows-symbolic",
                            tr(
                                loc,
                                "当前没有检测到运行中的窗口",
                                "No Running Windows Detected",
                            ),
                            tr(
                                loc,
                                "打开需要定制规则的应用后点击「刷新窗口列表」，即可一键提取精确的应用标识。",
                                "Open an application you want to customize and click Refresh Windows to pick its exact app-id.",
                            ),
                        );
                        empty.set_vexpand(true);
                        empty.set_valign(gtk4::Align::Center);
                        list_w.append(&empty);
                        return;
                    }

                    let win_list = build_list();
                    for win in windows {
                        let row = build_live_window_row(
                            win, &targets, &edit_id, &busy_r, &val_fn, &rst_fn, &coord_p, ro,
                            ro_tip, loc,
                        );
                        win_list.append(&row);
                    }
                    list_w.append(&win_list);
                }
                None => {
                    badge_w.set_text(&format_live_windows_badge(0, loc));
                    let empty = build_empty_state(
                        "preferences-system-windows-symbolic",
                        tr(
                            loc,
                            "当前未连接实时 Niri 会话",
                            "Live Niri Session Unavailable",
                        ),
                        tr(
                            loc,
                            "无法读取当前窗口。仍可在上方手动输入应用标识。",
                            "Running windows are unavailable. You can still enter an app ID above.",
                        ),
                    );
                    empty.set_vexpand(true);
                    empty.set_valign(gtk4::Align::Center);
                    list_w.append(&empty);
                }
            }
        })
    };

    // A tab switch retires the sample and clears titles. A late response
    // cannot reinsert them into a hidden or newly mapped card.
    let ticket = Rc::new(Cell::new(0_u64));
    let fetch_live_windows: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_f = coord.clone();
        let render_f = Rc::clone(&render_live_windows);
        let btn_weak = live_refresh_btn.downgrade();
        let ticket = ticket.clone();
        Rc::new(move || {
            let Some(button) = btn_weak
                .upgrade()
                .filter(|b| b.is_mapped() && b.is_sensitive())
            else {
                return;
            };
            let Some(client) = rt.niri.clone() else {
                render_f(None);
                return;
            };
            let current = ticket.get().wrapping_add(1);
            ticket.set(current);
            button.set_sensitive(false);
            let btn_done = btn_weak.clone();
            let ticket = ticket.clone();
            let render_done = Rc::clone(&render_f);
            coord_f.spawn_scoped(
                &rt,
                async move { client.windows().await.ok() },
                move |res| {
                    if ticket.get() == current
                        && let Some(button) = btn_done.upgrade().filter(|b| b.is_mapped())
                    {
                        button.set_sensitive(true);
                        render_done(res);
                    }
                },
            );
        })
    };
    let on_load = fetch_live_windows.clone();
    live_refresh_btn.connect_clicked(move |_| fetch_live_windows());
    live_refresh_btn.connect_map(move |_| on_load());
    let list = live_list_box.downgrade();
    let badge = live_count_badge.downgrade();
    live_refresh_btn.connect_unmap(move |button| {
        ticket.set(ticket.get().wrapping_add(1));
        button.set_sensitive(true);
        if let Some(host) = list.upgrade() {
            clear_box_children(&host);
        }
        if let Some(badge) = badge.upgrade() {
            badge.set_text(&format_live_windows_badge(0, loc));
        }
    });
    live_card
}
