//! `glib::WeakRef` widget bundle and shared lifecycle helpers for `"perf-wireless-battery"`.
//!
//! - **Owns**: Preventing strong reference cycles between GTK widget signals, async completion
//!   callbacks, and the snapshot renderer by storing only [`glib::WeakRef`] handles.
//! - **Does NOT own**: Layout creation (`layout`) or Polkit execution (`actions`).
//! - **Safety invariant**: `upgrade_for_render` returns `None` immediately once any widget has
//!   been disposed, letting async callbacks exit quietly without touching torn-down widgets.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

type WeakRefreshSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

use gtk4::prelude::*;

use super::layout::CardHandles;
use super::super::snapshot_render::WirelessBatteryWidgets;
use crate::runtime::StudioRuntime;

/// Weak reference bundle mirroring [`WirelessBatteryWidgets`] without prolonging widget life.
pub(super) struct WeakCardWidgets {
    sum_b: glib::WeakRef<gtk4::Label>,
    up_b: glib::WeakRef<gtk4::Label>,
    dev_list: glib::WeakRef<gtk4::Box>,
    bz_desc: glib::WeakRef<gtk4::Label>,
    bz_b: glib::WeakRef<gtk4::Label>,
    bz_sw: glib::WeakRef<gtk4::Switch>,
    ud_b: glib::WeakRef<gtk4::Label>,
    ud_btn: glib::WeakRef<gtk4::Button>,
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
            bz_desc: handles.bluez_desc.downgrade(),
            bz_b: handles.bluez_badge.downgrade(),
            bz_sw: handles.bluez_switch.downgrade(),
            ud_b: handles.udev_badge.downgrade(),
            ud_btn: handles.udev_btn.downgrade(),
            unrep_box: handles.unreported_box.downgrade(),
            unrep_cb: handles.unrep_count_badge.downgrade(),
            unrep_list: handles.unreported_list.downgrade(),
        }
    }

    /// Transiently upgrade all weak references into a [`WirelessBatteryWidgets`] bundle for one
    /// synchronous render pass. Returns `None` if any widget was destroyed.
    pub(super) fn upgrade_for_render(
        &self,
        rt_c: StudioRuntime,
        sync_bz: Rc<Cell<bool>>,
        busy_c: Rc<Cell<bool>>,
        install_fn: Rc<dyn Fn(Option<gtk4::Button>)>,
    ) -> Option<WirelessBatteryWidgets> {
        Some(WirelessBatteryWidgets {
            rt_c,
            sum_b: self.sum_b.upgrade()?,
            up_b: self.up_b.upgrade()?,
            dev_list: self.dev_list.upgrade()?,
            bz_desc: self.bz_desc.upgrade()?,
            bz_b: self.bz_b.upgrade()?,
            bz_sw: self.bz_sw.upgrade()?,
            sync_bz,
            busy_c,
            ud_b: self.ud_b.upgrade()?,
            ud_btn: self.ud_btn.upgrade()?,
            unrep_box: self.unrep_box.upgrade()?,
            unrep_cb: self.unrep_cb.upgrade()?,
            unrep_list: self.unrep_list.upgrade()?,
            install_fn,
        })
    }
}

/// Synchronize a `gtk4::Switch` visual active/state pair while suppressing its `state-set` guard.
pub(super) fn set_switch_synced(sw: &gtk4::Switch, sync_flag: &Cell<bool>, active: bool) {
    sync_flag.set(true);
    sw.set_active(active);
    sw.set_state(active);
    sync_flag.set(false);
}

/// Invoke the refresh closure stored in a weak slot if the card is still alive.
pub(super) fn trigger_refresh_slot(slot_weak: &WeakRefreshSlot) {
    if let Some(slot) = slot_weak.upgrade()
        && let Some(ref rf) = *slot.borrow()
    {
        rf();
    }
}
