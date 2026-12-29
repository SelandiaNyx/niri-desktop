//! Intel `xe` DRM VRAM telemetry via unprivileged `DRM_IOCTL_XE_DEVICE_QUERY` ioctl pair.
//!
//! Restrict opens to a real xe render node matching the bound sysfs device,
//! power policy and dev_t. Check before and after open. Do not accept an
//! arbitrary character device or a by-path link for a driver-specific ioctl.

use crate::hardware::{gpu_power::may_poll, types::HardwareError};
use std::{
    fs, io,
    mem::{align_of, size_of},
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
};

pub const DRM_IOCTL_XE_DEVICE_QUERY: libc::c_ulong = 0xc028_6440;
pub const DRM_XE_DEVICE_QUERY_MEM_REGIONS: u32 = 1;
pub const DRM_XE_MEM_REGION_CLASS_SYSMEM: u16 = 0;
pub const DRM_XE_MEM_REGION_CLASS_VRAM: u16 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::hardware) struct DrmXeDeviceQuery {
    extensions: u64,
    query: u32,
    size: u32,
    data: u64,
    reserved: [u64; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::hardware) struct DrmXeMemRegion {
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
const _: () = assert!(align_of::<DrmXeDeviceQuery>() == 8);
const _: () = assert!(size_of::<DrmXeMemRegion>() == 88);
const _: () = assert!(align_of::<DrmXeMemRegion>() == 8);

/// Parse a `drm_xe_query_mem_regions` payload buffer with checked offset math and saturating sums.
pub(in crate::hardware) fn parse_xe_mem_regions(raw_bytes: &[u8]) -> (u64, u64, u64) {
    let Some(head) = raw_bytes.get(..4) else {
        return (0, 0, 0);
    };
    if raw_bytes.len() < 8 {
        return (0, 0, 0);
    }
    let num_regions = u32::from_ne_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let region_size = size_of::<DrmXeMemRegion>();
    let max_regions = raw_bytes.len().saturating_sub(8) / region_size;
    let count = num_regions.min(max_regions);

    let mut vram_total = 0_u64;
    let mut vram_used = 0_u64;
    let mut sysmem_used = 0_u64;

    for idx in 0..count {
        let Some(offset) = idx.checked_mul(region_size).and_then(|o| o.checked_add(8)) else {
            break;
        };
        let Some(end) = offset.checked_add(region_size) else {
            break;
        };
        if end > raw_bytes.len() {
            break;
        }
        // SAFETY: `offset..end` is verified in-bounds within `raw_bytes` and covers exactly
        // `size_of::<DrmXeMemRegion>()` bytes; `read_unaligned` avoids alignment assumptions.
        let reg = unsafe {
            std::ptr::read_unaligned(raw_bytes[offset..end].as_ptr().cast::<DrmXeMemRegion>())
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

    (vram_total, vram_used, sysmem_used)
}

fn verify_node(path: &Path, meta: &fs::Metadata, expected: Option<&Path>) -> io::Result<()> {
    let reject = || io::Error::new(io::ErrorKind::InvalidInput, "unverified xe render node");
    let node = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(reject)?;
    if !meta.file_type().is_char_device()
        || path.parent() != Some(Path::new("/dev/dri"))
        || !node
            .strip_prefix("renderD")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(reject());
    }
    let drm = Path::new("/sys/class/drm").join(node);
    let device = fs::canonicalize(drm.join("device"))?;
    if let Some(expected) = expected
        && fs::canonicalize(expected)? != device
    {
        return Err(reject());
    }
    let dev = meta.rdev();
    let id = format!("{}:{}", libc::major(dev), libc::minor(dev));
    if super::super::types::read_trimmed_sysfs(&drm.join("dev")).as_deref() != Some(id.as_str())
        || fs::read_link(device.join("driver"))?.file_name() != Some(std::ffi::OsStr::new("xe"))
        || !may_poll(&device)
    {
        return Err(reject());
    }
    Ok(())
}

/// Only vetted xe render nodes are eligible. Keep the public API for
/// direct callers, while inventory consumers also supply their device.
pub fn query_xe_vram_ioctl(
    render_node: impl AsRef<Path>,
) -> Result<(u64, u64, u64), HardwareError> {
    query_device(render_node.as_ref(), None)
}

pub(crate) fn query_xe_gpu(gpu: &crate::hardware::GpuDeviceInfo) -> Option<(u64, u64, u64)> {
    query_device(gpu.render_node.as_deref()?, Some(&gpu.sysfs_device_path)).ok()
}

fn query_device(path: &Path, expected: Option<&Path>) -> Result<(u64, u64, u64), HardwareError> {
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid NUL in render node path",
        )
        .into());
    }
    let err = |source| HardwareError::XeIoctl {
        device: path.to_path_buf(),
        source,
    };
    let before = fs::symlink_metadata(path).map_err(err)?;
    verify_node(path, &before, expected).map_err(err)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY)
        .open(path)
        .map_err(err)?;
    let after = file.metadata().map_err(err)?;
    if (before.dev(), before.ino(), before.rdev()) != (after.dev(), after.ino(), after.rdev()) {
        return Err(err(io::Error::other("render device replaced")));
    }
    verify_node(path, &after, expected).map_err(err)?;
    let fd = file.as_raw_fd();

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
    let byte_len = usize::try_from(query.size).unwrap_or(0);
    if !(8..=65_536).contains(&byte_len) {
        return Ok((0, 0, 0));
    }

    // Allocate 8-byte aligned buffer for `drm_xe_query_mem_regions`.
    let mut aligned_buf = vec![0_u64; byte_len.div_ceil(8)];
    query.data = aligned_buf.as_mut_ptr() as usize as u64;

    // Pass 2: Populate `drm_xe_query_mem_regions` in `aligned_buf`.
    // SAFETY: `aligned_buf` is 8-byte aligned, remains live for the call, and has `>= byte_len`
    // writable bytes matching `query.size`.
    let rc2 = unsafe { libc::ioctl(fd, DRM_IOCTL_XE_DEVICE_QUERY, &raw mut query) };
    if rc2 < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    let effective_len = usize::try_from(query.size)
        .unwrap_or(byte_len)
        .min(byte_len);
    if effective_len < 8 {
        return Ok((0, 0, 0));
    }

    let raw_bytes: &[u8] =
        // SAFETY: `aligned_buf` is initialized `u64` storage of `>= byte_len >= effective_len` bytes.
        unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<u8>(), effective_len) };

    Ok(parse_xe_mem_regions(raw_bytes))
}
