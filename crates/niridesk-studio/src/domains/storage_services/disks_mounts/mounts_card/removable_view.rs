//! UDisks2 removable drive rows and mount / safe-eject action handlers for `"storage-mounts"`.
//!
//! Renders either the empty-media hint or one row per detected removable drive with read-only
//! preview gating, destructive confirmation before unmounting, and scoped async UDisks2 calls
//! that report results via status label + toast and trigger a weak refresh callback.
//! Captures only `WeakRef` handles to widgets and `RefreshWeakSlot` to prevent cycles.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RemovableDriveInfo, udisks2_mount_removable, udisks2_unmount_removable};

use super::grouping::{
    MAX_DISPLAY_PATH_CHARS, MAX_ERROR_DISPLAY_CHARS, format_removable_display_name,
    sanitize_display_text,
};
use crate::domains::storage_services::RefreshWeakSlot;
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, clear_box_children, confirm_destructive,
    set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

/// Shared context passed to [`populate_removable_section`] to keep its signature concise.
pub(super) struct RemovableActionCtx<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) status_lbl: &'a gtk4::Label,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) storage_refresh_slot: &'a RefreshWeakSlot,
    pub(super) locale: UiLocale,
}

/// Render UDisks2 removable drive rows with mount and safe-eject controls.
pub(super) fn populate_removable_section(
    removable_box: &gtk4::Box,
    drives: &[RemovableDriveInfo],
    ctx: &RemovableActionCtx<'_>,
) {
    clear_box_children(removable_box);
    let locale = ctx.locale;

    if drives.is_empty() {
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未插入可移动 USB 或外置存储设备（插入后支持 UDisks2 一键挂载与安全弹出）。",
            "No removable USB or external drives detected (UDisks2 mount and eject appear automatically when connected).",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_halign(gtk4::Align::Start);
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        removable_box.append(&lbl);
        return;
    }

    let rem_list = build_list();
    for rem in drives {
        let formatted_name = format_removable_display_name(&rem.label, &rem.block_device);
        let display_name = if formatted_name.is_empty() {
            tr(locale, "未知移动设备", "Unknown removable drive").to_string()
        } else {
            formatted_name
        };
        let mp_display = rem
            .mountpoint
            .as_deref()
            .map(|mp| sanitize_display_text(mp, MAX_DISPLAY_PATH_CHARS))
            .filter(|s| !s.is_empty());
        let row = build_list_row(
            Some("drive-removable-media-symbolic"),
            &display_name,
            mp_display.as_deref(),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(ref s) = row.subtitle {
            s.add_css_class("nd-user-content");
        }

        let sz_badge = gtk4::Label::new(Some(&format_bytes_compact(rem.size_bytes)));
        sz_badge.add_css_class("nd-badge");
        sz_badge.add_css_class("nd-tabular");

        let is_mounted = rem.mountpoint.is_some();
        let act_btn = gtk4::Button::with_label(if is_mounted {
            tr(locale, "安全弹出", "Eject")
        } else {
            tr(locale, "挂载设备", "Mount")
        });
        act_btn.add_css_class("nd-pill-btn");
        if ctx.rt.read_only_mode {
            act_btn.set_sensitive(false);
            act_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            act_btn.set_tooltip_text(Some(if is_mounted {
                tr(
                    locale,
                    "安全卸载并弹出此可移动存储设备",
                    "Safely unmount and eject this removable drive",
                )
            } else {
                tr(
                    locale,
                    "挂载此可移动存储设备以供文件访问",
                    "Mount this removable drive for file access",
                )
            }));
        }
        set_pointer(&act_btn);

        let dev_path = rem.block_device.clone();
        let dev_title = display_name;
        let rt_c = ctx.rt.clone();
        let st_w = ctx.status_lbl.downgrade();
        let coord_c = ctx.coord.clone();
        let slot_c = ctx.storage_refresh_slot.clone();
        act_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let btn_w = btn.downgrade();
            let dev = dev_path.clone();
            let rt_run = rt_c.clone();
            let st_run = st_w.clone();
            let coord_run = coord_c.clone();
            let slot_run = slot_c.clone();
            let do_op = move || {
                if let Some(b) = btn_w.upgrade() {
                    b.set_sensitive(false);
                }
                let btn_done = btn_w.clone();
                let st_done = st_run.clone();
                let coord_done = coord_run.clone();
                let slot_done = slot_run.clone();
                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        if is_mounted {
                            udisks2_unmount_removable(&dev)
                                .await
                                .map(|()| None)
                                .map_err(|e| e.to_string())
                        } else {
                            udisks2_mount_removable(&dev)
                                .await
                                .map(Some)
                                .map_err(|e| e.to_string())
                        }
                    },
                    move |res| {
                        let btn_alive = btn_done.upgrade().map(|b| {
                            b.set_sensitive(true);
                        });
                        let (msg, should_refresh) = match res {
                            Ok(Some(mp)) => {
                                let mp_clean = sanitize_display_text(&mp, MAX_DISPLAY_PATH_CHARS);
                                let msg = if mp_clean.is_empty() {
                                    tr(locale, "已挂载移动设备。", "Removable drive mounted.")
                                        .to_string()
                                } else {
                                    match locale {
                                        UiLocale::ZhCn => format!("已挂载到 {mp_clean}"),
                                        UiLocale::EnUs => format!("Mounted at {mp_clean}"),
                                    }
                                };
                                (msg, true)
                            }
                            Ok(None) => (
                                tr(locale, "已安全卸载移动设备。", "Device ejected safely.")
                                    .to_string(),
                                true,
                            ),
                            Err(err) => {
                                let err_clean =
                                    sanitize_display_text(&err, MAX_ERROR_DISPLAY_CHARS);
                                let msg = if err_clean.is_empty() {
                                    tr(
                                        locale,
                                        "移动设备操作失败。",
                                        "Removable drive action failed.",
                                    )
                                    .to_string()
                                } else {
                                    match locale {
                                        UiLocale::ZhCn => {
                                            format!("移动设备操作失败：{err_clean}")
                                        }
                                        UiLocale::EnUs => {
                                            format!("Removable drive action failed: {err_clean}")
                                        }
                                    }
                                };
                                (msg, false)
                            }
                        };
                        let st_alive = st_done.upgrade().map(|st| {
                            st.set_text(&msg);
                        });
                        if btn_alive.is_some() || st_alive.is_some() {
                            coord_done.toast(&msg);
                        }
                        if should_refresh
                            && let Some(slot) = slot_done.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    },
                );
            };
            if is_mounted {
                let heading = match locale {
                    UiLocale::ZhCn => format!("卸载并安全弹出 {dev_title}？"),
                    UiLocale::EnUs => format!("Unmount & Eject {dev_title}?"),
                };
                confirm_destructive(
                    Some(btn),
                    &heading,
                    tr(
                        locale,
                        "请确认没有正在进行的文件拷贝或打开的文件，卸载后即可安全拔出设备。是否继续？",
                        "Make sure no files are actively being written to this drive before unmounting. Continue?",
                    ),
                    tr(locale, "安全弹出", "Eject"),
                    do_op,
                );
            } else {
                do_op();
            }
        });

        row.trailing.append(&sz_badge);
        row.trailing.append(&act_btn);
        rem_list.append(&row.root);
    }
    removable_box.append(&rem_list);
}
