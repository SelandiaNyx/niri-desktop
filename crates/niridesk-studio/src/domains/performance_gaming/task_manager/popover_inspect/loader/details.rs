//! Render a verified process snapshot. Missing fields must never select a
//! priority preset or imply an active process. Clear hidden tooltips too
//! when a refresh is pending or a popover is no longer visible.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{parse_linux_cpulist, process_ctrl::ProcessInspection};

use super::super::{AffinityPresetButtons, format_nice_value};
use crate::domains::{BadgeKind, set_badge_state, set_pill_active};
use crate::i18n_helpers::format_bytes_compact;

pub(super) struct DetailTargets {
    pub(super) detail_badge: gtk4::Label,
    pub(super) sub_lbl: gtk4::Label,
    pub(super) pid_val: gtk4::Label,
    pub(super) ppid_val: gtk4::Label,
    pub(super) threads_val: gtk4::Label,
    pub(super) nice_val: gtk4::Label,
    pub(super) state_val: gtk4::Label,
    pub(super) rss_val: gtk4::Label,
    pub(super) cpus_val: gtk4::Label,
    pub(super) cgroup_val: gtk4::Label,
    pub(super) prio_btns: Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    pub(super) aff_btns: AffinityPresetButtons,
    pub(super) pause_btn: gtk4::Button,
    pub(super) resume_btn: gtk4::Button,
}

fn field(label: &gtk4::Label, value: Option<&str>) {
    label.set_text(value.unwrap_or("—"));
    label.set_tooltip_text(value);
}

fn state(loc: UiLocale, code: Option<char>) -> (&'static str, BadgeKind) {
    match code {
        Some('R') => (tr(loc, "运行中", "Running"), BadgeKind::Ok),
        Some('S') => (tr(loc, "休眠中", "Sleeping"), BadgeKind::Neutral),
        Some('D') => (tr(loc, "等待中", "Waiting"), BadgeKind::Neutral),
        Some('T' | 't') => (tr(loc, "已暂停", "Paused"), BadgeKind::Warn),
        Some('Z') => (tr(loc, "已退出，待回收", "Zombie"), BadgeKind::Warn),
        Some('X' | 'x') => (tr(loc, "已退出", "Exited"), BadgeKind::Warn),
        Some('I') => (tr(loc, "空闲", "Idle"), BadgeKind::Neutral),
        Some('P') => (tr(loc, "已停放", "Parked"), BadgeKind::Neutral),
        _ => (tr(loc, "未知", "Unknown"), BadgeKind::Neutral),
    }
}

impl DetailTargets {
    pub(super) fn clear(&self) {
        for label in [
            &self.sub_lbl,
            &self.pid_val,
            &self.ppid_val,
            &self.threads_val,
            &self.nice_val,
            &self.state_val,
            &self.rss_val,
            &self.cpus_val,
            &self.cgroup_val,
        ] {
            field(label, None);
        }
        self.set_presets(None, None, false);
    }

    pub(super) fn apply(&self, info: &ProcessInspection, loc: UiLocale) {
        let (description, kind) = state(loc, info.state);
        set_badge_state(&self.detail_badge, kind, description);
        self.state_val.set_text(description);
        self.pid_val.set_text(&info.pid.to_string());
        self.ppid_val.set_text(&info.ppid.to_string());
        self.threads_val.set_text(
            info.threads
                .map(|v| v.to_string())
                .as_deref()
                .unwrap_or("—"),
        );
        self.nice_val
            .set_text(info.nice.map(format_nice_value).as_deref().unwrap_or("—"));
        self.rss_val.set_text(
            info.rss_kib
                .map(|v| format_bytes_compact(v.saturating_mul(1024)))
                .as_deref()
                .unwrap_or("—"),
        );
        field(&self.sub_lbl, info.executable.as_deref());
        field(&self.cpus_val, info.cpus.as_deref());
        field(&self.cgroup_val, info.cgroup.as_deref());
        self.set_presets(
            info.nice,
            info.cpus.as_deref(),
            matches!(info.state, Some('T' | 't')),
        );
    }

    fn set_presets(&self, nice: Option<i32>, mask: Option<&str>, stopped: bool) {
        set_pill_active(&self.pause_btn, stopped);
        set_pill_active(&self.resume_btn, false);
        for (preset, button) in self.prio_btns.borrow().iter() {
            set_pill_active(button, Some(*preset) == nice);
        }
        let cpus = mask.map(parse_linux_cpulist).unwrap_or_default();
        for (_, preset, button) in self.aff_btns.borrow().iter() {
            set_pill_active(button, !cpus.is_empty() && *preset == cpus);
        }
    }
}
