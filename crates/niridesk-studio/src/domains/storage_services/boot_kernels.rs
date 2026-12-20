//! Domain 7 Submodule — Bootloader Detection, Installed Kernel Inventory, Default Kernel
//! Switcher & Btrfs Snapper Snapshots (`"boot-snap"` sub-tab):
//!
//! - **Owns**:
//!   1. `"boot-kernels"`: Rendering detected bootloader (`GRUB` / `systemd-boot` / unsupported),
//!      currently running kernel release, current default boot kernel, and Polkit-authenticated
//!      default kernel switching (`niridesk_sys::{probe_boot_and_kernels, set_default_kernel_via_polkit}`).
//!   2. `"storage-snapper"`: Btrfs Snapper snapshot timeline (`probe_snapper_snapshots`) and
//!      1-click Polkit snapshot creation (`create_snapper_snapshot_via_polkit`), enabled via
//!      the shared `on_boot_status` callback from `"boot-kernels"` so `"boot-snap"` avoids duplicate probing.
//! - **Does NOT own**: disk mounts/SMART/fstab (`disks_mounts.rs`), ZRAM (`zram_maint.rs`), boot speed
//!   profiler (`systemd_units.rs`), or bootloader/Snapper Polkit write logic (`niridesk-sys`).
//! - **Fault-isolation & safety boundaries**: Unsupported bootloaders (`BootloaderKind::Unknown`)
//!   and missing Snapper configs degrade cleanly without erroring; kernel switching and snapshot
//!   creation enforce `confirm_destructive`/Polkit and respect `runtime.read_only_mode`; all raw
//!   kernel/bootloader/snapshot labels carry `"nd-user-content"`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    BootKernelStatus, BootloaderKind, SnapperSnapshotEntry, SystemOpsError,
    create_snapper_snapshot_via_polkit, probe_boot_and_kernels, probe_snapper_snapshots,
    set_default_kernel_via_polkit,
};

use super::{RefreshSlot, RefreshWeakSlot, confirm_suggested};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

type BootRefreshSlot = RefreshSlot;
type BootRefreshWeakSlot = RefreshWeakSlot;
pub(super) type BootStatusCallback = Rc<dyn Fn(&BootKernelStatus)>;

fn default_snapshot_description(locale: UiLocale) -> &'static str {
    tr(locale, "工作室系统快照", "NiriDesk Studio Snapshot")
}

fn bootloader_label(kind: BootloaderKind, locale: UiLocale) -> &'static str {
    match kind {
        BootloaderKind::Grub => "GRUB",
        BootloaderKind::SystemdBoot => "systemd-boot",
        BootloaderKind::Unknown => tr(locale, "未检测到或暂不支持", "Unsupported / Not Detected"),
    }
}

fn resolve_default_kernel_display(status: &BootKernelStatus, locale: UiLocale) -> &str {
    if let Some(def_entry) = status.installed_kernels.iter().find(|k| k.is_default) {
        return def_entry.display_name.as_str();
    }
    if let Some(ref raw) = status.grub_default_entry
        && !raw.trim().is_empty()
    {
        return raw.trim();
    }
    tr(locale, "未指定", "Unspecified")
}

/// Build the `"boot-kernels"` section card and return `(card, refresh_boot_fn)`.
///
/// `on_boot_status` is invoked whenever a fresh `BootKernelStatus` probe completes so sibling
/// `"storage-snapper"` controls can enable/disable 1-click snapshot creation without re-probing.
pub(super) fn build_boot_kernels_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
    on_boot_status: BootStatusCallback,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let (card, actions, body) = build_section_card(
        tr(loc, "内核与开机引导项", "Bootloader & Installed Kernels"),
        Some(tr(
            loc,
            "自动探测系统引导器（GRUB 或 systemd-boot）与全部已安装内核，支持安全切换默认开机启动内核。",
            "Detect active bootloader (GRUB or systemd-boot) and installed Arch kernels, and safely set the default boot kernel.",
        )),
    );

    let loader_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    loader_badge.add_css_class("nd-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新内核", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&loader_badge);
    actions.append(&refresh_btn);

    // Summary readout strip: Bootloader / Running Kernel / Default Boot Kernel
    let summary_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_info_cell = |cap_txt: &str| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        cell.add_css_class("nd-tile");
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some("…"));
        val.add_css_class("nd-metric-sm");
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 30);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (bl_cell, bl_val_lbl) = make_info_cell(tr(loc, "引导加载器", "Bootloader"));
    let (run_cell, run_val_lbl) = make_info_cell(tr(loc, "当前运行内核", "Running Kernel"));
    let (def_cell, def_val_lbl) = make_info_cell(tr(loc, "默认启动内核", "Default Boot Kernel"));
    summary_grid.attach(&bl_cell, 0, 0, 1, 1);
    summary_grid.attach(&run_cell, 1, 0, 1, 1);
    summary_grid.attach(&def_cell, 2, 0, 1, 1);
    body.append(&summary_grid);

    let kernels_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取系统引导器与已安装内核列表…",
        "Probing bootloader and installed kernel entries in the background...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    kernels_list_box.append(&init_lbl);
    body.append(&kernels_list_box);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "切换默认启动内核将更新引导器配置并请求 Polkit 管理员鉴权，下次重启生效。",
        "Changing the default boot kernel updates bootloader config via Polkit and takes effect on next reboot.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let refresh_slot: BootRefreshSlot = Rc::new(std::cell::RefCell::new(None));
    let refresh_slot_weak: BootRefreshWeakSlot = Rc::downgrade(&refresh_slot);

    let populate_fn: Rc<dyn Fn(&BootKernelStatus)> = {
        let l_badge = loader_badge.clone();
        let bl_lbl = bl_val_lbl;
        let run_lbl = run_val_lbl;
        let def_lbl = def_val_lbl;
        let list_box = kernels_list_box;
        let st_lbl = status_lbl.clone();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let slot_w = refresh_slot_weak;
        let notify_boot = Rc::clone(&on_boot_status);

        Rc::new(move |status: &BootKernelStatus| {
            notify_boot(status);

            let bl_kind = match status.bootloader {
                BootloaderKind::Grub | BootloaderKind::SystemdBoot => BadgeKind::Ok,
                BootloaderKind::Unknown => BadgeKind::Warn,
            };
            let bl_txt = bootloader_label(status.bootloader, loc);
            set_badge_state(&l_badge, bl_kind, bl_txt);
            bl_lbl.set_text(bl_txt);

            run_lbl.set_text(if status.running_kernel.trim().is_empty() {
                tr(loc, "未知", "Unknown")
            } else {
                status.running_kernel.trim()
            });
            let def_txt = resolve_default_kernel_display(status, loc);
            def_lbl.set_text(def_txt);
            def_lbl.set_tooltip_text(Some(def_txt));

            clear_box_children(&list_box);
            if status.installed_kernels.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未扫描到已安装内核条目（若 /boot 权限受限，请检查内核包状态后刷新）。",
                    "No installed kernel entries detected (click Refresh to retry).",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                list_box.append(&empty);
                return;
            }

            let unsupported_bl = status.bootloader == BootloaderKind::Unknown;
            let kernels_list = build_list();

            for entry in &status.installed_kernels {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.add_css_class("compact");

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                info_col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&entry.display_name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_tooltip_text(Some(&entry.display_name));
                configure_ellipsize(&name_lbl, 34);
                top_line.append(&name_lbl);

                if entry.is_running {
                    let run_b = gtk4::Label::new(None);
                    set_badge_state(&run_b, BadgeKind::Ok, tr(loc, "当前运行", "Running"));
                    top_line.append(&run_b);
                }
                if entry.is_default {
                    let def_b = gtk4::Label::new(None);
                    set_badge_state(&def_b, BadgeKind::Accent, tr(loc, "默认引导", "Default"));
                    top_line.append(&def_b);
                }

                let path_str = format!("{} · {}", entry.id, entry.vmlinuz_path.display());
                let sub_lbl = gtk4::Label::new(Some(&path_str));
                sub_lbl.add_css_class("nd-caption");
                sub_lbl.add_css_class("nd-user-content");
                sub_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sub_lbl, 48);

                info_col.append(&top_line);
                info_col.append(&sub_lbl);
                row.append(&info_col);

                let set_btn =
                    gtk4::Button::with_label(tr(loc, "设为默认启动内核", "Set as Default"));
                set_btn.add_css_class("nd-pill-btn");
                set_btn.set_valign(gtk4::Align::Center);
                set_pointer(&set_btn);

                if rt_c.read_only_mode {
                    set_btn.set_sensitive(false);
                    set_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else if unsupported_bl {
                    set_btn.set_sensitive(false);
                    set_btn.set_tooltip_text(Some(tr(
                        loc,
                        "未检测到受支持的 GRUB 或 systemd-boot 引导器，已禁用自动修改。",
                        "Unsupported or undetected bootloader; default kernel switching is disabled.",
                    )));
                } else if entry.is_default {
                    set_btn.set_sensitive(false);
                    set_btn.set_tooltip_text(Some(tr(
                        loc,
                        "该内核已是当前默认开机引导项。",
                        "This kernel is already the active default boot entry.",
                    )));
                } else {
                    set_btn.set_tooltip_text(Some(tr(
                        loc,
                        "将该内核设为下次开机默认启动内核（需 Polkit 管理员鉴权）",
                        "Set this kernel as the default boot entry via Polkit authentication",
                    )));
                    let kernel_id = entry.id.clone();
                    let kernel_disp = entry.display_name.clone();
                    let rt_btn = rt_c.clone();
                    let coord_btn = coord_c.clone();
                    let st_btn = st_lbl.clone();
                    let slot_btn = slot_w.clone();

                    set_btn.connect_clicked(move |btn| {
                        let body_txt = match loc {
                            UiLocale::ZhCn => format!(
                                "即将通过 Polkit 管理员鉴权把默认启动内核切换为 “{kernel_disp}”。是否继续？"
                            ),
                            UiLocale::EnUs => format!(
                                "Switch the default boot kernel to \"{kernel_disp}\" via Polkit administrator authentication?"
                            ),
                        };
                        let btn_c = btn.clone();
                        let rt_w = rt_btn.clone();
                        let coord_w = coord_btn.clone();
                        let st_w = st_btn.clone();
                        let slot_inner = slot_btn.clone();
                        let kid = kernel_id.clone();
                        let kdisp = kernel_disp.clone();

                        confirm_suggested(
                            Some(btn),
                            tr(loc, "更改默认启动内核？", "Change Default Boot Kernel?"),
                            &body_txt,
                            tr(loc, "鉴权并应用", "Authorize & Apply"),
                            loc,
                            move || {
                                btn_c.set_sensitive(false);
                                st_w.remove_css_class("error");
                                st_w.set_text(tr(
                                    loc,
                                    "正在请求 Polkit 鉴权并更新默认引导配置…",
                                    "Requesting Polkit authentication to update default boot entry...",
                                ));

                                let btn_done = btn_c.clone();
                                let coord_done = coord_w.clone();
                                let st_done = st_w.clone();
                                let slot_done = slot_inner.clone();
                                let kdisp_done = kdisp.clone();

                                coord_w.spawn_scoped(
                                    &rt_w,
                                    async move {
                                        tokio::task::spawn_blocking(move || {
                                            set_default_kernel_via_polkit(&kid).map_err(|e| {
                                                (
                                                    matches!(
                                                        e,
                                                        SystemOpsError::PermissionDenied(_)
                                                    ),
                                                    e.to_string(),
                                                )
                                            })
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err((false, e.to_string())))
                                    },
                                    move |res| {
                                        btn_done.set_sensitive(true);
                                        match res {
                                            Ok(()) => {
                                                st_done.remove_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => format!(
                                                        "已将默认启动内核切换为 {kdisp_done}，下次重启生效。"
                                                    ),
                                                    UiLocale::EnUs => format!(
                                                        "Default boot kernel set to {kdisp_done}; takes effect on reboot."
                                                    ),
                                                };
                                                st_done.set_text(&msg);
                                                coord_done.toast(&msg);
                                                if let Some(slot) = slot_done.upgrade()
                                                    && let Some(ref f) = *slot.borrow()
                                                {
                                                    f();
                                                }
                                            }
                                            Err((true, _)) => {
                                                st_done.remove_css_class("error");
                                                let msg = tr(
                                                    loc,
                                                    "已取消管理员鉴权，默认启动内核保持不变。",
                                                    "Polkit authorization cancelled; default kernel unchanged.",
                                                );
                                                st_done.set_text(msg);
                                                coord_done.toast(msg);
                                            }
                                            Err((false, err)) => {
                                                st_done.add_css_class("error");
                                                let msg = match loc {
                                                    UiLocale::ZhCn => {
                                                        format!("切换默认启动内核失败：{err}")
                                                    }
                                                    UiLocale::EnUs => format!(
                                                        "Failed setting default boot kernel: {err}"
                                                    ),
                                                };
                                                st_done.set_text(&msg);
                                                coord_done.toast(&msg);
                                            }
                                        }
                                    },
                                );
                            },
                            || {},
                        );
                    });
                }

                row.append(&set_btn);
                kernels_list.append(&row);
            }
            list_box.append(&kernels_list);
        })
    };

    let refresh_boot: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let pop = Rc::clone(&populate_fn);
        let btn_rf = refresh_btn.clone();
        let badge_rf = loader_badge;
        let st_rf = status_lbl;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let st_done = st_rf.clone();
            let pop_done = Rc::clone(&pop);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_boot_and_kernels)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(status) => pop_done(&status),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取引导器与内核信息失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing bootloader & kernels: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_boot));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    refresh_boot();

    {
        let ref_fn = Rc::clone(&refresh_boot);
        refresh_btn.connect_clicked(move |_| ref_fn());
    }

    (card, refresh_boot)
}

/// Build `"storage-snapper"` (Btrfs Snapper Snapshot Overview + 1-Click Polkit Create) and return
/// `(card, on_boot_status_hook)` so `"boot-kernels"` enables/disables creation without re-probing.
pub(super) fn build_snapper_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, BootStatusCallback) {
    let (snap_card, snap_actions, snap_body) = build_section_card(
        tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
        Some(tr(
            loc,
            "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
            "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
        )),
    );

    let snap_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    snap_badge.add_css_class("nd-badge");
    snap_badge.add_css_class("nd-tabular");
    let btn_snap_refresh = gtk4::Button::with_label(tr(loc, "刷新快照", "Refresh"));
    btn_snap_refresh.add_css_class("nd-pill-btn");
    set_pointer(&btn_snap_refresh);
    snap_actions.append(&snap_badge);
    snap_actions.append(&btn_snap_refresh);

    let snap_create_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snap_create_pane.add_css_class("nd-inset");
    let snap_create_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    snap_create_row.set_hexpand(true);

    let snap_cfg_dd = gtk4::DropDown::from_strings(&["root"]);
    snap_cfg_dd.add_css_class("nd-user-content");
    snap_cfg_dd.set_visible(false);
    set_pointer(&snap_cfg_dd);
    snap_cfg_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Snapper 子卷配置",
        "Snapper configuration",
    ))]);
    snap_cfg_dd.set_tooltip_text(Some(tr(
        loc,
        "选择要创建快照的 Snapper 子卷配置",
        "Select the Snapper subvolume configuration",
    )));

    let snap_desc_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入本次快照说明（留空则使用默认说明）",
            "Snapshot description (optional)",
        ))
        .hexpand(true)
        .sensitive(false)
        .build();
    snap_desc_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "快照描述信息",
        "Snapshot description",
    ))]);

    let btn_snap_create =
        gtk4::Button::with_label(tr(loc, "立即创建系统快照", "Create Snapshot Now"));
    btn_snap_create.add_css_class("nd-action-primary");
    btn_snap_create.set_sensitive(false);
    set_pointer(&btn_snap_create);

    let snap_create_status = gtk4::Label::new(Some(tr(
        loc,
        "正在检测 Snapper 配置可用性…",
        "Checking Snapper configuration availability...",
    )));
    snap_create_status.add_css_class("nd-caption");
    snap_create_status.set_halign(gtk4::Align::Start);
    snap_create_status.set_xalign(0.0);
    snap_create_status.set_wrap(true);

    snap_create_row.append(&snap_cfg_dd);
    snap_create_row.append(&snap_desc_entry);
    snap_create_row.append(&btn_snap_create);
    snap_create_pane.append(&snap_create_row);
    snap_create_pane.append(&snap_create_status);
    snap_body.append(&snap_create_pane);

    let snap_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let snap_init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 Btrfs 快照时间线…",
        "Probing Btrfs snapshot timeline in the background...",
    )));
    snap_init_lbl.add_css_class("nd-caption");
    snap_init_lbl.set_halign(gtk4::Align::Start);
    snap_list_box.append(&snap_init_lbl);
    snap_body.append(&snap_list_box);

    let snapper_configs_state: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let on_boot_status_for_snapper: Rc<dyn Fn(&BootKernelStatus)> = {
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd.clone();
        let entry_w = snap_desc_entry.clone();
        let btn_w = btn_snap_create.clone();
        let st_w = snap_create_status.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |boot: &BootKernelStatus| {
            *cfgs_ref.borrow_mut() = boot.snapper_configs.clone();
            if boot.snapper_configs.is_empty() {
                dd_w.set_visible(false);
                entry_w.set_sensitive(false);
                btn_w.set_sensitive(false);
                let tip = tr(
                    loc,
                    "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                    "Snapper is not configured on this system; snapshot creation is disabled.",
                );
                btn_w.set_tooltip_text(Some(tip));
                st_w.set_text(tip);
            } else {
                let items: Vec<&str> = boot.snapper_configs.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&items);
                dd_w.set_model(Some(&model));
                dd_w.set_selected(0);
                dd_w.set_visible(boot.snapper_configs.len() > 1);
                if ro {
                    entry_w.set_sensitive(false);
                    btn_w.set_sensitive(false);
                    btn_w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    st_w.set_text(tr(loc, "只读预览模式", "Read-only preview"));
                } else {
                    entry_w.set_sensitive(true);
                    btn_w.set_sensitive(true);
                    btn_w.set_tooltip_text(Some(tr(
                        loc,
                        "通过 Polkit 鉴权立即创建一份新的 Snapper 系统快照",
                        "Create a new Snapper snapshot via Polkit authentication",
                    )));
                    st_w.set_text(tr(
                        loc,
                        "创建快照将弹出 Polkit 管理员鉴权窗口，完成后自动刷新下方快照列表。",
                        "Creating a snapshot requests Polkit authentication and refreshes the timeline below.",
                    ));
                }
            }
        })
    };

    let refresh_snapper: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let list_w = snap_list_box;
        let badge_w = snap_badge;
        let btn_rf = btn_snap_refresh.clone();
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let list_done = list_w.clone();
            let badge_done = badge_w.clone();
            coord_c.spawn_scoped(&rt, probe_snapper_snapshots(12), move |snaps| {
                btn_done.set_sensitive(true);
                populate_snapper_ui(&list_done, &badge_done, &snaps, loc);
            });
        })
    };
    refresh_snapper();
    {
        let ref_snap = Rc::clone(&refresh_snapper);
        btn_snap_refresh.connect_clicked(move |_| ref_snap());
    }
    {
        let btn_act = btn_snap_create.clone();
        snap_desc_entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let cfgs_ref = Rc::clone(&snapper_configs_state);
        let dd_w = snap_cfg_dd;
        let entry_w = snap_desc_entry;
        let st_w = snap_create_status;
        let ref_snap = Rc::clone(&refresh_snapper);

        btn_snap_create.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let cfg_name = {
                let cfgs = cfgs_ref.borrow();
                if cfgs.is_empty() {
                    return;
                }
                let sel_idx = dd_w.selected() as usize;
                cfgs.get(sel_idx)
                    .or_else(|| cfgs.first())
                    .cloned()
                    .unwrap_or_else(|| "root".to_string())
            };
            let raw_desc = entry_w.text().trim().to_string();
            let desc = if raw_desc.is_empty() {
                default_snapshot_description(loc).to_string()
            } else {
                raw_desc
            };

            btn.set_sensitive(false);
            entry_w.set_sensitive(false);
            st_w.remove_css_class("error");
            st_w.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并创建系统快照…",
                "Requesting Polkit authentication to create snapshot...",
            ));

            let btn_done = btn.clone();
            let entry_done = entry_w.clone();
            let st_done = st_w.clone();
            let rt_done = rt.clone();
            let cfgs_done = Rc::clone(&cfgs_ref);
            let coord_done = coord_c.clone();
            let ref_done = Rc::clone(&ref_snap);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        create_snapper_snapshot_via_polkit(&cfg_name, &desc).map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        })
                    })
                    .await
                    .unwrap_or_else(|e| Err((false, e.to_string())))
                },
                move |res| {
                    let can_create = !rt_done.read_only_mode && !cfgs_done.borrow().is_empty();
                    btn_done.set_sensitive(can_create);
                    entry_done.set_sensitive(can_create);
                    match res {
                        Ok(num) => {
                            st_done.remove_css_class("error");
                            entry_done.set_text("");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("已成功创建 Snapper 快照 #{num}"),
                                UiLocale::EnUs => format!("Created Snapper snapshot #{num}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                            ref_done();
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，未创建系统快照。",
                                "Polkit authorization cancelled; no snapshot created.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("创建系统快照失败：{err}"),
                                UiLocale::EnUs => format!("Failed creating snapshot: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    (snap_card, on_boot_status_for_snapper)
}

fn localize_snapper_type(snap_type: &str, locale: UiLocale) -> &'static str {
    match snap_type.trim() {
        "pre" => tr(locale, "变更前", "Pre"),
        "post" => tr(locale, "变更后", "Post"),
        "single" => tr(locale, "独立快照", "Single"),
        _ => tr(locale, "快照", "Snapshot"),
    }
}

fn populate_snapper_ui(
    container: &gtk4::Box,
    badge: &gtk4::Label,
    snapshots: &[SnapperSnapshotEntry],
    locale: UiLocale,
) {
    clear_box_children(container);

    if snapshots.is_empty() {
        set_badge_state(badge, BadgeKind::Neutral, tr(locale, "未启用", "None"));
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
            "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        empty.set_xalign(0.0);
        empty.set_wrap(true);
        container.append(&empty);
        return;
    }

    let badge_txt = match locale {
        UiLocale::ZhCn => format!("{} 条快照", snapshots.len()),
        UiLocale::EnUs => format!("{} Snapshots", snapshots.len()),
    };
    set_badge_state(badge, BadgeKind::Ok, &badge_txt);

    let snaps_list = build_list();
    for snap in snapshots {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let id_lbl = gtk4::Label::new(Some(&format!("#{}", snap.id)));
        id_lbl.add_css_class("nd-badge");
        id_lbl.add_css_class("nd-badge-accent");
        id_lbl.add_css_class("nd-tabular");
        id_lbl.add_css_class("nd-user-content");

        let cfg_lbl = gtk4::Label::new(Some(&snap.config));
        cfg_lbl.add_css_class("nd-badge");
        cfg_lbl.add_css_class("nd-user-content");

        let type_lbl = gtk4::Label::new(Some(localize_snapper_type(&snap.snap_type, locale)));
        type_lbl.add_css_class("nd-badge");

        let desc_txt = if snap.description.is_empty() {
            "-".to_string()
        } else {
            snap.description.clone()
        };
        let desc_lbl = gtk4::Label::new(Some(&desc_txt));
        desc_lbl.add_css_class("nd-row-title");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        desc_lbl.set_hexpand(true);
        desc_lbl.set_tooltip_text(Some(&desc_txt));
        configure_ellipsize(&desc_lbl, 44);

        let date_lbl = gtk4::Label::new(Some(&snap.date));
        date_lbl.add_css_class("nd-metric-sm");
        date_lbl.add_css_class("nd-user-content");

        row.append(&id_lbl);
        row.append(&cfg_lbl);
        row.append(&type_lbl);
        row.append(&desc_lbl);
        row.append(&date_lbl);
        snaps_list.append(&row);
    }
    container.append(&snaps_list);
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn boot_kernels_copy_and_helpers_pass_single_language_audit() {
        for loc in UiLocale::ALL {
            for kind in [
                BootloaderKind::Grub,
                BootloaderKind::SystemdBoot,
                BootloaderKind::Unknown,
            ] {
                let lbl = bootloader_label(kind, loc);
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }
            for st in ["pre", "post", "single", "other"] {
                let s = localize_snapper_type(st, loc);
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            let def_desc = default_snapshot_description(loc);
            assert_eq!(
                validate_single_language_copy(loc, def_desc),
                Ok(()),
                "default snapshot desc violation for {loc:?}: {def_desc:?}"
            );
            for s in [
                tr(loc, "Btrfs 系统快照与一键创建", "Btrfs Snapper Snapshots"),
                tr(
                    loc,
                    "检索最近的系统与主目录 Btrfs 快照记录，并在变更前一键创建带描述的新快照恢复点。",
                    "Browse recent Snapper Btrfs restore points across root and home subvolumes and create snapshots with one click.",
                ),
                tr(loc, "立即创建系统快照", "Create Snapshot Now"),
                tr(
                    loc,
                    "输入本次快照说明（留空则使用默认说明）",
                    "Snapshot description (optional)",
                ),
                tr(
                    loc,
                    "未检测到可用的 Snapper 配置，已安全禁用快照创建。",
                    "Snapper is not configured on this system; snapshot creation is disabled.",
                ),
                tr(
                    loc,
                    "当前未检测到可读的系统快照（非 Btrfs 分区或权限受限时将自动跳过）。",
                    "No readable Snapper snapshots detected (skipped cleanly on ext4/non-Btrfs systems or restricted permissions).",
                ),
                tr(loc, "内核与开机引导项", "Bootloader & Installed Kernels"),
                tr(
                    loc,
                    "自动探测系统引导器（GRUB 或 systemd-boot）与全部已安装内核，支持安全切换默认开机启动内核。",
                    "Detect active bootloader (GRUB or systemd-boot) and installed Arch kernels, and safely set the default boot kernel.",
                ),
                tr(loc, "引导加载器", "Bootloader"),
                tr(loc, "当前运行内核", "Running Kernel"),
                tr(loc, "默认启动内核", "Default Boot Kernel"),
                tr(loc, "当前运行", "Running"),
                tr(loc, "默认引导", "Default"),
                tr(loc, "设为默认启动内核", "Set as Default"),
                tr(loc, "更改默认启动内核？", "Change Default Boot Kernel?"),
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                tr(
                    loc,
                    "未检测到受支持的 GRUB 或 systemd-boot 引导器，已禁用自动修改。",
                    "Unsupported or undetected bootloader; default kernel switching is disabled.",
                ),
                tr(
                    loc,
                    "切换默认启动内核将更新引导器配置并请求 Polkit 管理员鉴权，下次重启生效。",
                    "Changing the default boot kernel updates bootloader config via Polkit and takes effect on next reboot.",
                ),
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
