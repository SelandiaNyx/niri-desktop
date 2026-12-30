//! Card 1 (`"home-overview"`) assembly from snapshots and background-only probes.

use std::path::Path;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GpuDeviceInfo, discover_gpus};

use super::probes::usage_caption;
use super::sanitize::format_niri_version_display;
use super::tiles::{
    OverviewStatKind, apply_gpu_to_labels, build_stat_tile, set_meter, set_raw_text,
};
use crate::domains::{BadgeKind, DomainCoordinator, build_section_card, set_badge_state};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card 1 (`"home-overview"`): Machine Overview & Live Hardware/Session Metrics.
///
/// Returns `(card, body)` so `mod.rs` can attach the auto-fix / `.pacnew` / wireless strips
/// directly inside Card 1's body while preserving the `"home-overview"` anchor on the outer card.
pub(in crate::domains::home_dashboard) fn build_overview_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, gtk4::Box) {
    let (ov_card, ov_actions, ov_body) = build_section_card(
        tr(loc, "整机概览与健康护航", "Machine Overview & Health"),
        Some(tr(
            loc,
            "实时读取本机硬件与系统信息，并把体检发现的问题变成一键可修的按钮。",
            "Live hardware and system details, with health findings turned into one-click fixes.",
        )),
    );

    let session_badge = gtk4::Label::new(None);
    set_badge_state(
        &session_badge,
        if initial.daemon_online {
            BadgeKind::Ok
        } else {
            BadgeKind::Neutral
        },
        if runtime.gallery {
            tr(loc, "演示预览", "Demo preview")
        } else if initial.daemon_online {
            tr(loc, "桌面守护在线", "Shell Online")
        } else {
            tr(loc, "直连系统模式", "Direct Mode")
        },
    );
    ov_actions.append(&session_badge);

    let stats_grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    stats_grid.add_css_class("nd-home-stats");

    let t_os = build_stat_tile(OverviewStatKind::System, coord, loc);
    let t_kernel = build_stat_tile(OverviewStatKind::Kernel, coord, loc);
    let t_cpu = build_stat_tile(OverviewStatKind::Processor, coord, loc);
    let t_gpu = build_stat_tile(OverviewStatKind::Graphics, coord, loc);
    let t_mem = build_stat_tile(OverviewStatKind::Memory, coord, loc);
    let t_disk = build_stat_tile(OverviewStatKind::SystemDisk, coord, loc);
    let t_session = build_stat_tile(OverviewStatKind::DesktopSession, coord, loc);
    let t_uptime = build_stat_tile(OverviewStatKind::Uptime, coord, loc);

    super::facts::Tiles {
        system: &t_os,
        kernel: &t_kernel,
        processor: &t_cpu,
        memory: &t_mem,
        uptime: &t_uptime,
    }
    .populate(runtime, initial, coord, loc);

    let telem_gpus: Vec<GpuDeviceInfo> = initial
        .telemetry
        .as_ref()
        .map(|t| t.gpus.iter().map(|g| g.info.clone()).collect())
        .unwrap_or_default();
    if telem_gpus.is_empty() && !runtime.gallery {
        t_gpu.value.set_text(tr(loc, "正在探测…", "Detecting..."));
        let gpu_value = t_gpu.value.downgrade();
        let gpu_caption = t_gpu.caption.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(discover_gpus)
                    .await
                    .unwrap_or_default()
            },
            move |gpus| {
                if let (Some(v), Some(c)) = (gpu_value.upgrade(), gpu_caption.upgrade()) {
                    apply_gpu_to_labels(&v, &c, &gpus, loc);
                }
            },
        );
    } else {
        apply_gpu_to_labels(&t_gpu.value, &t_gpu.caption, &telem_gpus, loc);
    }

    // The passive mount inventory intentionally has no capacity data.
    // Use only the root sample already present in dashboard telemetry.
    let root_disk = initial
        .telemetry
        .iter()
        .flat_map(|t| t.disks.iter())
        .find(|d| d.mount_point == Path::new("/") && d.total_bytes > 0);
    match root_disk {
        Some(d) => {
            // Reserved blocks count against ordinary-user availability
            // but are not used bytes. Match the per-mount meter.
            let used = d.used_bytes.min(d.total_bytes);
            t_disk.value.set_text(&format!(
                "{} / {}",
                format_bytes_compact(used),
                format_bytes_compact(d.total_bytes)
            ));
            t_disk
                .caption
                .set_text(&usage_caption(used, d.total_bytes, loc));
            set_meter(t_disk.meter.as_ref(), used as f64 / d.total_bytes as f64);
        }
        None => {
            t_disk.value.set_text(tr(loc, "暂无读数", "No reading"));
            t_disk
                .caption
                .set_text(tr(loc, "可在存储中检查用量", "Check usage in Storage"));
        }
    }

    let niri_txt = format_niri_version_display(initial.niri_version.as_deref());
    set_raw_text(&t_session.value, &niri_txt);
    t_session.caption.set_text(if initial.daemon_online {
        tr(loc, "桌面守护运行中", "Desktop shell running")
    } else {
        tr(
            loc,
            "桌面守护未连接，已直连系统",
            "Shell offline, using direct mode",
        )
    });

    for (idx, tile) in [
        &t_os, &t_kernel, &t_cpu, &t_gpu, &t_mem, &t_disk, &t_session, &t_uptime,
    ]
    .into_iter()
    .enumerate()
    {
        if runtime.gallery {
            let kind = OverviewStatKind::ALL[idx];
            tile.value.set_text(kind.gallery_label(loc));
            tile.caption
                .set_text(crate::window::domain_descriptor(kind.target().0).title(loc));
            if let Some(meter) = &tile.meter {
                meter.set_visible(false);
            }
        }
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        stats_grid.attach(&tile.root, col, row, 1, 1);
    }
    ov_body.append(&stats_grid);

    (ov_card, ov_body)
}
