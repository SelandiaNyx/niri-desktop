//! Weak widget handle bundle, Bidi-safe sysfs token sanitizer, and CPU clock formatter
//! for Card `"perf-scx-silicon"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ScxSchedulerChoice;

use crate::domains::WeakSegmentedControl;
use crate::domains::performance_gaming::silicon_scx::scx_card_widgets::SiliconCardWidgets;

pub(super) const MAX_SYSFS_DISPLAY_CHARS: usize = 96;

#[derive(Clone)]
pub(super) struct WeakSiliconWidgets {
    pub scx_badge: glib::WeakRef<gtk4::Label>,
    pub scx_service_badge: glib::WeakRef<gtk4::Label>,
    pub scx_ops_badge: glib::WeakRef<gtk4::Label>,
    pub scx_seg: WeakSegmentedControl<ScxSchedulerChoice>,
    pub scx_desc_lbl: glib::WeakRef<gtk4::Label>,
    pub scx_hint_row: glib::WeakRef<gtk4::Box>,
    pub scx_hint_lbl: glib::WeakRef<gtk4::Label>,
    pub scx_install_btn: glib::WeakRef<gtk4::Button>,
    pub cpu_freq_badge: glib::WeakRef<gtk4::Label>,
    pub cpu_driver_badge: glib::WeakRef<gtk4::Label>,
    pub cpu_model_val: glib::WeakRef<gtk4::Label>,
    pub gov_row: glib::WeakRef<gtk4::Box>,
    pub gov_flow: glib::WeakRef<gtk4::FlowBox>,
    pub epp_row: glib::WeakRef<gtk4::Box>,
    pub epp_flow: glib::WeakRef<gtk4::FlowBox>,
    pub epp_hint_row: glib::WeakRef<gtk4::Box>,
    pub turbo_state_lbl: glib::WeakRef<gtk4::Label>,
    pub turbo_switch: glib::WeakRef<gtk4::Switch>,
    pub cpu_fallback_row: glib::WeakRef<gtk4::Box>,
    pub cpu_fallback_lbl: glib::WeakRef<gtk4::Label>,
    pub init_cpu_model: String,
}

pub(super) struct LiveSiliconWidgets {
    pub scx_badge: gtk4::Label,
    pub scx_service_badge: gtk4::Label,
    pub scx_ops_badge: gtk4::Label,
    pub scx_seg: WeakSegmentedControl<ScxSchedulerChoice>,
    pub scx_desc_lbl: gtk4::Label,
    pub scx_hint_row: gtk4::Box,
    pub scx_hint_lbl: gtk4::Label,
    pub scx_install_btn: gtk4::Button,
    pub cpu_freq_badge: gtk4::Label,
    pub cpu_driver_badge: gtk4::Label,
    pub cpu_model_val: gtk4::Label,
    pub gov_row: gtk4::Box,
    pub gov_flow: gtk4::FlowBox,
    pub epp_row: gtk4::Box,
    pub epp_flow: gtk4::FlowBox,
    pub epp_hint_row: gtk4::Box,
    pub turbo_state_lbl: gtk4::Label,
    pub turbo_switch: gtk4::Switch,
    pub cpu_fallback_row: gtk4::Box,
    pub cpu_fallback_lbl: gtk4::Label,
}

impl WeakSiliconWidgets {
    pub(super) fn from_widgets(w: &SiliconCardWidgets) -> Self {
        Self {
            scx_badge: w.scx_badge.downgrade(),
            scx_service_badge: w.scx_service_badge.downgrade(),
            scx_ops_badge: w.scx_ops_badge.downgrade(),
            scx_seg: w.scx_seg.downgrade(),
            scx_desc_lbl: w.scx_desc_lbl.downgrade(),
            scx_hint_row: w.scx_hint_row.downgrade(),
            scx_hint_lbl: w.scx_hint_lbl.downgrade(),
            scx_install_btn: w.scx_install_btn.downgrade(),
            cpu_freq_badge: w.cpu_freq_badge.downgrade(),
            cpu_driver_badge: w.cpu_driver_badge.downgrade(),
            cpu_model_val: w.cpu_model_val.downgrade(),
            gov_row: w.gov_row.downgrade(),
            gov_flow: w.gov_flow.downgrade(),
            epp_row: w.epp_row.downgrade(),
            epp_flow: w.epp_flow.downgrade(),
            epp_hint_row: w.epp_hint_row.downgrade(),
            turbo_state_lbl: w.turbo_state_lbl.downgrade(),
            turbo_switch: w.turbo_switch.downgrade(),
            cpu_fallback_row: w.cpu_fallback_row.downgrade(),
            cpu_fallback_lbl: w.cpu_fallback_lbl.downgrade(),
            init_cpu_model: sanitize_sysfs_display_token(&w.init_cpu_model),
        }
    }

    pub(super) fn upgrade(&self) -> Option<LiveSiliconWidgets> {
        Some(LiveSiliconWidgets {
            scx_badge: self.scx_badge.upgrade()?,
            scx_service_badge: self.scx_service_badge.upgrade()?,
            scx_ops_badge: self.scx_ops_badge.upgrade()?,
            scx_seg: self.scx_seg.clone(),
            scx_desc_lbl: self.scx_desc_lbl.upgrade()?,
            scx_hint_row: self.scx_hint_row.upgrade()?,
            scx_hint_lbl: self.scx_hint_lbl.upgrade()?,
            scx_install_btn: self.scx_install_btn.upgrade()?,
            cpu_freq_badge: self.cpu_freq_badge.upgrade()?,
            cpu_driver_badge: self.cpu_driver_badge.upgrade()?,
            cpu_model_val: self.cpu_model_val.upgrade()?,
            gov_row: self.gov_row.upgrade()?,
            gov_flow: self.gov_flow.upgrade()?,
            epp_row: self.epp_row.upgrade()?,
            epp_flow: self.epp_flow.upgrade()?,
            epp_hint_row: self.epp_hint_row.upgrade()?,
            turbo_state_lbl: self.turbo_state_lbl.upgrade()?,
            turbo_switch: self.turbo_switch.upgrade()?,
            cpu_fallback_row: self.cpu_fallback_row.upgrade()?,
            cpu_fallback_lbl: self.cpu_fallback_lbl.upgrade()?,
        })
    }
}

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// Strip control and Unicode Bidi formatting characters, collapse whitespace runs, trim, and cap length.
pub(in crate::domains::performance_gaming::silicon_scx) fn sanitize_sysfs_display_token(
    raw: &str,
) -> String {
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws && count < MAX_SYSFS_DISPLAY_CHARS {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if count >= MAX_SYSFS_DISPLAY_CHARS {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

pub(super) fn format_cpu_freq_badge(
    cur_avg_mhz: u32,
    min_mhz: u32,
    max_mhz: u32,
    loc: UiLocale,
) -> String {
    if max_mhz > 0 {
        format!("{cur_avg_mhz} MHz ({min_mhz}–{max_mhz} MHz)")
    } else {
        tr(loc, "频率未知", "Clock N/A").to_string()
    }
}
