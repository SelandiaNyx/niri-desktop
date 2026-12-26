//! Domain 7 Submodule — Systemd Timers & Scheduled Tasks Panel (`"services-timers"` inside
//! `"services"` sub-tab):
//!
//! - **Owns**: User (`--user`) and System-wide (`pkexec`) systemd `.timer` governance card
//!   coordinating [`formatters`] and [`rows`].
//! - **Does NOT own**: `.service` lifecycle management (`systemd_units/`), `systemd-analyze` boot
//!   profiler (`systemd_units/`), or `systemctl`/`pkexec` execution (`niridesk_sys::timers_smart`).
//! - **Fault-isolation & lifecycle safety**: Protected core system timers block accidental
//!   disable; system-scope mutations require `confirm_destructive` + Polkit authorization; all
//!   closure/timer widget handles use `downgrade()` to eliminate strong reference cycles.

mod formatters;
mod rows;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdTimerInfo, TimerScope, list_systemd_timers};

use crate::domains::{
    DomainCoordinator, build_section_card, make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::{LogJumpFn, RefreshSlot, RefreshWeakSlot};
use formatters::format_timer_count_badge;
use rows::{TimerRowRenderCtx, populate_timer_rows};

/// Cancel any pending debounce timer, releasing `RefMut` before calling `SourceId::remove()`.
fn cancel_debounce_timer(seq: &Cell<u64>, timer: &RefCell<Option<glib::SourceId>>) {
    seq.set(seq.get().wrapping_add(1));
    let prev = timer.try_borrow_mut().ok().and_then(|mut s| s.take());
    if let Some(src) = prev {
        src.remove();
    }
}

/// Build `"services-timers"` (User + System systemd timers & scheduled tasks card).
pub(super) fn build_timers_panel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    jump_to_unit_logs: &LogJumpFn,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "systemd 定时任务与计划调度",
            "Systemd Timers & Scheduled Tasks",
        ),
        Some(tr(
            loc,
            "查看用户与系统级定时器的下次运行时间、上次触发记录与自启状态，支持安全启停与立即运行。",
            "Inspect user and system systemd timers with next and last trigger schedules, toggle boot activation, or run tasks immediately.",
        )),
    );

    // Default to System scope so scheduled Arch maintenance timers (`paccache`, `fstrim`, `snapper`,
    // `man-db`, `fwupd-refresh`) are visible immediately while keeping User timers one click away.
    let scope_state = Rc::new(Cell::new(TimerScope::System));
    let btn_sys = make_pill_button(tr(loc, "系统级定时器", "System Timers"), true);
    let btn_user = make_pill_button(tr(loc, "用户定时器", "User Timers"), false);

    let count_badge = gtk4::Label::new(Some(tr(loc, "加载中…", "Loading...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新任务", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&btn_sys);
    actions.append(&btn_user);
    actions.append(&refresh_btn);

    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索定时器或关联服务名称（例如 snapper-cleanup.timer、fstrim.timer、paccache.timer）…",
            "Filter timer or target service units (e.g. snapper-cleanup.timer, paccache.timer, fstrim.timer)...",
        ))
        .hexpand(true)
        .build();
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索定时器或关联服务名称",
        "Filter systemd timers",
    ))]);
    body.append(&search_entry);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(200)
        .max_content_height(320)
        .hexpand(true)
        .build();
    scroll.add_css_class("nd-code-scroll");

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list_box.set_margin_top(6);
    list_box.set_margin_bottom(6);
    list_box.set_margin_start(6);
    list_box.set_margin_end(6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 systemd 定时任务列表…",
        "Loading systemd timer schedules in the background...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    scroll.set_child(Some(&list_box));
    body.append(&scroll);

    let cached_timers: Rc<RefCell<Vec<SystemdTimerInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let reload_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let reload_slot_weak: RefreshWeakSlot = Rc::downgrade(&reload_slot);

    let render_filtered: Rc<dyn Fn()> = {
        let timers_ref = Rc::clone(&cached_timers);
        let search_weak = search_entry.downgrade();
        let list_weak = list_box.downgrade();
        let badge_weak = count_badge.downgrade();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let slot_w = reload_slot_weak;
        let jump_c = Rc::clone(jump_to_unit_logs);
        Rc::new(move || {
            let (Some(search_w), Some(list_w), Some(badge_w)) = (
                search_weak.upgrade(),
                list_weak.upgrade(),
                badge_weak.upgrade(),
            ) else {
                return;
            };
            let kw = search_w.text().trim().to_ascii_lowercase();
            let all = timers_ref.borrow();
            let filtered: Vec<SystemdTimerInfo> = all
                .iter()
                .filter(|t| {
                    kw.is_empty()
                        || t.unit.to_ascii_lowercase().contains(&kw)
                        || t.activates.to_ascii_lowercase().contains(&kw)
                        || t.description.to_ascii_lowercase().contains(&kw)
                })
                .cloned()
                .collect();
            badge_w.set_text(&format_timer_count_badge(filtered.len(), loc));
            populate_timer_rows(
                &list_w,
                &filtered,
                TimerRowRenderCtx {
                    rt: &rt_c,
                    coord: &coord_c,
                    reload_slot: &slot_w,
                    jump_to_logs: &jump_c,
                    locale: loc,
                },
            );
        })
    };

    let fetch_seq = Rc::new(Cell::new(0_u64));
    let reload_timers: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&scope_state);
        let seq_ref = Rc::clone(&fetch_seq);
        let timers_ref = Rc::clone(&cached_timers);
        let render_fn = Rc::clone(&render_filtered);
        let btn_rf_weak = refresh_btn.downgrade();
        Rc::new(move || {
            let scope = scope_ref.get();
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            if let Some(btn_rf) = btn_rf_weak.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_weak = btn_rf_weak.clone();
            let seq_check = Rc::clone(&seq_ref);
            let timers_done = Rc::clone(&timers_ref);
            let render_done = Rc::clone(&render_fn);
            coord_c.spawn_scoped(&rt, list_systemd_timers(scope), move |timers| {
                if seq_check.get() != seq {
                    return;
                }
                if let Some(btn_done) = btn_done_weak.upgrade() {
                    btn_done.set_sensitive(true);
                }
                *timers_done.borrow_mut() = timers;
                render_done();
            });
        })
    };
    *reload_slot.borrow_mut() = Some(Rc::clone(&reload_timers));
    {
        let slot_clear = Rc::clone(&reload_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    reload_timers();

    {
        let scope_ref = Rc::clone(&scope_state);
        let b_s_weak = btn_sys.downgrade();
        let b_u_weak = btn_user.downgrade();
        let rel = Rc::clone(&reload_timers);
        btn_sys.connect_clicked(move |_| {
            scope_ref.set(TimerScope::System);
            if let Some(b_s) = b_s_weak.upgrade() {
                set_pill_active(&b_s, true);
            }
            if let Some(b_u) = b_u_weak.upgrade() {
                set_pill_active(&b_u, false);
            }
            rel();
        });
    }
    {
        let scope_ref = Rc::clone(&scope_state);
        let b_s_weak = btn_sys.downgrade();
        let b_u_weak = btn_user.downgrade();
        let rel = Rc::clone(&reload_timers);
        btn_user.connect_clicked(move |_| {
            scope_ref.set(TimerScope::User);
            if let Some(b_s) = b_s_weak.upgrade() {
                set_pill_active(&b_s, false);
            }
            if let Some(b_u) = b_u_weak.upgrade() {
                set_pill_active(&b_u, true);
            }
            rel();
        });
    }
    {
        let rel = Rc::clone(&reload_timers);
        refresh_btn.connect_clicked(move |_| rel());
    }
    {
        let render_weak = Rc::downgrade(&render_filtered);
        let search_seq = Rc::new(Cell::new(0_u64));
        let search_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        {
            let seq_ref = Rc::clone(&search_seq);
            let timer_ref = Rc::clone(&search_timer);
            search_entry.connect_search_changed(move |entry| {
                cancel_debounce_timer(&seq_ref, &timer_ref);
                let seq = seq_ref.get();
                let seq_check = Rc::clone(&seq_ref);
                let timer_done = Rc::clone(&timer_ref);
                let entry_weak = entry.downgrade();
                let r_w = render_weak.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    if let Ok(mut slot) = timer_done.try_borrow_mut() {
                        slot.take();
                    }
                    if entry_weak.upgrade().is_some()
                        && seq_check.get() == seq
                        && let Some(r) = r_w.upgrade()
                    {
                        r();
                    }
                });
                if let Ok(mut slot) = timer_ref.try_borrow_mut() {
                    *slot = Some(src);
                }
            });
        }
        let (seq_unmap, timer_unmap) = (Rc::clone(&search_seq), Rc::clone(&search_timer));
        search_entry.connect_unmap(move |_| cancel_debounce_timer(&seq_unmap, &timer_unmap));
        search_entry.connect_destroy(move |_| cancel_debounce_timer(&search_seq, &search_timer));
    }

    card
}
