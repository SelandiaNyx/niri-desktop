//! RAII `memfd_create` + `mmap` shared-memory buffer and Wayland protocol `Dispatch` state
//! for `zwlr_screencopy_manager_v1`, `wl_output`, and `zxdg_output_v1`.
//!
//! - **Owns**: `ShmBufferMem`, `OutputRecord`, `ShmBufferOffer`, `ActiveFrameState`,
//!   `ScreencopyState`, and all `wayland_client::Dispatch` impls.
//! - **Does NOT own**: Live connection setup or capture orchestration (`client`).
//! - **Safety invariants**: Every `unsafe` FFI call (`memfd_create`, `OwnedFd::from_raw_fd`,
//!   `ftruncate`, `fcntl`, `mmap`, `slice::from_raw_parts`, `munmap`) carries an explicit
//!   `// SAFETY:` proof and guarantees sealed non-shrinking SHM lifetime until `munmap` on drop.

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr;

use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};

use super::types::{MAX_SCREENCOPY_BYTES, OutputInfo, OutputTransform, ShmPixelFormat};
use crate::official::zxdg_output_v1::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use crate::wlr::zwlr_screencopy_v1::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

// ============================================================================
// Safe RAII `memfd_create` + `mmap` Shared Memory Buffer
// ============================================================================

pub(super) struct ShmBufferMem {
    fd: OwnedFd,
    ptr: *mut libc::c_void,
    len: usize,
}

impl ShmBufferMem {
    pub(super) fn allocate(name: &CStr, len: usize) -> io::Result<Self> {
        if len == 0 || len > MAX_SCREENCOPY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid shm allocation length {len}"),
            ));
        }

        // SAFETY: `name` is a valid NUL-terminated C string; `MFD_CLOEXEC | MFD_ALLOW_SEALING`
        // prevents FD leaks and lets us seal buffer dimensions against `SIGBUS`.
        let raw_fd = unsafe {
            libc::memfd_create(
                name.as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if raw_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `memfd_create` returned a fresh valid file descriptor owned by `fd`.
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        // SAFETY: `fd` is a valid writable memfd and `len` fits in `off_t`.
        let rc = unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        // Seal against shrink/grow (never `F_SEAL_WRITE` because the compositor writes the
        // captured framebuffer into this SHM pool during `zwlr_screencopy_frame_v1.copy`).
        // SAFETY: `fd` was created with `MFD_ALLOW_SEALING`.
        let seal_rc = unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL,
            )
        };
        if seal_rc < 0 {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: Mapping `len` bytes of our freshly sized `memfd` with `MAP_SHARED`.
        let mapped = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if mapped == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            fd,
            ptr: mapped,
            len,
        })
    }

    pub(super) fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub(super) fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.ptr` points to `self.len` valid readable bytes owned by this `MAP_SHARED` mapping.
        unsafe { std::slice::from_raw_parts(self.ptr.cast::<u8>(), self.len) }
    }
}

impl Drop for ShmBufferMem {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            // SAFETY: `self.ptr` and `self.len` came directly from `libc::mmap` in `allocate`.
            unsafe {
                let _ = libc::munmap(self.ptr, self.len);
            }
        }
    }
}

// ============================================================================
// Live Wayland `zwlr_screencopy_manager_v1` State & Dispatch
// ============================================================================

pub(super) struct OutputRecord {
    pub global_name: u32,
    pub wl_output: wl_output::WlOutput,
    pub xdg_output: Option<ZxdgOutputV1>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub wl_x: i32,
    pub wl_y: i32,
    pub logical_x: Option<i32>,
    pub logical_y: Option<i32>,
    pub logical_w: Option<u32>,
    pub logical_h: Option<u32>,
    pub physical_w: u32,
    pub physical_h: u32,
    pub integer_scale: i32,
    pub transform: OutputTransform,
}

impl OutputRecord {
    fn new(global_name: u32, wl_output: wl_output::WlOutput) -> Self {
        Self {
            global_name,
            wl_output,
            xdg_output: None,
            name: None,
            description: None,
            wl_x: 0,
            wl_y: 0,
            logical_x: None,
            logical_y: None,
            logical_w: None,
            logical_h: None,
            physical_w: 0,
            physical_h: 0,
            integer_scale: 1,
            transform: OutputTransform::Normal,
        }
    }

    pub(super) fn to_info(&self) -> OutputInfo {
        let int_scale = self.integer_scale.max(1);
        let (oriented_phys_w, oriented_phys_h) = if self.transform.swaps_dimensions() {
            (self.physical_h, self.physical_w)
        } else {
            (self.physical_w, self.physical_h)
        };
        let logical_w = self
            .logical_w
            .filter(|&w| w > 0)
            .unwrap_or_else(|| (oriented_phys_w / int_scale as u32).max(1));
        let logical_h = self
            .logical_h
            .filter(|&h| h > 0)
            .unwrap_or_else(|| (oriented_phys_h / int_scale as u32).max(1));

        let scale = if oriented_phys_w > 0 && logical_w > 0 {
            f64::from(oriented_phys_w) / f64::from(logical_w)
        } else {
            f64::from(int_scale)
        };

        OutputInfo {
            global_name: self.global_name,
            name: self
                .name
                .clone()
                .unwrap_or_else(|| format!("wl_output-{}", self.global_name)),
            description: self.description.clone().unwrap_or_default(),
            logical_x: self.logical_x.unwrap_or(self.wl_x),
            logical_y: self.logical_y.unwrap_or(self.wl_y),
            logical_width: logical_w,
            logical_height: logical_h,
            physical_width: self.physical_w,
            physical_height: self.physical_h,
            scale,
            integer_scale: int_scale,
            transform: self.transform,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ShmBufferOffer {
    pub format: ShmPixelFormat,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

#[derive(Debug, Default)]
pub(super) struct ActiveFrameState {
    pub best_offer: Option<ShmBufferOffer>,
    pub buffer_done: bool,
    pub y_invert: bool,
    pub ready: bool,
    pub failed: bool,
}

pub(super) struct ScreencopyState {
    pub shm: Option<wl_shm::WlShm>,
    pub shm_global_name: Option<u32>,
    pub screencopy_manager: Option<ZwlrScreencopyManagerV1>,
    pub screencopy_global_name: Option<u32>,
    pub screencopy_version: u32,
    pub xdg_output_manager: Option<ZxdgOutputManagerV1>,
    pub xdg_output_global_name: Option<u32>,
    pub outputs: BTreeMap<u32, OutputRecord>,
    pub active_capture_output_global: Option<u32>,
    pub frame: ActiveFrameState,
}

impl ScreencopyState {
    pub(super) fn new() -> Self {
        Self {
            shm: None,
            shm_global_name: None,
            screencopy_manager: None,
            screencopy_global_name: None,
            screencopy_version: 0,
            xdg_output_manager: None,
            xdg_output_global_name: None,
            outputs: BTreeMap::new(),
            active_capture_output_global: None,
            frame: ActiveFrameState::default(),
        }
    }

    fn handle_global_remove(&mut self, name: u32) {
        if let Some(rec) = self.outputs.remove(&name) {
            if let Some(xdg) = rec.xdg_output {
                xdg.destroy();
            }
            if rec.wl_output.version() >= 3 {
                rec.wl_output.release();
            }
            if self.active_capture_output_global == Some(name) {
                self.frame.failed = true;
            }
        }
        if self.shm_global_name == Some(name) {
            self.shm_global_name = None;
            self.shm = None;
            self.frame.failed = true;
        }
        if self.screencopy_global_name == Some(name) {
            self.screencopy_global_name = None;
            self.screencopy_version = 0;
            if let Some(mgr) = self.screencopy_manager.take() {
                mgr.destroy();
            }
            self.frame.failed = true;
        }
        if self.xdg_output_global_name == Some(name) {
            self.xdg_output_global_name = None;
            if let Some(mgr) = self.xdg_output_manager.take() {
                mgr.destroy();
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ScreencopyState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_shm" if state.shm.is_none() => {
                    state.shm_global_name = Some(name);
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_screencopy_manager_v1" if state.screencopy_manager.is_none() => {
                    let bound_ver = version.min(3);
                    state.screencopy_global_name = Some(name);
                    state.screencopy_version = bound_ver;
                    state.screencopy_manager =
                        Some(registry.bind::<ZwlrScreencopyManagerV1, _, _>(
                            name,
                            bound_ver,
                            qh,
                            (),
                        ));
                }
                "zxdg_output_manager_v1" if state.xdg_output_manager.is_none() => {
                    state.xdg_output_global_name = Some(name);
                    state.xdg_output_manager = Some(registry.bind::<ZxdgOutputManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    state.outputs.insert(name, OutputRecord::new(name, output));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                state.handle_global_remove(name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        &global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(rec) = state.outputs.get_mut(&global_name) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                rec.wl_x = x;
                rec.wl_y = y;
                rec.transform = OutputTransform::from_wl_transform(transform);
            }
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } => {
                let is_current = matches!(flags, WEnum::Value(f) if f.contains(wl_output::Mode::Current));
                if is_current || (rec.physical_w == 0 && rec.physical_h == 0) {
                    rec.physical_w = width.max(0) as u32;
                    rec.physical_h = height.max(0) as u32;
                }
            }
            wl_output::Event::Scale { factor } => {
                rec.integer_scale = factor.max(1);
            }
            wl_output::Event::Name { name } => {
                rec.name = Some(name);
            }
            wl_output::Event::Description { description } => {
                rec.description = Some(description);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        &global_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(rec) = state.outputs.get_mut(&global_name) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                rec.logical_x = Some(x);
                rec.logical_y = Some(y);
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                if width > 0 && height > 0 {
                    rec.logical_w = Some(width as u32);
                    rec.logical_h = Some(height as u32);
                }
            }
            zxdg_output_v1::Event::Name { name } if rec.name.is_none() => {
                rec.name = Some(name);
            }
            zxdg_output_v1::Event::Description { description } if rec.description.is_none() => {
                rec.description = Some(description);
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let Some(parsed) = ShmPixelFormat::from_wl_shm(format) {
                    let offer = ShmBufferOffer {
                        format: parsed,
                        width,
                        height,
                        stride,
                    };
                    let replace = state
                        .frame
                        .best_offer
                        .is_none_or(|prev| offer.format.preference_rank() > prev.format.preference_rank());
                    if replace {
                        state.frame.best_offer = Some(offer);
                    }
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.frame.buffer_done = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                state.frame.y_invert = match flags {
                    WEnum::Value(f) => f.contains(zwlr_screencopy_frame_v1::Flags::YInvert),
                    WEnum::Unknown(raw) => (raw & 1) != 0,
                };
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                state.frame.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.frame.failed = true;
            }
            _ => {}
        }
    }
}

delegate_noop!(ScreencopyState: ignore wl_shm::WlShm);
delegate_noop!(ScreencopyState: wl_shm_pool::WlShmPool);
delegate_noop!(ScreencopyState: ignore wl_buffer::WlBuffer);
delegate_noop!(ScreencopyState: ZwlrScreencopyManagerV1);
delegate_noop!(ScreencopyState: ZxdgOutputManagerV1);
