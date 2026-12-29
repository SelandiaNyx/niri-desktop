//! Post-construction signal subscriptions, periodic clock/reminder ticks, and boot sync tasks
//! for `ShellCoordinator`.
//!
//! Responsibilities:
//! - Wire the focus-timer badge listener into the coalesced UI flush pipeline.
//! - Connect OmniRay query changes to live model filtering.
//! - Run the 15-second clock refresh and due SQLite `calendar_reminders` notification dispatcher.
//! - Trigger non-ephemeral boot tasks (cross-app theme pair sync, static wallpaper color
//!   extraction, initial hardware telemetry sampling, and eco idle trim policy).
//! - Observe GDK monitor hotplug events (`connect_items_changed`) to reflow spatial surfaces.
//!
//! Safety & borrow invariants:
//! - Every callback holds only a `Weak<RefCell<ShellCoordinator>>` to break reference cycles.
//! - Temporary `RefCell` borrows are explicitly dropped before re-entering `borrow_mut()` or
//!   scheduling sibling main-loop callbacks.
//! - The 15-second clock/reminder `glib::SourceId` is returned to the caller so shutdown and
//!   `Drop` paths can cancel it idempotently via [`remove_source_if_live`].

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::{ShellCoordinator, stage_rail_bridge, surfaces_lifecycle};
use crate::notifications_dbus::IncomingDbusNotification;
use crate::state::BackendCommand;

/// Format `(year, month, day, hour, minute)` into SQLite `calendar_reminders` lookup keys
/// `(YYYY-MM-DD, HH:MM)`.
pub(super) fn format_calendar_tick_keys(y: i32, m: i32, d: i32, hh: i32, mm: i32) -> (String, String) {
    (format!("{y:04}-{m:02}-{d:02}"), format!("{hh:02}:{mm:02}"))
}

/// Return `true` for Unicode Bidi override/isolate and zero-width invisible characters that can
/// spoof or corrupt desktop notification summaries (canonical 17 plus soft hyphen & invisible math ops).
#[inline]
const fn is_bidi_or_zero_width(ch: char) -> bool {
    is_bidi_or_invisible_format(ch) || matches!(ch, '\u{00AD}' | '\u{2061}'..='\u{2064}')
}

/// Sanitize a calendar reminder title before creating a desktop notification.
///
/// Checks `is_whitespace()` **before** `is_control()` so `\r`, `\n`, `\t`, `\x0B`, `\x0C`,
/// `\u{0085}`, and Unicode whitespace collapse into a single ASCII `' '` separator rather than
/// gluing adjacent words; strips NUL, remaining C0/C1 control characters, and Unicode Bidi or
/// zero-width marks without inserting stray spaces; and trims both ends.
pub(super) fn sanitize_calendar_reminder_title(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch == '\0' || ch.is_control() || is_bidi_or_zero_width(ch) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Take and remove a GLib source ID from `source_id` only if it is still live and not destroyed
/// in the default `MainContext`, preventing `GLib-CRITICAL` / panic on already-terminated sources.
/// Returns `true` when a live source was removed.
pub(in crate::daemon) fn remove_source_if_live(source_id: &mut Option<glib::SourceId>) -> bool {
    let Some(sid) = source_id.take() else {
        return false;
    };
    if glib::MainContext::default()
        .find_source_by_id(&sid)
        .is_some_and(|src| !src.is_destroyed())
    {
        sid.remove();
        true
    } else {
        false
    }
}

/// Build the localized `IncomingDbusNotification` payload for a due calendar reminder row.
pub(super) fn build_calendar_reminder_notification(
    loc: UiLocale,
    today_ymd: &str,
    title: String,
    time_hhmm: Option<&str>,
) -> IncomingDbusNotification {
    let app_name = niridesk_design::tr(loc, "日历提醒", "Calendar").to_string();
    let summary = sanitize_calendar_reminder_title(&title);
    let body = match time_hhmm {
        Some(t) => format!("{today_ymd} {t}"),
        None => format!(
            "{today_ymd} · {}",
            niridesk_design::tr(loc, "全天提醒", "All-day reminder")
        ),
    };
    IncomingDbusNotification {
        app_name,
        replaces_id: 0,
        app_icon: "x-office-calendar-symbolic".to_string(),
        summary,
        body,
        actions: Vec::new(),
        category: "calendar.reminder".to_string(),
        desktop_entry: "org.niridesk.Shell".to_string(),
        urgency: 1,
        expire_timeout_ms: 8000,
        sync_tag: None,
    }
}

/// Attach all post-construction callbacks, timers, boot sync commands, and monitor hotplug hooks.
///
/// Returns the 15-second clock/calendar reminder `glib::SourceId` so callers can cancel it cleanly
/// during daemon shutdown and coordinator teardown.
pub(super) fn wire_startup_signals_and_timers(
    rc: &Rc<RefCell<ShellCoordinator>>,
) -> glib::SourceId {
    {
        let weak_coord = Rc::downgrade(rc);
        let sub = crate::surfaces::quick_deck::focus_timer::subscribe_rail_badge(Rc::new(
            move |_badge| {
                if let Some(strong) = weak_coord.upgrade() {
                    let should_flush = {
                        let mut guard = strong.borrow_mut();
                        if guard.stage_rail_active {
                            guard.stage_rail_dirty = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_flush {
                        surfaces_lifecycle::schedule_coalesced_ui_flush(&strong);
                    }
                }
            },
        ));
        rc.borrow_mut()._focus_timer_stage_sub = Some(sub);
    }

    {
        let weak_coord = Rc::downgrade(rc);
        rc.borrow().omniray.connect_query_changed(move || {
            if let Some(strong) = weak_coord.upgrade() {
                let guard = strong.borrow();
                guard.omniray.refresh_results(&guard.model);
            }
        });
    }

    let clock_timer_sid = {
        let weak_coord = Rc::downgrade(rc);
        glib::timeout_add_seconds_local(15, move || {
            let Some(strong) = weak_coord.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut guard = strong.borrow_mut();
            guard.rail.refresh_clock();
            guard.sync_stage_rail_if_changed();
            // Check SQLite calendar_reminders for due reminders on the 15s clock tick.
            if !guard.model.ephemeral {
                let (y, m, d, _, hh, mm) = crate::state::local_clock_parts();
                let (today_ymd, now_hhmm) = format_calendar_tick_keys(y, m, d, hh, mm);
                let date = today_ymd.clone();
                let follow_system = guard.model.snapshot.clock_sync_system_tz;
                let timezone = guard.preferences.system_clock.advance();
                guard.model.store.port.submit(256 * 1024, move |worker| {
                    let zone = follow_system.then(crate::state::ClockZone::system);
                    (worker.db.claim_due_calendar_reminders(&date, &now_hhmm), zone)
                }, move |coord, (result, zone)| {
                    if let Some(zone) = zone {
                        let mut guard = coord.borrow_mut();
                        if guard.model.snapshot.clock_sync_system_tz
                            && guard.preferences.system_clock.current(timezone)
                            && zone.install()
                        {
                            guard.rail.refresh_clock();
                            guard.sync_stage_rail_if_changed();
                            if guard.is_notif_drawer_open() {
                                guard.notif_drawer.sync_from_model(&guard.model);
                            } else {
                                guard.notif_drawer_dirty = true;
                            }
                        }
                    }
                    let Ok(due_list) = result else {
                        tracing::warn!("failed to query due reminders");
                        return;
                    };
                    if due_list.is_empty() { return; }
                    let mut guard = coord.borrow_mut();
                    let loc = guard.model.locale();
                    for rem in due_list {
                        let payload = build_calendar_reminder_notification(
                            loc,
                            &today_ymd,
                            rem.title,
                            rem.time_hhmm.as_deref(),
                        );
                        guard.ingest_notification(payload, 0, true);
                    }
                    if guard.is_notif_drawer_open() {
                        guard.notif_drawer.sync_from_model(&guard.model);
                    }
                    drop(guard);
                    surfaces_lifecycle::schedule_coalesced_ui_flush(coord);
                });
            }
            glib::ControlFlow::Continue
        })
    };

    if !rc.borrow().model.ephemeral {
        // Sync GTK/Portal/Browser/Neovim/Yazi themes with persisted `appearance.json` on boot.
        let (boot_dark, boot_light) = crate::state::resolve_theme_pair_from_appearance(
            &rc.borrow().model.user_state.appearance,
        );
        let boot_is_dark = rc.borrow().model.theme.mode.is_dark();
        rc.borrow()
            .backend
            .send(BackendCommand::WriteCrossAppThemePair {
                dark: Box::new(boot_dark),
                light: Box::new(boot_light),
                active_is_dark: boot_is_dark,
            });
        // Extract `init_wp` in its own statement so the temporary `RefCell` borrow
        // drops before `rc.borrow_mut()` (in Rust, temporaries in `if let` scrutinees
        // live across the entire `if let` block).
        let init_wp = rc.borrow().model.snapshot.wallpaper_path.clone();
        if let Some(init_wp) = init_wp {
            rc.borrow_mut()
                .schedule_static_wallpaper_color_extraction(&init_wp);
        }
        if rc.borrow().is_rail_open() && rc.borrow().model.snapshot.rail_show_telemetry {
            rc.borrow().backend.send(BackendCommand::SampleHardwareOnce);
            ShellCoordinator::sync_deck_telemetry_timer(rc, true);
        }
        stage_rail_bridge::schedule_or_cancel_eco_idle_trim(rc);
    }

    if let Some(display) = gdk4::Display::default() {
        let weak_mon = Rc::downgrade(rc);
        display.monitors().connect_items_changed(move |_, _, _, _| {
            if let Some(strong) = weak_mon.upgrade() {
                strong.borrow_mut().handle_monitors_changed();
            }
        });
    }

    clock_timer_sid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_calendar_tick_keys_zero_pads_fields() {
        let (ymd, hhmm) = format_calendar_tick_keys(2026, 4, 7, 9, 5);
        assert_eq!(ymd, "2026-04-07");
        assert_eq!(hhmm, "09:05");
    }

    #[test]
    fn build_calendar_reminder_notification_handles_timed_and_all_day() {
        let timed = build_calendar_reminder_notification(
            UiLocale::EnUs,
            "2026-12-25",
            "Standup".to_string(),
            Some("10:30"),
        );
        assert_eq!(timed.app_name, "Calendar");
        assert_eq!(timed.body, "2026-12-25 10:30");
        assert_eq!(timed.summary, "Standup");
        assert_eq!(timed.category, "calendar.reminder");
        assert_eq!(timed.expire_timeout_ms, 8000);

        let all_day = build_calendar_reminder_notification(
            UiLocale::ZhCn,
            "2026-12-25",
            "体检".to_string(),
            None,
        );
        assert_eq!(all_day.app_name, "日历提醒");
        assert_eq!(all_day.body, "2026-12-25 · 全天提醒");
        assert_eq!(all_day.summary, "体检");
        assert_eq!(all_day.desktop_entry, "org.niridesk.Shell");
    }
}
