//! `"services-systemd"` card shell, User/System scope toggle, debounced search & async hydration.
//!
//! - **What this file owns**: `build_systemd_units_card` assembling the search bar, scrollable
//!   unit container, enablement map caches, monotonic search/reload sequence counter, and
//!   `destroy` cleanup for the weak-referenced reload closure slot, and debounced search timer
//!   cancellation on `unmap`/`destroy`.
//! - **Does NOT own**: Per-unit row widgets or action dialogs (`unit_rows.rs`) or boot timing
//!   profiling (`boot_profile.rs`).
//! - **Safety boundaries**: Never blocks the GTK main thread; stale async results are dropped
//!   via `svc_search_seq`; closure/timer widget handles use `downgrade()` to eliminate strong
//!   reference cycles; external error text is Bidi/control-sanitized before display.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdServiceInfo, list_systemd_services, list_systemd_unit_enablement};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, make_pill_button,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::super::{LogJumpFn, RefreshSlot, RefreshWeakSlot};
use super::inspector_and_badges::format_unit_count_badge;
use super::unit_rows::populate_systemd_rows;

const MAX_ERROR_DISPLAY_CHARS: usize = 160;

/// Canonical 17-character set of Unicode Bidi controls, word joiner, zero-width marks, and BOM.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line backend error text for GTK labels, tooltips, and toasts.
/// Collapses whitespace before `is_control()` so line breaks separate tokens instead of fusing them.
fn sanitize_error_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_DISPLAY_CHARS.saturating_mul(4)));
    let (mut len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
        } else if !ch.is_control() && !is_bidi_or_invisible_format(ch) {
            if len.saturating_add(usize::from(pending_space) + 1) > MAX_ERROR_DISPLAY_CHARS {
                truncated = true;
                break;
            }
            if std::mem::take(&mut pending_space) {
                out.push(' ');
                len += 1;
            }
            out.push(ch);
            len += 1;
        }
    }
    if truncated {
        while len >= MAX_ERROR_DISPLAY_CHARS && out.pop().is_some() {
            len -= 1;
        }
        out.truncate(out.trim_end().len());
        out.push('…');
    }
    out
}

/// Cancel any pending debounce timer, releasing `RefMut` before calling `SourceId::remove()`.
fn cancel_debounce_timer(seq: &Cell<u64>, timer: &RefCell<Option<glib::SourceId>>) {
    seq.set(seq.get().wrapping_add(1));
    let prev = timer.try_borrow_mut().ok().and_then(|mut s| s.take());
    if let Some(src) = prev {
        src.remove();
    }
}

/// Build `"services-systemd"` (User + System Polkit systemd service control center).
pub(in crate::domains::storage_services) fn build_systemd_units_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (svc_card, svc_actions, svc_body) = build_section_card(
        tr(
            loc,
            "systemd 服务与自启控制中心",
            "Systemd Service & Unit Control Center",
        ),
        Some(tr(
            loc,
            "统一检索用户会话与系统级 systemd 服务：支持启停重启、开机自启切换、单元文件检视及一键跳转日志。",
            "Control user session and system-wide systemd units with Polkit elevation, boot enablement toggles, unit file inspection, and instant log jumping.",
        )),
    );

    let user_scope_flag = Rc::new(Cell::new(true));
    let btn_user_svcs = make_pill_button(tr(loc, "用户会话服务", "User Services"), true);
    let btn_sys_svcs = make_pill_button(tr(loc, "系统级服务", "System Services"), false);
    let svc_count_badge = gtk4::Label::new(Some(&format_unit_count_badge(
        initial.systemd_services.len(),
        loc,
    )));
    svc_count_badge.add_css_class("nd-badge");
    svc_count_badge.add_css_class("nd-tabular");
    let btn_svc_refresh = gtk4::Button::with_label(tr(loc, "刷新服务", "Refresh"));
    btn_svc_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_svc_refresh);

    svc_actions.append(&svc_count_badge);
    svc_actions.append(&btn_user_svcs);
    svc_actions.append(&btn_sys_svcs);
    svc_actions.append(&btn_svc_refresh);

    let svc_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索服务单元名称（例如 pipewire.service、xdg-desktop-portal.service）…",
            "Filter systemd unit names (e.g. pipewire.service, portal)...",
        ))
        .hexpand(true)
        .build();
    svc_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索 systemd 服务单元",
        "Filter systemd unit names",
    ))]);
    svc_body.append(&svc_search);

    let svc_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .max_content_height(320)
        .hexpand(true)
        .build();
    svc_scroll.add_css_class("nd-code-scroll");
    let svc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    svc_list_box.set_margin_top(6);
    svc_list_box.set_margin_bottom(6);
    svc_list_box.set_margin_start(6);
    svc_list_box.set_margin_end(6);
    svc_scroll.set_child(Some(&svc_list_box));
    svc_body.append(&svc_scroll);

    let cached_services: Rc<RefCell<Vec<SystemdServiceInfo>>> =
        Rc::new(RefCell::new(initial.systemd_services.clone()));
    let user_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let sys_enablement: Rc<RefCell<HashMap<String, String>>> =
        Rc::new(RefCell::new(HashMap::new()));
    let user_enablement_loaded = Rc::new(Cell::new(false));
    let sys_enablement_loaded = Rc::new(Cell::new(false));
    let svc_reload_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let svc_reload_weak: RefreshWeakSlot = Rc::downgrade(&svc_reload_slot);

    populate_systemd_rows(
        &svc_list_box,
        &cached_services.borrow(),
        &user_enablement.borrow(),
        user_enablement_loaded.get(),
        runtime,
        coord,
        &svc_reload_weak,
        jump_to_unit_logs,
        loc,
    );

    let svc_search_seq = Rc::new(Cell::new(0_u64));
    let reload_services: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&user_scope_flag);
        let search_w = svc_search.downgrade();
        let list_w = svc_list_box.downgrade();
        let count_w = svc_count_badge.downgrade();
        let seq_ref = Rc::clone(&svc_search_seq);
        let slot_w = svc_reload_weak.clone();
        let btn_rf_w = btn_svc_refresh.downgrade();
        let cached_r = Rc::clone(&cached_services);
        let u_en_r = Rc::clone(&user_enablement);
        let s_en_r = Rc::clone(&sys_enablement);
        let u_loaded_r = Rc::clone(&user_enablement_loaded);
        let s_loaded_r = Rc::clone(&sys_enablement_loaded);
        let jump_r = Rc::clone(jump_to_unit_logs);

        Rc::new(move || {
            let Some(search_entry) = search_w.upgrade() else {
                return;
            };
            let user_scope = scope_ref.get();
            let kw = search_entry.text().to_string();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let seq_check = Rc::clone(&seq_ref);
            let list_done_w = list_w.clone();
            let count_done_w = count_w.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let slot_done = slot_w.clone();
            let cached_done = Rc::clone(&cached_r);
            let u_en_done = Rc::clone(&u_en_r);
            let s_en_done = Rc::clone(&s_en_r);
            let u_loaded_done = Rc::clone(&u_loaded_r);
            let s_loaded_done = Rc::clone(&s_loaded_r);
            let jump_done = Rc::clone(&jump_r);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let filt = if kw.trim().is_empty() {
                        None
                    } else {
                        Some(kw.as_str())
                    };
                    let (svcs_res, enable_map) = tokio::join!(
                        list_systemd_services(user_scope, filt),
                        list_systemd_unit_enablement(user_scope),
                    );
                    (svcs_res.map_err(|e| e.to_string()), enable_map)
                },
                move |(svcs_res, enable_map)| {
                    if seq_check.get() != seq {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    let (Some(list_done), Some(count_done)) =
                        (list_done_w.upgrade(), count_done_w.upgrade())
                    else {
                        return;
                    };
                    let units = match svcs_res {
                        Ok(u) => u,
                        Err(err) => {
                            let err_disp = sanitize_error_text(&err);
                            set_badge_state(
                                &count_done,
                                BadgeKind::Err,
                                tr(loc, "读取失败", "Load Failed"),
                            );
                            count_done.set_tooltip_text(Some(&err_disp));
                            clear_box_children(&list_done);
                            let err_lbl = gtk4::Label::new(Some(&match loc {
                                UiLocale::ZhCn => format!("读取 systemd 服务列表失败：{err_disp}"),
                                UiLocale::EnUs => {
                                    format!("Failed listing systemd services: {err_disp}")
                                }
                            }));
                            err_lbl.add_css_class("nd-caption");
                            err_lbl.add_css_class("error");
                            err_lbl.set_halign(gtk4::Align::Start);
                            err_lbl.set_wrap(true);
                            list_done.append(&err_lbl);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("读取服务列表失败：{err_disp}"),
                                UiLocale::EnUs => format!("Failed loading services: {err_disp}"),
                            });
                            return;
                        }
                    };
                    *cached_done.borrow_mut() = units.clone();
                    if user_scope {
                        *u_en_done.borrow_mut() = enable_map;
                        u_loaded_done.set(true);
                    } else {
                        *s_en_done.borrow_mut() = enable_map;
                        s_loaded_done.set(true);
                    }
                    set_badge_state(
                        &count_done,
                        BadgeKind::Neutral,
                        &format_unit_count_badge(units.len(), loc),
                    );
                    count_done.set_tooltip_text(None);
                    let map_ref = if user_scope {
                        u_en_done.borrow()
                    } else {
                        s_en_done.borrow()
                    };
                    populate_systemd_rows(
                        &list_done,
                        &units,
                        &map_ref,
                        true,
                        &rt_done,
                        &coord_done,
                        &slot_done,
                        &jump_done,
                        loc,
                    );
                },
            );
        })
    };
    *svc_reload_slot.borrow_mut() = Some(Rc::clone(&reload_services));
    {
        let slot_clear = Rc::clone(&svc_reload_slot);
        svc_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    // Non-blocking initial load for enablement states (and units if fast-init left them empty)
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let scope_init = Rc::clone(&user_scope_flag);
        let list_init_w = svc_list_box.downgrade();
        let count_init_w = svc_count_badge.downgrade();
        let cached_init = Rc::clone(&cached_services);
        let u_en_init = Rc::clone(&user_enablement);
        let u_loaded_init = Rc::clone(&user_enablement_loaded);
        let slot_init = svc_reload_weak;
        let jump_init = Rc::clone(jump_to_unit_logs);
        let need_units = initial.systemd_services.is_empty();

        coord.spawn_scoped(
            runtime,
            async move {
                let svcs_res = if need_units {
                    Some(
                        list_systemd_services(true, None)
                            .await
                            .map_err(|e| e.to_string()),
                    )
                } else {
                    None
                };
                let enable_map = list_systemd_unit_enablement(true).await;
                (svcs_res, enable_map)
            },
            move |(svcs_res, enable_map)| {
                *u_en_init.borrow_mut() = enable_map;
                u_loaded_init.set(true);
                if let Some(res) = svcs_res {
                    match res {
                        Ok(svcs) => {
                            *cached_init.borrow_mut() = svcs;
                        }
                        Err(err) => {
                            if scope_init.get()
                                && let (Some(list_init), Some(count_init)) =
                                    (list_init_w.upgrade(), count_init_w.upgrade())
                            {
                                let err_disp = sanitize_error_text(&err);
                                set_badge_state(
                                    &count_init,
                                    BadgeKind::Err,
                                    tr(loc, "读取失败", "Load Failed"),
                                );
                                count_init.set_tooltip_text(Some(&err_disp));
                                clear_box_children(&list_init);
                                let err_lbl = gtk4::Label::new(Some(&match loc {
                                    UiLocale::ZhCn => format!("读取用户会话服务失败：{err_disp}"),
                                    UiLocale::EnUs => {
                                        format!("Failed loading user services: {err_disp}")
                                    }
                                }));
                                err_lbl.add_css_class("nd-caption");
                                err_lbl.add_css_class("error");
                                err_lbl.set_halign(gtk4::Align::Start);
                                err_lbl.set_wrap(true);
                                list_init.append(&err_lbl);
                            }
                            return;
                        }
                    }
                }
                if scope_init.get()
                    && let (Some(list_init), Some(count_init)) =
                        (list_init_w.upgrade(), count_init_w.upgrade())
                {
                    let units = cached_init.borrow();
                    set_badge_state(
                        &count_init,
                        BadgeKind::Neutral,
                        &format_unit_count_badge(units.len(), loc),
                    );
                    populate_systemd_rows(
                        &list_init,
                        &units,
                        &u_en_init.borrow(),
                        true,
                        &rt_init,
                        &coord_init,
                        &slot_init,
                        &jump_init,
                        loc,
                    );
                }
            },
        );
    }

    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u_w = btn_user_svcs.downgrade();
        let b_s_w = btn_sys_svcs.downgrade();
        let rel_w = Rc::downgrade(&reload_services);
        btn_user_svcs.connect_clicked(move |_| {
            scope_ref.set(true);
            if let Some(b_u) = b_u_w.upgrade() {
                set_pill_active(&b_u, true);
            }
            if let Some(b_s) = b_s_w.upgrade() {
                set_pill_active(&b_s, false);
            }
            if let Some(rel) = rel_w.upgrade() {
                rel();
            }
        });
    }
    {
        let scope_ref = Rc::clone(&user_scope_flag);
        let b_u_w = btn_user_svcs.downgrade();
        let b_s_w = btn_sys_svcs.downgrade();
        let rel_w = Rc::downgrade(&reload_services);
        btn_sys_svcs.connect_clicked(move |_| {
            scope_ref.set(false);
            if let Some(b_u) = b_u_w.upgrade() {
                set_pill_active(&b_u, false);
            }
            if let Some(b_s) = b_s_w.upgrade() {
                set_pill_active(&b_s, true);
            }
            if let Some(rel) = rel_w.upgrade() {
                rel();
            }
        });
    }
    {
        let rel_w = Rc::downgrade(&reload_services);
        btn_svc_refresh.connect_clicked(move |_| {
            if let Some(rel) = rel_w.upgrade() {
                rel();
            }
        });
    }
    {
        let rel_weak = Rc::downgrade(&reload_services);
        // Keep debounce sequence separate from `svc_search_seq` so tab unmap cannot strand
        // an in-flight refresh with `btn_svc_refresh` permanently insensitive.
        let debounce_seq = Rc::new(Cell::new(0_u64));
        let debounce_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        {
            let seq_ref = Rc::clone(&debounce_seq);
            let timer_ref = Rc::clone(&debounce_timer);
            svc_search.connect_search_changed(move |entry| {
                cancel_debounce_timer(&seq_ref, &timer_ref);
                let seq = seq_ref.get();
                let seq_check = Rc::clone(&seq_ref);
                let timer_done = Rc::clone(&timer_ref);
                let entry_w = entry.downgrade();
                let rel_w = rel_weak.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(180), move || {
                    if let Ok(mut slot) = timer_done.try_borrow_mut() {
                        slot.take();
                    }
                    if entry_w.upgrade().is_some()
                        && seq_check.get() == seq
                        && let Some(rel_c) = rel_w.upgrade()
                    {
                        rel_c();
                    }
                });
                if let Ok(mut slot) = timer_ref.try_borrow_mut() {
                    *slot = Some(src);
                }
            });
        }
        let (seq_unmap, timer_unmap) = (Rc::clone(&debounce_seq), Rc::clone(&debounce_timer));
        svc_search.connect_unmap(move |_| cancel_debounce_timer(&seq_unmap, &timer_unmap));
        svc_search.connect_destroy(move |_| cancel_debounce_timer(&debounce_seq, &debounce_timer));
    }

    svc_card
}
