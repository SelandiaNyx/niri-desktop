//! Compact GPU Silicon & Acceleration Depth Strip embedded inside `"perf-cockpit"`.
//!
//! - **Owns**: `build_gpu_depth_strip`.
//! - **Does NOT own**: `sched_ext` or CPU controls (`scx_card_widgets.rs`, `snapshot_sync.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GpuHardwareDepthInfo, probe_gpu_hardware_depth};

use super::formatters::{format_pcie_link_summary, format_rebar_badge};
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
        let lb = list_box;
        let cb = count_badge.clone();
        Rc::new(move |gpus: &[GpuHardwareDepthInfo]| {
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
                let name_lbl = gtk4::Label::new(Some(if gpu.model_name.trim().is_empty() {
                    &gpu.pci_bdf
                } else {
                    gpu.model_name.trim()
                }));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_hexpand(true);
                configure_ellipsize(&name_lbl, 38);

                let bdf_badge = gtk4::Label::new(Some(&gpu.pci_bdf));
                bdf_badge.add_css_class("nd-badge");
                bdf_badge.add_css_class("nd-tabular");
                bdf_badge.add_css_class("nd-user-content");

                let drv_badge = gtk4::Label::new(Some(&gpu.driver));
                drv_badge.add_css_class("nd-badge");
                drv_badge.add_css_class("nd-badge-accent");
                drv_badge.add_css_class("nd-user-content");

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
                let vk_txt = if gpu.vulkan_icds.is_empty() {
                    tr(loc, "未检测到", "None").to_string()
                } else {
                    gpu.vulkan_icds.join(", ")
                };
                let vk_v = gtk4::Label::new(Some(&vk_txt));
                vk_v.add_css_class("nd-caption");
                vk_v.add_css_class("nd-user-content");
                vk_v.set_halign(gtk4::Align::Start);
                vk_v.set_hexpand(true);
                configure_ellipsize(&vk_v, 42);

                let va_k = gtk4::Label::new(Some(tr(loc, "VA-API：", "VA-API:")));
                va_k.add_css_class("nd-caption");
                let va_txt = if gpu.vaapi_drivers.is_empty() {
                    tr(loc, "未检测到", "None").to_string()
                } else {
                    gpu.vaapi_drivers.join(", ")
                };
                let va_v = gtk4::Label::new(Some(&va_txt));
                va_v.add_css_class("nd-caption");
                va_v.add_css_class("nd-user-content");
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

    let run_probe: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let render_fn = Rc::clone(&render_gpus);
        let btn_rf = refresh_btn.clone();
        let badge_rf = count_badge;
        Rc::new(move || {
            btn_rf.set_sensitive(false);
            let btn_done = btn_rf.clone();
            let badge_done = badge_rf.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_p.clone();
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(probe_gpu_hardware_depth)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(gpus) => render_done(&gpus),
                        Err(err) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Warn,
                                tr(loc, "探测失败", "Probe Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("探测显卡总线信息失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed probing GPU hardware depth: {err}")
                                }
                            });
                        }
                    }
                },
            );
        })
    };

    {
        let rp = Rc::clone(&run_probe);
        refresh_btn.connect_clicked(move |_| rp());
    }

    run_probe();
    strip
}
