//! Unit tests verifying strict single-language copy purity and SI metric formatters for
//! `"perf-net-disk-io"`.

use std::collections::VecDeque;

use niridesk_design::{Rgb, tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskIoRate, NetInterfaceIoRate, NetInterfaceKind};

use super::badges_and_waveform::{WaveformPalette, draw_dual_throughput_waveform};
use super::formatters::{
    format_disk_metrics, format_disk_summary, format_iops_compact, format_net_summary,
    format_nic_kind_label, format_nic_metrics, format_rate_compact,
};

#[test]
fn io_monitor_copy_and_metric_formatters_pass_strict_single_language_validation() {
    let nic = NetInterfaceIoRate {
        interface: "enp132s0".into(),
        kind: NetInterfaceKind::Ethernet,
        is_loopback: false,
        is_up: true,
        operstate: "up".into(),
        rx_bytes_per_sec: 12_500_000.0,
        tx_bytes_per_sec: 420_000.0,
        rx_packets_per_sec: 1200.0,
        tx_packets_per_sec: 400.0,
        total_rx_bytes: 1_000_000,
        total_tx_bytes: 500_000,
    };
    let disk = DiskIoRate {
        device: "nvme1n1".into(),
        model: Some("Samsung SSD".into()),
        size_bytes: 1_000_000_000_000,
        rotational: false,
        read_bytes_per_sec: 256_000_000.0,
        write_bytes_per_sec: 48_500_000.0,
        read_iops: 1400.0,
        write_iops: 620.0,
        total_iops: 2020.0,
        io_in_progress: 3,
        total_read_bytes: 8_000_000,
        total_write_bytes: 4_000_000,
    };

    assert_eq!(format_rate_compact(0.0), "0B/s");
    assert_eq!(format_rate_compact(420_000.0), "420KB/s");
    assert_eq!(format_rate_compact(12_500_000.0), "12.50MB/s");
    assert_eq!(format_rate_compact(1_250_000_000.0), "1.25GB/s");
    assert_eq!(format_iops_compact(2020.0), "2020 IOPS");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for copy in [
            tr(
                loc,
                "网络吞吐与物理磁盘读写实时波形",
                "Live Network & Physical Disk I/O Waveforms",
            )
            .to_string(),
            tr(
                loc,
                "实时采样活跃网卡收发速率、包速率以及物理硬盘读写带宽与 IOPS，切换离开本页后自动休眠。",
                "Stream live RX/TX interface throughput, packet rates, and physical block drive read/write MB/s and IOPS, pausing automatically when hidden.",
            )
            .to_string(),
            tr(loc, "网络接口吞吐", "Network Interfaces").to_string(),
            tr(loc, "物理磁盘读写与 IOPS", "Physical Disk I/O & IOPS").to_string(),
            tr(loc, "接收", "RX").to_string(),
            tr(loc, "发送", "TX").to_string(),
            tr(loc, "读取", "Read").to_string(),
            tr(loc, "写入", "Write").to_string(),
            tr(loc, "实时监控中", "Live Telemetry").to_string(),
            tr(loc, "后台已休眠", "Paused").to_string(),
            tr(loc, "刷新采样", "Sample").to_string(),
            format_net_summary(nic.rx_bytes_per_sec, nic.tx_bytes_per_sec, loc),
            format_disk_summary(
                disk.read_bytes_per_sec,
                disk.write_bytes_per_sec,
                disk.total_iops,
                loc,
            ),
            format_nic_metrics(&nic, loc),
            format_disk_metrics(&disk, loc),
            format_nic_kind_label(NetInterfaceKind::Ethernet, loc).to_string(),
            format_nic_kind_label(NetInterfaceKind::Wireless, loc).to_string(),
            format_nic_kind_label(NetInterfaceKind::Vpn, loc).to_string(),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, &copy),
                Ok(()),
                "invalid io_monitor copy ({loc:?}): {copy:?}"
            );
        }
    }
}

#[test]
fn dual_throughput_waveform_handles_tiny_heights_and_non_finite_inputs() {
    let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, 32, 16)
        .expect("cairo image surface");
    let cr = cairo::Context::new(&surface).expect("cairo context");
    let primary = Rgb { r: 80, g: 160, b: 255 };
    let secondary = Rgb { r: 120, g: 220, b: 140 };
    let sunken = Rgb { r: 16, g: 20, b: 28 };
    let ink_muted = Rgb { r: 160, g: 170, b: 185 };
    let palette = WaveformPalette {
        primary: &primary,
        secondary: &secondary,
        sunken: &sunken,
        ink_muted: &ink_muted,
    };
    let dirty_samples = VecDeque::from([
        (f64::NAN, 128.0),
        (512.0, f64::INFINITY),
        (f64::NEG_INFINITY, -10.0),
        (2_048.0, 1_024.0),
    ]);
    // Degenerate dimensions (including 0 < h < 4.0 where naive clamp(2.0, h - 2.0) panics)
    // and non-finite floor ceilings must not panic.
    for (w, h, floor) in [
        (0.0, 16.0, 64_000.0),
        (16.0, 0.0, 64_000.0),
        (32.0, 1.0, 64_000.0),
        (32.0, 2.0, 64_000.0),
        (32.0, 3.9, 64_000.0),
        (f64::NAN, 16.0, 64_000.0),
        (32.0, f64::INFINITY, 64_000.0),
        (32.0, 16.0, f64::NAN),
        (32.0, 16.0, f64::INFINITY),
        (32.0, 16.0, -5.0),
    ] {
        draw_dual_throughput_waveform(&cr, w, h, &dirty_samples, floor, &palette);
    }
}
