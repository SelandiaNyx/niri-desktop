//! Pure SI throughput, IOPS, interface kind, and localized badge formatters for
//! `"perf-net-disk-io"`.
//!
//! ## What This Module Owns
//! - Locale-pure (`zh_CN` / `en_US`) formatters passing `validate_single_language_copy` cleanly.
//! - Non-finite and negative input clamping so sensors never produce `NaN` or `-0B/s` badges.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskIoRate, NetInterfaceIoRate, NetInterfaceKind};

/// Format a byte-per-second throughput with tightly attached SI units (`0B/s`, `420KB/s`,
/// `12.50MB/s`, `1.25GB/s`) guaranteed to pass strict single-language copy validation.
pub fn format_rate_compact(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return "0B/s".to_string();
    }
    const KB: f64 = 1_000.0;
    const MB: f64 = 1_000_000.0;
    const GB: f64 = 1_000_000_000.0;
    if bytes_per_sec >= GB {
        format!("{:.2}GB/s", bytes_per_sec / GB)
    } else if bytes_per_sec >= MB * 100.0 {
        format!("{:.1}MB/s", bytes_per_sec / MB)
    } else if bytes_per_sec >= MB {
        format!("{:.2}MB/s", bytes_per_sec / MB)
    } else if bytes_per_sec >= KB * 100.0 {
        format!("{:.0}KB/s", bytes_per_sec / KB)
    } else if bytes_per_sec >= KB {
        format!("{:.1}KB/s", bytes_per_sec / KB)
    } else {
        format!("{:.0}B/s", bytes_per_sec)
    }
}

/// Format an IOPS count cleanly (`0 IOPS`, `1240 IOPS`).
pub fn format_iops_compact(iops: f64) -> String {
    if !iops.is_finite() || iops <= 0.0 {
        return "0 IOPS".to_string();
    }
    format!("{} IOPS", iops.round().min(u64::MAX as f64) as u64)
}

/// Format aggregate network RX/TX summary copy strictly in `loc`.
pub fn format_net_summary(rx_bps: f64, tx_bps: f64, loc: UiLocale) -> String {
    let rx = format_rate_compact(rx_bps);
    let tx = format_rate_compact(tx_bps);
    match loc {
        UiLocale::ZhCn => format!("接收 {rx} · 发送 {tx}"),
        UiLocale::EnUs => format!("RX {rx} · TX {tx}"),
    }
}

/// Format aggregate physical disk Read/Write + IOPS summary copy strictly in `loc`.
pub fn format_disk_summary(r_bps: f64, w_bps: f64, total_iops: f64, loc: UiLocale) -> String {
    let r = format_rate_compact(r_bps);
    let w = format_rate_compact(w_bps);
    let iops = format_iops_compact(total_iops);
    match loc {
        UiLocale::ZhCn => format!("读取 {r} · 写入 {w} · {iops}"),
        UiLocale::EnUs => format!("R {r} · W {w} · {iops}"),
    }
}

/// Localized badge label for a `NetInterfaceKind`.
pub fn format_nic_kind_label(kind: NetInterfaceKind, loc: UiLocale) -> &'static str {
    match kind {
        NetInterfaceKind::Ethernet => tr(loc, "有线网卡", "Ethernet"),
        NetInterfaceKind::Wireless => tr(loc, "Wi-Fi 无线", "Wi-Fi"),
        NetInterfaceKind::Vpn => tr(loc, "VPN 隧道", "VPN"),
        NetInterfaceKind::VirtualBridge => tr(loc, "虚拟网桥", "Bridge"),
        NetInterfaceKind::Loopback => tr(loc, "回环", "Loopback"),
        NetInterfaceKind::Other => tr(loc, "网络接口", "Interface"),
    }
}

#[inline]
fn sanitize_non_negative_rate(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Format one live network interface stat badge strictly in `loc`.
pub fn format_nic_metrics(nic: &NetInterfaceIoRate, loc: UiLocale) -> String {
    let rx_bps = sanitize_non_negative_rate(nic.rx_bytes_per_sec);
    let tx_bps = sanitize_non_negative_rate(nic.tx_bytes_per_sec);
    if !nic.is_up && rx_bps <= 0.0 && tx_bps <= 0.0 {
        return tr(loc, "未连接", "Down").to_string();
    }
    let rx_pkts = sanitize_non_negative_rate(nic.rx_packets_per_sec);
    let tx_pkts = sanitize_non_negative_rate(nic.tx_packets_per_sec);
    let total_pkts = rx_pkts + tx_pkts;
    let pkts = if total_pkts.is_finite() {
        total_pkts.round().min(u64::MAX as f64) as u64
    } else {
        0
    };
    let rx = format_rate_compact(rx_bps);
    let tx = format_rate_compact(tx_bps);
    match loc {
        UiLocale::ZhCn => format!("接收 {rx} · 发送 {tx} · {pkts} 包/秒"),
        UiLocale::EnUs => format!("RX {rx} · TX {tx} · {pkts} pkt/s"),
    }
}

/// Format one live physical drive stat badge strictly in `loc`.
pub fn format_disk_metrics(disk: &DiskIoRate, loc: UiLocale) -> String {
    let r = format_rate_compact(disk.read_bytes_per_sec);
    let w = format_rate_compact(disk.write_bytes_per_sec);
    let iops = format_iops_compact(disk.total_iops);
    match loc {
        UiLocale::ZhCn => format!("读 {r} · 写 {w} · {iops} · 队列 {}", disk.io_in_progress),
        UiLocale::EnUs => format!("R {r} · W {w} · {iops} · Q {}", disk.io_in_progress),
    }
}
