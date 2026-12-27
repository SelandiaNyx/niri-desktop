//! Shared configuration/error types, zeroized buffers, worker channel messages, triple-buffered
//! `wl_shm` slot allocation, and per-output surface wrapper for `wayland_greeter`.

use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr;
use std::time::Duration;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_lock::security::volatile_zeroize;
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_v1::WpFractionalScaleV1;
use niridesk_wayland::official::wp_viewporter::wp_viewport::WpViewport;
use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_surface_v1::ZwlrLayerSurfaceV1;
use thiserror::Error;
use wayland_client::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel,
};

use super::state::GreeterState;
use crate::ipc::AuthMessageType;
use crate::renderer::{GreeterBackdropCache, GreeterHitMap};
use crate::session::{DesktopSession, LoginUser};

pub(super) const SHAKE_DURATION: Duration = Duration::from_millis(380);
pub(super) const ERROR_BANNER_DURATION: Duration = Duration::from_millis(4200);
pub(super) const POWER_CONFIRM_TIMEOUT: Duration = Duration::from_secs(6);
/// Refresh `/sys/class/power_supply` every 30s on idle ticks without spawning a daemon thread
/// or touching the authentication / password hot path.
pub(super) const BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(30);

pub(super) const EVDEV_KEY_TAB: u32 = 15;
pub(super) const EVDEV_KEY_F2: u32 = 60;
pub(super) const EVDEV_KEY_F3: u32 = 61;
pub(super) const EVDEV_KEY_F11: u32 = 87;
pub(super) const EVDEV_KEY_F12: u32 = 88;
pub(super) const EVDEV_KEY_UP: u32 = 103;
pub(super) const EVDEV_KEY_DOWN: u32 = 108;
pub(super) const BTN_LEFT: u32 = 0x110;

/// Startup configuration for the live native Wayland greeter loop.
#[derive(Debug, Clone)]
pub struct GreeterRunConfig {
    pub theme: ResolvedTheme,
    pub wallpaper_path: Option<PathBuf>,
    pub locale: UiLocale,
    pub users: Vec<LoginUser>,
    pub initial_user_idx: usize,
    pub sessions: Vec<DesktopSession>,
    pub initial_session_idx: usize,
    pub greetd_sock_override: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum WaylandGreeterError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland wire error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("compositor provides neither zwlr_layer_shell_v1 nor xdg_wm_base")]
    MissingShellProtocol,

    #[error("failed to initialize libxkbcommon keyboard context")]
    XkbInitFailed,

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),
}

pub(super) struct ZeroizeVecOnDrop(pub(super) Vec<u8>);

impl Drop for ZeroizeVecOnDrop {
    fn drop(&mut self) {
        volatile_zeroize(&mut self.0);
    }
}

pub(super) enum WorkerCmd {
    BeginLogin {
        username: String,
        secret: ZeroizeVecOnDrop,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    AnswerChallenge {
        secret: ZeroizeVecOnDrop,
        cmd: Vec<String>,
        env: Vec<String>,
    },
    Cancel,
    Stop,
}

pub(super) enum WorkerEvent {
    NeedsPrompt {
        prompt_type: AuthMessageType,
        prompt: String,
        banner: Option<String>,
    },
    SessionStarted,
    Failed {
        description: String,
    },
}

pub(super) struct ActivePamChallenge {
    pub(super) prompt_type: AuthMessageType,
    pub(super) prompt: String,
    pub(super) banner: Option<String>,
    pub(super) visible_text: String,
}

impl ActivePamChallenge {
    /// Volatile-zeroize `visible_text` in place and reset length to zero.
    pub(super) fn wipe_visible_text(&mut self) {
        // SAFETY: `volatile_zeroize` overwrites every byte with `0x00` (valid UTF-8 ASCII NUL),
        // and `clear()` immediately resets length to `0` before returning.
        unsafe {
            volatile_zeroize(self.visible_text.as_bytes_mut());
        }
        self.visible_text.clear();
    }
}

impl Drop for ActivePamChallenge {
    fn drop(&mut self) {
        self.wipe_visible_text();
    }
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
        qh: &QueueHandle<GreeterState>,
        output_name: u32,
        slot_idx: usize,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM stride overflow"))?;
        let byte_len = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "SHM size overflow"))?;

        // SAFETY: `memfd_create` creates an anonymous RAM-backed file with `MFD_CLOEXEC` and
        // `MFD_ALLOW_SEALING` so buffer size is sealed against `SIGBUS`.
        let raw_fd = unsafe {
            libc::memfd_create(
                c"niridesk-greeter-shm".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw_fd` is a fresh owned descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: Size anonymous SHM file to exact `byte_len`.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), byte_len as libc::off_t) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // Seal against shrink/grow (never `F_SEAL_WRITE` because we repaint into this writable
        // `MAP_SHARED` triple-buffer slot without reallocating on every redraw).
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

        // SAFETY: Map writable shared memory for zero-copy Cairo ARGB8888 rendering.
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

        let pool = shm.create_pool(fd.as_fd(), byte_len as i32, qh, ());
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

pub(super) enum ShellSurfaceRole {
    Layer {
        output: wl_output::WlOutput,
        layer_surface: ZwlrLayerSurfaceV1,
    },
    Xdg {
        xdg_surface: XdgSurface,
        xdg_toplevel: XdgToplevel,
        pending_width: u32,
        pending_height: u32,
    },
}

pub(super) struct GreeterOutputSurface {
    pub(super) wl_surface: wl_surface::WlSurface,
    pub(super) role: ShellSurfaceRole,
    pub(super) viewport: Option<WpViewport>,
    pub(super) fractional_scale: Option<WpFractionalScaleV1>,
    pub(super) logical_width: u32,
    pub(super) logical_height: u32,
    pub(super) buffer_scale_int: i32,
    pub(super) preferred_scale_120: Option<u32>,
    pub(super) configured: bool,
    pub(super) deferred_redraw: bool,
    pub(super) slots: [Option<ShmBufferSlot>; 3],
    pub(super) backdrop: Option<GreeterBackdropCache>,
    pub(super) last_hit_map: GreeterHitMap,
    pub(super) proxies_destroyed: bool,
}

impl GreeterOutputSurface {
    pub(super) fn physical_dimensions(&self) -> (i32, i32, f64) {
        let lw = self.logical_width.max(1);
        let lh = self.logical_height.max(1);

        if let (Some(scale_120), Some(_)) = (self.preferred_scale_120, &self.viewport)
            && scale_120 > 0
        {
            let pw = ((u64::from(lw) * u64::from(scale_120) + 60) / 120).max(1) as i32;
            let ph = ((u64::from(lh) * u64::from(scale_120) + 60) / 120).max(1) as i32;
            let factor = f64::from(scale_120) / 120.0;
            return (pw, ph, factor);
        }

        let s = self.buffer_scale_int.clamp(1, 4);
        ((lw as i32) * s, (lh as i32) * s, f64::from(s))
    }

    pub(super) fn logical_to_physical(&self, lx: f64, ly: f64) -> (f64, f64) {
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
        match &self.role {
            ShellSurfaceRole::Layer {
                output,
                layer_surface,
            } => {
                layer_surface.destroy();
                if Proxy::version(output) >= 3 {
                    output.release();
                }
            }
            ShellSurfaceRole::Xdg {
                xdg_surface,
                xdg_toplevel,
                ..
            } => {
                xdg_toplevel.destroy();
                xdg_surface.destroy();
            }
        }
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.wl_surface.destroy();
    }
}

impl Drop for GreeterOutputSurface {
    fn drop(&mut self) {
        self.destroy_proxies();
    }
}



pub(super) fn select_free_buffer_slot(slots: &[Option<ShmBufferSlot>; 3]) -> Option<usize> {
    slots
        .iter()
        .position(|slot| !slot.as_ref().is_some_and(|b| b.busy))
}

