//! Pure `Instant`-driven focus timer state machine, presets, and locale-pure formatters.

use std::time::{Duration, Instant};

use niridesk_ipc::UiLocale;

use super::rail_bus::FocusTimerRailBadge;
use crate::notifications_dbus::IncomingDbusNotification;

/// Dedicated high private notification ID paired with `sync_tag` so background completion alerts
/// coalesce cleanly and never collide with low external D-Bus notification IDs.
pub(in crate::surfaces::quick_deck) const FOCUS_TIMER_NOTIF_EXT_ID: u32 = 0x7F00_0701;
const FOCUS_TIMER_SYNC_TAG: &str = "niridesk-focus-timer";

/// Built-in focus & eye-care interval presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::surfaces::quick_deck) enum FocusPreset {
    #[default]
    Pomodoro,
    DeepWork,
    EyeBreak,
}

impl FocusPreset {
    pub(in crate::surfaces::quick_deck) const ALL: [Self; 3] =
        [Self::Pomodoro, Self::DeepWork, Self::EyeBreak];

    pub(in crate::surfaces::quick_deck) const fn next(self) -> Self {
        match self {
            Self::Pomodoro => Self::DeepWork,
            Self::DeepWork => Self::EyeBreak,
            Self::EyeBreak => Self::Pomodoro,
        }
    }

    pub(in crate::surfaces::quick_deck) const fn index(self) -> usize {
        match self {
            Self::Pomodoro => 0,
            Self::DeepWork => 1,
            Self::EyeBreak => 2,
        }
    }

    pub(in crate::surfaces::quick_deck) const fn work_duration(self) -> Duration {
        match self {
            Self::Pomodoro => Duration::from_secs(25 * 60),
            Self::DeepWork => Duration::from_secs(50 * 60),
            Self::EyeBreak => Duration::from_secs(20 * 60),
        }
    }

    pub(in crate::surfaces::quick_deck) const fn break_duration(self) -> Duration {
        match self {
            Self::Pomodoro => Duration::from_secs(5 * 60),
            Self::DeepWork => Duration::from_secs(10 * 60),
            Self::EyeBreak => Duration::from_secs(20),
        }
    }

    pub(in crate::surfaces::quick_deck) const fn label(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄钟",
            (Self::DeepWork, UiLocale::ZhCn) => "深度专注",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼休息",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro",
            (Self::DeepWork, UiLocale::EnUs) => "Deep Work",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye Break",
        }
    }

    pub(in crate::surfaces::quick_deck) const fn short_label(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄 25/5",
            (Self::DeepWork, UiLocale::ZhCn) => "专注 50/10",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼 20/20秒",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro 25m",
            (Self::DeepWork, UiLocale::EnUs) => "Deep 50m",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye 20m",
        }
    }

    pub(in crate::surfaces::quick_deck) const fn spec_tooltip(self, loc: UiLocale) -> &'static str {
        match (self, loc) {
            (Self::Pomodoro, UiLocale::ZhCn) => "番茄钟：专注 25 分钟，休息 5 分钟",
            (Self::DeepWork, UiLocale::ZhCn) => "深度专注：工作 50 分钟，休息 10 分钟",
            (Self::EyeBreak, UiLocale::ZhCn) => "护眼休息：每 20 分钟远眺放松 20 秒",
            (Self::Pomodoro, UiLocale::EnUs) => "Pomodoro: 25m focus, 5m break",
            (Self::DeepWork, UiLocale::EnUs) => "Deep Work: 50m focus, 10m break",
            (Self::EyeBreak, UiLocale::EnUs) => "Eye Break: 20m screen, 20s 20-20-20 rest",
        }
    }

    pub(in crate::surfaces::quick_deck) const fn icon_name(self) -> &'static str {
        match self {
            Self::Pomodoro => "alarm-symbolic",
            Self::DeepWork => "preferences-system-time-symbolic",
            Self::EyeBreak => "preferences-desktop-display-symbolic",
        }
    }
}

/// Active phase within the selected focus cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::surfaces::quick_deck) enum FocusPhase {
    #[default]
    Work,
    Break,
}

impl FocusPhase {
    pub(in crate::surfaces::quick_deck) const fn toggle(self) -> Self {
        match self {
            Self::Work => Self::Break,
            Self::Break => Self::Work,
        }
    }
}

/// Observable execution state of [`FocusTimerState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::surfaces::quick_deck) enum FocusRunStatus {
    Idle,
    Running,
    Paused,
}

/// Emitted once when a running phase naturally reaches zero elapsed remaining.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::surfaces::quick_deck) struct FocusCompletion {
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
pub(in crate::surfaces::quick_deck) struct FocusTimerState {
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
    pub(in crate::surfaces::quick_deck) fn new() -> Self {
        Self {
            preset: FocusPreset::default(),
            phase: FocusPhase::default(),
            running_since: None,
            accumulated: Duration::ZERO,
            completed_sessions: 0,
        }
    }

    pub(in crate::surfaces::quick_deck) fn preset(&self) -> FocusPreset {
        self.preset
    }

    pub(in crate::surfaces::quick_deck) fn phase(&self) -> FocusPhase {
        self.phase
    }

    pub(in crate::surfaces::quick_deck) fn completed_sessions(&self) -> u32 {
        self.completed_sessions
    }

    pub(in crate::surfaces::quick_deck) fn is_running(&self) -> bool {
        self.running_since.is_some()
    }

    pub(in crate::surfaces::quick_deck) fn status(&self) -> FocusRunStatus {
        if self.running_since.is_some() {
            FocusRunStatus::Running
        } else if !self.accumulated.is_zero() {
            FocusRunStatus::Paused
        } else {
            FocusRunStatus::Idle
        }
    }

    pub(in crate::surfaces::quick_deck) fn phase_duration(&self) -> Duration {
        match self.phase {
            FocusPhase::Work => self.preset.work_duration(),
            FocusPhase::Break => self.preset.break_duration(),
        }
    }

    pub(in crate::surfaces::quick_deck) fn elapsed_at(&self, now: Instant) -> Duration {
        let total = self.phase_duration();
        let live = self
            .running_since
            .map_or(Duration::ZERO, |started| now.saturating_duration_since(started));
        self.accumulated.saturating_add(live).min(total)
    }

    pub(in crate::surfaces::quick_deck) fn remaining_at(&self, now: Instant) -> Duration {
        self.phase_duration().saturating_sub(self.elapsed_at(now))
    }

    pub(in crate::surfaces::quick_deck) fn progress_at(&self, now: Instant) -> f64 {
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

    pub(in crate::surfaces::quick_deck) fn start_at(&mut self, now: Instant) {
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
    }

    pub(in crate::surfaces::quick_deck) fn pause_at(&mut self, now: Instant) {
        if let Some(started) = self.running_since.take() {
            let total = self.phase_duration();
            self.accumulated = self
                .accumulated
                .saturating_add(now.saturating_duration_since(started))
                .min(total);
        }
    }

    pub(in crate::surfaces::quick_deck) fn toggle_start_pause_at(&mut self, now: Instant) {
        if self.is_running() {
            self.pause_at(now);
        } else {
            self.start_at(now);
        }
    }

    pub(in crate::surfaces::quick_deck) fn reset(&mut self) {
        self.running_since = None;
        self.accumulated = Duration::ZERO;
        self.phase = FocusPhase::Work;
    }

    pub(in crate::surfaces::quick_deck) fn set_preset(&mut self, preset: FocusPreset) {
        self.preset = preset;
        self.running_since = None;
        self.accumulated = Duration::ZERO;
        self.phase = FocusPhase::Work;
    }

    pub(in crate::surfaces::quick_deck) fn cycle_preset(&mut self) -> FocusPreset {
        let next = self.preset.next();
        self.set_preset(next);
        next
    }

    /// Skip directly to the opposite phase without incrementing `completed_sessions`.
    /// Preserves running state seamlessly if already running.
    pub(in crate::surfaces::quick_deck) fn skip_phase_at(&mut self, now: Instant) -> FocusPhase {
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
    pub(in crate::surfaces::quick_deck) fn advance_if_due_at(
        &mut self,
        now: Instant,
    ) -> Option<FocusCompletion> {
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
pub(in crate::surfaces::quick_deck) fn format_countdown_mm_ss(remaining: Duration) -> String {
    let total_secs = if remaining.is_zero() {
        0
    } else {
        remaining
            .as_secs()
            .saturating_add(u64::from(remaining.subsec_nanos() > 0))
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
pub(in crate::surfaces::quick_deck) fn format_status_caption(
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
pub(in crate::surfaces::quick_deck) fn format_completed_sessions(count: u32, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("已完成 {count} 轮"),
        UiLocale::EnUs => format!("{count} done"),
    }
}

/// Build a native NiriDesk notification payload for a completed focus or break phase.
pub(in crate::surfaces::quick_deck) fn build_completion_notification(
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
