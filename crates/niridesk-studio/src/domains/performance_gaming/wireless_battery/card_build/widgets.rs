//! Weak handles for the passive battery report. Refresh callbacks cannot keep
//! a deleted card alive or publish into a different page instance.

use super::super::snapshot_render::WirelessBatteryWidgets;
use super::layout::CardHandles;
use gtk4::prelude::*;

#[derive(Clone)]
pub(super) struct WeakCardWidgets {
    sum_b: glib::WeakRef<gtk4::Label>,
    up_b: glib::WeakRef<gtk4::Label>,
    dev_list: glib::WeakRef<gtk4::Box>,
    unrep_box: glib::WeakRef<gtk4::Box>,
    unrep_cb: glib::WeakRef<gtk4::Label>,
    unrep_list: glib::WeakRef<gtk4::Box>,
}

impl WeakCardWidgets {
    /// Downgrade all dynamic widget handles returned by [`super::layout::build_card_layout`].
    pub(super) fn from_handles(handles: &CardHandles) -> Self {
        Self {
            sum_b: handles.summary_badge.downgrade(),
            up_b: handles.upower_badge.downgrade(),
            dev_list: handles.devices_list.downgrade(),
            unrep_box: handles.unreported_box.downgrade(),
            unrep_cb: handles.unrep_count_badge.downgrade(),
            unrep_list: handles.unreported_list.downgrade(),
        }
    }

    /// Transiently upgrade all weak references into a [`WirelessBatteryWidgets`] bundle for one
    /// synchronous render pass. Returns `None` if any widget was destroyed.
    pub(super) fn upgrade_for_render(&self) -> Option<WirelessBatteryWidgets> {
        Some(WirelessBatteryWidgets {
            sum_b: self.sum_b.upgrade()?,
            up_b: self.up_b.upgrade()?,
            dev_list: self.dev_list.upgrade()?,
            unrep_box: self.unrep_box.upgrade()?,
            unrep_cb: self.unrep_cb.upgrade()?,
            unrep_list: self.unrep_list.upgrade()?,
        })
    }
}
