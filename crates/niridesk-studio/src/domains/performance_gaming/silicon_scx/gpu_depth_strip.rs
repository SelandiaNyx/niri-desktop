//! Compact GPU Silicon & Acceleration Depth Strip embedded inside `"perf-cockpit"`.
//!
//! - **Owns**: `build_gpu_depth_strip`.
//! - **Does NOT own**: `sched_ext` or CPU controls (`scx_card_widgets.rs`, `snapshot_sync/`).
//! - **Lifecycle invariant**: `render_gpus` and `run_probe` hold only `glib::WeakRef` widget handles
//!   (breaking the `refresh_btn -> clicked -> run_probe -> refresh_btn` cycle), and a monotonic
//!   generation counter invalidated in `strip.connect_destroy` drops stale async probe results.
//! - **Safety invariant**: Every GPU model, PCI BDF, driver, Vulkan ICD, VA-API driver, and error
//!   string is sanitized through `formatters::sanitize_display_text_bounded` before display.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GpuHardwareDepthInfo, probe_gpu_hardware_depth};

use super::formatters::{
    MAX_TOAST_ERR_CHARS, format_pcie_link_summary, format_rebar_badge,
    sanitize_display_text_bounded, sanitize_sysfs_display_token,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

type RenderGpusFn = Rc<dyn Fn(&[GpuHardwareDepthInfo])>;

/// Build the compact **GPU Silicon & Acceleration Depth Strip** embedded inside `"perf-cockpit"`.
pub fn build_gpu_depth_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = build_group_label(tr(
        loc,
        "显卡总线、ReBAR 与硬件加速深度",
        "GPU Silicon, PCIe Link & Acceleration Depth",
    ));
    title.set_hexpand(true);

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新硬件", "Refresh"), false);

    hdr.append(&title);
    hdr.append(&count_badge);
    hdr.append(&refresh_btn);
    strip.append(&hdr);

    let list_box = build_list();
    let loading_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    loading_row.add_css_class("nd-row");
    let loading_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在枚举 PCIe 链路、ReBAR、Vulkan 与 VA-API 硬件加速信息…",
        "Probing PCIe link, ReBAR, Vulkan ICDs, and VA-API drivers...",
    )));
    loading_lbl.add_css_class("nd-caption");
    loading_lbl.set_halign(gtk4::Align::Start);
    loading_lbl.set_xalign(0.0);
    loading_lbl.set_wrap(true);
    loading_row.append(&loading_lbl);
    list_box.append(&loading_row);
    strip.append(&list_box);

    let render_gpus: RenderGpusFn = {
        let lb_w = list_box.downgrade();
        let cb_w = count_badge.downgrade();
        Rc::new(move |gpus: &[GpuHardwareDepthInfo]| {
            let (Some(lb), Some(cb)) = (lb_w.upgrade(), cb_w.upgrade()) else {
                return;
            };
            clear_box_children(&lb);
            cb.set_text(&match loc {
                UiLocale::ZhCn => format!("{} 块显卡", gpus.len()),
                UiLocale::EnUs => format!("{} GPUs", gpus.len()),
            });

            if gpus.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nd-row");
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到受支持的 DRM 显卡设备。",
                    "No supported DRM graphics adapters detected.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty_row.append(&empty);
                lb.append(&empty_row);
                return;
            }

            for gpu in gpus {
                let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                card.add_css_class("nd-row");

                // Top line: Model name + PCI BDF + Driver + ReBAR badge
                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let bdf_clean = sanitize_sysfs_display_token(&gpu.pci_bdf);
                let model_clean = sanitize_sysfs_display_token(&gpu.model_name);
                let name_txt = if !model_clean.is_empty() {
                    model_clean.as_str()
                } else if !bdf_clean.is_empty() {
                    bdf_clean.as_str()
                } else {
                    "—"
                };
                let name_lbl = gtk4::Label::new(Some(name_txt));
                name_lbl.add_css_class("nd-row-title");
                if name_txt != "—" {
                    name_lbl.add_css_class("nd-user-content");
                }
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_hexpand(true);
                configure_ellipsize(&name_lbl, 38);

                let bdf_txt = if bdf_clean.is_empty() {
                    "—"
                } else {
                    bdf_clean.as_str()
                };
                let bdf_badge = gtk4::Label::new(Some(bdf_txt));
                bdf_badge.add_css_class("nd-badge");
                bdf_badge.add_css_class("nd-tabular");
                if bdf_txt != "—" {
                    bdf_badge.add_css_class("nd-user-content");
                }

                let drv_clean = sanitize_sysfs_display_token(&gpu.driver);
                let drv_txt = if drv_clean.is_empty() {
                    "—"
                } else {
                    drv_clean.as_str()
                };
                let drv_badge = gtk4::Label::new(Some(drv_txt));
                drv_badge.add_css_class("nd-badge");
                drv_badge.add_css_class("nd-badge-accent");
                if drv_txt != "—" {
                    drv_badge.add_css_class("nd-user-content");
                }

                let (rebar_kind, rebar_txt) = format_rebar_badge(gpu, loc);
                let rebar_badge = gtk4::Label::new(None);
                set_badge_state(&rebar_badge, rebar_kind, rebar_txt);

                top.append(&name_lbl);
                top.append(&bdf_badge);
                top.append(&drv_badge);
                top.append(&rebar_badge);
                card.append(&top);

                // Middle line: PCIe Link & VRAM capacity
                let mid = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let pcie_k = gtk4::Label::new(Some(tr(loc, "PCIe 链路：", "PCIe Link:")));
                pcie_k.add_css_class("nd-caption");
                let (pcie_txt, is_raw_pcie) = format_pcie_link_summary(gpu, loc);
                let pcie_v = gtk4::Label::new(Some(&pcie_txt));
                pcie_v.add_css_class("nd-badge");
                pcie_v.add_css_class("nd-tabular");
                if is_raw_pcie {
                    pcie_v.add_css_class("nd-user-content");
                }
                mid.append(&pcie_k);
                mid.append(&pcie_v);

                if let Some(vram_bytes) = gpu.vram_total_bytes {
                    let vram_badge = gtk4::Label::new(Some(&match loc {
                        UiLocale::ZhCn => format!("VRAM：{}", format_bytes_compact(vram_bytes)),
                        UiLocale::EnUs => format!("VRAM: {}", format_bytes_compact(vram_bytes)),
                    }));
                    vram_badge.add_css_class("nd-badge");
                    vram_badge.add_css_class("nd-tabular");
                    mid.append(&vram_badge);
                }
                card.append(&mid);

                // Bottom line: Vulkan ICDs & VA-API Drivers
                let accel = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                let vk_k = gtk4::Label::new(Some(tr(loc, "Vulkan 驱动：", "Vulkan:")));
                vk_k.add_css_class("nd-caption");
                let vk_items: Vec<String> = gpu
                    .vulkan_icds
                    .iter()
                    .map(|s| sanitize_sysfs_display_token(s))
                    .filter(|s| !s.is_empty())
                    .collect();
                let vk_has_raw = !vk_items.is_empty();
                let vk_txt = if vk_has_raw {
                    vk_items.join(", ")
                } else {
                    tr(loc, "未检测到", "None").to_string()
                };
                let vk_v = gtk4::Label::new(Some(&vk_txt));
                vk_v.add_css_class("nd-caption");
                if vk_has_raw {
                    vk_v.add_css_class("nd-user-content");
                }
                vk_v.set_halign(gtk4::Align::Start);
                vk_v.set_hexpand(true);
                configure_ellipsize(&vk_v, 42);

                let va_k = gtk4::Label::new(Some(tr(loc, "VA-API：", "VA-API:")));
                va_k.add_css_class("nd-caption");
                let va_items: Vec<String> = gpu
                    .vaapi_drivers
                    .iter()
                    .map(|s| sanitize_sysfs_display_token(s))
                    .filter(|s| !s.is_empty())
                    .collect();
                let va_has_raw = !va_items.is_empty();
                let va_txt = if va_has_raw {
                    va_items.join(", ")
                } else {
                    tr(loc, "未检测到", "None").to_string()
                };
                let va_v = gtk4::Label::new(Some(&va_txt));
                va_v.add_css_class("nd-caption");
                if va_has_raw {
                    va_v.add_css_class("nd-user-content");
                }
                va_v.set_halign(gtk4::Align::Start);
                configure_ellipsize(&va_v, 28);

                accel.append(&vk_k);
                accel.append(&vk_v);
                accel.append(&va_k);
                accel.append(&va_v);
                card.append(&accel);

                lb.append(&card);
            }
        })
    };

    let probe_gen = Rc::new(Cell::new(0_u64));
    let run_probe: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let render_fn = Rc::clone(&render_gpus);
        let btn_rf_w = refresh_btn.downgrade();
        let badge_rf_w = count_badge.downgrade();
        let gen_ctr = Rc::clone(&probe_gen);
        Rc::new(move || {
            let ticket = gen_ctr.get().wrapping_add(1);
            gen_ctr.set(ticket);
            if let Some(btn_rf) = btn_rf_w.upgrade() {
                btn_rf.set_sensitive(false);
            }
            let btn_done_w = btn_rf_w.clone();
            let badge_done_w = badge_rf_w.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_p.clone();
            let gen_done = Rc::clone(&gen_ctr);
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(probe_gpu_hardware_depth)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if gen_done.get() != ticket {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(gpus) => render_done(&gpus),
                        Err(err) => {
                            let detail = sanitize_display_text_bounded(&err, MAX_TOAST_ERR_CHARS);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Warn,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                                badge_done.set_tooltip_text(if detail.is_empty() {
                                    None
                                } else {
                                    Some(&detail)
                                });
                            }
                            let prefix = tr(
                                loc,
                                "探测显卡总线信息失败",
                                "Failed probing GPU hardware depth",
                            );
                            let msg = if detail.is_empty() {
                                prefix.to_string()
                            } else {
                                match loc {
                                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let gen_invalidate = Rc::clone(&probe_gen);
        strip.connect_destroy(move |_| {
            gen_invalidate.set(gen_invalidate.get().wrapping_add(1));
        });
    }

    {
        let rp = Rc::clone(&run_probe);
        refresh_btn.connect_clicked(move |_| rp());
    }

    run_probe();
    strip
}
