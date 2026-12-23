//! Compact Focus / Pomodoro & 20-20-20 Eye-Break Timer Capsule for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Pure `std::time::Instant`-based timer state machine ([`FocusTimerState`]) supporting:
//!   - **Pomodoro** (`25m` focus / `5m` break)
//!   - **Deep Work** (`50m` focus / `10m` break)
//!   - **Eye Break** (`20m` screen / `20s` 20-20-20 rest)
//!   - Start, Pause/Resume, Skip Phase, Reset, preset cycling, and completed focus round counter.
//! - Zero-idle-CPU GLib scheduling ([`FocusTimerSection`]):
//!   - **0 timers** when stopped or paused.
//!   - **1 Hz UI tick** ONLY while Quick Deck is mapped and the timer is running.
//!   - **1 one-shot timeout** for the exact remaining duration when Quick Deck hides/unrealizes
//!     while running, firing a native NiriDesk notification (`UiEvent::DbusNotificationArrived`)
//!     upon completion without spawning external subprocesses.
//! - Compact collapsible `.nd-bento-card` widget capsule reusing existing GTK 4.12 CSS classes
//!   with strict single-language `ZhCn` / `EnUs` copy.
//!
//! ## What This Module Does NOT Own
//! - Persistent SQLite timer history, global compositor keybindings, or audio chime synthesis.
//! - `state.rs` or `daemon/*` pipelines (completion notifications reuse the existing
//!   `UiEvent::DbusNotificationArrived` bus with a dedicated `sync_tag` so notifications coalesce).
//!
//! ## Safety & Degradation Boundaries
//! - Uses `saturating_duration_since` and clamped ratios so monotonic clock quirks or zero
//!   durations never panic.
//! - Cleans up both GLib `SourceId` handles on `Drop` so no dangling timer callbacks linger.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use super::{set_accessible_tooltip, set_active_class};
use crate::notifications_dbus::IncomingDbusNotification;
use crate::state::{ShellModel, UiEvent};

/// Read-only ambient summary published to `Spatial Rail` while a focus or break session is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FocusTimerRailBadge {
    pub remaining_mmss: String,
    pub is_break: bool,
    pub running: bool,
}

type RailBadgeFn = dyn Fn(Option<FocusTimerRailBadge>);

/// Main-thread subscriber callback receiving ambient Rail badge updates (`None` when stopped/paused).
pub(crate) type RailBadgeCallback = Rc<RailBadgeFn>;

thread_local! {
    static RAIL_BADGE_LISTENERS: RefCell<Vec<std::rc::Weak<RailBadgeFn>>> =
        const { RefCell::new(Vec::new()) };
    static CURRENT_RAIL_BADGE: RefCell<Option<FocusTimerRailBadge>> = const { RefCell::new(None) };
}

/// Return the currently running Focus Timer ambient countdown label (e.g. `"25:00"`), if any.
pub(crate) fn current_rail_badge_label() -> Option<String> {
    CURRENT_RAIL_BADGE.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|b| b.running)
            .map(|b| b.remaining_mmss.clone())
    })
}

/// Register a weak-referenced listener invoked whenever the Focus Timer's ambient Rail badge
/// changes (start, pause, tick, skip, reset, preset change, completion, or drop).
///
/// The caller retains the returned `Rc` handle for the lifetime of the listener; destroyed
/// listeners are automatically pruned on the next lookup or notification.
pub(crate) fn subscribe_rail_badge(cb: RailBadgeCallback) -> RailBadgeCallback {
    let weak = Rc::downgrade(&cb);
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        list.push(weak);
    });
    cb
}

fn has_rail_badge_listeners() -> bool {
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        !list.is_empty()
    })
}

fn notify_rail_badge_listeners(badge: Option<FocusTimerRailBadge>) {
    CURRENT_RAIL_BADGE.with(|slot| {
        *slot.borrow_mut() = badge.as_ref().filter(|b| b.running).cloned();
    });
    RAIL_BADGE_LISTENERS.with(|slot| {
        let mut list = slot.borrow_mut();
        list.retain(|w| w.strong_count() > 0);
        let alive: Vec<RailBadgeCallback> =
            list.iter().filter_map(std::rc::Weak::upgrade).collect();
        drop(list);
        for cb in alive {
            cb(badge.clone());
        }
    });
}

/// Dedicated high private notification ID paired with `sync_tag` so background completion alerts
/// coalesce cleanly and never collide with low external D-Bus notification IDs.
pub(super) const FOCUS_TIMER_NOTIF_EXT_ID: u32 = 0x7F00_0701;
const FOCUS_TIMER_SYNC_TAG: &str = "niridesk-focus-timer";

/// Minimum delay for background one-shot completion timers to avoid tight zero-ms re-entry.
const MIN_ONESHOT_DELAY: Duration = Duration::from_millis(50);

/// Built-in focus & eye-care interval presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FocusPreset {
    #[default]
    Pomodoro,
    DeepWork,
    EyeBreak,
}

impl FocusPreset {
    pub(super) const ALL: [Self; 3] = [Self::Pomodoro, Self::DeepWork, Self::EyeBreak];

    pub(super) const fn next(self) -> Self {
        match self {
            Self::Pomodoro => Self::DeepWork,
            Self::DeepWork => Self::EyeBreak,
            Self::EyeBreak => Self::Pomodoro,
        }
    }

    pub(super) const fn index(self) -> usize {
        match self {
            Self::Pomodoro => 0,
            Self::DeepWork => 1,
            Self::EyeBreak => 2,
        }
    }

    pub(super) const fn work_duration(self) -> Duration {
        match self {
            Self::Pomodoro => Duration::from_secs(25 * 60),
            Self::DeepWork => Duration::from_secs(50 * 60),
            Self::EyeBreak => Duration::from_secs(20 * 60),
        }
    }

    pub(super) const fn break_duration(self) -> Duration {
        match self {
            Self::Pomodoro => Duration::from_secs(5 * 60),
            Self::DeepWork => Duration::from_secs(10 * 60),
            Self::EyeBreak => Duration::from_secs(20),
        }
    }

    pub(super) const fn label(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄钟",
            (Self::DeepWork, UiLocale::ZhCn) => "深度专注",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼休息",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro",
            (Self::DeepWork, UiLocale::EnUs) => "Deep Work",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye Break",
        }
    }

    pub(super) const fn short_label(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄 25/5",
            (Self::DeepWork, UiLocale::ZhCn) => "专注 50/10",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼 20/20秒",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro 25m",
            (Self::DeepWork, UiLocale::EnUs) => "Deep 50m",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye 20m",
        }
    }

    pub(super) const fn spec_tooltip(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄钟：专注 25 分钟，休息 5 分钟",
            (Self::DeepWork, UiLocale::ZhCn) => "深度专注：工作 50 分钟，休息 10 分钟",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼休息：每 20 分钟远眺放松 20 秒",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro: 25m focus, 5m break",
            (Self::DeepWork, UiLocale::EnUs) => "Deep Work: 50m focus, 10m break",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye Break: 20m screen, 20s 20-20-20 rest",
        }
    }

    pub(super) const fn icon_name(self) -> &'static str {
        match self {
            Self::Pomodoro => "alarm-symbolic",
            Self::DeepWork => "preferences-system-time-symbolic",
            Self::EyeBreak => "preferences-desktop-display-symbolic",
        }
    }
}

/// Active phase within the selected focus cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum FocusPhase {
    #[default]
    Work,
    Break,
}

impl FocusPhase {
    pub(super) const fn toggle(self) -> Self {
        match self {
            Self::Work => Self::Break,
            Self::Break => Self::Work,
        }
    }
}

/// Observable execution state of [`FocusTimerState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FocusRunStatus {
    Idle,
    Running,
    Paused,
}

/// Emitted once when a running phase naturally reaches zero elapsed remaining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FocusCompletion {
    pub preset: FocusPreset,
    pub completed_phase: FocusPhase,
    pub next_phase: FocusPhase,
    pub completed_sessions: u32,
}

/// Pure `Instant`-driven focus timer state machine.
///
/// Storing `running_since: Option<Instant>` plus `accumulated: Duration` guarantees exact
/// remaining time across Quick Deck `unmap`/`unrealize` cycles and even full UI rebuilds without
/// relying on a ticking counter.
#[derive(Debug, Clone)]
pub(super) struct FocusTimerState {
    preset: FocusPreset,
    phase: FocusPhase,
    running_since: Option<Instant>,
    accumulated: Duration,
    completed_sessions: u32,
}

impl Default for FocusTimerState {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusTimerState {
    pub(super) fn new() -> Self {
        Self {
            preset: FocusPreset::default(),
            phase: FocusPhase::default(),
            running_since: None,
            accumulated: Duration::ZERO,
            completed_sessions: 0,
        }
    }

    pub(super) fn preset(&self) -> FocusPreset {
        self.preset
    }

    pub(super) fn phase(&self) -> FocusPhase {
        self.phase
    }

    pub(super) fn completed_sessions(&self) -> u32 {
        self.completed_sessions
    }

    pub(super) fn is_running(&self) -> bool {
        self.running_since.is_some()
    }

    pub(super) fn status(&self) -> FocusRunStatus {
        if self.running_since.is_some() {
            FocusRunStatus::Running
        } else if !self.accumulated.is_zero() {
            FocusRunStatus::Paused
        } else {
            FocusRunStatus::Idle
        }
    }

    pub(super) fn phase_duration(&self) -> Duration {
        match self.phase {
            FocusPhase::Work => self.preset.work_duration(),
            FocusPhase::Break => self.preset.break_duration(),
        }
    }

    pub(super) fn elapsed_at(&self, now: Instant) -> Duration {
        let total = self.phase_duration();
        let live = self
            .running_since
            .map_or(Duration::ZERO, |started| now.saturating_duration_since(started));
        self.accumulated.saturating_add(live).min(total)
    }

    pub(super) fn remaining_at(&self, now: Instant) -> Duration {
        self.phase_duration().saturating_sub(self.elapsed_at(now))
    }

    pub(super) fn progress_at(&self, now: Instant) -> f64 {
        let total = self.phase_duration().as_secs_f64();
        if total <= 0.0 {
            return 0.0;
        }
        (self.elapsed_at(now).as_secs_f64() / total).clamp(0.0, 1.0)
    }

    /// Build a compact read-only summary for the ambient `Spatial Rail` timer pill.
    /// Returns `None` whenever the timer is stopped or paused so the Rail stays cleanly hidden.
    pub(crate) fn rail_badge_at(&self, now: Instant) -> Option<FocusTimerRailBadge> {
        if !self.is_running() {
            return None;
        }
        Some(FocusTimerRailBadge {
            remaining_mmss: format_countdown_mm_ss(self.remaining_at(now)),
            is_break: self.phase == FocusPhase::Break,
            running: true,
        })
    }

    pub(super) fn start_at(&mut self, now: Instant) {
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
    }

    pub(super) fn pause_at(&mut self, now: Instant) {
        if let Some(started) = self.running_since.take() {
            let total = self.phase_duration();
            self.accumulated = self
                .accumulated
                .saturating_add(now.saturating_duration_since(started))
                .min(total);
        }
    }

    pub(super) fn toggle_start_pause_at(&mut self, now: Instant) {
        if self.is_running() {
            self.pause_at(now);
        } else {
            self.start_at(now);
        }
    }

    pub(super) fn reset(&mut self) {
        self.running_since = None;
        self.accumulated = Duration::ZERO;
        self.phase = FocusPhase::Work;
    }

    pub(super) fn set_preset(&mut self, preset: FocusPreset) {
        self.preset = preset;
        self.running_since = None;
        self.accumulated = Duration::ZERO;
        self.phase = FocusPhase::Work;
    }

    pub(super) fn cycle_preset(&mut self) -> FocusPreset {
        let next = self.preset.next();
        self.set_preset(next);
        next
    }

    /// Skip directly to the opposite phase without incrementing `completed_sessions`.
    /// Preserves running state seamlessly if already running.
    pub(super) fn skip_phase_at(&mut self, now: Instant) -> FocusPhase {
        let was_running = self.is_running();
        self.phase = self.phase.toggle();
        self.accumulated = Duration::ZERO;
        self.running_since = was_running.then_some(now);
        self.phase
    }

    /// Check if the running phase has reached its target duration at `now`.
    ///
    /// On completion, transitions to the opposite phase, increments `completed_sessions` only when
    /// a `Work` block completes, resets elapsed to zero, and stops in `Idle` so **0 background
    /// timers** run after firing the completion alert until the user explicitly starts the next phase.
    pub(super) fn advance_if_due_at(&mut self, now: Instant) -> Option<FocusCompletion> {
        let started = self.running_since?;
        let raw_elapsed = self
            .accumulated
            .saturating_add(now.saturating_duration_since(started));
        if raw_elapsed < self.phase_duration() {
            return None;
        }
        let completed_phase = self.phase;
        let next_phase = completed_phase.toggle();
        if completed_phase == FocusPhase::Work {
            self.completed_sessions = self.completed_sessions.saturating_add(1);
        }
        self.phase = next_phase;
        self.accumulated = Duration::ZERO;
        self.running_since = None;
        Some(FocusCompletion {
            preset: self.preset,
            completed_phase,
            next_phase,
            completed_sessions: self.completed_sessions,
        })
    }
}

/// Format remaining countdown duration as `MM:SS` (or `H:MM:SS` if `>= 1h`).
///
/// Rounds **up** to whole seconds while `remaining > 0` so a 20-second eye break reads `00:20`
/// initially and never displays `00:00` while still actively counting down.
pub(super) fn format_countdown_mm_ss(remaining: Duration) -> String {
    let total_secs = if remaining.is_zero() {
        0
    } else {
        remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
    };
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Locale-pure status caption displayed inside the compact capsule header.
pub(super) fn format_status_caption(
    preset: FocusPreset,
    phase: FocusPhase,
    status: FocusRunStatus,
    loc: UiLocale,
) -> &'static str {
    match (status, phase, preset, loc) {
        (FocusRunStatus::Idle, FocusPhase::Work, _, UiLocale::ZhCn) => "待开始专注",
        (FocusRunStatus::Idle, FocusPhase::Break, _, UiLocale::ZhCn) => "待开始休息",
        (FocusRunStatus::Running, FocusPhase::Work, _, UiLocale::ZhCn) => "专注中",
        (FocusRunStatus::Running, FocusPhase::Break, FocusPreset::EyeBreak, UiLocale::ZhCn) => {
            "远眺护眼"
        }
        (FocusRunStatus::Running, FocusPhase::Break, _, UiLocale::ZhCn) => "休息中",
        (FocusRunStatus::Paused, FocusPhase::Work, _, UiLocale::ZhCn) => "已暂停 · 专注",
        (FocusRunStatus::Paused, FocusPhase::Break, _, UiLocale::ZhCn) => "已暂停 · 休息",
        (FocusRunStatus::Idle, FocusPhase::Work, _, UiLocale::EnUs) => "Ready to focus",
        (FocusRunStatus::Idle, FocusPhase::Break, _, UiLocale::EnUs) => "Ready for break",
        (FocusRunStatus::Running, FocusPhase::Work, _, UiLocale::EnUs) => "Focusing",
        (FocusRunStatus::Running, FocusPhase::Break, FocusPreset::EyeBreak, UiLocale::EnUs) => {
            "Eye rest"
        }
        (FocusRunStatus::Running, FocusPhase::Break, _, UiLocale::EnUs) => "On break",
        (FocusRunStatus::Paused, FocusPhase::Work, _, UiLocale::EnUs) => "Paused · Focus",
        (FocusRunStatus::Paused, FocusPhase::Break, _, UiLocale::EnUs) => "Paused · Break",
    }
}

/// Locale-pure completed focus sessions badge string.
pub(super) fn format_completed_sessions(count: u32, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("已完成 {count} 轮"),
        UiLocale::EnUs => format!("{count} done"),
    }
}

/// Build a native NiriDesk notification payload for a completed focus or break phase.
pub(super) fn build_completion_notification(
    completion: FocusCompletion,
    loc: UiLocale,
) -> IncomingDbusNotification {
    let (summary, body) = match (completion.completed_phase, completion.preset, loc) {
        (FocusPhase::Work, FocusPreset::Pomodoro, UiLocale::ZhCn) => (
            "番茄钟专注完成",
            "已专注 25 分钟，起身活动休息 5 分钟吧",
        ),
        (FocusPhase::Work, FocusPreset::DeepWork, UiLocale::ZhCn) => (
            "深度专注完成",
            "已沉浸工作 50 分钟，放松休息 10 分钟吧",
        ),
        (FocusPhase::Work, FocusPreset::EyeBreak, UiLocale::ZhCn) => (
            "护眼休息提醒",
            "已用眼 20 分钟，请远眺放松 20 秒",
        ),
        (FocusPhase::Break, _, UiLocale::ZhCn) => (
            "休息结束",
            "状态已恢复，随时开启下一轮专注",
        ),
        (FocusPhase::Work, FocusPreset::Pomodoro, UiLocale::EnUs) => (
            "Pomodoro Complete",
            "25 minutes done. Take a 5-minute break.",
        ),
        (FocusPhase::Work, FocusPreset::DeepWork, UiLocale::EnUs) => (
            "Deep Work Complete",
            "50 minutes done. Recharge for 10 minutes.",
        ),
        (FocusPhase::Work, FocusPreset::EyeBreak, UiLocale::EnUs) => (
            "20-20-20 Eye Break",
            "20 minutes passed. Look 20 feet away for 20 seconds.",
        ),
        (FocusPhase::Break, _, UiLocale::EnUs) => (
            "Break Finished",
            "Ready whenever you want to start the next focus session.",
        ),
    };

    IncomingDbusNotification {
        app_name: "NiriDesk".to_string(),
        replaces_id: 0,
        sync_tag: Some(FOCUS_TIMER_SYNC_TAG.to_string()),
        app_icon: completion.preset.icon_name().to_string(),
        summary: summary.to_string(),
        body: body.to_string(),
        category: "device.timer".to_string(),
        desktop_entry: String::new(),
        urgency: 1,
        actions: Vec::new(),
        expire_timeout_ms: 8000,
    }
}

/// Shared runtime handle bundling widget clones and timer source slots without reference cycles
/// back to [`FocusTimerSection`] itself.
#[derive(Clone)]
struct FocusTimerRuntime {
    state: Rc<RefCell<FocusTimerState>>,
    locale: Rc<Cell<UiLocale>>,
    is_mapped: Rc<Cell<bool>>,
    ui_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    bg_oneshot_id: Rc<RefCell<Option<glib::SourceId>>>,
    last_rail_badge: Rc<RefCell<Option<FocusTimerRailBadge>>>,
    ui_tx: UnboundedSender<UiEvent>,
    icon: gtk4::Image,
    title_lbl: gtk4::Label,
    status_lbl: gtk4::Label,
    countdown_lbl: gtk4::Label,
    progress_bar: gtk4::ProgressBar,
    preset_cycle_btn: gtk4::Button,
    preset_cycle_lbl: gtk4::Label,
    play_pause_btn: gtk4::Button,
    expand_btn: gtk4::Button,
    preset_btns: [gtk4::Button; 3],
    skip_btn: gtk4::Button,
    reset_btn: gtk4::Button,
    sessions_lbl: gtk4::Label,
}

impl FocusTimerRuntime {
    fn stop_ui_tick(&self) {
        if let Some(src) = self.ui_tick_id.borrow_mut().take() {
            src.remove();
        }
    }

    fn stop_bg_oneshot(&self) {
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

    fn render_at(&self, now: Instant) {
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
    fn reconcile_timers(&self) {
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

/// Compact collapsible Focus / Pomodoro & 20-20-20 Eye-Break capsule for Quick Deck.
pub(crate) struct FocusTimerSection {
    pub card: gtk4::Box,
    pub preset_cycle_btn: gtk4::Button,
    pub play_pause_btn: gtk4::Button,
    pub expand_btn: gtk4::Button,
    pub controls_revealer: gtk4::Revealer,
    pub preset_btns: [gtk4::Button; 3],
    pub skip_btn: gtk4::Button,
    pub reset_btn: gtk4::Button,
    rt: FocusTimerRuntime,
}

impl FocusTimerSection {
    pub(crate) fn build(model: &ShellModel, ui_tx: &UnboundedSender<UiEvent>) -> Self {
        Self::build_with_state(model, Rc::new(RefCell::new(FocusTimerState::new())), ui_tx)
    }

    pub(super) fn build_with_state(
        model: &ShellModel,
        state: Rc<RefCell<FocusTimerState>>,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-bento-card");

        // Header / Primary Compact Row
        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon = gtk4::Image::from_icon_name(FocusPreset::default().icon_name());
        icon.set_pixel_size(16);
        icon.set_valign(gtk4::Align::Center);

        let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        meta_col.set_hexpand(true);
        meta_col.set_valign(gtk4::Align::Center);
        let title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_lbl = gtk4::Label::new(Some(tr(loc, "专注计时", "Focus Timer")));
        title_lbl.add_css_class("nd-overline");
        title_lbl.set_halign(gtk4::Align::Start);
        let status_lbl = gtk4::Label::new(None);
        status_lbl.add_css_class("nd-caption");
        status_lbl.set_halign(gtk4::Align::Start);
        status_lbl.set_ellipsize(pango::EllipsizeMode::End);
        title_row.append(&title_lbl);
        title_row.append(&status_lbl);

        let preset_cycle_btn = gtk4::Button::new();
        preset_cycle_btn.add_css_class("nd-chip");
        preset_cycle_btn.set_halign(gtk4::Align::Start);
        preset_cycle_btn.set_cursor_from_name(Some("pointer"));
        let preset_cycle_lbl = gtk4::Label::new(None);
        preset_cycle_lbl.add_css_class("nd-caption");
        preset_cycle_lbl.set_ellipsize(pango::EllipsizeMode::End);
        preset_cycle_btn.set_child(Some(&preset_cycle_lbl));

        meta_col.append(&title_row);
        meta_col.append(&preset_cycle_btn);

        let countdown_lbl = gtk4::Label::new(Some("25:00"));
        countdown_lbl.add_css_class("nd-section-title");
        countdown_lbl.add_css_class("nd-tabular");
        countdown_lbl.set_valign(gtk4::Align::Center);

        let play_pause_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        play_pause_btn.add_css_class("nd-action-btn");
        play_pause_btn.set_valign(gtk4::Align::Center);
        play_pause_btn.set_cursor_from_name(Some("pointer"));

        let expand_btn = gtk4::Button::from_icon_name("pan-down-symbolic");
        expand_btn.add_css_class("nd-icon-btn");
        expand_btn.set_valign(gtk4::Align::Center);
        expand_btn.set_cursor_from_name(Some("pointer"));
        expand_btn.update_state(&[gtk4::accessible::State::Expanded(Some(false))]);

        top_row.append(&icon);
        top_row.append(&meta_col);
        top_row.append(&countdown_lbl);
        top_row.append(&play_pause_btn);
        top_row.append(&expand_btn);
        card.append(&top_row);

        // Slim phase progress groove
        let progress_bar = gtk4::ProgressBar::new();
        progress_bar.set_hexpand(true);
        card.append(&progress_bar);

        // Collapsible Preset & Action Controls Drawer
        let controls_revealer = gtk4::Revealer::new();
        controls_revealer.set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        controls_revealer.set_transition_duration(if model.theme.reduced_motion { 0 } else { 150 });
        controls_revealer.set_reveal_child(false);

        let drawer = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let presets_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        presets_row.set_homogeneous(true);
        let preset_btns: [gtk4::Button; 3] = FocusPreset::ALL.map(|p| {
            let btn = gtk4::Button::with_label(p.label(loc));
            btn.add_css_class("nd-chip");
            btn.set_cursor_from_name(Some("pointer"));
            presets_row.append(&btn);
            btn
        });

        let actions_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let sessions_lbl = gtk4::Label::new(None);
        sessions_lbl.add_css_class("nd-caption");
        sessions_lbl.add_css_class("nd-tabular");
        sessions_lbl.set_halign(gtk4::Align::Start);
        sessions_lbl.set_hexpand(true);

        let skip_btn = gtk4::Button::with_label(tr(loc, "跳过", "Skip"));
        skip_btn.add_css_class("nd-chip");
        skip_btn.set_cursor_from_name(Some("pointer"));

        let reset_btn = gtk4::Button::with_label(tr(loc, "重置", "Reset"));
        reset_btn.add_css_class("nd-chip");
        reset_btn.set_cursor_from_name(Some("pointer"));

        actions_row.append(&sessions_lbl);
        actions_row.append(&skip_btn);
        actions_row.append(&reset_btn);

        drawer.append(&presets_row);
        drawer.append(&actions_row);
        controls_revealer.set_child(Some(&drawer));
        card.append(&controls_revealer);

        let rt = FocusTimerRuntime {
            state,
            locale: Rc::new(Cell::new(loc)),
            is_mapped: Rc::new(Cell::new(false)),
            ui_tick_id: Rc::new(RefCell::new(None)),
            bg_oneshot_id: Rc::new(RefCell::new(None)),
            last_rail_badge: Rc::new(RefCell::new(None)),
            ui_tx: ui_tx.clone(),
            icon,
            title_lbl,
            status_lbl,
            countdown_lbl,
            progress_bar,
            preset_cycle_btn: preset_cycle_btn.clone(),
            preset_cycle_lbl,
            play_pause_btn: play_pause_btn.clone(),
            expand_btn: expand_btn.clone(),
            preset_btns: preset_btns.clone(),
            skip_btn: skip_btn.clone(),
            reset_btn: reset_btn.clone(),
            sessions_lbl,
        };

        // Wire interactive buttons
        {
            let r = rt.clone();
            preset_cycle_btn.connect_clicked(move |_| {
                r.state.borrow_mut().cycle_preset();
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }
        {
            let r = rt.clone();
            play_pause_btn.connect_clicked(move |_| {
                let now = Instant::now();
                r.state.borrow_mut().toggle_start_pause_at(now);
                r.render_at(now);
                r.reconcile_timers();
            });
        }
        for preset in FocusPreset::ALL {
            let r = rt.clone();
            preset_btns[preset.index()].connect_clicked(move |_| {
                r.state.borrow_mut().set_preset(preset);
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }
        {
            let r = rt.clone();
            skip_btn.connect_clicked(move |_| {
                let now = Instant::now();
                r.state.borrow_mut().skip_phase_at(now);
                r.render_at(now);
                r.reconcile_timers();
            });
        }
        {
            let r = rt.clone();
            reset_btn.connect_clicked(move |_| {
                r.state.borrow_mut().reset();
                r.render_at(Instant::now());
                r.reconcile_timers();
            });
        }

        rt.render_at(Instant::now());

        Self {
            card,
            preset_cycle_btn,
            play_pause_btn,
            expand_btn,
            controls_revealer,
            preset_btns,
            skip_btn,
            reset_btn,
            rt,
        }
    }

    pub(super) fn bind_window_lifecycle(&self, window: &gtk4::ApplicationWindow) {
        {
            let r = self.rt.clone();
            window.connect_map(move |_| {
                r.is_mapped.set(true);
                r.reconcile_timers();
                r.render_at(Instant::now());
            });
        }
        {
            let r = self.rt.clone();
            window.connect_unmap(move |_| {
                r.is_mapped.set(false);
                r.reconcile_timers();
            });
        }
        {
            let r = self.rt.clone();
            window.connect_unrealize(move |_| {
                // `Instant` state MUST remain untouched across `unrealize`; swap the 1 Hz UI tick
                // for a single one-shot background timeout only if a session is actively running.
                r.is_mapped.set(false);
                r.reconcile_timers();
            });
        }
    }

    pub(super) fn set_expanded(&self, open: bool) {
        super::apply_expander_pair(&self.controls_revealer, &self.expand_btn, open);
    }

    pub(super) fn set_reduced_motion(&self, reduced: bool) {
        self.controls_revealer
            .set_transition_duration(if reduced { 0 } else { 150 });
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        self.rt.locale.set(model.locale());
        self.set_reduced_motion(model.theme.reduced_motion);
        self.rt.render_at(Instant::now());
        self.rt.reconcile_timers();
    }

    #[cfg(test)]
    pub(crate) fn has_ui_tick(&self) -> bool {
        self.rt.ui_tick_id.borrow().is_some()
    }

    #[cfg(test)]
    pub(crate) fn has_bg_oneshot(&self) -> bool {
        self.rt.bg_oneshot_id.borrow().is_some()
    }

    #[cfg(test)]
    pub(super) fn countdown_text(&self) -> String {
        self.rt.countdown_lbl.text().to_string()
    }

    #[cfg(test)]
    pub(super) fn status_text(&self) -> String {
        self.rt.status_lbl.text().to_string()
    }

    #[cfg(test)]
    pub(super) fn sessions_text(&self) -> String {
        self.rt.sessions_lbl.text().to_string()
    }

    #[cfg(test)]
    pub(super) fn set_mapped_for_test(&self, mapped: bool) {
        self.rt.is_mapped.set(mapped);
        self.rt.reconcile_timers();
        self.rt.render_at(Instant::now());
    }

    #[cfg(test)]
    pub(super) fn state_handle(&self) -> Rc<RefCell<FocusTimerState>> {
        Rc::clone(&self.rt.state)
    }
}

impl Drop for FocusTimerSection {
    fn drop(&mut self) {
        self.rt.stop_ui_tick();
        self.rt.stop_bg_oneshot();
        if self.rt.last_rail_badge.borrow_mut().take().is_some() {
            notify_rail_badge_listeners(None);
        }
    }
}

#[cfg(test)]
mod rail_badge_tests {
    use super::*;

    #[test]
    fn focus_timer_rail_badge_none_when_idle_or_paused_and_some_when_running() {
        let t0 = Instant::now();
        let mut st = FocusTimerState::new();
        assert_eq!(st.rail_badge_at(t0), None);

        st.start_at(t0);
        let running = st.rail_badge_at(t0 + Duration::from_secs(65)).unwrap();
        assert!(running.running);
        assert!(!running.is_break);
        assert_eq!(running.remaining_mmss, "23:55");

        st.pause_at(t0 + Duration::from_secs(65));
        assert_eq!(st.rail_badge_at(t0 + Duration::from_secs(120)), None);
    }

    #[test]
    fn focus_timer_rail_badge_tracks_break_phase_and_resets_to_none_on_completion() {
        let t0 = Instant::now();
        let mut st = FocusTimerState::new();
        st.set_preset(FocusPreset::EyeBreak);
        st.start_at(t0);

        let work = st.rail_badge_at(t0).unwrap();
        assert!(!work.is_break);
        assert_eq!(work.remaining_mmss, "20:00");

        let break_phase = st.skip_phase_at(t0 + Duration::from_secs(10));
        assert_eq!(break_phase, FocusPhase::Break);
        let rest = st.rail_badge_at(t0 + Duration::from_secs(10)).unwrap();
        assert!(rest.running);
        assert!(rest.is_break);
        assert_eq!(rest.remaining_mmss, "00:20");

        assert!(st.advance_if_due_at(t0 + Duration::from_secs(30)).is_some());
        assert_eq!(st.rail_badge_at(t0 + Duration::from_secs(30)), None);
    }

    #[test]
    fn focus_timer_rail_badge_subscription_prunes_dropped_listeners() {
        let seen = Rc::new(RefCell::new(Vec::<Option<FocusTimerRailBadge>>::new()));
        let seen_clone = Rc::clone(&seen);
        let sub = subscribe_rail_badge(Rc::new(move |badge| {
            seen_clone.borrow_mut().push(badge);
        }));
        assert!(has_rail_badge_listeners());

        let sample = FocusTimerRailBadge {
            remaining_mmss: "10:00".to_string(),
            is_break: false,
            running: true,
        };
        notify_rail_badge_listeners(Some(sample.clone()));
        assert_eq!(*seen.borrow(), vec![Some(sample)]);

        drop(sub);
        notify_rail_badge_listeners(None);
        // Dropped listener must not receive updates after pruning.
        assert_eq!(seen.borrow().len(), 1);
    }
}
