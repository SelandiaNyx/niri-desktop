//! Card 1 (`"home-overview"`) assembly with bounded procfs reads and `WeakRef` async GPU fallback.

use std::path::Path;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{GpuDeviceInfo, discover_gpus};

use super::probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, read_trimmed_bounded, usage_caption,
};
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
        if initial.daemon_online {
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

    let os_name = read_trimmed_bounded("/etc/os-release")
        .and_then(|raw| parse_os_release_pretty_name(&raw))
        .unwrap_or_else(|| "Linux".to_string());
    set_raw_text(&t_os.value, &os_name);
    match read_trimmed_bounded("/proc/sys/kernel/hostname") {
        Some(host) => {
            let cap = match loc {
                UiLocale::ZhCn => format!("主机名 {host}"),
                UiLocale::EnUs => format!("Hostname {host}"),
            };
            set_raw_text(&t_os.caption, &cap);
        }
        None => t_os
            .caption
            .set_text(tr(loc, "主机名暂不可用", "Hostname unavailable")),
    }

    let kernel =
        read_trimmed_bounded("/proc/sys/kernel/osrelease").unwrap_or_else(|| "?".to_string());
    set_raw_text(&t_kernel.value, &kernel);
    set_raw_text(&t_kernel.caption, std::env::consts::ARCH);

    let topo = &initial.cpu_topology;
    let cpu_model = Some(topo.model_name.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| read_trimmed_bounded("/proc/cpuinfo").and_then(|raw| parse_cpuinfo_model(&raw)))
        .unwrap_or_else(|| tr(loc, "未知处理器", "Unknown processor").to_string());
    set_raw_text(&t_cpu.value, &cpu_model);
    let threads = if topo.all_online_ids.is_empty() {
        std::thread::available_parallelism().map_or(1, usize::from)
    } else {
        topo.all_online_ids.len()
    };
    let cpu_caption = match (loc, topo.is_hybrid) {
        (UiLocale::ZhCn, true) => format!(
            "{threads} 线程，{} 个性能核与 {} 个能效核",
            topo.p_core_ids.len(),
            topo.e_core_ids.len()
        ),
        (UiLocale::ZhCn, false) => format!("{threads} 线程"),
        (UiLocale::EnUs, true) => format!(
            "{threads} threads, {} performance + {} efficiency cores",
            topo.p_core_ids.len(),
            topo.e_core_ids.len()
        ),
        (UiLocale::EnUs, false) => format!("{threads} threads"),
    };
    t_cpu.caption.set_text(&cpu_caption);

    let telem_gpus: Vec<GpuDeviceInfo> = initial
        .telemetry
        .as_ref()
        .map(|t| t.gpus.iter().map(|g| g.info.clone()).collect())
        .unwrap_or_default();
    if telem_gpus.is_empty() {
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

    let mem = initial
        .telemetry
        .as_ref()
        .filter(|t| t.memory.total_bytes > 0)
        .map(|t| {
            (
                t.memory.total_bytes,
                t.memory.available_bytes.min(t.memory.total_bytes),
            )
        })
        .or_else(|| {
            read_trimmed_bounded("/proc/meminfo").and_then(|raw| parse_meminfo_total_available(&raw))
        });
    match mem {
        Some((total, avail)) => {
            let used = total.saturating_sub(avail);
            t_mem.value.set_text(&format!(
                "{} / {}",
                format_bytes_compact(used),
                format_bytes_compact(total)
            ));
            t_mem.caption.set_text(&usage_caption(used, total, loc));
            set_meter(t_mem.meter.as_ref(), used as f64 / total as f64);
        }
        None => {
            t_mem.value.set_text(tr(loc, "暂不可用", "Unavailable"));
            t_mem
                .caption
                .set_text(tr(loc, "无法读取内存信息", "Memory info unavailable"));
        }
    }

    let root_disk = initial
        .storage_overview
        .mounts
        .iter()
        .chain(initial.telemetry.iter().flat_map(|t| t.disks.iter()))
        .find(|d| d.mount_point == Path::new("/") && d.total_bytes > 0);
    match root_disk {
        Some(d) => {
            let used = d.total_bytes.saturating_sub(d.available_bytes);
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
            t_disk.value.set_text(tr(loc, "正在统计…", "Measuring..."));
            t_disk.caption.set_text(tr(
                loc,
                "存储信息加载后自动显示",
                "Shown once storage info loads",
            ));
        }
    }

    let niri_txt = initial
        .niri_version
        .as_deref()
        .and_then(|v| v.split_whitespace().next())
        .filter(|tok| !tok.is_empty())
        .map_or_else(|| "Niri Wayland".to_string(), |tok| format!("Niri {tok}"));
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

    match read_trimmed_bounded("/proc/uptime").and_then(|raw| parse_uptime_secs(&raw)) {
        Some(secs) => t_uptime.value.set_text(&format_uptime(secs, loc)),
        None => t_uptime.value.set_text(tr(loc, "暂不可用", "Unavailable")),
    }
    t_uptime
        .caption
        .set_text(tr(loc, "自上次开机起计算", "Since the last boot"));

    for (idx, tile) in [
        &t_os, &t_kernel, &t_cpu, &t_gpu, &t_mem, &t_disk, &t_session, &t_uptime,
    ]
    .into_iter()
    .enumerate()
    {
        let col = (idx % 4) as i32;
        let row = (idx / 4) as i32;
        stats_grid.attach(&tile.root, col, row, 1, 1);
    }
    ov_body.append(&stats_grid);

    (ov_card, ov_body)
}
