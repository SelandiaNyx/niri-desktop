//! Intel `xe` DRM VRAM telemetry via unprivileged `DRM_IOCTL_XE_DEVICE_QUERY` ioctl pair.
//!
//! Safety invariants:
//! - Callers must ensure the target device is not runtime-suspended (D3cold) before opening
//!   its render node.
//! - Opens the DRM render node read-only with `O_CLOEXEC | O_NONBLOCK` (no `O_NOFOLLOW`) and
//!   releases the file descriptor deterministically via `FdGuard`.

use std::ffi::CString;
use std::io;
use std::mem::{align_of, size_of};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::hardware::types::HardwareError;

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

    // Ensure the opened render node is a character device before issuing a driver-specific ioctl.
    // SAFETY: `libc::stat` is a plain C struct safe to zero-initialize before `fstat`.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open FD owned exclusively by `_guard` and `st` is valid writable storage.
    if unsafe { libc::fstat(fd, &raw mut st) } != 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFCHR {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "DRM render node is not a character device",
            ),
        });
    }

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

    let effective_len = usize::try_from(query.size).unwrap_or(byte_len).min(byte_len);
    if effective_len < 8 {
        return Ok((0, 0, 0));
    }

    let raw_bytes: &[u8] =
        // SAFETY: `aligned_buf` is initialized `u64` storage of `>= byte_len >= effective_len` bytes.
        unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<u8>(), effective_len) };

    Ok(parse_xe_mem_regions(raw_bytes))
}
