//! Async probing and Polkit signal wiring for Card `"appearance-timezone"`.
//!
//! - **Owns**: `NtpWiringState`, `spawn_identity_probe`, `wire_ntp_switch`, and
//!   `wire_hostname_controls`.
//! - **Does NOT own**: Widget construction (`layout.rs`), pure feedback/badge formatting
//!   (`format.rs`), or dual-clock controls (`super::super::timezone_controls`).
//! - **Fault-isolation & safety boundaries**: Every closure across GTK signals, confirmation
//!   dialogs, and `spawn_scoped` callbacks holds `glib::WeakRef` handles so destroyed cards never
//!   retain reference cycles or emit stale updates; Polkit calls honor `runtime.read_only_mode`
//!   and require explicit `confirm_destructive` approval before updating the system hostname.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, probe_system_identity, request_ntp_status, set_ntp_sync, set_system_hostname,
    validate_rfc1123_hostname,
};

use super::format::{
    PolkitOutcome, hostname_apply_feedback, hostname_confirm_body, ntp_badge_spec,
    ntp_toggle_feedback,
};
use super::layout::TimezoneCardWidgets;
use crate::domains::{DomainCoordinator, confirm_destructive, set_badge_state};
use crate::runtime::StudioRuntime;

/// Shared re-entrancy and availability flags backing the NTP switch handlers.
pub(super) struct NtpWiringState {
    updating_ui: Cell<bool>,
    available: Cell<bool>,
    generation: Cell<u64>,
}

impl NtpWiringState {
    fn next(&self) -> u64 {
        let token = self.generation.get().saturating_add(1);
        self.generation.set(token);
        token
    }

    pub(super) fn new() -> Self {
        Self {
            updating_ui: Cell::new(false),
            available: Cell::new(false),
            generation: Cell::new(0),
        }
    }
}

fn ntp_switch_tooltip(available: bool, loc: UiLocale) -> &'static str {
    if available {
        tr(
            loc,
            "启用或停用系统网络自动校时",
            "Enable or disable OS network time synchronization",
        )
    } else {
        tr(
            loc,
            "尚未读取网络校时状态",
            "Network time sync status has not been read",
        )
    }
}

fn apply_ntp_badge(
    badge: &gtk4::Label,
    enabled: Option<bool>,
    synced: Option<bool>,
    loc: UiLocale,
) {
    let spec = ntp_badge_spec(enabled, synced, loc);
    set_badge_state(badge, spec.kind, spec.text);
}

fn map_polkit_outcome(res: Result<(), SystemOpsError>) -> PolkitOutcome {
    match res {
        Ok(()) => PolkitOutcome::Applied,
        Err(SystemOpsError::PermissionDenied(_)) => PolkitOutcome::Unauthorized,
        Err(_) => PolkitOutcome::Failed,
    }
}

fn apply_status_feedback(
    coord: &DomainCoordinator,
    status_lbl: &gtk4::Label,
    is_error: bool,
    message: &str,
) {
    if is_error {
        status_lbl.add_css_class("error");
    } else {
        status_lbl.remove_css_class("error");
    }
    status_lbl.set_text(message);
    coord.toast(message);
}

/// Probe OS identity, hostname, and NTP state off the UI thread and populate the card widgets.
pub(super) fn spawn_identity_probe(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &TimezoneCardWidgets,
    ntp_state: &Rc<NtpWiringState>,
    loc: UiLocale,
) {
    let os_w = widgets.os_val_lbl.downgrade();
    let kern_w = widgets.kern_val_lbl.downgrade();
    let arch_w = widgets.arch_val_lbl.downgrade();
    let loc_w = widgets.sys_loc_val_lbl.downgrade();
    let host_w = widgets.host_entry.downgrade();
    let sw_w = widgets.ntp_switch.downgrade();
    let read_w = widgets.read_ntp.downgrade();
    let token = ntp_state.next();
    let badge_w = widgets.ntp_badge.downgrade();
    let state_ref = Rc::clone(ntp_state);
    let ro = runtime.read_only_mode;

    coord.spawn_scoped(
        runtime,
        async move { probe_system_identity().await },
        move |info| {
            let (
                Some(os_lbl),
                Some(kern_lbl),
                Some(arch_lbl),
                Some(loc_lbl),
                Some(host_e),
                Some(sw),
                Some(badge),
            ) = (
                os_w.upgrade(),
                kern_w.upgrade(),
                arch_w.upgrade(),
                loc_w.upgrade(),
                host_w.upgrade(),
                sw_w.upgrade(),
                badge_w.upgrade(),
            )
            else {
                return;
            };

            os_lbl.set_text(&info.os_pretty_name);
            kern_lbl.set_text(&info.kernel_release);
            arch_lbl.set_text(&info.arch);
            loc_lbl.set_text(&info.system_locale);
            if host_e.text().trim().is_empty() {
                host_e.set_text(&info.hostname);
            }
            if token != state_ref.generation.get() {
                return;
            }
            if let Some(button) = read_w.upgrade() {
                button.set_visible(!ro && info.ntp_enabled.is_none());
                button.set_sensitive(!ro && info.ntp_enabled.is_none());
            }
            apply_ntp_badge(&badge, info.ntp_enabled, info.ntp_synchronized, loc);
            if let Some(enabled) = info.ntp_enabled {
                state_ref.available.set(true);
                state_ref.updating_ui.set(true);
                sw.set_active(enabled);
                sw.set_state(enabled);
                state_ref.updating_ui.set(false);
                sw.set_sensitive(!ro);
            } else {
                state_ref.available.set(false);
                sw.set_sensitive(false);
                if !ro {
                    sw.set_tooltip_text(Some(ntp_switch_tooltip(false, loc)));
                }
            }
        },
    );
}

/// Wire the NTP switch through Polkit `set_ntp_sync` and re-probe real state afterward.
pub(super) fn wire_ntp_switch(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &TimezoneCardWidgets,
    status_lbl: &gtk4::Label,
    ntp_state: &Rc<NtpWiringState>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let state_ref = Rc::clone(ntp_state);
    let badge_w = widgets.ntp_badge.downgrade();
    let st_w = status_lbl.downgrade();

    wire_explicit_ntp_read(runtime, coord, widgets, status_lbl, ntp_state, loc);
    let read_w = widgets.read_ntp.downgrade();
    widgets.ntp_switch.connect_state_set(move |sw, want| {
        if state_ref.updating_ui.get() {
            return glib::Propagation::Proceed;
        }
        if rt.read_only_mode || !state_ref.available.get() {
            return glib::Propagation::Stop;
        }
        let Some(st_lbl) = st_w.upgrade() else {
            return glib::Propagation::Stop;
        };

        state_ref.available.set(false);
        let token = state_ref.next();
        sw.set_sensitive(false);
        st_lbl.remove_css_class("error");
        st_lbl.set_text(tr(
            loc,
            "正在请求鉴权并切换网络自动校时…",
            "Requesting authentication to toggle network time sync…",
        ));

        let sw_done_w = sw.downgrade();
        let badge_done_w = badge_w.clone();
        let st_done_w = st_w.clone();
        let read_done = read_w.clone();
        let state_done = Rc::clone(&state_ref);
        let coord_done = coord_c.clone();
        let rt_done = rt.clone();

        coord_c.spawn_scoped(
            &rt,
            async move {
                let outcome = map_polkit_outcome(set_ntp_sync(want).await);
                (outcome, request_ntp_status().await)
            },
            move |(outcome, (enabled, synced))| {
                if token != state_done.generation.get() {
                    return;
                }
                let effective = enabled.unwrap_or(!want);
                let ntp_available = enabled.is_some();
                state_done.available.set(ntp_available);
                if let Some(button) = read_done.upgrade() {
                    button.set_visible(!ntp_available);
                    button.set_sensitive(!ntp_available);
                }
                if let Some(sw_done) = sw_done_w.upgrade() {
                    sw_done.set_sensitive(!rt_done.read_only_mode && ntp_available);
                    if !rt_done.read_only_mode {
                        sw_done.set_tooltip_text(Some(ntp_switch_tooltip(ntp_available, loc)));
                    }
                    state_done.updating_ui.set(true);
                    sw_done.set_active(effective);
                    sw_done.set_state(effective);
                    state_done.updating_ui.set(false);
                }
                if let Some(badge_done) = badge_done_w.upgrade() {
                    apply_ntp_badge(&badge_done, enabled, synced, loc);
                }
                let Some(st_done) = st_done_w.upgrade() else {
                    return;
                };
                if enabled.is_none()
                    || (matches!(outcome, PolkitOutcome::Applied) != (effective == want))
                {
                    apply_status_feedback(
                        &coord_done,
                        &st_done,
                        true,
                        tr(
                            loc,
                            "网络校时回执与实际状态无法核对。请重新读取。",
                            "Could not verify the network time change. Read the status again.",
                        ),
                    );
                    return;
                }
                let fb = ntp_toggle_feedback(outcome, effective, loc);
                apply_status_feedback(&coord_done, &st_done, fb.is_error, fb.message);
            },
        );
        glib::Propagation::Stop
    });
}

/// Wire Enter-key activation and confirmed Polkit hostname application.
pub(super) fn wire_hostname_controls(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &TimezoneCardWidgets,
    status_lbl: &gtk4::Label,
    loc: UiLocale,
) {
    let apply_btn_w = widgets.apply_host_btn.downgrade();
    widgets.host_entry.connect_activate(move |_| {
        if let Some(btn) = apply_btn_w.upgrade()
            && btn.is_sensitive()
        {
            btn.emit_clicked();
        }
    });

    let rt = runtime.clone();
    let coord_c = coord.clone();
    let host_w = widgets.host_entry.downgrade();
    let st_w = status_lbl.downgrade();

    widgets.apply_host_btn.connect_clicked(move |btn| {
        let (Some(host_e), Some(st_lbl)) = (host_w.upgrade(), st_w.upgrade()) else {
            return;
        };
        if rt.read_only_mode {
            st_lbl.set_text(tr(
                loc,
                "预览模式：已跳过主机名变更。",
                "Preview mode: skipped hostname change.",
            ));
            return;
        }
        host_e.remove_css_class("error");
        let clean = match validate_rfc1123_hostname(&host_e.text()) {
            Ok(h) => h,
            Err(_) => {
                host_e.add_css_class("error");
                let msg = tr(
                    loc,
                    "主机名格式无效：长度须为 1 至 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符。",
                    "Invalid hostname: use 1–63 ASCII letters, digits, or hyphens with no leading or trailing hyphen.",
                );
                apply_status_feedback(&coord_c, &st_lbl, true, msg);
                return;
            }
        };

        let body = hostname_confirm_body(&clean, loc);
        let btn_cf_w = btn.downgrade();
        let host_cf_w = host_w.clone();
        let st_cf_w = st_w.clone();
        let rt_cf = rt.clone();
        let coord_cf = coord_c.clone();

        confirm_destructive(
            Some(btn),
            tr(loc, "更改系统主机名", "Change System Hostname"),
            &body,
            tr(loc, "鉴权并应用", "Authorize & Apply"),
            move || {
                if rt_cf.read_only_mode {
                    return;
                }
                let (Some(btn_c), Some(st_c)) = (btn_cf_w.upgrade(), st_cf_w.upgrade()) else {
                    return;
                };
                btn_c.set_sensitive(false);
                st_c.remove_css_class("error");
                st_c.set_text(tr(
                    loc,
                    "正在请求系统鉴权并更新主机名…",
                    "Requesting authentication to update system hostname…",
                ));

                let btn_done_w = btn_cf_w.clone();
                let host_done_w = host_cf_w.clone();
                let st_done_w = st_cf_w.clone();
                let rt_done = rt_cf.clone();
                let coord_done = coord_cf.clone();
                let clean_bg = clean.clone();

                coord_cf.spawn_scoped(
                    &rt_cf,
                    async move {
                        let outcome = map_polkit_outcome(set_system_hostname(&clean_bg).await);
                        let info = probe_system_identity().await;
                        (outcome, info)
                    },
                    move |(outcome, info)| {
                        if let Some(btn_done) = btn_done_w.upgrade() {
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                        }
                        if let Some(host_done) = host_done_w.upgrade() {
                            host_done.set_text(&info.hostname);
                        }
                        let Some(st_done) = st_done_w.upgrade() else {
                            return;
                        };
                        let fb = hostname_apply_feedback(outcome, loc);
                        apply_status_feedback(&coord_done, &st_done, fb.is_error, fb.message);
                    },
                );
            },
        );
    });
}

/// Manual, non-mutating probe. A sleeping timedated is deliberately left
/// alone by the initial identity probe and can be started here on demand.
fn wire_explicit_ntp_read(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    widgets: &TimezoneCardWidgets,
    status: &gtk4::Label,
    state: &Rc<NtpWiringState>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord = coord.clone();
    let status = status.downgrade();
    let sw = widgets.ntp_switch.downgrade();
    let badge = widgets.ntp_badge.downgrade();
    let state = state.clone();
    widgets.read_ntp.connect_clicked(move |button| {
        if rt.read_only_mode || !button.is_sensitive() {
            return;
        }
        let token = state.next();
        button.set_sensitive(false);
        let status = status.clone();
        let button = button.downgrade();
        let sw = sw.clone();
        let badge = badge.clone();
        let state = state.clone();
        coord.spawn_scoped(&rt, request_ntp_status(), move |(enabled, synced)| {
            if token != state.generation.get() {
                return;
            }
            let (Some(button), Some(sw), Some(badge), Some(label)) = (
                button.upgrade(),
                sw.upgrade(),
                badge.upgrade(),
                status.upgrade(),
            ) else {
                return;
            };
            state.available.set(enabled.is_some());
            button.set_visible(enabled.is_none());
            button.set_sensitive(enabled.is_none());
            apply_ntp_badge(&badge, enabled, synced, loc);
            if let Some(value) = enabled {
                state.updating_ui.set(true);
                sw.set_active(value);
                sw.set_state(value);
                state.updating_ui.set(false);
                sw.set_sensitive(true);
                sw.set_tooltip_text(Some(ntp_switch_tooltip(true, loc)));
                label.remove_css_class("error");
                label.set_text(tr(
                    loc,
                    "已读取网络校时状态。",
                    "Network time status loaded.",
                ));
            } else {
                label.add_css_class("error");
                label.set_text(tr(
                    loc,
                    "无法读取时间服务，请稍后重试。",
                    "Could not read the time service. Try again later.",
                ));
            }
        });
    });
}
