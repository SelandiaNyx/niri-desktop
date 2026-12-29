//! `/proc/<pid>/fdinfo/*` DRM engine utilization scanner and delta calculator.
//!
//! Supports both cycle-counter drivers (Intel `xe`/`i915` emitting `drm-cycles-*` and
//! `drm-total-cycles-*`) and monotonic-nanosecond drivers (AMD `amdgpu` emitting `drm-engine-*`).
//!
//! Safety invariants:
//! - Opens `/proc/*` files directly without `O_NOFOLLOW` because procfs entries are kernel-managed
//!   pseudo-files and symlinks.
//! - Check the selected card again at the point of reading fdinfo. Some
//!   drivers take a runtime PM reference even for this procfs operation.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};

use crate::hardware::types::{DrmFdinfoSnapshot, ENGINE_KEYS, GpuDeviceInfo, GpuEngineUtilization};

const MAX_FDINFO_BYTES: usize = 64 * 1024;

// A path in another process's mount namespace can have the right spelling
// but name a different device. Compare its actual dev_t with the current
// DRM class entry under the selected PCI device before touching fdinfo.
fn matches_device(fd: &Path, target: &Path, gpu: &GpuDeviceInfo) -> bool {
    let Ok(meta) = fs::metadata(fd) else {
        return false;
    };
    let Some(name) = target.file_name() else {
        return false;
    };
    if !meta.file_type().is_char_device() {
        return false;
    }
    let dev = meta.rdev();
    let id = format!("{}:{}", libc::major(dev), libc::minor(dev));
    let attr = gpu.sysfs_device_path.join("drm").join(name).join("dev");
    super::super::types::read_trimmed_sysfs(&attr).as_deref() == Some(id.as_str())
}

/// Fast `/proc/<pid>/fdinfo/*` DRM cycle scanner using `read_link("/proc/<pid>/fd/<fd>")`
/// to touch ONLY `/dev/dri/*` descriptors, skipping kernel threads and reusing scratch buffers.
pub(in crate::hardware) fn scan_drm_fdinfo_by_pdev(
    active_gpus: &[GpuDeviceInfo],
) -> HashMap<String, DrmFdinfoSnapshot> {
    use std::io::Read;

    let mut target_nodes = HashMap::new();
    let mut target_pdevs: HashSet<String> = HashSet::new();
    for gpu in active_gpus {
        target_pdevs.insert(gpu.pci_bdf.clone());
        target_nodes.insert(PathBuf::from("/dev/dri").join(&gpu.card_name), gpu);
        if let Some(ref render) = gpu.render_node {
            target_nodes.insert(render.clone(), gpu);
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
        if pid_str.is_empty() || !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let proc_path = proc_entry.path();
        // Skip kernel threads / zombies (0-byte `/proc/<pid>/cmdline` or unreadable exe) early.
        scratch_path.clear();
        scratch_path.push(&proc_path);
        scratch_path.push("cmdline");
        let is_user_proc = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&scratch_path)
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
            let Some(gpu) = target_nodes.get(&link_target) else {
                continue;
            };
            if !matches_device(&fd_entry.path(), &link_target, gpu)
                || !super::super::gpu_power::may_poll(&gpu.sysfs_device_path)
            {
                continue;
            }

            scratch_path.clear();
            scratch_path.push(&proc_path);
            scratch_path.push("fdinfo");
            scratch_path.push(fd_entry.file_name());
            fdinfo_buf.clear();
            if let Ok(f) = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&scratch_path)
                && f.take((MAX_FDINFO_BYTES as u64).saturating_add(1))
                    .read_to_string(&mut fdinfo_buf)
                    .is_ok()
                && fdinfo_buf.len() <= MAX_FDINFO_BYTES
                && fs::read_link(fd_entry.path()).ok().as_ref() == Some(&link_target)
            {
                parse_single_drm_fdinfo(&fdinfo_buf, &target_pdevs, &mut out);
            }
        }
    }

    out
}

pub(in crate::hardware) fn parse_single_drm_fdinfo(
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

pub(in crate::hardware) fn compute_fdinfo_engine_utilization(
    prev: &DrmFdinfoSnapshot,
    cur: &DrmFdinfoSnapshot,
) -> GpuEngineUtilization {
    let mut pcts = [0.0_f32; 5];
    let dt_ns: u128 = match (prev.sample_at, cur.sample_at) {
        (Some(t0), Some(t1)) => t1.saturating_duration_since(t0).as_nanos(),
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
