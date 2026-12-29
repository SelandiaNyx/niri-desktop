//! Dual live clock preview grid and `is_mapped()`-guarded 1s refresh timer for
//! `appearance::identity_account::timezone_controls`.
//!
//! - **Owns**: `PreviewGridWidgets`, `build_dual_clock_preview_grid`,
//!   `build_refresh_previews_cb`, and `attach_live_refresh_timer`.
//! - **Does NOT own**: Timezone pill/dropdown selectors (`selectors.rs`), signal wiring
//!   (`wiring.rs`), or Polkit/IPC dispatch.
//! - **Fault-isolation & safety boundaries**: Both the 1-second GLib timer and the refresh
//!   closure hold only `WeakRef`s to widgets; the timer starts on `connect_map` (or immediately
//!   if already mapped), clears its `SourceId` slot before returning `ControlFlow::Break` if
//!   `tz_card` is gone or unmapped, and eagerly removes the source (dropping `RefMut` before
//!   `SourceId::remove()`) on both `connect_unmap` and `connect_destroy`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::format_live_clock_preview;
use super::TzControlsState;
use super::sanitize::{format_bar_preview_tz_label, safe_localized_timezone_label};

/// Live clock preview label handles displayed at the top of the timezone card.
pub(super) struct PreviewGridWidgets {
    sys_p_time: gtk4::Label,
    sys_p_tz: gtk4::Label,
    bar_p_time: gtk4::Label,
    bar_p_tz: gtk4::Label,
}

/// Build and attach the two-column `.nd-inset` live clock preview grid to `tz_body`.
pub(super) fn build_dual_clock_preview_grid(
    tz_body: &gtk4::Box,
    init_sys_tz: &str,
    init_sync: bool,
    init_clock_tz: &str,
    loc: UiLocale,
) -> PreviewGridWidgets {
    let preview_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let sys_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    sys_preview.add_css_class("nd-inset");
    let sys_p_title = gtk4::Label::new(Some(tr(loc, "系统时区", "System time zone")));
    sys_p_title.add_css_class("nd-caption");
    sys_p_title.set_halign(gtk4::Align::Start);
    let sys_p_time = gtk4::Label::new(Some(&format_live_clock_preview(None, loc)));
    sys_p_time.add_css_class("nd-row-title");
    sys_p_time.add_css_class("nd-tabular");
    sys_p_time.set_halign(gtk4::Align::Start);
    let sys_p_tz = gtk4::Label::new(Some(&safe_localized_timezone_label(init_sys_tz, loc)));
    sys_p_tz.add_css_class("nd-caption");
    sys_p_tz.set_halign(gtk4::Align::Start);
    sys_preview.append(&sys_p_title);
    sys_preview.append(&sys_p_time);
    sys_preview.append(&sys_p_tz);

    let bar_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    bar_preview.add_css_class("nd-inset");
    let bar_p_title = gtk4::Label::new(Some(tr(
        loc,
        "状态栏、日历与锁屏显示时间",
        "Status Bar, Calendar & Lockscreen Time",
    )));
    bar_p_title.add_css_class("nd-caption");
    bar_p_title.set_halign(gtk4::Align::Start);
    let bar_p_time = gtk4::Label::new(Some(&format_live_clock_preview(None, loc)));
    bar_p_time.add_css_class("nd-row-title");
    bar_p_time.add_css_class("nd-tabular");
    bar_p_time.set_halign(gtk4::Align::Start);
    let bar_p_tz = gtk4::Label::new(Some(&format_bar_preview_tz_label(
        init_sync,
        init_sys_tz,
        init_clock_tz,
        loc,
    )));
    bar_p_tz.add_css_class("nd-caption");
    bar_p_tz.set_halign(gtk4::Align::Start);
    bar_preview.append(&bar_p_title);
    bar_preview.append(&bar_p_time);
    bar_preview.append(&bar_p_tz);

    for label in [
        &sys_p_title,
        &bar_p_title,
        &sys_p_time,
        &bar_p_time,
        &sys_p_tz,
        &bar_p_tz,
    ] {
        label.set_wrap(true);
        label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        label.set_xalign(0.0);
    }
    for label in [&sys_p_tz, &bar_p_tz] {
        label.add_css_class("nd-user-content");
    }
    preview_grid.attach(&sys_preview, 0, 0, 1, 1);
    preview_grid.attach(&bar_preview, 1, 0, 1, 1);
    tz_body.append(&preview_grid);

    PreviewGridWidgets {
        sys_p_time,
        sys_p_tz,
        bar_p_time,
        bar_p_tz,
    }
}

/// Build a shared closure that refreshes both live clock labels and the sync mode badge.
/// Holds only `WeakRef`s to widgets so timers and callbacks cannot keep destroyed labels alive.
pub(super) fn build_refresh_previews_cb(
    state: &TzControlsState,
    previews: &PreviewGridWidgets,
    mode_badge: &gtk4::Label,
) -> Rc<dyn Fn()> {
    let system_zone = state.system_zone.clone();
    let clock_zone = state.clock_zone.clone();
    let sys_tz_ref = Rc::clone(&state.active_sys_tz);
    let sync_ref = Rc::clone(&state.clock_sync_state);
    let clk_tz_ref = Rc::clone(&state.active_clock_tz);
    let loc = state.loc;
    let sys_t_w = previews.sys_p_time.downgrade();
    let sys_l_w = previews.sys_p_tz.downgrade();
    let bar_t_w = previews.bar_p_time.downgrade();
    let bar_l_w = previews.bar_p_tz.downgrade();
    let badge_w = mode_badge.downgrade();

    Rc::new(move || {
        let (Some(sys_t), Some(sys_l), Some(bar_t), Some(bar_l), Some(badge)) = (
            sys_t_w.upgrade(),
            sys_l_w.upgrade(),
            bar_t_w.upgrade(),
            bar_l_w.upgrade(),
            badge_w.upgrade(),
        ) else {
            return;
        };
        let sys = sys_tz_ref.borrow().clone();
        let synced = sync_ref.get();
        let clk = clk_tz_ref.borrow().clone();
        let bar_zone = if synced { &system_zone } else { &clock_zone };
        sys_t.set_text(&format_live_clock_preview(
            system_zone.borrow().as_ref(),
            loc,
        ));
        sys_l.set_text(&safe_localized_timezone_label(&sys, loc));
        bar_t.set_text(&format_live_clock_preview(bar_zone.borrow().as_ref(), loc));
        bar_l.set_text(&format_bar_preview_tz_label(synced, &sys, &clk, loc));
        badge.set_text(if synced {
            tr(loc, "栏上时区跟随系统", "Bar uses system zone")
        } else {
            tr(loc, "独立栏上时区", "Custom bar zone")
        });
        if synced {
            badge.add_css_class("nd-badge-ok");
        } else {
            badge.remove_css_class("nd-badge-ok");
        }
    })
}

/// Cancel and remove any active `SourceId`, dropping the `RefCell` borrow before `remove()`.
fn cancel_timer_slot(slot: &RefCell<Option<gtk4::glib::SourceId>>) {
    let id = slot.try_borrow_mut().ok().and_then(|mut g| g.take());
    if let Some(id) = id {
        id.remove();
    }
}

/// Start the 1-second `is_mapped()`-guarded preview timer with eager `SourceId` cleanup on
/// `ControlFlow::Break`, `unmap`, and `tz_card` destruction (zero 1Hz wake-ups while hidden).
pub(super) fn attach_live_refresh_timer(tz_card: &gtk4::Box, refresh: Rc<dyn Fn()>) {
    let card_weak = tz_card.downgrade();
    let timer_slot: Rc<RefCell<Option<gtk4::glib::SourceId>>> = Rc::new(RefCell::new(None));

    let start_timer: Rc<dyn Fn()> = {
        let timer_slot = Rc::clone(&timer_slot);
        Rc::new(move || {
            let Some(card) = card_weak.upgrade() else {
                cancel_timer_slot(&timer_slot);
                return;
            };
            let already_armed = match timer_slot.try_borrow() {
                Ok(guard) => guard.is_some(),
                Err(_) => true,
            };
            if !card.is_mapped() || already_armed {
                return;
            }
            refresh();
            // Re-verify mapping and slot state after `refresh()` in case a handler unmapped or destroyed `card`.
            let still_armed = match timer_slot.try_borrow() {
                Ok(guard) => guard.is_some(),
                Err(_) => true,
            };
            if !card.is_mapped() || still_armed {
                return;
            }
            let card_t = card_weak.clone();
            let slot_t = Rc::clone(&timer_slot);
            let refresh_t = Rc::clone(&refresh);
            let sid = gtk4::glib::timeout_add_seconds_local(1, move || {
                let Some(card) = card_t.upgrade() else {
                    if let Ok(mut slot) = slot_t.try_borrow_mut() {
                        *slot = None;
                    }
                    return gtk4::glib::ControlFlow::Break;
                };
                if !card.is_mapped() {
                    if let Ok(mut slot) = slot_t.try_borrow_mut() {
                        *slot = None;
                    }
                    return gtk4::glib::ControlFlow::Break;
                }
                refresh_t();
                gtk4::glib::ControlFlow::Continue
            });
            if let Ok(mut slot) = timer_slot.try_borrow_mut() {
                *slot = Some(sid);
            } else {
                sid.remove();
            }
        })
    };

    if tz_card.is_mapped() {
        start_timer();
    }
    tz_card.connect_map(move |_| start_timer());

    let timer_unmap = Rc::clone(&timer_slot);
    tz_card.connect_unmap(move |_| cancel_timer_slot(&timer_unmap));

    let timer_destroy = timer_slot;
    tz_card.connect_destroy(move |_| cancel_timer_slot(&timer_destroy));
}
