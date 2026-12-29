//! Card assembly and async snapshot refresh for `"appearance-users-bio-locale"`.
//!
//! - **What this file owns**: [`build_users_biometrics_card`], composing `users_section`,
//!   `fprintd_section`, and `locale_section`, driving the background `tokio::join!` probe, and
//!   clearing the refresh callback on `card.connect_destroy`.
//! - **Explicitly does NOT own**: Individual row widgets, confirmation dialogs, or pure text
//!   formatting (`formatters.rs`).
//! - **Safety & degradation boundaries**: `do_refresh` captures only `glib::WeakRef` widget
//!   handles and `WeakRefreshSlot`, so no strong reference cycle can form even before destroy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    FprintdPosture, ManagedUserAccount, SystemLocaleConsole, list_regular_users_and_groups,
    probe_fprintd_posture, read_system_locale_vconsole,
};

use crate::domains::{
    DomainCoordinator, build_list, build_section_card, confirm_action, make_pill_button,
};
use crate::runtime::StudioRuntime;
use niridesk_sys::passkey::inspect_fingerprint_enrollment;

use super::fprintd_section::{PamRowCtx, format_fprintd_summary, populate_fprintd_section};
use super::locale_section::build_locale_section;
use super::users_section::{UsersRenderCtx, populate_users_list};
use super::{RefreshSlot, trigger_refresh};

struct UsersBioSnapshot {
    users: Vec<ManagedUserAccount>,
    fprintd: FprintdPosture,
    locale_console: SystemLocaleConsole,
}

/// A confirmation belongs to the card that opened it, and to exactly one
/// snapshot. A second confirmation cannot reuse that snapshot after a refresh.
fn inspection_ticket(
    read_only: bool,
    opening_generation: u64,
    generation: u64,
    observed: u64,
    latest: &Cell<u64>,
) -> Option<u64> {
    if read_only || opening_generation != generation || observed == 0 || observed != latest.get() {
        return None;
    }
    let ticket = observed.checked_add(1)?;
    latest.set(ticket);
    Some(ticket)
}

/// Build Domain 1 card `"appearance-users-bio-locale"`.
pub(in crate::domains::appearance) fn build_users_biometrics_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "多用户权限、指纹 PAM 与系统语言",
            "Accounts, Biometric PAM & System Locale",
        ),
        Some(tr(
            loc,
            "管理本机普通账户桌面用户组、fprintd 指纹认证服务以及 locale.conf 与 vconsole.conf。",
            "Manage local account desktop groups, fprintd biometric PAM services, and /etc/locale.conf & /etc/vconsole.conf.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_sensitive(!runtime.read_only_mode);
    let inspect = make_pill_button(tr(loc, "检查指纹", "Check fingerprints"), false);
    inspect.set_sensitive(false);
    actions.append(&inspect);
    actions.append(&refresh_btn);

    let users_list = build_list();
    let fp_summary = gtk4::Label::new(Some(tr(
        loc,
        "正在读取指纹服务状态…",
        "Checking fingerprint service status…",
    )));
    fp_summary.add_css_class("nd-caption");
    fp_summary.set_xalign(0.0);
    fp_summary.set_wrap(true);
    if runtime.read_only_mode {
        fp_summary.set_text(tr(
            loc,
            "只读预览，未查询指纹信息。",
            "Read-only preview. Fingerprints not checked.",
        ));
    }
    let fp_list = build_list();
    let latest = Rc::new(Cell::new(0u64));
    let last = Rc::new(RefCell::new(FprintdPosture::default()));

    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let locale_ui = build_locale_section(runtime, coord, loc, Rc::downgrade(&refresh_slot));

    body.append(&users_list);
    body.append(&fp_summary);
    body.append(&fp_list);
    body.append(&locale_ui.disclosure);

    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ul_w = users_list.downgrade();
        let fps_w = fp_summary.downgrade();
        let fpl_w = fp_list.downgrade();
        let le_w = locale_ui.lang_entry.downgrade();
        let ke_w = locale_ui.keymap_entry.downgrade();
        let fe_w = locale_ui.font_entry.downgrade();
        let rf_w = Rc::downgrade(&refresh_slot);
        let ro = runtime.read_only_mode;
        let state = last.clone();
        let version = latest.clone();
        let manual = inspect.downgrade();
        Rc::new(move || {
            if ro {
                return;
            }
            let Some(ticket) = version.get().checked_add(1) else {
                return;
            };
            version.set(ticket);
            let current = version.clone();
            let cached = state.clone();
            let manual = manual.clone();
            if let Some(button) = manual.upgrade() {
                button.set_sensitive(false);
            }
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let ul_d = ul_w.clone();
            let fps_d = fps_w.clone();
            let fpl_d = fpl_w.clone();
            let le_d = le_w.clone();
            let ke_d = ke_w.clone();
            let fe_d = fe_w.clone();
            let rf_d = rf_w.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    let (base, fp) = tokio::join!(
                        tokio::task::spawn_blocking(|| {
                            (
                                list_regular_users_and_groups(),
                                read_system_locale_vconsole(),
                            )
                        }),
                        probe_fprintd_posture(),
                    );
                    let (users, locale_console) = base.unwrap_or_default();
                    UsersBioSnapshot {
                        users,
                        fprintd: fp,
                        locale_console,
                    }
                },
                move |snap| {
                    if current.get() != ticket {
                        return;
                    }
                    *cached.borrow_mut() = snap.fprintd.clone();
                    if let Some(button) = manual.upgrade() {
                        button.set_sensitive(true);
                    }
                    let (Some(ul), Some(fps), Some(fpl), Some(le), Some(ke), Some(fe)) = (
                        ul_d.upgrade(),
                        fps_d.upgrade(),
                        fpl_d.upgrade(),
                        le_d.upgrade(),
                        ke_d.upgrade(),
                        fe_d.upgrade(),
                    ) else {
                        return;
                    };
                    populate_users_list(
                        &ul,
                        &snap.users,
                        UsersRenderCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            read_only: ro,
                            refresh: &rf_d,
                        },
                    );
                    populate_fprintd_section(
                        &fps,
                        &fpl,
                        &snap.fprintd,
                        ro,
                        PamRowCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            refresh: &rf_d,
                        },
                    );
                    le.set_text(&snap.locale_console.lang);
                    ke.set_text(&snap.locale_console.keymap);
                    fe.set_text(&snap.locale_console.console_font);
                },
            );
        })
    };

    *refresh_slot.borrow_mut() = Some(Rc::clone(&do_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rf_w = Rc::downgrade(&refresh_slot);
        refresh_btn.connect_clicked(move |_| trigger_refresh(&rf_w));
    }

    {
        let runtime = runtime.clone();
        let coord = coord.clone();
        let initial = coord.generation();
        let summary = fp_summary.downgrade();
        inspect.connect_clicked(move |button| {
            if runtime.read_only_mode || !button.is_mapped() || !button.is_sensitive() { return; }
            let observed = latest.get();
            let current = latest.clone();
            let cached = last.clone();
            let status = summary.clone();
            let rt = runtime.clone();
            let cd = coord.clone();
            let anchor = button.downgrade();
            confirm_action(
                Some(button),
                tr(loc, "检查指纹录入情况？", "Check fingerprint enrollment?"),
                tr(
                    loc,
                    "可能启动本机指纹服务。仅统计当前账户在默认设备上的录入数量，不采集指纹或更改认证设置。",
                    "This may start the local fingerprint service. It checks the enrollment count for \
                     your account on the default reader without scanning fingerprints or changing \
                     authentication settings.",
                ),
                tr(loc, "检查", "Check"),
                move || {
                    let Some(button) = anchor.upgrade().filter(|b| b.is_mapped() && b.is_sensitive()) else { return; };
                    let Some(ticket) = inspection_ticket(
                        rt.read_only_mode, initial, cd.generation(), observed, &current,
                    ) else { return; };
                    button.set_sensitive(false);
                    if let Some(label) = status.upgrade() {
                        label.set_text(tr(loc, "正在检查指纹服务…", "Checking fingerprint service…"));
                    }
                    // Only update the posture summary. Leave account rows,
                    // PAM switches and unsaved locale edits untouched.
                    cd.spawn_scoped(&rt, inspect_fingerprint_enrollment(), move |result| {
                        if current.get() != ticket { return; }
                        if let Some(button) = anchor.upgrade() { button.set_sensitive(true); }
                        cached.borrow_mut().fingerprint = result;
                        if let Some(label) = status.upgrade() {
                            label.set_text(&format_fprintd_summary(loc, &cached.borrow()));
                        }
                    });
                }
            );
        });
    }
    do_refresh();
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_inspection_rejects_preview_and_expired_or_replayed_dialogs() {
        let latest = Cell::new(7);
        assert_eq!(inspection_ticket(true, 2, 2, 7, &latest), None);
        assert_eq!(inspection_ticket(false, 1, 2, 7, &latest), None);
        assert_eq!(inspection_ticket(false, 2, 2, 6, &latest), None);
        assert_eq!(inspection_ticket(false, 2, 2, 7, &latest), Some(8));
        assert_eq!(inspection_ticket(false, 2, 2, 7, &latest), None);
        latest.set(u64::MAX);
        assert_eq!(inspection_ticket(false, 2, 2, u64::MAX, &latest), None);
    }
}
