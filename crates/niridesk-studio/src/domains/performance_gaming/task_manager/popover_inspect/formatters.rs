//! Formatting helpers and preset builders for the per-process inspector popover.
//!
//! - **Owns**: `nice` formatting, priority and CPU-affinity preset generation, KV label pair
//!   construction, socket state badges, FD breakdown pills, FD count badge text, device path
//!   preview formatting, empty-socket copy, and socket endpoint display strings.
//! - **Does NOT own**: Async `/proc/<pid>` inspection (`loader`) or populating GTK containers
//!   with fetched snapshots (`resources_ui`).
//! - **Safety**: Pure formatting functions avoid assumptions about hybrid/SMT topology or
//!   hardware presence and emit single-language copy via `niridesk_design::tr`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuTopologyInfo, OpenFdBreakdown, ProcNetSocketEntry, SocketState};

use crate::domains::BadgeKind;

pub(super) const DEVICE_PATH_PREVIEW_LIMIT: usize = 6;

pub(in crate::domains::performance_gaming::task_manager) fn format_nice_value(nice: i32) -> String {
    if nice > 0 {
        format!("+{nice}")
    } else {
        nice.to_string()
    }
}

pub(in crate::domains::performance_gaming::task_manager) fn process_priority_presets(
    locale: UiLocale,
) -> [(i32, &'static str); 4] {
    [
        (-5, tr(locale, "高优先 (-5)", "High (-5)")),
        (0, tr(locale, "标准 (0)", "Normal (0)")),
        (10, tr(locale, "后台 (+10)", "Background (+10)")),
        (19, tr(locale, "极低 (+19)", "Idle (+19)")),
    ]
}

pub(in crate::domains::performance_gaming) fn build_process_affinity_presets(
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> Vec<(String, Vec<u32>)> {
    let mut presets = Vec::new();
    if !topo.all_online_ids.is_empty() {
        presets.push((
            tr(locale, "全部核心", "All Cores").to_string(),
            topo.all_online_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 P 核", "P-Cores").to_string(),
            topo.p_core_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 E 核", "E-Cores").to_string(),
            topo.e_core_ids.clone(),
        ));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((tr(locale, "物理核", "Physical").to_string(), phys));
        }
        if topo.is_hybrid && !topo.p_core_ids.is_empty() {
            let p_ht = topo.p_cores_with_ht_ids();
            if p_ht != topo.p_core_ids && p_ht != topo.all_online_ids {
                presets.push((tr(locale, "P 核 + 超线程", "P + HT").to_string(), p_ht));
            }
        }
    }
    presets
}

pub(in crate::domains::performance_gaming::task_manager) fn make_detail_kv_labels(
    key_text: &str,
    value_tabular: bool,
    user_content: bool,
) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key_text));
    k.add_css_class("nd-caption");
    k.set_halign(gtk4::Align::Start);

    let v = gtk4::Label::new(Some("—"));
    v.add_css_class("nd-caption");
    if value_tabular {
        v.add_css_class("nd-tabular");
    }
    if user_content {
        v.add_css_class("nd-user-content");
    }
    v.set_halign(gtk4::Align::Start);
    v.set_hexpand(true);
    (k, v)
}

pub(in crate::domains::performance_gaming::task_manager) fn format_socket_state_badge(
    state: SocketState,
    locale: UiLocale,
) -> (&'static str, BadgeKind) {
    match state {
        SocketState::Listen => (tr(locale, "监听中", "LISTEN"), BadgeKind::Accent),
        SocketState::Bound => (tr(locale, "已绑定", "BOUND"), BadgeKind::Accent),
        SocketState::Established => (tr(locale, "已连接", "ESTABLISHED"), BadgeKind::Ok),
        SocketState::SynSent => (tr(locale, "请求中", "SYN_SENT"), BadgeKind::Warn),
        SocketState::SynRecv => (tr(locale, "握手中", "SYN_RECV"), BadgeKind::Warn),
        SocketState::TimeWait => (tr(locale, "等待释放", "TIME_WAIT"), BadgeKind::Neutral),
        SocketState::CloseWait => (tr(locale, "等待关闭", "CLOSE_WAIT"), BadgeKind::Warn),
        SocketState::FinWait1 | SocketState::FinWait2 | SocketState::Closing | SocketState::LastAck => {
            (tr(locale, "关闭中", "CLOSING"), BadgeKind::Neutral)
        }
        SocketState::Close | SocketState::Unknown(_) => {
            (tr(locale, "已关闭", "CLOSED"), BadgeKind::Neutral)
        }
    }
}

pub(in crate::domains::performance_gaming::task_manager) fn format_fd_breakdown_pills(
    b: &OpenFdBreakdown,
    locale: UiLocale,
) -> Vec<String> {
    let mut pills = vec![
        format!("{}: {}", tr(locale, "常规文件", "Files"), b.regular_files),
        format!("{}: {}", tr(locale, "管道", "Pipes"), b.pipes),
        format!("{}: {}", tr(locale, "套接字", "Sockets"), b.sockets),
        if b.epoll_count > 0 || b.eventfd_count > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "匿名句柄: {}（轮询 {} / 事件 {}）",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
                UiLocale::EnUs => format!(
                    "Anon: {} (epoll {} / eventfd {})",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
            }
        } else {
            format!("{}: {}", tr(locale, "匿名句柄", "Anon"), b.anon_inodes)
        },
        format!("{}: {}", tr(locale, "设备", "Devices"), b.devices),
    ];
    if b.other > 0 {
        pills.push(format!("{}: {}", tr(locale, "其他", "Other"), b.other));
    }
    pills
}

pub(super) fn format_fd_count_badge(
    scanned_total: usize,
    truncated: bool,
    locale: UiLocale,
) -> String {
    if truncated {
        match locale {
            UiLocale::ZhCn => format!("{scanned_total}+ 项 FD"),
            UiLocale::EnUs => format!("{scanned_total}+ FDs"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("{scanned_total} 项 FD"),
            UiLocale::EnUs => format!("{scanned_total} FDs"),
        }
    }
}

pub(super) fn format_device_paths_preview(paths: &[String]) -> Option<(String, String)> {
    if paths.is_empty() {
        return None;
    }
    let preview = paths
        .iter()
        .take(DEVICE_PATH_PREVIEW_LIMIT)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    Some((preview, paths.join("\n")))
}

pub(super) fn format_empty_sockets_message(local_socket_count: usize, locale: UiLocale) -> String {
    if local_socket_count > 0 {
        match locale {
            UiLocale::ZhCn => format!(
                "无活跃 TCP / UDP 套接字（含 {local_socket_count} 个本地进程间套接字）"
            ),
            UiLocale::EnUs => format!(
                "No active TCP / UDP sockets ({local_socket_count} local/Unix sockets)"
            ),
        }
    } else {
        tr(
            locale,
            "无活跃 TCP / UDP 套接字",
            "No active TCP / UDP sockets",
        )
        .to_string()
    }
}

pub(super) fn format_socket_endpoint(sock: &ProcNetSocketEntry) -> String {
    if matches!(sock.state, SocketState::Listen | SocketState::Bound) {
        sock.local_endpoint.clone()
    } else {
        format!("{} -> {}", sock.local_endpoint, sock.remote_endpoint)
    }
}
