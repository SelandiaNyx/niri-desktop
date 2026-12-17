//! Domain 7 Submodule — Bootloader Detection, Installed Kernel Inventory & Default Kernel Switcher
//! (`boot-kernels` inside `"boot-snap"` sub-tab):
//!
//! - **Owns**:
//!   1. Rendering detected bootloader (`GRUB` / `systemd-boot` / unsupported), currently running
//!      kernel release, and current default boot kernel from
//!      `selandia_sys::{probe_boot_and_kernels, BootloaderKind}`.
//!   2. Listing every installed Arch kernel (`linux`, `linux-zen`, `linux-lts`, `linux-cachyos`,
//!      etc.) with `当前运行` / `默认引导` badges and a Polkit-authenticated **"设为默认启动内核" /
//!      "Set as Default"** control behind `confirm_destructive`.
//!   3. Forwarding probed `BootKernelStatus` (including `snapper_available` / `snapper_configs`)
//!      to the sibling `storage-snapper` card so `"boot-snap"` avoids duplicate probing.
//! - **Does NOT own**: Snapper snapshot list/create UI (`storage-snapper`), boot speed profiler
//!   (`services-boot-profile`), or bootloader config parsing/writing (delegated to `selandia-sys`).
//! - **Fault-isolation & safety boundaries**: Unsupported bootloaders (`BootloaderKind::Unknown`)
//!   and already-default entries disable mutation cleanly; kernel switching requires both an
//!   explicit `confirm_destructive` dialog and Polkit authorization; all raw kernel/bootloader
//!   labels are tagged `.add_css_class("nyx-user-content")`.

use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    BootKernelStatus, BootloaderKind, SystemOpsError, probe_boot_and_kernels,
    set_default_kernel_via_polkit,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

type BootRefreshSlot = Rc<std::cell::RefCell<Option<Rc<dyn Fn()>>>>;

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
    on_boot_status: Rc<dyn Fn(&BootKernelStatus)>,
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
    loader_badge.add_css_class("nyx-badge");
    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新内核", "Refresh"));
    refresh_btn.add_css_class("nyx-pill-btn");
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
        cell.add_css_class("nyx-subcard");
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nyx-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some("…"));
        val.add_css_class("nyx-metric-sm");
        val.add_css_class("nyx-user-content");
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
    init_lbl.add_css_class("nyx-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    kernels_list_box.append(&init_lbl);
    body.append(&kernels_list_box);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "切换默认启动内核将更新引导器配置并请求 Polkit 管理员鉴权，下次重启生效。",
        "Changing the default boot kernel updates bootloader config via Polkit and takes effect on next reboot.",
    )));
    status_lbl.add_css_class("nyx-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let refresh_slot: BootRefreshSlot = Rc::new(std::cell::RefCell::new(None));

    let populate_fn: Rc<dyn Fn(&BootKernelStatus)> = {
        let l_badge = loader_badge;
        let bl_lbl = bl_val_lbl;
        let run_lbl = run_val_lbl;
        let def_lbl = def_val_lbl;
        let list_box = kernels_list_box;
        let st_lbl = status_lbl;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let slot_c = Rc::clone(&refresh_slot);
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
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                list_box.append(&empty);
                return;
            }

            let unsupported_bl = status.bootloader == BootloaderKind::Unknown;

            for entry in &status.installed_kernels {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                info_col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&entry.display_name));
                name_lbl.add_css_class("nyx-nav-title");
                name_lbl.add_css_class("nyx-user-content");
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
                sub_lbl.add_css_class("nyx-caption");
                sub_lbl.add_css_class("nyx-user-content");
                sub_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sub_lbl, 48);

                info_col.append(&top_line);
                info_col.append(&sub_lbl);
                row.append(&info_col);

                let set_btn =
                    gtk4::Button::with_label(tr(loc, "设为默认启动内核", "Set as Default"));
                set_btn.add_css_class("nyx-pill-btn");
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
                    let slot_btn = Rc::clone(&slot_c);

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
                        let slot_w = Rc::clone(&slot_btn);
                        let kid = kernel_id.clone();
                        let kdisp = kernel_disp.clone();

                        confirm_destructive(
                            Some(btn),
                            tr(loc, "更改默认启动内核？", "Change Default Boot Kernel?"),
                            &body_txt,
                            tr(loc, "鉴权并应用", "Authorize & Apply"),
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
                                let slot_done = Rc::clone(&slot_w);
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
                                                if let Some(ref f) = *slot_done.borrow() {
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
                        );
                    });
                }

                row.append(&set_btn);
                list_box.append(&row);
            }
        })
    };

    let refresh_boot: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let pop = Rc::clone(&populate_fn);
        Rc::new(move || {
            let pop_done = Rc::clone(&pop);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_boot_and_kernels)
                        .await
                        .unwrap_or_else(|_| BootKernelStatus {
                            bootloader: BootloaderKind::Unknown,
                            running_kernel: String::new(),
                            cmdline: String::new(),
                            installed_kernels: Vec::new(),
                            grub_default_entry: None,
                            snapper_available: false,
                            snapper_configs: Vec::new(),
                        })
                },
                move |status| {
                    pop_done(&status);
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&refresh_boot));
    refresh_boot();

    {
        let ref_fn = Rc::clone(&refresh_boot);
        refresh_btn.connect_clicked(move |_| ref_fn());
    }

    (card, refresh_boot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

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
            for s in [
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
