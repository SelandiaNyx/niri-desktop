//! Domain 7 — Modular 4-Sub-Tab Storage, SMART/fstab, ZRAM, Boot/Snapper, Systemd & Timers
//! Workspace (`StudioTab::StorageServices`):
//!
//! Organized into a 4-sub-tab segmented workspace (`build_subtab_workspace`) where every sub-tab
//! owns its own `gtk4::ScrolledWindow` (`coord.register_card_in_subtab`) so `Ctrl+K` and
//! cross-card jumps switch tabs and scroll the active viewport accurately:
//! - `"disks-zram"` (`磁盘与内存优化` / `Disks & ZRAM`, `disks_mounts.rs`, `zram_maint.rs`):
//!   - `"storage-mounts"`: Partition mounts, NVMe hwmon thermals & `UDisks2` removable drive control.
//!   - `"storage-smart-fstab"`: Physical block device SMART / NVMe health & read-only `/etc/fstab` inspector.
//!   - `"storage-zram-maint"`: Visual ZRAM compression & `systemd-oomd`/`fstrim.timer` maintenance guards.
//!   - `"storage-cleaner"`: Symlink-safe `~/.cache/thumbnails` & `~/.local/share/Trash` cleaner.
//! - `"boot-snap"` (`内核引导与快照` / `Boot & Snapshots`, `boot_kernels.rs`):
//!   - `"boot-kernels"`: Bootloader (`GRUB`/`systemd-boot`), installed Arch kernels & default switcher.
//!   - `"storage-snapper"`: Btrfs Snapper snapshot timeline + 1-click Polkit snapshot creation.
//! - `"services"` (`系统服务与定时任务` / `Services & Timers`, `systemd_units.rs`, `timers_panel.rs`):
//!   - `"services-systemd"`: Full user + system Polkit systemd unit manager & `systemctl cat` inspector.
//!   - `"services-timers"`: User + system systemd `.timer` scheduled tasks (next/last run, enable/disable, run-now).
//!   - `"services-boot-profile"`: `systemd-analyze` boot stage breakdown & top-10 blame profiler.
//! - `"logs"` (`实时系统日志` / `System Logs`, `journal_logs.rs`):
//!   - `"services-journal"`: Live `journalctl` structured log viewer with cross-card jump support.
//!
//! - **Does NOT own**: kernel sysctl/THP tunables (`configs_audit.rs`), CPU/GPU silicon & USB/battery
//!   power (`performance_gaming.rs`), or any privileged write logic (delegated to `selandia-sys`).
//! - **Fault-isolation & safety boundaries**: Each submodule isolates its own probes and state;
//!   missing optional tools (`smartctl`, `zram-generator`, `snapper`, `systemd-analyze`) degrade cleanly
//!   without impacting sibling cards; `build_storage_services_domain` keeps its signature 100% intact.

mod boot_kernels;
mod disks_mounts;
mod journal_logs;
mod systemd_units;
mod timers_panel;
mod zram_maint;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;

use crate::domains::{
    DomainCoordinator, SubtabSpec, build_domain_hero, build_subtab_workspace,
    create_subtab_scroller,
};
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
    // Outer non-scrolling shell keeps `hero` + segmented sub-tab bar fixed above the active
    // sub-tab `ScrolledWindow` viewport while preserving the `-> gtk4::ScrolledWindow` signature.
    let outer_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Never)
        .hexpand(true)
        .vexpand(true)
        .build();
    outer_scroller.add_css_class("nyx-studio-viewport");

    let outer_page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    outer_page.set_hexpand(true);
    outer_page.set_vexpand(true);
    outer_page.set_margin_top(16);
    outer_page.set_margin_start(20);
    outer_page.set_margin_end(20);

    let outer_clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .vexpand(true)
        .child(&outer_page)
        .build();
    outer_scroller.set_child(Some(&outer_clamp));

    let (disks_scroller, disks_page) = create_subtab_scroller();
    let (boot_scroller, boot_page) = create_subtab_scroller();
    let (services_scroller, services_page) = create_subtab_scroller();
    let (logs_scroller, logs_page) = create_subtab_scroller();

    let loc = runtime.theme_state.borrow().locale;

    let mount_cnt = initial.storage_overview.mounts.len();
    let svc_cnt = initial.systemd_services.len();
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("{mount_cnt} 个分区 · {svc_cnt} 项服务"),
        UiLocale::EnUs => format!("{mount_cnt} Mounts · {svc_cnt} Units"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "存储、引导、服务与日志", "STORAGE, BOOT, SERVICES & LOGS"),
        tr(loc, "存储与服务", "Storage & Services"),
        tr(
            loc,
            "监控磁盘空间、SMART 健康与 fstab 挂载、ZRAM 压缩、内核引导与系统快照，统一控制 systemd 服务、定时任务与实时日志。",
            "Monitor disk usage, SMART health, fstab mounts, ZRAM compression, boot kernels, and snapshots; control systemd units, timers, boot profile, and live logs.",
        ),
        &hero_badge_txt,
    );
    outer_page.append(&hero);

    // Sub-tab 1 ("disks-zram")
    let disk_card = disks_mounts::build_mounts_card(runtime, initial, coord, &hero_badge, loc);
    let smart_fstab_card = disks_mounts::build_smart_fstab_card(runtime, coord, loc);
    let zram_card = zram_maint::build_zram_maint_card(runtime, coord, loc);
    let clean_card = disks_mounts::build_cleaner_card(runtime, initial, coord, loc);
    disks_page.append(&disk_card);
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

    // Sub-tab 4 ("logs") — built before Sub-tab 3 so units/timers/boot-blame share `jump_to_logs`
    let (log_card, jump_to_unit_logs) =
        journal_logs::build_journal_logs_card(runtime, initial, coord, loc);
    logs_page.append(&log_card);

    // Sub-tab 3 ("services")
    let svc_card =
        systemd_units::build_systemd_units_card(runtime, initial, coord, &jump_to_unit_logs, loc);
    let timers_card =
        timers_panel::build_timers_panel_card(runtime, coord, &jump_to_unit_logs, loc);
    let boot_card =
        systemd_units::build_boot_profile_card(runtime, coord, &jump_to_unit_logs, loc);
    services_page.append(&svc_card);
    services_page.append(&timers_card);
    services_page.append(&boot_card);

    // Build 4-Sub-Tab Workspace and register every card anchor
    let subtabs: [SubtabSpec<'_>; 4] = [
        (
            "disks-zram",
            tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
            "drive-harddisk-symbolic",
            disks_scroller.clone().upcast::<gtk4::Widget>(),
        ),
        (
            "boot-snap",
            tr(loc, "内核引导与快照", "Boot & Snapshots"),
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
            tr(loc, "实时系统日志", "System Logs"),
            "text-x-generic-symbolic",
            logs_scroller.clone().upcast::<gtk4::Widget>(),
        ),
    ];
    let pane = build_subtab_workspace(&subtabs);
    coord.bind_stack_motion(&pane.stack);
    outer_page.append(&pane.container);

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
    use selandia_design::validate_single_language_copy;

    #[test]
    fn domain7_shell_hero_and_subtab_labels_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "存储、引导、服务与日志", "STORAGE, BOOT, SERVICES & LOGS"),
                tr(loc, "存储与服务", "Storage & Services"),
                tr(
                    loc,
                    "监控磁盘空间、SMART 健康与 fstab 挂载、ZRAM 压缩、内核引导与系统快照，统一控制 systemd 服务、定时任务与实时日志。",
                    "Monitor disk usage, SMART health, fstab mounts, ZRAM compression, boot kernels, and snapshots; control systemd units, timers, boot profile, and live logs.",
                ),
                tr(loc, "磁盘与内存优化", "Disks & ZRAM"),
                tr(loc, "内核引导与快照", "Boot & Snapshots"),
                tr(loc, "系统服务与定时任务", "Services & Timers"),
                tr(loc, "实时系统日志", "System Logs"),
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
