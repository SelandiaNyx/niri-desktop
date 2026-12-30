//! Bound the whole DRM /proc walk, including unrelated descriptors. No
//! process arguments, executable paths or device nodes are opened. A global
//! cutoff invalidates this pass. A damaged matching fdinfo affects its card.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::hardware::gpu_power::may_poll;
use crate::hardware::types::{DrmFdinfoSnapshot, GpuDeviceInfo, read_trimmed_sysfs};

use super::parse_single_drm_fdinfo;

const MAX_FDINFO_BYTES: usize = 64 * 1024;
const LIMITS: Limits = Limits {
    entries: 16_384,
    per_process: 16_384,
    descriptors: 131_072,
    counters: 4096,
    bytes: 16 * 1024 * 1024,
};

#[derive(Clone, Copy)]
struct Limits {
    entries: usize,
    per_process: usize,
    descriptors: usize,
    counters: usize,
    bytes: usize,
}

type Samples = HashMap<String, DrmFdinfoSnapshot>;

pub(in crate::hardware) fn scan_drm_fdinfo_by_pdev(active: &[GpuDeviceInfo]) -> Samples {
    scan(Path::new("/proc"), active, LIMITS, matches_device).unwrap_or_default()
}

// Path spelling alone is insufficient across mount namespaces. Check
// the descriptor's device number against this PCI device's current node.
fn matches_device(fd: &Path, target: &Path, gpu: &GpuDeviceInfo) -> bool {
    let (Ok(meta), Some(name)) = (fs::metadata(fd), target.file_name()) else {
        return false;
    };
    if !meta.file_type().is_char_device() {
        return false;
    }
    let dev = meta.rdev();
    let id = format!("{}:{}", libc::major(dev), libc::minor(dev));
    let attr = gpu.sysfs_device_path.join("drm").join(name).join("dev");
    read_trimmed_sysfs(&attr).as_deref() == Some(id.as_str())
}

fn scan(
    root: &Path,
    active: &[GpuDeviceInfo],
    mut limit: Limits,
    matches: impl Fn(&Path, &Path, &GpuDeviceInfo) -> bool,
) -> Option<Samples> {
    let mut targets = HashMap::new();
    for gpu in active {
        if !may_poll(&gpu.sysfs_device_path) {
            continue;
        }
        let card = PathBuf::from("/dev/dri").join(&gpu.card_name);
        targets.insert(card, gpu);
        if let Some(render) = &gpu.render_node {
            targets.insert(render.clone(), gpu);
        }
    }
    let mut samples = Samples::new();
    if targets.is_empty() {
        return Some(samples);
    }

    let mut rejected = HashSet::new();
    let mut buffer = Vec::with_capacity(1024);
    for task in fs::read_dir(root).ok()? {
        limit.entries = limit.entries.checked_sub(1)?;
        let task = task.ok()?;
        if !task
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            continue;
        }
        // /proc/<pid>/fd is already empty or absent for a zombie. Avoid
        // opening every process's cmdline to guess whether it has files.
        let base = task.path();
        let Ok(files) = fs::read_dir(base.join("fd")) else {
            // Kernel threads, short-lived tasks and other security domains
            // may not expose file descriptors to an unprivileged process.
            continue;
        };
        let mut local = limit.per_process;
        for descriptor in files {
            local = local.checked_sub(1)?;
            limit.descriptors = limit.descriptors.checked_sub(1)?;
            let descriptor = descriptor.ok()?;
            let fd = descriptor.path();
            let Ok(path) = fs::read_link(&fd) else {
                continue;
            };
            let Some(&gpu) = targets.get(&path) else {
                continue;
            };
            if rejected.contains(&gpu.pci_bdf) {
                continue;
            }
            limit.counters = limit.counters.checked_sub(1)?;
            let info = base.join("fdinfo").join(descriptor.file_name());
            // Reading xe fdinfo can acquire a runtime power reference.
            // Check immediately before the read, even after inventory.
            let valid = matches(&fd, &path, gpu)
                && may_poll(&gpu.sysfs_device_path)
                && read_counter(&info, &mut limit.bytes, &mut buffer)?
                && fs::read_link(&fd).as_ref().ok() == Some(&path)
                && matches(&fd, &path, gpu)
                && std::str::from_utf8(&buffer)
                    .is_ok_and(|text| parse_single_drm_fdinfo(text, &gpu.pci_bdf, &mut samples));
            if !valid {
                samples.remove(&gpu.pci_bdf);
                rejected.insert(gpu.pci_bdf.clone());
            }
        }
    }
    Some(samples)
}

// None stops the entire walk. False rejects just this device's snapshot.
// Read one extra byte to catch truncation, even on zero-size procfs files.
fn read_counter(path: &Path, remaining: &mut usize, buffer: &mut Vec<u8>) -> Option<bool> {
    if *remaining == 0 {
        return None;
    }
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
    else {
        return Some(false);
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Some(false);
    }
    let cap = (*remaining).min(MAX_FDINFO_BYTES);
    buffer.clear();
    let read = file.take((cap + 1) as u64).read_to_end(buffer);
    *remaining = remaining.checked_sub(buffer.len())?;
    Some(read.is_ok() && !buffer.is_empty() && buffer.len() <= cap)
}

#[cfg(test)]
mod tests;
