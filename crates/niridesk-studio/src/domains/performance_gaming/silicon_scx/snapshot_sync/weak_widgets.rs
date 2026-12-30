//! Weak widget handle bundle and CPU clock formatter for Card `"perf-scx-silicon"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::performance_gaming::silicon_scx::formatters::sanitize_sysfs_display_token;
use crate::domains::performance_gaming::silicon_scx::scx_card_widgets::SiliconCardWidgets;

#[derive(Clone)]
pub(super) struct WeakSiliconWidgets {
    pub scx_badge: glib::WeakRef<gtk4::Label>,
    pub scx_ops_badge: glib::WeakRef<gtk4::Label>,
    pub cpu_freq_badge: glib::WeakRef<gtk4::Label>,
    pub cpu_driver_badge: glib::WeakRef<gtk4::Label>,
    pub cpu_model_val: glib::WeakRef<gtk4::Label>,
    pub init_cpu_model: String,
}

pub(super) struct LiveSiliconWidgets {
    pub scx_badge: gtk4::Label,
    pub scx_ops_badge: gtk4::Label,
    pub cpu_freq_badge: gtk4::Label,
    pub cpu_driver_badge: gtk4::Label,
    pub cpu_model_val: gtk4::Label,
}

impl WeakSiliconWidgets {
    pub(super) fn from_widgets(w: &SiliconCardWidgets) -> Self {
        Self {
            scx_badge: w.scx_badge.downgrade(),
            scx_ops_badge: w.scx_ops_badge.downgrade(),
            cpu_freq_badge: w.cpu_freq_badge.downgrade(),
            cpu_driver_badge: w.cpu_driver_badge.downgrade(),
            cpu_model_val: w.cpu_model_val.downgrade(),
            init_cpu_model: sanitize_sysfs_display_token(&w.init_cpu_model),
        }
    }

    pub(super) fn upgrade(&self) -> Option<LiveSiliconWidgets> {
        Some(LiveSiliconWidgets {
            scx_badge: self.scx_badge.upgrade()?,
            scx_ops_badge: self.scx_ops_badge.upgrade()?,
            cpu_freq_badge: self.cpu_freq_badge.upgrade()?,
            cpu_driver_badge: self.cpu_driver_badge.upgrade()?,
            cpu_model_val: self.cpu_model_val.upgrade()?,
        })
    }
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
