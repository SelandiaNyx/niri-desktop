//! CPU temperature, `/proc/meminfo` parser, `statvfs` disk
//! sampler, NVMe/DIMM hwmon thermals, and primary network interface/IPv4 readers.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::types::{
    DiskTelemetry, MemoryTelemetry, ThermalSensor, millidegrees_to_celsius, read_i64_sysfs,
    read_trimmed_sysfs, sanitize_display_name,
};

pub(super) fn discover_cpu_package_temp_path() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut best: Option<(u8, PathBuf)> = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(name) = read_trimmed_sysfs(&dir.join("name")) else {
            continue;
        };
        let rank = match name.as_str() {
            "coretemp" | "k10temp" | "zenpower" => 0,
            "cpu_thermal" => 1,
            "acpitz" => 2,
            _ => continue,
        };
        let input = dir.join("temp1_input");
        if input.is_file() && best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank) {
            // Avoid following a reassigned class index after hot-unplug.
            let Ok(pinned) = fs::canonicalize(input) else {
                continue;
            };
            best = Some((rank, pinned));
            if rank == 0 {
                break;
            }
        }
    }
    best.map(|(_, p)| p)
}

pub(super) fn sample_cpu_package_temp_c() -> Option<f32> {
    discover_cpu_package_temp_path()
        .as_deref()
        .and_then(read_i64_sysfs)
        .and_then(millidegrees_to_celsius)
}

/// Parse `/proc/meminfo` text safely with saturated byte conversions and zero-division guards.
pub fn parse_meminfo_str(text: &str) -> MemoryTelemetry {
    let mut mem_total_kib = 0_u64;
    let mut mem_avail_kib = 0_u64;
    let mut swap_total_kib = 0_u64;
    let mut swap_free_kib = 0_u64;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "MemTotal:" => mem_total_kib = val,
            "MemAvailable:" => mem_avail_kib = val,
            "SwapTotal:" => swap_total_kib = val,
            "SwapFree:" => swap_free_kib = val,
            _ => {}
        }
    }

    let total_bytes = mem_total_kib.saturating_mul(1024);
    let available_bytes = mem_avail_kib.min(mem_total_kib).saturating_mul(1024);
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let usage_percent = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    let swap_total_bytes = swap_total_kib.saturating_mul(1024);
    let swap_free_bytes = swap_free_kib.min(swap_total_kib).saturating_mul(1024);
    let swap_used_bytes = swap_total_bytes.saturating_sub(swap_free_bytes);
    let swap_usage_percent = if swap_total_bytes > 0 {
        ((swap_used_bytes as f64 / swap_total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    MemoryTelemetry {
        total_bytes,
        available_bytes,
        used_bytes,
        usage_percent,
        swap_total_bytes,
        swap_free_bytes,
        swap_used_bytes,
        swap_usage_percent,
    }
}

/// Sample `/proc/meminfo` RAM and Swap usage without spawning subprocesses.
pub fn sample_memory() -> io::Result<MemoryTelemetry> {
    let text =
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/meminfo"), 256 * 1024, false)?;
    Ok(parse_meminfo_str(&text))
}

/// Query filesystem capacity via direct POSIX `libc::statvfs`.
pub fn sample_disk_statvfs(mount_point: impl AsRef<Path>) -> io::Result<DiskTelemetry> {
    let path = mount_point.as_ref();
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in mount path"))?;

    // SAFETY: `libc::statvfs` is a plain C output struct where all-zero bytes are valid prior to
    // calling `libc::statvfs`.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated string and `stat` is writable `libc::statvfs`.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &raw mut stat) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }

    let frsize = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total_bytes = (stat.f_blocks as u64).saturating_mul(frsize);
    let available_bytes = (stat.f_bavail as u64)
        .saturating_mul(frsize)
        .min(total_bytes);
    let free_all_bytes = (stat.f_bfree as u64).saturating_mul(frsize);
    let used_bytes = total_bytes.saturating_sub(free_all_bytes);
    let usage_percent = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    Ok(DiskTelemetry {
        mount_point: path.to_path_buf(),
        device: String::new(),
        fs_type: String::new(),
        total_bytes,
        available_bytes,
        used_bytes,
        usage_percent,
    })
}

pub(crate) fn sample_nvme_thermals_only() -> Vec<ThermalSensor> {
    sample_hwmon_thermals_matching(&["nvme"])
}

pub(super) fn sample_nvme_and_dimm_thermals() -> Vec<ThermalSensor> {
    sample_hwmon_thermals_matching(&["nvme", "spd5118", "jc42"])
}

fn sample_hwmon_thermals_matching(subsystems: &[&str]) -> Vec<ThermalSensor> {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(name) = read_trimmed_sysfs(&dir.join("name")) else {
            continue;
        };
        if !subsystems.contains(&name.as_str()) || !super::gpu_power::hwmon_allowed(&dir, &name) {
            continue;
        }
        if let Some(temp_c) =
            read_i64_sysfs(&dir.join("temp1_input")).and_then(millidegrees_to_celsius)
        {
            let hwmon_id = sanitize_display_name(&entry.file_name().to_string_lossy());
            let sub_label = read_trimmed_sysfs(&dir.join("temp1_label"))
                .map(|s| sanitize_display_name(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| hwmon_id.clone());
            let device_model = read_trimmed_sysfs(&dir.join("device/model"))
                .map(|s| sanitize_display_name(&s))
                .filter(|s| !s.is_empty());
            let label = match device_model {
                Some(model) => format!("{model} ({sub_label})"),
                None => format!("{name}:{hwmon_id} ({sub_label})"),
            };
            out.push(ThermalSensor {
                subsystem: name,
                label,
                temp_c,
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

fn read_default_route_interface() -> Option<String> {
    let raw =
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/net/route"), 256 * 1024, false)
            .ok()?;
    for line in raw.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let iface = cols.next()?;
        let dest = cols.next()?;
        if dest == "00000000" && iface != "lo" {
            return Some(iface.to_string());
        }
    }
    None
}

pub(super) fn read_primary_net_bytes() -> Option<(String, u64, u64)> {
    let raw =
        crate::fs_safe::read_string_bounded_strict(Path::new("/proc/net/dev"), 256 * 1024, false)
            .ok()?;
    let default_iface = read_default_route_interface();
    let mut fallback: Option<(String, u64, u64)> = None;

    for line in raw.lines().skip(2) {
        let Some((iface_raw, stats)) = line.split_once(':') else {
            continue;
        };
        let iface = iface_raw.trim();
        if iface.is_empty() || iface == "lo" {
            continue;
        }
        let mut cols = stats.split_whitespace();
        let Some(rx_bytes) = cols.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        // Skip 7 RX columns to reach TX bytes (column index 8).
        let Some(tx_bytes) = cols.nth(7).and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };

        if default_iface.as_deref() == Some(iface) {
            return Some((iface.to_string(), rx_bytes, tx_bytes));
        }
        let is_virtual = iface.starts_with("docker")
            || iface.starts_with("br-")
            || iface.starts_with("veth")
            || iface.starts_with("virbr");
        if !is_virtual {
            let total = rx_bytes.saturating_add(tx_bytes);
            let replace = fallback
                .as_ref()
                .is_none_or(|(_, prx, ptx)| total > prx.saturating_add(*ptx));
            if replace {
                fallback = Some((iface.to_string(), rx_bytes, tx_bytes));
            }
        }
    }
    fallback
}

pub(super) fn read_primary_ipv4(preferred_iface: Option<&str>) -> Option<String> {
    let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` writes a valid linked list head into `ifaddrs` and returns 0 on success.
    if unsafe { libc::getifaddrs(&mut ifaddrs) } != 0 || ifaddrs.is_null() {
        return None;
    }

    let mut fallback_ip: Option<String> = None;
    let mut preferred_ip: Option<String> = None;
    let mut cur = ifaddrs;

    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node from `getifaddrs`.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;

        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        let flags = ifa.ifa_flags as i32;
        if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_LOOPBACK) != 0 {
            continue;
        }
        // SAFETY: `ifa_addr` is non-null; reading `sa_family` is always valid.
        let family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
        if family != libc::AF_INET {
            continue;
        }
        // SAFETY: `ifa_name` is a NUL-terminated C string from `getifaddrs`.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: `sa_family == AF_INET`, so `ifa_addr` points to a `sockaddr_in`.
        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string();

        if preferred_iface == Some(name.as_str()) {
            preferred_ip = Some(ip);
            break;
        }
        let is_virtual = name.starts_with("docker")
            || name.starts_with("br-")
            || name.starts_with("veth")
            || name.starts_with("virbr");
        if !is_virtual && fallback_ip.is_none() {
            fallback_ip = Some(ip);
        }
    }

    // SAFETY: `ifaddrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(ifaddrs) };
    preferred_ip.or(fallback_ip)
}
