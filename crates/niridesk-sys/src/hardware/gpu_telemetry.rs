//! GPU telemetry backends: Intel `xe` `DRM_IOCTL_XE_DEVICE_QUERY` VRAM ioctl,
//! `amdgpu`/`xe` clocks & power profiles, bounded `nvidia-smi` fallback, hwmon sensors,
//! and `/proc/<pid>/fdinfo` DRM engine utilization scanner.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::io;
use std::mem::size_of;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use super::types::{
    DrmFdinfoSnapshot, ENGINE_KEYS, GpuDeviceInfo, GpuEngineUtilization, HardwareError,
    read_i64_sysfs, read_trimmed_sysfs, read_u64_sysfs,
};

pub const DRM_IOCTL_XE_DEVICE_QUERY: libc::c_ulong = 0xc028_6440;
pub const DRM_XE_DEVICE_QUERY_MEM_REGIONS: u32 = 1;
pub const DRM_XE_MEM_REGION_CLASS_SYSMEM: u16 = 0;
pub const DRM_XE_MEM_REGION_CLASS_VRAM: u16 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DrmXeDeviceQuery {
    extensions: u64,
    query: u32,
    size: u32,
    data: u64,
    reserved: [u64; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct DrmXeMemRegion {
    mem_class: u16,
    instance: u16,
    min_page_size: u32,
    total_size: u64,
    used: u64,
    cpu_visible_size: u64,
    cpu_visible_used: u64,
    reserved: [u64; 6],
}

const _: () = assert!(size_of::<DrmXeDeviceQuery>() == 0x28);
const _: () = assert!(size_of::<DrmXeMemRegion>() == 88);


/// Intel `xe` render node (e.g. `/dev/dri/renderD129`) in a single unprivileged ioctl pair.
pub fn query_xe_vram_ioctl(
    render_node: impl AsRef<Path>,
) -> Result<(u64, u64, u64), HardwareError> {
    let path = render_node.as_ref();
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid NUL in render node path")
    })?;

    // SAFETY: Valid NUL-terminated path opened read-only with `O_CLOEXEC | O_NONBLOCK`.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid open FD owned exclusively by `FdGuard`.
            unsafe {
                let _ = libc::close(self.0);
            }
        }
    }
    let _guard = FdGuard(fd);

    let mut query = DrmXeDeviceQuery {
        extensions: 0,
        query: DRM_XE_DEVICE_QUERY_MEM_REGIONS,
        size: 0,
        data: 0,
        reserved: [0; 2],
    };

    // Pass 1: `size = 0` queries required payload buffer byte length.
    // SAFETY: `DRM_IOCTL_XE_DEVICE_QUERY` reads/writes `DrmXeDeviceQuery` (`0x28` bytes).
    let rc1 = unsafe { libc::ioctl(fd, DRM_IOCTL_XE_DEVICE_QUERY, &raw mut query) };
    if rc1 < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }
    let byte_len = query.size as usize;
    if !(8..=65_536).contains(&byte_len) {
        return Ok((0, 0, 0));
    }

    // Allocate 8-byte aligned buffer for `drm_xe_query_mem_regions`.
    let mut aligned_buf = vec![0_u64; byte_len.div_ceil(8)];
    query.data = aligned_buf.as_mut_ptr() as usize as u64;

    // Pass 2: Populate `drm_xe_query_mem_regions` in `aligned_buf`.
    // SAFETY: `aligned_buf` has `>= query.size` writable 8-byte-aligned bytes.
    let rc2 = unsafe { libc::ioctl(fd, DRM_IOCTL_XE_DEVICE_QUERY, &raw mut query) };
    if rc2 < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    let raw_bytes: &[u8] =
        // SAFETY: `aligned_buf` is initialized `u64` storage of length `>= byte_len` bytes.
        unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<u8>(), byte_len) };

    let num_regions =
        u32::from_ne_bytes([raw_bytes[0], raw_bytes[1], raw_bytes[2], raw_bytes[3]]) as usize;
    let region_size = size_of::<DrmXeMemRegion>();

    let mut vram_total = 0_u64;
    let mut vram_used = 0_u64;
    let mut sysmem_used = 0_u64;

    for idx in 0..num_regions {
        let offset = 8 + idx * region_size;
        if offset + region_size > raw_bytes.len() {
            break;
        }
        // SAFETY: `raw_bytes[offset..offset + region_size]` is in-bounds; `read_unaligned` avoids alignment assumptions.
        let reg = unsafe {
            std::ptr::read_unaligned(raw_bytes[offset..].as_ptr().cast::<DrmXeMemRegion>())
        };
        match reg.mem_class {
            DRM_XE_MEM_REGION_CLASS_VRAM => {
                vram_total = vram_total.saturating_add(reg.total_size);
                vram_used = vram_used.saturating_add(reg.used);
            }
            DRM_XE_MEM_REGION_CLASS_SYSMEM => {
                sysmem_used = sysmem_used.saturating_add(reg.used);
            }
            _ => {}
        }
    }

    Ok((vram_total, vram_used, sysmem_used))
}


pub(super) fn parse_xe_power_profile(raw: &str) -> String {
    // `xe` formats active profile in brackets: `"[base]    power_saving"`
    raw.split_whitespace()
        .find(|tok| tok.starts_with('[') && tok.ends_with(']') && tok.len() >= 2)
        .map(|tok| tok[1..tok.len() - 1].to_string())
        .unwrap_or_else(|| raw.trim().to_string())
}

pub(super) fn read_gpu_clocks_and_profile(gpu: &GpuDeviceInfo) -> (u32, u32, u32, Option<String>) {
    match gpu.driver.as_str() {
        "xe" => {
            let freq_dir = gpu.sysfs_device_path.join("tile0/gt0/freq0");
            let act = read_u64_sysfs(&freq_dir.join("act_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let cur = read_u64_sysfs(&freq_dir.join("cur_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let max = read_u64_sysfs(&freq_dir.join("rp0_freq"))
                .or_else(|| read_u64_sysfs(&freq_dir.join("max_freq")))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let profile = read_trimmed_sysfs(&freq_dir.join("power_profile"))
                .filter(|s| !s.is_empty())
                .map(|raw| parse_xe_power_profile(&raw));
            (act, cur, max, profile)
        }
        "i915" => {
            let gt_dir = gpu.sysfs_card_path.join("gt/gt0");
            let act = read_u64_sysfs(&gt_dir.join("rps_act_freq_mhz")).unwrap_or(0) as u32;
            let cur = read_u64_sysfs(&gt_dir.join("rps_cur_freq_mhz")).unwrap_or(0) as u32;
            let max = read_u64_sysfs(&gt_dir.join("rps_RP0_freq_mhz")).unwrap_or(0) as u32;
            (act, cur, max, None)
        }
        "amdgpu" => {
            let (dpm_cur, dpm_max) = fs::read_to_string(gpu.sysfs_device_path.join("pp_dpm_sclk"))
                .ok()
                .map(|raw| parse_amdgpu_pp_dpm_sclk(&raw))
                .unwrap_or((0, 0));
            let hwmon_cur = find_first_hwmon(&gpu.sysfs_device_path)
                .and_then(|hwmon| read_u64_sysfs(&hwmon.join("freq1_input")))
                .map(|hz| (hz / 1_000_000) as u32)
                .unwrap_or(0);
            let cur = if hwmon_cur > 0 { hwmon_cur } else { dpm_cur };
            (cur, cur, dpm_max, None)
        }
        _ => (0, 0, 0, None),
    }
}

/// Parse AMD `pp_dpm_sclk` table (`"0: 500Mhz"`, `"1: 2450Mhz *"`) into `(active_mhz, max_mhz)`.
pub(super) fn parse_amdgpu_pp_dpm_sclk(raw: &str) -> (u32, u32) {
    let mut active_mhz = 0_u32;
    let mut max_mhz = 0_u32;
    for line in raw.lines() {
        let trimmed = line.trim();
        let is_active = trimmed.ends_with('*');
        let Some((_idx, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let digits: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let Ok(mhz) = digits.parse::<u32>() else {
            continue;
        };
        if mhz > max_mhz {
            max_mhz = mhz;
        }
        if is_active {
            active_mhz = mhz;
        }
    }
    (active_mhz, max_mhz)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct NvidiaSmiSample {
    pub(super) busy_percent: f32,
    pub(super) vram_total_bytes: u64,
    pub(super) vram_used_bytes: u64,
    pub(super) cur_freq_mhz: u32,
    pub(super) max_freq_mhz: u32,
    pub(super) power_watts: Option<f32>,
    pub(super) power_cap_watts: Option<f32>,
    pub(super) temp_c: Option<f32>,
}

pub(super) fn parse_nvidia_smi_csv_line(line: &str) -> Option<NvidiaSmiSample> {
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 8 {
        return None;
    }
    let parse_f32 = |s: &str| -> Option<f32> {
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v)
    };
    let parse_u64_mib = |s: &str| -> u64 {
        s.parse::<u64>()
            .ok()
            .map_or(0, |mib| mib.saturating_mul(1024 * 1024))
    };
    let parse_u32 = |s: &str| -> u32 { s.parse::<u32>().unwrap_or(0) };

    Some(NvidiaSmiSample {
        busy_percent: parse_f32(cols[0]).unwrap_or(0.0).clamp(0.0, 100.0),
        vram_total_bytes: parse_u64_mib(cols[1]),
        vram_used_bytes: parse_u64_mib(cols[2]),
        cur_freq_mhz: parse_u32(cols[3]),
        max_freq_mhz: parse_u32(cols[4]),
        power_watts: parse_f32(cols[5]).filter(|&w| w >= 0.0),
        power_cap_watts: parse_f32(cols[6]).filter(|&w| w > 0.0),
        temp_c: parse_f32(cols[7]).filter(|t| (-40.0..=150.0).contains(t)),
    })
}

pub(super) fn query_nvidia_smi_fallback(pci_bdf: &str) -> Option<NvidiaSmiSample> {
    if pci_bdf.is_empty()
        || !pci_bdf
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
    {
        return None;
    }
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=utilization.gpu,memory.total,memory.used,clocks.gr,clocks.max.gr,power.draw,power.limit,temperature.gpu",
        "--format=csv,noheader,nounits",
        "-i",
        pci_bdf,
    ])
    .env("LC_ALL", "C");
    let out = crate::polkit::run_command_output_bounded_sync(
        cmd,
        std::time::Duration::from_millis(800),
        8192,
        "nvidia-smi",
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.lines().find_map(parse_nvidia_smi_csv_line)
}

pub(super) fn find_first_hwmon(sysfs_device_path: &Path) -> Option<PathBuf> {
    let hwmon_root = sysfs_device_path.join("hwmon");
    let mut dirs: Vec<PathBuf> = fs::read_dir(hwmon_root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

pub(super) fn read_gpu_hwmon_temps(hwmon: &Path) -> (Option<f32>, Option<f32>) {
    let mut pkg_temp = None;
    let mut vram_temp = None;

    for idx in 1..=20 {
        let Some(mc) = read_i64_sysfs(&hwmon.join(format!("temp{idx}_input"))) else {
            continue;
        };
        let celsius = mc as f32 / 1000.0;
        if !celsius.is_finite() || !(-50.0..=250.0).contains(&celsius) {
            continue;
        }
        let label = read_trimmed_sysfs(&hwmon.join(format!("temp{idx}_label")))
            .unwrap_or_default()
            .to_ascii_lowercase();
        match label.as_str() {
            "pkg" | "edge" | "gt" => pkg_temp = Some(celsius),
            // Prefer `pkg`/`edge`/`gt` over `junction` regardless of hwmon index enumeration order.
            "junction" => {
                pkg_temp.get_or_insert(celsius);
            }
            "vram" | "mem" => vram_temp = Some(celsius),
            l if l.starts_with("vram_ch_") => {
                vram_temp.get_or_insert(celsius);
            }
            _ => {
                if (idx == 2 || idx == 1) && pkg_temp.is_none() {
                    pkg_temp = Some(celsius);
                } else if idx == 3 && vram_temp.is_none() {
                    vram_temp = Some(celsius);
                }
            }
        }
    }

    (pkg_temp, vram_temp)
}

pub(super) fn read_gpu_max_fan_rpm(hwmon: &Path) -> Option<u32> {
    let mut max_rpm: Option<u32> = None;
    for idx in 1..=4 {
        if let Some(rpm) = read_u64_sysfs(&hwmon.join(format!("fan{idx}_input"))) {
            let val = rpm as u32;
            max_rpm = Some(max_rpm.map_or(val, |prev| prev.max(val)));
        }
    }
    max_rpm
}

/// Fast `/proc/<pid>/fdinfo/*` DRM cycle scanner using `read_link("/proc/<pid>/fd/<fd>")`
/// to touch ONLY `/dev/dri/*` descriptors, skipping kernel threads and reusing scratch buffers.
pub(super) fn scan_drm_fdinfo_by_pdev(active_gpus: &[GpuDeviceInfo]) -> HashMap<String, DrmFdinfoSnapshot> {
    use std::io::Read;

    let mut target_nodes: HashSet<PathBuf> = HashSet::new();
    let mut target_pdevs: HashSet<String> = HashSet::new();
    for gpu in active_gpus {
        target_pdevs.insert(gpu.pci_bdf.clone());
        target_nodes.insert(PathBuf::from("/dev/dri").join(&gpu.card_name));
        if let Some(ref render) = gpu.render_node {
            target_nodes.insert(render.clone());
        }
    }

    let mut out: HashMap<String, DrmFdinfoSnapshot> = HashMap::new();
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return out;
    };

    let mut cmdline_probe = [0_u8; 1];
    let mut fdinfo_buf = String::with_capacity(1024);
    let mut scratch_path = PathBuf::with_capacity(64);

    for proc_entry in proc_entries.flatten() {
        let pid_os = proc_entry.file_name();
        let Some(pid_str) = pid_os.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let proc_path = proc_entry.path();
        // Skip kernel threads / zombies (0-byte `/proc/<pid>/cmdline` or unreadable exe) early.
        scratch_path.clear();
        scratch_path.push(&proc_path);
        scratch_path.push("cmdline");
        let is_user_proc = fs::File::open(&scratch_path)
            .and_then(|mut f| f.read(&mut cmdline_probe))
            .is_ok_and(|n| n > 0);
        if !is_user_proc {
            continue;
        }

        scratch_path.clear();
        scratch_path.push(&proc_path);
        scratch_path.push("fd");
        let Ok(fds) = fs::read_dir(&scratch_path) else {
            continue;
        };

        for fd_entry in fds.flatten() {
            let Ok(link_target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            if !target_nodes.contains(&link_target) {
                continue;
            }

            scratch_path.clear();
            scratch_path.push(&proc_path);
            scratch_path.push("fdinfo");
            scratch_path.push(fd_entry.file_name());
            fdinfo_buf.clear();
            if let Ok(mut f) = fs::File::open(&scratch_path)
                && f.read_to_string(&mut fdinfo_buf).is_ok()
            {
                parse_single_drm_fdinfo(&fdinfo_buf, &target_pdevs, &mut out);
            }
        }
    }

    out
}

pub(super) fn parse_single_drm_fdinfo(
    content: &str,
    target_pdevs: &HashSet<String>,
    out: &mut HashMap<String, DrmFdinfoSnapshot>,
) {
    let mut pdev: Option<&str> = None;
    let mut client_id: Option<u64> = None;
    let mut cycles = [0_u64; 5];
    let mut total_cycles = [0_u64; 5];
    let mut engine_ns = [0_u64; 5];
    let mut has_cycles = false;
    let mut has_engine_ns = false;

    for line in content.lines() {
        let Some((key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let val = raw_val.trim();
        match key.trim() {
            "drm-pdev" => pdev = Some(val),
            "drm-client-id" => client_id = val.parse().ok(),
            k if k.starts_with("drm-cycles-") => {
                let eng = &k["drm-cycles-".len()..];
                if let Some(idx) = ENGINE_KEYS.iter().position(|&e| e == eng)
                    && let Ok(v) = val.parse::<u64>()
                {
                    cycles[idx] = v;
                    has_cycles = true;
                }
            }
            k if k.starts_with("drm-total-cycles-") => {
                let eng = &k["drm-total-cycles-".len()..];
                if let Some(idx) = ENGINE_KEYS.iter().position(|&e| e == eng)
                    && let Ok(v) = val.parse::<u64>()
                {
                    total_cycles[idx] = v;
                }
            }
            k if k.starts_with("drm-engine-") => {
                // AMD `amdgpu` emits `drm-engine-gfx: 12345 ns` (monotonic nanoseconds).
                let eng = &k["drm-engine-".len()..];
                let idx = match eng {
                    "gfx" | "rcs" => Some(0),
                    "dec" | "dec-unified" | "vcs" => Some(1),
                    "enc" | "enc-ll" | "vecs" => Some(2),
                    "dma" | "bcs" => Some(3),
                    "compute" | "ccs" => Some(4),
                    _ => None,
                };
                let num_tok = val.split_whitespace().next().unwrap_or("");
                if let Some(i) = idx
                    && let Ok(v) = num_tok.parse::<u64>()
                {
                    engine_ns[i] = v;
                    has_engine_ns = true;
                }
            }
            _ => {}
        }
    }

    let (Some(pdev_str), Some(cid)) = (pdev, client_id) else {
        return;
    };
    if (!has_cycles && !has_engine_ns) || !target_pdevs.contains(pdev_str) {
        return;
    }

    let snap = out.entry(pdev_str.to_string()).or_default();
    if has_cycles {
        snap.client_cycles.entry(cid).or_insert(cycles);
        for (dst, &src) in snap.total_cycles.iter_mut().zip(total_cycles.iter()) {
            if src > *dst {
                *dst = src;
            }
        }
    }
    if has_engine_ns {
        snap.client_engine_ns.entry(cid).or_insert(engine_ns);
    }
}

pub(super) fn compute_fdinfo_engine_utilization(
    prev: &DrmFdinfoSnapshot,
    cur: &DrmFdinfoSnapshot,
) -> GpuEngineUtilization {
    let mut pcts = [0.0_f32; 5];
    let dt_ns = match (prev.sample_at, cur.sample_at) {
        (Some(t0), Some(t1)) => t1.saturating_duration_since(t0).as_nanos() as u64,
        _ => 0,
    };

    for (eng_idx, out_pct) in pcts.iter_mut().enumerate() {
        let dtot = cur.total_cycles[eng_idx].saturating_sub(prev.total_cycles[eng_idx]);
        if dtot > 0 {
            let mut active_delta = 0_u64;
            for (cid, cur_arr) in &cur.client_cycles {
                if let Some(prev_arr) = prev.client_cycles.get(cid)
                    && cur_arr[eng_idx] >= prev_arr[eng_idx]
                {
                    active_delta =
                        active_delta.saturating_add(cur_arr[eng_idx] - prev_arr[eng_idx]);
                }
            }
            *out_pct = ((active_delta as f64 / dtot as f64) * 100.0).clamp(0.0, 100.0) as f32;
        } else if dt_ns > 0 && !cur.client_engine_ns.is_empty() {
            let mut active_ns = 0_u64;
            for (cid, cur_arr) in &cur.client_engine_ns {
                if let Some(prev_arr) = prev.client_engine_ns.get(cid)
                    && cur_arr[eng_idx] >= prev_arr[eng_idx]
                {
                    active_ns = active_ns.saturating_add(cur_arr[eng_idx] - prev_arr[eng_idx]);
                }
            }
            *out_pct = ((active_ns as f64 / dt_ns as f64) * 100.0).clamp(0.0, 100.0) as f32;
        }
    }

    GpuEngineUtilization {
        render_3d_percent: pcts[0],
        video_decode_percent: pcts[1],
        video_enhance_percent: pcts[2],
        copy_percent: pcts[3],
        compute_percent: pcts[4],
    }
}

