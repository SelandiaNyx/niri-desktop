//! Zero-idle-CPU GLib scheduling, widget rendering, and notification dispatch for
//! [`super::FocusTimerSection`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use super::super::{set_accessible_tooltip, set_active_class};
use super::rail_bus::{FocusTimerRailBadge, has_rail_badge_listeners, notify_rail_badge_listeners};
use super::state::{
    FOCUS_TIMER_NOTIF_EXT_ID, FocusCompletion, FocusPreset, FocusRunStatus, FocusTimerState,
    build_completion_notification, format_completed_sessions, format_countdown_mm_ss,
    format_status_caption,
};
use crate::state::UiEvent;

/// Minimum delay for background one-shot completion timers to avoid tight zero-ms re-entry.
const MIN_ONESHOT_DELAY: Duration = Duration::from_millis(50);

/// Shared runtime handle bundling widget clones and timer source slots without reference cycles
/// back to [`super::FocusTimerSection`] itself.
#[derive(Clone)]
pub(super) struct FocusTimerRuntime {
    pub state: Rc<RefCell<FocusTimerState>>,
    pub locale: Rc<Cell<UiLocale>>,
    pub is_mapped: Rc<Cell<bool>>,
    pub ui_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub bg_oneshot_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub last_rail_badge: Rc<RefCell<Option<FocusTimerRailBadge>>>,
    pub ui_tx: UnboundedSender<UiEvent>,
    pub icon: gtk4::Image,
    pub title_lbl: gtk4::Label,
    pub status_lbl: gtk4::Label,
    pub countdown_lbl: gtk4::Label,
    pub progress_bar: gtk4::ProgressBar,
    pub preset_cycle_btn: gtk4::Button,
    pub preset_cycle_lbl: gtk4::Label,
    pub play_pause_btn: gtk4::Button,
    pub expand_btn: gtk4::Button,
    pub preset_btns: [gtk4::Button; 3],
    pub skip_btn: gtk4::Button,
    pub reset_btn: gtk4::Button,
    pub sessions_lbl: gtk4::Label,
}

impl FocusTimerRuntime {
    pub(super) fn stop_ui_tick(&self) {
        if let Some(src) = self.ui_tick_id.borrow_mut().take() {
            src.remove();
        }
    }

    pub(super) fn stop_bg_oneshot(&self) {
        if let Some(src) = self.bg_oneshot_id.borrow_mut().take() {
            src.remove();
        }
    }

    fn emit_completion(&self, completion: FocusCompletion) {
        let notif = build_completion_notification(completion, self.locale.get());
        let _ = self.ui_tx.send(UiEvent::DbusNotificationArrived {
            notif: Box::new(notif),
            assigned_id: FOCUS_TIMER_NOTIF_EXT_ID,
        });
    }

    pub(super) fn render_at(&self, now: Instant) {
        let loc = self.locale.get();
        let st = self.state.borrow();
        let preset = st.preset();
        let phase = st.phase();
        let status = st.status();
        let remaining = st.remaining_at(now);
        let progress = st.progress_at(now);
        let completed = st.completed_sessions();
        let next_badge = st.rail_badge_at(now);
        drop(st);

        let badge_changed = {
            let mut last = self.last_rail_badge.borrow_mut();
            if *last != next_badge {
                *last = next_badge.clone();
                true
            } else {
                false
            }
        };
        if badge_changed {
            notify_rail_badge_listeners(next_badge);
        }

        self.icon.set_icon_name(Some(preset.icon_name()));
        self.title_lbl
            .set_text(tr(loc, "专注计时", "Focus Timer"));
        self.status_lbl
            .set_text(format_status_caption(preset, phase, status, loc));
        self.countdown_lbl
            .set_text(&format_countdown_mm_ss(remaining));
        self.progress_bar.set_fraction(progress);
        set_accessible_tooltip(
            &self.progress_bar,
            tr(loc, "当前阶段倒计时进度", "Current phase countdown progress"),
        );

        self.preset_cycle_lbl.set_text(preset.short_label(loc));
        set_accessible_tooltip(&self.preset_cycle_btn, preset.spec_tooltip(loc));
        set_active_class(&self.preset_cycle_btn, status == FocusRunStatus::Running);

        let running = status == FocusRunStatus::Running;
        self.play_pause_btn.set_icon_name(if running {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        set_active_class(&self.play_pause_btn, running);
        set_accessible_tooltip(
            &self.play_pause_btn,
            if running {
                tr(loc, "暂停计时", "Pause Timer")
            } else {
                tr(loc, "开始计时", "Start Timer")
            },
        );
        set_accessible_tooltip(
            &self.expand_btn,
            tr(
                loc,
                "展开或收起计时预设与控制",
                "Show or hide timer presets & controls",
            ),
        );

        for p in FocusPreset::ALL {
            let btn = &self.preset_btns[p.index()];
            btn.set_label(p.label(loc));
            set_active_class(btn, p == preset);
            set_accessible_tooltip(btn, p.spec_tooltip(loc));
        }

        self.skip_btn.set_label(tr(loc, "跳过", "Skip"));
        set_accessible_tooltip(
            &self.skip_btn,
            tr(loc, "跳过当前阶段", "Skip current phase"),
        );
        self.reset_btn.set_label(tr(loc, "重置", "Reset"));
        set_accessible_tooltip(
            &self.reset_btn,
            tr(loc, "重置当前计时器", "Reset current timer"),
        );
        self.sessions_lbl
            .set_text(&format_completed_sessions(completed, loc));
    }

    /// Reconcile GLib timer sources with `(is_mapped, state.is_running())`:
    /// - Stopped/Paused => **0 timers**
    /// - Mapped + Running => **1 Hz UI tick only**
    /// - Unmapped/Unrealized + Running => **1 one-shot timeout only** for exact remaining time
    pub(super) fn reconcile_timers(&self) {
        let now = Instant::now();
        let completed = self.state.borrow_mut().advance_if_due_at(now);
        if let Some(done) = completed {
            self.stop_ui_tick();
            self.stop_bg_oneshot();
            self.emit_completion(done);
            self.render_at(now);
            return;
        }

        let is_running = self.state.borrow().is_running();
        if !is_running {
            self.stop_ui_tick();
            self.stop_bg_oneshot();
            return;
        }

        if self.is_mapped.get() || has_rail_badge_listeners() {
            self.stop_bg_oneshot();
            if self.ui_tick_id.borrow().is_none() {
                let rt = self.clone();
                let src = glib::timeout_add_local(Duration::from_secs(1), move || {
                    let tick_now = Instant::now();
                    if !rt.is_mapped.get() && !has_rail_badge_listeners() {
                        rt.ui_tick_id.borrow_mut().take();
                        return glib::ControlFlow::Break;
                    }
                    if let Some(done) = rt.state.borrow_mut().advance_if_due_at(tick_now) {
                        rt.ui_tick_id.borrow_mut().take();
                        rt.emit_completion(done);
                        rt.render_at(tick_now);
                        return glib::ControlFlow::Break;
                    }
                    if !rt.state.borrow().is_running() {
                        rt.ui_tick_id.borrow_mut().take();
                        rt.render_at(tick_now);
                        return glib::ControlFlow::Break;
                    }
                    rt.render_at(tick_now);
                    glib::ControlFlow::Continue
                });
                *self.ui_tick_id.borrow_mut() = Some(src);
            }
        } else {
            self.stop_ui_tick();
            // Always replace any stale one-shot so preset/skip/pause changes stay exact.
            self.stop_bg_oneshot();
            let remaining = self.state.borrow().remaining_at(now);
            let delay = remaining.max(MIN_ONESHOT_DELAY);
            let rt = self.clone();
            let src = glib::timeout_add_local_once(delay, move || {
                rt.bg_oneshot_id.borrow_mut().take();
                let fire_now = Instant::now();
                if let Some(done) = rt.state.borrow_mut().advance_if_due_at(fire_now) {
                    rt.emit_completion(done);
                    rt.render_at(fire_now);
                } else {
                    // Guard against slight early wakeup by GLib monotonic timer jitter.
                    rt.reconcile_timers();
                }
            });
            *self.bg_oneshot_id.borrow_mut() = Some(src);
        }
    }
}
