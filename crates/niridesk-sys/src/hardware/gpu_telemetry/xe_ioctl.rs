//! Intel `xe` DRM VRAM telemetry via unprivileged `DRM_IOCTL_XE_DEVICE_QUERY` ioctl pair.
//!
//! Safety invariants:
//! - Callers must ensure the target device is not runtime-suspended (D3cold) before opening
//!   its render node.
//! - Opens the DRM render node read-only with `O_CLOEXEC | O_NONBLOCK` (no `O_NOFOLLOW`) and
//!   releases the file descriptor deterministically via `FdGuard`.

use std::ffi::CString;
use std::io;
use std::mem::size_of;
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
