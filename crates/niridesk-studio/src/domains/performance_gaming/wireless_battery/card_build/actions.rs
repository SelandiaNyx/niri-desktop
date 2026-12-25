//! Async probe refresh runner and Polkit confirmation/execution wiring for
//! `"perf-wireless-battery"`.
//!
//! - **Owns**: udev rule installation handler, background snapshot refresh runner, and BlueZ
//!   `Experimental` toggle switch wiring.
//! - **Lifecycle invariant**: Every GTK widget captured inside closures and async callbacks is a
//!   `glib::WeakRef` so destroyed cards and buttons are never kept alive by in-flight tasks.
//! - **Safety invariant**: All Polkit failures flow through [`format_safe_polkit_err`] so raw
//!   control or Bidi characters never reach toast notifications.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, WirelessBatterySnapshot, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, set_bluez_experimental_via_polkit,
};

use super::copy::{
    BLUEZ_CANCEL_EN, BLUEZ_CANCEL_ZH, BLUEZ_FAIL_EN, BLUEZ_FAIL_ZH, UDEV_CANCEL_EN, UDEV_CANCEL_ZH,
    UDEV_FAIL_EN, UDEV_FAIL_ZH, bluez_toggle_dialog_copy, bluez_toggle_success_toast,
    udev_install_dialog_copy, udev_install_success_toast,
};
use super::sanitize::format_safe_polkit_err;
use super::widgets::{set_switch_synced, trigger_refresh_slot};
use crate::domains::DomainCoordinator;
use crate::domains::network_remote::{confirm_destructive_with_cancel, confirm_suggested};
use crate::runtime::StudioRuntime;

pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type WeakRefreshSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// Build the shared click handler that confirms and runs peripheral udev rule installation via
/// Polkit, then triggers a background battery refresh.
pub(super) fn build_udev_install_handler(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    busy_polkit: Rc<Cell<bool>>,
    refresh_slot_weak: WeakRefreshSlot,
    udev_btn_weak: glib::WeakRef<gtk4::Button>,
) -> Rc<dyn Fn(Option<gtk4::Button>)> {
    let rt_u = runtime.clone();
    let coord_u = coord.clone();

    Rc::new(move |trigger_btn: Option<gtk4::Button>| {
        if rt_u.read_only_mode || busy_polkit.get() {
            return;
        }
        let Some(parent_w) = trigger_btn
            .clone()
            .or_else(|| udev_btn_weak.upgrade())
        else {
            return;
        };
        let (heading, body, accept) = udev_install_dialog_copy(loc);

        let busy_run = Rc::clone(&busy_polkit);
        let udev_run = udev_btn_weak.clone();
        let trig_run = trigger_btn.as_ref().map(ObjectExt::downgrade);
        let rt_run = rt_u.clone();
        let coord_run = coord_u.clone();
        let slot_run = refresh_slot_weak.clone();

        confirm_suggested(
            Some(&parent_w),
            heading,
            body,
            accept,
            loc,
            move || {
                busy_run.set(true);
                if let Some(btn) = udev_run.upgrade() {
                    btn.set_sensitive(false);
                }
                if let Some(ref trig_w) = trig_run
                    && let Some(btn) = trig_w.upgrade()
                {
                    btn.set_sensitive(false);
                }

                let busy_done = Rc::clone(&busy_run);
                let coord_done = coord_run.clone();
                let slot_done = slot_run.clone();
                let udev_done = udev_run.clone();
                let rt_done = rt_run.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(install_peripheral_udev_rules_via_polkit)
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        if let Some(btn) = udev_done.upgrade() {
                            btn.set_sensitive(!rt_done.read_only_mode);
                        }
                        if let Some(ref trig_w) = trig_run
                            && let Some(btn) = trig_w.upgrade()
                        {
                            btn.set_sensitive(!rt_done.read_only_mode);
                        }
                        match res {
                            Ok(()) => coord_done.toast(udev_install_success_toast(loc)),
                            Err(ref err) => {
                                let msg = format_safe_polkit_err(
                                    err,
                                    UDEV_CANCEL_ZH,
                                    UDEV_CANCEL_EN,
                                    UDEV_FAIL_ZH,
                                    UDEV_FAIL_EN,
                                    loc,
                                );
                                coord_done.toast(&msg);
                            }
                        }
                        trigger_refresh_slot(&slot_done);
                    },
                );
            },
            || {},
        );
    })
}

/// Build the single-flight async refresh runner that probes wireless battery telemetry and
/// invokes `apply_snapshot` on the GTK main thread.
pub(super) fn build_refresh_runner(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    apply_snapshot: Rc<dyn Fn(&WirelessBatterySnapshot)>,
    probing: Rc<Cell<bool>>,
    refresh_btn_weak: glib::WeakRef<gtk4::Button>,
) -> Rc<dyn Fn()> {
    let rt_r = runtime.clone();
    let coord_r = coord.clone();

    Rc::new(move || {
        if probing.replace(true) {
            return;
        }
        if let Some(btn) = refresh_btn_weak.upgrade() {
            btn.set_sensitive(false);
        }
        let apply_done = Rc::clone(&apply_snapshot);
        let probing_done = Rc::clone(&probing);
        let btn_done = refresh_btn_weak.clone();
        coord_r.spawn_scoped(
            &rt_r,
            async move { probe_wireless_battery_snapshot(None).await },
            move |snap| {
                probing_done.set(false);
                if let Some(btn) = btn_done.upgrade() {
                    btn.set_sensitive(true);
                }
                apply_done(&snap);
            },
        );
    })
}

/// Wire the BlueZ Experimental `gtk4::Switch` with a restart confirmation dialog and Polkit
/// execution backed by `glib::WeakRef` widget handles.
pub(super) fn wire_bluez_switch(
    bluez_switch: &gtk4::Switch,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    syncing_bluez: Rc<Cell<bool>>,
    busy_polkit: Rc<Cell<bool>>,
    refresh_slot_weak: WeakRefreshSlot,
) {
    let rt_run = runtime.clone();
    let coord_run = coord.clone();

    bluez_switch.connect_state_set(move |sw, desired| {
        if syncing_bluez.get() {
            return glib::Propagation::Proceed;
        }
        if rt_run.read_only_mode || busy_polkit.get() {
            return glib::Propagation::Stop;
        }
        let (heading, body, accept) = bluez_toggle_dialog_copy(desired, loc);

        let sw_run = sw.downgrade();
        let sw_cancel = sw.downgrade();
        let sync_cancel = Rc::clone(&syncing_bluez);
        let sync_fin = Rc::clone(&syncing_bluez);
        let busy_fin = Rc::clone(&busy_polkit);
        let rt_inner = rt_run.clone();
        let coord_fin = coord_run.clone();
        let slot_fin = refresh_slot_weak.clone();

        let do_toggle = move || {
            busy_fin.set(true);
            if let Some(widget) = sw_run.upgrade() {
                widget.set_sensitive(false);
            }

            let sw_done = sw_run.clone();
            let sync_done = Rc::clone(&sync_fin);
            let busy_done = Rc::clone(&busy_fin);
            let coord_done = coord_fin.clone();
            let slot_done = slot_fin.clone();

            coord_fin.spawn_scoped(
                &rt_inner,
                async move {
                    tokio::task::spawn_blocking(move || set_bluez_experimental_via_polkit(desired))
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    busy_done.set(false);
                    // Leave sensitivity controlled by the subsequent `apply_snapshot` refresh.
                    match res {
                        Ok(()) => {
                            if let Some(widget) = sw_done.upgrade() {
                                set_switch_synced(&widget, &sync_done, desired);
                            }
                            coord_done.toast(bluez_toggle_success_toast(desired, loc));
                        }
                        Err(ref err) => {
                            if let Some(widget) = sw_done.upgrade() {
                                set_switch_synced(&widget, &sync_done, !desired);
                            }
                            let msg = format_safe_polkit_err(
                                err,
                                BLUEZ_CANCEL_ZH,
                                BLUEZ_CANCEL_EN,
                                BLUEZ_FAIL_ZH,
                                BLUEZ_FAIL_EN,
                                loc,
                            );
                            coord_done.toast(&msg);
                        }
                    }
                    trigger_refresh_slot(&slot_done);
                },
            );
        };
        let on_cancel = move || {
            if let Some(widget) = sw_cancel.upgrade() {
                set_switch_synced(&widget, &sync_cancel, !desired);
            }
        };
        if desired {
            confirm_suggested(Some(sw), heading, body, accept, loc, do_toggle, on_cancel);
        } else {
            confirm_destructive_with_cancel(
                Some(sw),
                heading,
                body,
                accept,
                loc,
                do_toggle,
                on_cancel,
            );
        }
        glib::Propagation::Stop
    });
}
