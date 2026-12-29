//! One-Click Sanitized System Diagnostic Report Generator (`device_tree::report`).
//!
//! - **What this file owns**: Aggregating OS/kernel, CPU topology, GPU topology, PCIe/IOMMU,
//!   USB, audio, and Wayland session summaries into a structured Markdown report passed through
//!   [`super::redact::sanitize_diagnostic_text`].
//! - **Explicitly does NOT touch**: Never spawns subprocesses and never reads `/sys/.../serial`
//!   or `/etc/machine-id`.

use std::collections::BTreeSet;
use std::env;
use std::path::Path;

use crate::audio::pulse_library_version;
use crate::hardware::{classify_gpu_kind, discover_gpus};
use crate::system_ops::{command_in_path, detect_cpu_topology};

use super::pcie::{PcieDeviceInfo, probe_pcie_devices, read_sysfs_trimmed};
use super::redact::sanitize_diagnostic_text;
use super::usb::{UsbDeviceNode, probe_usb_tree};

/// Input snapshot for deterministic Markdown diagnostic report generation and testing.
#[derive(Debug, Clone)]
pub struct DiagnosticReportSnapshot {
    pub os_pretty_name: String,
    pub kernel_release: String,
    pub arch: String,
    pub session_type: String,
    pub desktop_env: String,
    pub wayland_active: bool,
    pub niri_socket_active: bool,
    pub mem_total_mib: u64,
    pub zram_active: bool,
    pub cpu_model: String,
    pub cpu_online_count: usize,
    pub cpu_p_cores: usize,
    pub cpu_e_cores: usize,
    pub cpu_ht_threads: usize,
    pub cpu_governor: Option<String>,
    pub scx_state: String,
    pub scx_ops: Option<String>,
    pub pipewire_lib_version: String,
    pub gamemoded_installed: bool,
    pub mangohud_installed: bool,
    pub gpus: Vec<DiagnosticGpuSummary>,
    pub pcie_devices: Vec<PcieDeviceInfo>,
    pub usb_devices: Vec<UsbDeviceNode>,
}

/// Compact GPU summary embedded in [`DiagnosticReportSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticGpuSummary {
    pub card_name: String,
    pub pci_bdf: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub kind_label: String,
    pub model_name: String,
    pub has_connected_display: bool,
    pub runtime_suspended: Option<bool>,
}

/// Render a structured Markdown diagnostic report from `snap` and apply full redaction.
pub fn render_sanitized_diagnostic_report(
    snap: &DiagnosticReportSnapshot,
    username: Option<&str>,
    home_dir: Option<&str>,
) -> String {
    use std::fmt::Write as _;

    let mut md = String::with_capacity(4096);
    let _ = writeln!(md, "# NiriDesk Sanitized Diagnostic Report\n");
    let _ = writeln!(md, "## OS & Session");
    let _ = writeln!(md, "- **OS**: {}", snap.os_pretty_name);
    let _ = writeln!(md, "- **Kernel**: {}", snap.kernel_release);
    let _ = writeln!(md, "- **Architecture**: {}", snap.arch);
    let _ = writeln!(
        md,
        "- **Session**: {} (Desktop: {}, Wayland: {}, Niri IPC: {})",
        snap.session_type,
        snap.desktop_env,
        if snap.wayland_active { "yes" } else { "no" },
        if snap.niri_socket_active {
            "online"
        } else {
            "offline"
        }
    );
    let _ = writeln!(
        md,
        "- **Memory**: {} MiB (ZRAM: {})",
        snap.mem_total_mib,
        if snap.zram_active {
            "active"
        } else {
            "inactive"
        }
    );

    let _ = writeln!(md, "\n## CPU Topology");
    let _ = writeln!(md, "- **Model**: {}", snap.cpu_model);
    let _ = writeln!(
        md,
        "- **Topology**: {} online ({} P-Cores, {} E-Cores, {} SMT threads)",
        snap.cpu_online_count, snap.cpu_p_cores, snap.cpu_e_cores, snap.cpu_ht_threads
    );
    if let Some(ref gov) = snap.cpu_governor {
        let _ = writeln!(md, "- **Governor**: {gov}");
    }
    let _ = writeln!(
        md,
        "- **Scheduler (`sched_ext`)**: {} ({})",
        snap.scx_state,
        snap.scx_ops.as_deref().unwrap_or("EEVDF/CFS")
    );

    let _ = writeln!(md, "\n## Audio & Gaming Stack");
    let _ = writeln!(md, "- **PipeWire / libpulse**: {}", snap.pipewire_lib_version);
    let _ = writeln!(
        md,
        "- **GameMode**: {} · **MangoHud**: {}",
        if snap.gamemoded_installed {
            "installed"
        } else {
            "not installed"
        },
        if snap.mangohud_installed {
            "installed"
        } else {
            "not installed"
        }
    );

    let _ = writeln!(md, "\n## GPU Topology ({})", snap.gpus.len());
    if snap.gpus.is_empty() {
        let _ = writeln!(md, "- No DRM GPUs discovered.");
    } else {
        for gpu in &snap.gpus {
            let _ = writeln!(
                md,
                "- `{}` **{}** (`{}:{}`) · {} · driver `{}` · display: {} · power: {}",
                gpu.card_name,
                gpu.model_name,
                gpu.vendor_id,
                gpu.device_id,
                gpu.kind_label,
                gpu.driver,
                if gpu.runtime_suspended != Some(false) {
                    "unknown"
                } else if gpu.has_connected_display {
                    "connected"
                } else {
                    "headless"
                },
                match gpu.runtime_suspended {
                    Some(true) => "suspended",
                    Some(false) => "active",
                    None => "unknown",
                }
            );
        }
    }

    let iommu_groups: BTreeSet<u32> = snap
        .pcie_devices
        .iter()
        .filter_map(|d| d.iommu_group)
        .collect();
    let _ = writeln!(
        md,
        "\n## PCIe & IOMMU Topology ({} devices, {} IOMMU groups)",
        snap.pcie_devices.len(),
        iommu_groups.len()
    );
    for dev in &snap.pcie_devices {
        let drv = dev.driver.as_deref().unwrap_or("unbound");
        let link = dev.link_summary().unwrap_or_else(|| "—".to_string());
        let iommu = dev
            .iommu_group
            .map_or_else(|| "—".to_string(), |g| format!("group {g}"));
        let pwr = dev.runtime_status.as_deref().unwrap_or("—");
        let _ = writeln!(
            md,
            "- `{}` [{}] **{}** — {} (`{}:{}`) · driver `{}` · link {} · IOMMU {} · {}",
            dev.bdf,
            dev.class_name,
            dev.device_name,
            dev.vendor_name,
            dev.vendor_id,
            dev.device_id,
            drv,
            link,
            iommu,
            pwr
        );
    }

    let peripheral_count = snap.usb_devices.iter().filter(|d| !d.is_root_hub).count();
    let _ = writeln!(
        md,
        "\n## USB Topology ({} peripherals, {} total nodes)",
        peripheral_count,
        snap.usb_devices.len()
    );
    for usb in &snap.usb_devices {
        let speed = usb
            .speed_mbps
            .as_deref()
            .map_or_else(|| "—".to_string(), |s| format!("{s} Mbps"));
        let drvs = if usb.interface_drivers.is_empty() {
            "none".to_string()
        } else {
            usb.interface_drivers.join(", ")
        };
        let hub_tag = if usb.is_root_hub { " [root-hub]" } else { "" };
        let _ = writeln!(
            md,
            "- `{}` **{} · {}** (`{}:{}`){} · {} · drivers [{}] · power `{}`",
            usb.sysfs_id,
            usb.manufacturer,
            usb.product_name,
            usb.vendor_id,
            usb.product_id,
            hub_tag,
            speed,
            drvs,
            usb.power_control
        );
    }

    sanitize_diagnostic_text(&md, username, home_dir)
}

fn read_os_pretty_name_fast() -> String {
    for path in ["/etc/os-release", "/usr/lib/os-release"] {
        // `/etc/os-release` is commonly a symlink to `/usr/lib/os-release`.
        if let Ok(raw) =
            crate::fs_safe::read_string_bounded_strict(Path::new(path), 64 * 1024, false)
        {
            for line in raw.lines() {
                let t = line.trim();
                if let Some(val) = t.strip_prefix("PRETTY_NAME=") {
                    let clean = val.trim().trim_matches('"').trim_matches('\'');
                    if !clean.is_empty() {
                        return clean.to_string();
                    }
                }
            }
        }
    }
    "Arch Linux".to_string()
}

fn read_mem_total_mib_fast() -> u64 {
    let Ok(raw) =
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/meminfo"), 256 * 1024, false)
    else {
        return 0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
        {
            return kib / 1024;
        }
    }
    0
}

/// Probe live host state (zero subprocesses, zero serial/MAC/IP harvesting) and build a
/// sanitized Markdown diagnostic report safe for issue trackers and Arch forums.
pub fn generate_sanitized_diagnostic_report() -> String {
    let cpu_topo = detect_cpu_topology();
    let pcie_devices = probe_pcie_devices();
    let usb_devices = probe_usb_tree();
    let discovered_gpus = discover_gpus();
    let gpus = discovered_gpus
        .iter()
        .map(|g| DiagnosticGpuSummary {
            card_name: g.card_name.clone(),
            pci_bdf: g.pci_bdf.clone(),
            vendor_id: g.vendor_id.clone(),
            device_id: g.device_id.clone(),
            driver: g.driver.clone(),
            kind_label: format!("{:?}", classify_gpu_kind(g)),
            model_name: g.model_name.clone(),
            has_connected_display: g.has_connected_display,
            runtime_suspended: crate::fs_safe::runtime_power::State::read(&g.sysfs_device_path).suspended(),
        })
        .collect();

    let cpu_governor = crate::fs_safe::cpufreq::governors(Path::new("/sys/devices/system/cpu"));
    let scx_state = read_sysfs_trimmed(Path::new("/sys/kernel/sched_ext/state"))
        .unwrap_or_else(|| "disabled".to_string());
    let scx_ops = read_sysfs_trimmed(Path::new("/sys/kernel/sched_ext/root/ops"));
    let zram_active =
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/swaps"), 128 * 1024, false)
            .map(|s| s.contains("/dev/zram"))
            .unwrap_or(false);

    let snap = DiagnosticReportSnapshot {
        os_pretty_name: read_os_pretty_name_fast(),
        kernel_release: read_sysfs_trimmed(Path::new("/proc/sys/kernel/osrelease"))
            .unwrap_or_else(|| "unknown".into()),
        arch: env::consts::ARCH.to_string(),
        session_type: env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "unknown".into()),
        desktop_env: env::var("XDG_CURRENT_DESKTOP").unwrap_or_else(|_| "unknown".into()),
        wayland_active: env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
        niri_socket_active: env::var_os("NIRI_SOCKET").is_some_and(|v| !v.is_empty()),
        mem_total_mib: read_mem_total_mib_fast(),
        zram_active,
        cpu_model: cpu_topo.model_name,
        cpu_online_count: cpu_topo.all_online_ids.len(),
        cpu_p_cores: cpu_topo.p_core_ids.len(),
        cpu_e_cores: cpu_topo.e_core_ids.len(),
        cpu_ht_threads: cpu_topo.ht_thread_ids.len(),
        cpu_governor,
        scx_state,
        scx_ops,
        pipewire_lib_version: pulse_library_version(),
        gamemoded_installed: command_in_path("gamemoderun"),
        mangohud_installed: command_in_path("mangohud"),
        gpus,
        pcie_devices,
        usb_devices,
    };

    let username = env::var("USER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.trim().is_empty()));
    let home_dir = env::var("HOME").ok().filter(|s| !s.trim().is_empty());

    render_sanitized_diagnostic_report(&snap, username.as_deref(), home_dir.as_deref())
}
