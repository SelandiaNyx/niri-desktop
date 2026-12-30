//! Domain 7 — Modular 4-Sub-Tab Storage, SMART/fstab, ZRAM, Boot/Snapper, Systemd & Timers
//! Workspace (`StudioTab::StorageServices`):
//!
//! Organized into a 4-sub-tab segmented workspace (`build_subtab_workspace`) where every sub-tab
//! owns its own `gtk4::ScrolledWindow` (`coord.register_card_in_subtab`) so `Ctrl+K` and
//! cross-card jumps switch tabs and scroll the active viewport accurately:
//! - `"disks-zram"` (`磁盘与内存优化` / `Disks & ZRAM`, `disks_mounts/`, `zram_maint/`):
//!   - `"storage-mounts"`: Passive inventory, explicit usage checks and reviewed removable media actions.
//!   - `"storage-smart-fstab"`: Physical block device SMART / NVMe health & read-only `/etc/fstab` inspector.
//!   - `"storage-zram-maint"`: Visual ZRAM compression & `systemd-oomd`/`fstrim.timer` maintenance guards.
//!   - `"storage-system-cleaner"`: Reviewed package caches and archived journals on the system volume.
//!   - `"storage-cleaner"`: Symlink-safe `~/.cache/thumbnails` & `~/.local/share/Trash` cleaner.
//! - `"boot-snap"` (`内核引导与快照` / `Boot & Snapshots`, `boot_kernels/`):
//!   - `"boot-kernels"`: Read-only GRUB menus and verified systemd-boot defaults.
//!   - `"storage-snapper"`: on-demand timeline, confirmed snapshot creation and verification.
//!   - `"storage-snapper-coredump"`: managed-file recovery and per-user crash dump inspection.
//! - `"services"` (`系统服务与定时任务` / `Services & Timers`, `systemd_units/`, `timers_panel/`):
//!   - `"services-systemd"`: Full user + system Polkit systemd unit manager & `systemctl cat` inspector.
//!   - `"services-timers"`: User + system systemd `.timer` scheduled tasks (next/last run, enable/disable, run-now).
//!   - `"services-boot-profile"`: `systemd-analyze` boot stage breakdown & top-10 blame profiler.
//! - `"logs"` (`实时系统日志` / `System Logs`, `journal_logs.rs`):
//!   - `"services-journal"`: Live `journalctl` structured log viewer with cross-card jump support.
//!
//! - **Does NOT own**: kernel sysctl/THP tunables (`configs_audit.rs`), CPU/GPU silicon & USB/battery
//!   power (`performance_gaming.rs`), or any privileged write logic (delegated to `niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Each submodule isolates its own probes and state;
//!   missing optional tools (`smartctl`, `zram-generator`, `snapper`, `systemd-analyze`) degrade cleanly
//!   without impacting sibling cards; `build_storage_services_domain` keeps its signature 100% intact.

mod boot_kernels;
mod disks_mounts;
mod journal_logs;
mod snapper_coredump_ui;
mod systemd_units;
pub(in crate::domains) use systemd_units::build_unit_inspector_button;
pub(crate) use systemd_units::build_package_services;
mod timers_panel;
mod zram_maint;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{DomainCoordinator, SubtabSpec, build_domain_frame, create_subtab_scroller};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) type RefreshWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type LogJumpFn = Rc<dyn Fn(&str, bool)>;

/// Show a calm `Suggested`-appearance confirmation dialog for reversible privileged actions.
pub(super) fn confirm_suggested<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

/// Show a `Destructive`-appearance confirmation dialog with a cancel callback for `Switch` revert.
pub(super) fn confirm_destructive_with_cancel<F, C>(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    locale: UiLocale,
    on_confirm: F,
    on_cancel: C,
) where
    F: FnOnce() + 'static,
    C: FnOnce() + 'static,
{
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", tr(locale, "取消", "Cancel"));
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_slot = Rc::new(RefCell::new(Some(on_confirm)));
    let cancel_slot = Rc::new(RefCell::new(Some(on_cancel)));
    let confirm_cb = Rc::clone(&confirm_slot);
    let cancel_cb = Rc::clone(&cancel_slot);
    dialog.connect_response(None, move |_dlg, response| {
        if response == "confirm" {
            if let Some(f) = confirm_cb.borrow_mut().take() {
                f();
            }
        } else if let Some(c) = cancel_cb.borrow_mut().take() {
            c();
        }
    });
    dialog.present(parent);
}

pub fn build_storage_services_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (disks_scroller, disks_page) = create_subtab_scroller();
    let (boot_scroller, boot_page) = create_subtab_scroller();
    let (services_scroller, services_page) = create_subtab_scroller();
    let (logs_scroller, logs_page) = create_subtab_scroller();
    logs_page.set_vexpand(true);

    let loc = runtime.theme_state.borrow().locale;

    let hero_badge_txt = disks_mounts::mount_summary("", &initial.storage_overview, loc);

    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            "disks-zram",
            tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
            "drive-harddisk-symbolic",
            disks_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "boot-snap",
            tr(loc, "内核引导与快照", "Boot & Snaps"),
            "system-reboot-symbolic",
            boot_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "services",
            tr(loc, "系统服务与定时任务", "Services & Timers"),
            "system-run-symbolic",
            services_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "logs",
            tr(loc, "实时系统日志", "Logs"),
            "text-x-generic-symbolic",
            logs_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let frame = build_domain_frame(&hero_badge_txt, &subtabs, coord);
    let outer_scroller = frame.outer_scroller;
    let pane = frame.pane;
    let hero_badge = frame.status_badge;

    // Sub-tab 1 ("disks-zram")
    let disk_card = disks_mounts::build_mounts_card(runtime, initial, coord, &hero_badge, loc);
    let smart_fstab_card = disks_mounts::build_smart_fstab_card(runtime, coord, loc);
    let zram_card = zram_maint::build_zram_maint_card(runtime, coord, loc);
    let system_clean_card = disks_mounts::build_system_cleaner_card(runtime, coord, loc);
    let clean_card = disks_mounts::build_cleaner_card(runtime, coord, loc);
    disks_page.append(&disk_card);
    disks_page.append(&system_clean_card);
    disks_page.append(&smart_fstab_card);
    disks_page.append(&zram_card);
    disks_page.append(&clean_card);

    // Sub-tab 2 ("boot-snap") — build Snapper first so `boot-kernels` shares its probe result
    let (snap_card, on_boot_status_for_snapper) =
        boot_kernels::build_snapper_card(runtime, coord, loc);
    let (boot_kernels_card, _) =
        boot_kernels::build_boot_kernels_card(runtime, coord, loc, on_boot_status_for_snapper);
    boot_page.append(&boot_kernels_card);
    boot_page.append(&snap_card);
    let snap_core_card = snapper_coredump_ui::build_snapper_coredump_card(runtime, coord, loc);
    boot_page.append(&snap_core_card);

    // Sub-tab 4 ("logs") — built before Sub-tab 3 so units/timers/boot-blame share `jump_to_logs`
    let (log_card, jump_to_unit_logs) = journal_logs::build_journal_logs_card(runtime, coord, loc);
    logs_page.append(&log_card);

    // Sub-tab 3 ("services")
    let svc_card = systemd_units::build_systemd_units_card(runtime, coord, &jump_to_unit_logs, loc);
    let timers_card =
        timers_panel::build_timers_panel_card(runtime, coord, &jump_to_unit_logs, loc);
    let boot_card = systemd_units::build_boot_profile_card(runtime, coord, &jump_to_unit_logs, loc);
    services_page.append(&svc_card);
    services_page.append(&timers_card);
    services_page.append(&boot_card);

    coord.register_card_in_subtab(
        "storage-mounts",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &disk_card,
    );
    coord.register_card_in_subtab(
        "storage-smart-fstab",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &smart_fstab_card,
    );
    coord.register_card_in_subtab(
        "storage-zram-maint",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &zram_card,
    );
    coord.register_card_in_subtab(
        "storage-system-cleaner",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &system_clean_card,
    );
    coord.register_card_in_subtab(
        "storage-cleaner",
        &pane.switch_to,
        "disks-zram",
        &disks_scroller,
        &clean_card,
    );
    coord.register_card_in_subtab(
        "boot-kernels",
        &pane.switch_to,
        "boot-snap",
        &boot_scroller,
        &boot_kernels_card,
    );
    coord.register_card_in_subtab(
        "storage-snapper",
        &pane.switch_to,
        "boot-snap",
        &boot_scroller,
        &snap_card,
    );
    coord.register_card_in_subtab(
        "storage-snapper-coredump",
        &pane.switch_to,
        "boot-snap",
        &boot_scroller,
        &snap_core_card,
    );
    coord.register_card_in_subtab(
        "services-systemd",
        &pane.switch_to,
        "services",
        &services_scroller,
        &svc_card,
    );
    coord.register_card_in_subtab(
        "services-timers",
        &pane.switch_to,
        "services",
        &services_scroller,
        &timers_card,
    );
    coord.register_card_in_subtab(
        "services-boot-profile",
        &pane.switch_to,
        "services",
        &services_scroller,
        &boot_card,
    );
    coord.register_card_in_subtab(
        "services-journal",
        &pane.switch_to,
        "logs",
        &logs_scroller,
        &log_card,
    );

    outer_scroller
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn domain7_shell_hero_and_subtab_labels_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            for s in [
                tr(
                    loc,
                    "存储、引导、服务与日志",
                    "STORAGE, BOOT, SERVICES & LOGS",
                ),
                tr(loc, "存储与服务", "Storage & Services"),
                tr(
                    loc,
                    "按需检查磁盘空间和健康状态，核对挂载表，查看内存压缩、系统快照和实时日志。",
                    "Check drive usage and health on demand, review mounts, memory compression, snapshots and live logs.",
                ),
                tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
                tr(loc, "内核引导与快照", "Boot & Snaps"),
                tr(loc, "系统服务与定时任务", "Services & Timers"),
                tr(loc, "实时系统日志", "Logs"),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
        }
    }
}
