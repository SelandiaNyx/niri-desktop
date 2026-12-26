//! Error types, zeroized password wrapper, triple-buffered `wl_shm` slot allocation, and
//! per-output `ext_session_lock_surface_v1` wrapper for `wayland_locker`.

use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr;
use std::time::Duration;

use niridesk_wayland::official::ext_session_lock_v1::ext_session_lock_surface_v1::ExtSessionLockSurfaceV1;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use thiserror::Error;
use wayland_client::QueueHandle;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool, wl_surface};

use super::state::LockerState;
use crate::media_status::MediaHitTargets;
use crate::renderer::BackdropCache;
use crate::security::LockAuthError;

pub(super) const SHAKE_DURATION: Duration = Duration::from_millis(380);
pub(super) const ERROR_BANNER_DURATION: Duration = Duration::from_millis(3200);
pub(super) const LINUX_BTN_LEFT: u32 = 0x110;

#[derive(Debug, Error)]
pub enum SessionLockError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("compositor denied session lock (`ext_session_lock_v1.finished` before `locked`)")]
    LockRejectedByCompositor,

    #[error("failed to initialize libxkbcommon keyboard context")]
    XkbInitFailed,

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),
}

pub(super) struct ShmBufferSlot {
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) byte_len: usize,
    pub(super) mmap_ptr: *mut u8,
    pub(super) _fd: OwnedFd,
    pub(super) pool: wl_shm_pool::WlShmPool,
    pub(super) buffer: wl_buffer::WlBuffer,
    pub(super) busy: bool,
}

impl ShmBufferSlot {
    pub(super) fn allocate(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<LockerState>,
        output_name: u32,
        slot_idx: usize,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let (stride, byte_len, pool_size) = checked_shm_layout(width, height)?;

        // SAFETY: `memfd_create` creates an anonymous RAM-backed file with `MFD_CLOEXEC` and
        // `MFD_ALLOW_SEALING` so we can lock down buffer resizing (`SIGBUS` defense).
        let raw_fd = unsafe {
            libc::memfd_create(
                c"niridesk-lock-shm".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_fd` is a fresh owned descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        let file_len = libc::off_t::try_from(byte_len).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "SHM buffer length exceeds off_t")
        })?;
        // SAFETY: `fd` is a valid owned memfd created above and `file_len` fits in `off_t` (> 0).
        if unsafe { libc::ftruncate(fd.as_raw_fd(), file_len) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // Seal against shrink/grow (never `F_SEAL_WRITE` because we re-render frames into this
        // writable `MAP_SHARED` triple-buffer slot without reallocating on every redraw).
        // SAFETY: `fd` was created with `MFD_ALLOW_SEALING` and is not resized after `ftruncate`.
        if unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `fd` is valid and sealed at `byte_len > 0` bytes; `ptr::null_mut()` lets the
        // kernel select an aligned mapping address for zero-copy Cairo ARGB8888 rendering.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                byte_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED || ptr.is_null() {
            return Err(io::Error::last_os_error());
        }

        let pool = shm.create_pool(fd.as_fd(), pool_size, qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
            qh,
            (output_name, slot_idx),
        );

        Ok(Self {
            width,
            height,
            byte_len,
            mmap_ptr: ptr.cast::<u8>(),
            _fd: fd,
            pool,
            buffer,
            busy: false,
        })
    }

    pub(super) fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `self.mmap_ptr` is mapped `PROT_READ | PROT_WRITE` for `self.byte_len` bytes,
        // and we only mutate slots whose `self.busy == false`.
        unsafe { std::slice::from_raw_parts_mut(self.mmap_ptr, self.byte_len) }
    }
}

impl Drop for ShmBufferSlot {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        if !self.mmap_ptr.is_null() && self.byte_len > 0 {
            // SAFETY: `mmap_ptr` and `byte_len` came from `libc::mmap` in `allocate`.
            unsafe {
                let _ = libc::munmap(self.mmap_ptr.cast::<libc::c_void>(), self.byte_len);
            }
            self.mmap_ptr = ptr::null_mut();
        }
    }
}

pub(super) struct LockedOutputSurface {
    pub(super) output: wl_output::WlOutput,
    pub(super) wl_surface: wl_surface::WlSurface,
    pub(super) lock_surface: ExtSessionLockSurfaceV1,
    pub(super) viewport: Option<WpViewport>,
    pub(super) fractional_scale: Option<WpFractionalScaleV1>,
    pub(super) logical_width: u32,
    pub(super) logical_height: u32,
    pub(super) buffer_scale_int: i32,
    pub(super) preferred_scale_120: Option<u32>,
    pub(super) configured: bool,
    pub(super) deferred_redraw: bool,
    pub(super) slots: [Option<ShmBufferSlot>; 3],
    pub(super) backdrop: Option<BackdropCache>,
    pub(super) media_hit_targets: Option<MediaHitTargets>,
    pub(super) proxies_destroyed: bool,
}

impl LockedOutputSurface {
    pub(super) fn physical_dimensions(&self) -> (i32, i32, f64) {
        compute_physical_dimensions(
            self.logical_width,
            self.logical_height,
            self.buffer_scale_int,
            self.preferred_scale_120,
            self.viewport.is_some(),
        )
    }

    pub(super) fn logical_to_physical_point(&self, lx: f64, ly: f64) -> (f64, f64) {
        let (pw, ph, _) = self.physical_dimensions();
        let lw = f64::from(self.logical_width.max(1));
        let lh = f64::from(self.logical_height.max(1));
        (lx * (f64::from(pw) / lw), ly * (f64::from(ph) / lh))
    }

    pub(super) fn destroy_proxies(&mut self) {
        if self.proxies_destroyed {
            return;
        }
        self.proxies_destroyed = true;
        self.slots = [None, None, None];
        self.backdrop = None;
        self.lock_surface.destroy();
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.wl_surface.destroy();
        if wayland_client::Proxy::version(&self.output) >= 3 {
            self.output.release();
        }
    }

    pub(super) fn destroy_all(mut self) {
        self.destroy_proxies();
    }
}

impl Drop for LockedOutputSurface {
    fn drop(&mut self) {
        self.destroy_proxies();
    }
}

pub(super) enum PamResultMsg {
    Authenticated,
    Rejected(LockAuthError),
}


pub(super) struct ZeroizeVecOnDrop(pub(super) Vec<u8>);

impl Drop for ZeroizeVecOnDrop {
    fn drop(&mut self) {
        crate::security::volatile_zeroize(&mut self.0);
    }
}


pub(super) fn select_free_buffer_slot(slots: &[Option<ShmBufferSlot>; 3]) -> Option<usize> {
    let flags = [
        slots[0].as_ref().is_some_and(|b| b.busy),
        slots[1].as_ref().is_some_and(|b| b.busy),
        slots[2].as_ref().is_some_and(|b| b.busy),
    ];
    select_free_slot_from_flags(&flags)
}

/// Validate SHM buffer dimensions and compute `(stride, byte_len, pool_size_i32)` without
/// overflow or negative casts.
pub(super) fn checked_shm_layout(width: i32, height: i32) -> io::Result<(i32, usize, i32)> {
    if width <= 0 || height <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SHM dimensions must be positive",
        ));
    }
    let stride = width
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM stride overflow"))?;
    let stride_usize = usize::try_from(stride)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "SHM stride negative"))?;
    let height_usize = usize::try_from(height)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "SHM height negative"))?;
    let byte_len = stride_usize
        .checked_mul(height_usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM size overflow"))?;
    if byte_len == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "SHM buffer length must be positive",
        ));
    }
    let pool_size = i32::try_from(byte_len).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "SHM pool size exceeds i32::MAX")
    })?;
    Ok((stride, byte_len, pool_size))
}

/// Compute clamped physical `(width, height, scale_factor)` without integer overflow or
/// negative `i32` casts even for hostile compositor `configure` / `preferred_scale` events.
pub(super) fn compute_physical_dimensions(
    logical_width: u32,
    logical_height: u32,
    buffer_scale_int: i32,
    preferred_scale_120: Option<u32>,
    has_viewport: bool,
) -> (i32, i32, f64) {
    let lw = logical_width.max(1);
    let lh = logical_height.max(1);

    if has_viewport
        && let Some(scale_120) = preferred_scale_120
        && scale_120 > 0
    {
        let pw = (u64::from(lw)
            .saturating_mul(u64::from(scale_120))
            .saturating_add(60)
            / 120)
            .clamp(1, i32::MAX as u64) as i32;
        let ph = (u64::from(lh)
            .saturating_mul(u64::from(scale_120))
            .saturating_add(60)
            / 120)
            .clamp(1, i32::MAX as u64) as i32;
        let factor = f64::from(scale_120) / 120.0;
        return (pw, ph, factor);
    }

    let s = buffer_scale_int.clamp(1, 4);
    let pw = i32::try_from(lw).unwrap_or(i32::MAX).saturating_mul(s).max(1);
    let ph = i32::try_from(lh).unwrap_or(i32::MAX).saturating_mul(s).max(1);
    (pw, ph, f64::from(s))
}

pub(super) fn select_free_slot_from_flags(busy_flags: &[bool]) -> Option<usize> {
    busy_flags.iter().position(|&busy| !busy)
}

