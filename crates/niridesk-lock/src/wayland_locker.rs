//! Pure-Rust Wayland `ext-session-lock-v1` + `wp-fractional-scale-v1` + `wp-viewporter` +
//! double-buffered `wl_shm` (`ARGB8888`) session locker state machine with hotplug safety.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_wayland::clipboard::create_nonblocking_pipe;
use niridesk_wayland::official::ext_session_lock_v1::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use niridesk_wayland::official::wp_fractional_scale_v1::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use niridesk_wayland::official::wp_viewporter::{
    wp_viewport::WpViewport,
    wp_viewporter::WpViewporter,
};
use thiserror::Error;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};

use crate::media_status::{
    LockStatusSnapshot, LockStatusWorker, MediaControlAction, MediaHitTargets,
};
use crate::renderer::{
    AuthVisualState, BackdropCache, LockFrameExtras, LockFrameParams, load_wallpaper_pixbuf,
    render_into_shm_buffer_full, sanitize_pam_error_message,
};
use crate::security::{LockAuthError, SecretPasswordBuffer, authenticate_current_user};
use crate::state_loader::{ClockSnapshot, load_visual_config};
use crate::xkb::{KeyPressAction, XkbKeyboardState};

const SHAKE_DURATION: Duration = Duration::from_millis(380);
const ERROR_BANNER_DURATION: Duration = Duration::from_millis(3200);
const LINUX_BTN_LEFT: u32 = 0x110;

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

struct ShmBufferSlot {
    width: i32,
    height: i32,
    byte_len: usize,
    mmap_ptr: *mut u8,
    _fd: OwnedFd,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    busy: bool,
}

impl ShmBufferSlot {
    fn allocate(
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<LockerState>,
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

        // SAFETY: Size the anonymous SHM file to exact `byte_len`.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), byte_len as libc::off_t) } < 0 {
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

    fn as_mut_slice(&mut self) -> &mut [u8] {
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

struct LockedOutputSurface {
    output: wl_output::WlOutput,
    wl_surface: wl_surface::WlSurface,
    lock_surface: ExtSessionLockSurfaceV1,
    viewport: Option<WpViewport>,
    fractional_scale: Option<WpFractionalScaleV1>,
    logical_width: u32,
    logical_height: u32,
    buffer_scale_int: i32,
    preferred_scale_120: Option<u32>,
    configured: bool,
    deferred_redraw: bool,
    slots: [Option<ShmBufferSlot>; 3],
    backdrop: Option<BackdropCache>,
    media_hit_targets: Option<MediaHitTargets>,
    proxies_destroyed: bool,
}

impl LockedOutputSurface {
    fn physical_dimensions(&self) -> (i32, i32, f64) {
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

    fn logical_to_physical_point(&self, lx: f64, ly: f64) -> (f64, f64) {
        let (pw, ph, _) = self.physical_dimensions();
        let lw = f64::from(self.logical_width.max(1));
        let lh = f64::from(self.logical_height.max(1));
        (lx * (f64::from(pw) / lw), ly * (f64::from(ph) / lh))
    }

    fn destroy_proxies(&mut self) {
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

    fn destroy_all(mut self) {
        self.destroy_proxies();
    }
}

impl Drop for LockedOutputSurface {
    fn drop(&mut self) {
        self.destroy_proxies();
    }
}

enum PamResultMsg {
    Authenticated,
    Rejected(LockAuthError),
}

struct LockerState {
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    decoded_wallpaper: Option<Option<gdk_pixbuf::Pixbuf>>,
    username: String,
    locale: UiLocale,

    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    seat: Option<wl_seat::WlSeat>,
    seat_global_name: Option<u32>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    pointer_output: Option<u32>,
    pointer_logical_pos: (f64, f64),
    hovered_media_btn: Option<MediaControlAction>,
    lock_manager: Option<ExtSessionLockManagerV1>,
    fractional_manager: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,

    session_lock: Option<ExtSessionLockV1>,
    pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    outputs: HashMap<u32, LockedOutputSurface>,

    xkb: XkbKeyboardState,
    password: SecretPasswordBuffer,
    caps_lock_active: bool,
    active_layout_short: Option<String>,
    repeat_rate_hz: i32,
    repeat_delay_ms: i32,
    held_backspace_key: Option<u32>,
    held_backspace_since: Option<Instant>,
    last_backspace_repeat: Option<Instant>,

    is_locked: bool,
    lock_finished: bool,
    unlocked_cleanly: bool,
    verifying: bool,
    verifying_started: Option<Instant>,
    verifying_char_count: usize,
    failed_attempts: u32,
    error_started: Option<Instant>,
    last_error_message: Option<String>,
    start_instant: Instant,
    needs_redraw: bool,

    hide_media: bool,
    status_snapshot: LockStatusSnapshot,
    status_worker: Option<LockStatusWorker>,
    pam_tx: mpsc::Sender<PamResultMsg>,
    pam_wakeup_write: Arc<OwnedFd>,
}

impl Drop for LockerState {
    fn drop(&mut self) {
        self.password.clear();
        self.decoded_wallpaper = None;
        for (_, out) in self.outputs.drain() {
            drop(out);
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if wayland_client::Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
        }
        if let Some(kbd) = self.keyboard.take()
            && wayland_client::Proxy::version(&kbd) >= 3
        {
            kbd.release();
        }
        if let Some(ptr) = self.pointer.take()
            && wayland_client::Proxy::version(&ptr) >= 3
        {
            ptr.release();
        }
        // Drop status worker before tearing down wakeup pipe refcounts.
        self.status_worker = None;
        if let Some(lock) = self.session_lock.take() {
            // Security invariant: NEVER call `unlock_and_destroy` on Drop/abort when PAM did not
            // authenticate; `destroy()` keeps the compositor session locked until re-locked/reaped.
            lock.destroy();
        }
    }
}

struct ZeroizeVecOnDrop(Vec<u8>);

impl Drop for ZeroizeVecOnDrop {
    fn drop(&mut self) {
        crate::security::volatile_zeroize(&mut self.0);
    }
}

impl LockerState {
    fn bind_lock_surface_for_output(
        &mut self,
        output_name: u32,
        output: wl_output::WlOutput,
        qh: &QueueHandle<Self>,
    ) {
        if self.outputs.contains_key(&output_name) {
            return;
        }
        let (Some(comp), Some(session_lock)) = (&self.compositor, &self.session_lock) else {
            self.pending_outputs.push((output_name, output));
            return;
        };

        let wl_surface = comp.create_surface(qh, ());
        let viewport = self
            .viewporter
            .as_ref()
            .map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale = self
            .fractional_manager
            .as_ref()
            .map(|fm| fm.get_fractional_scale(&wl_surface, qh, output_name));

        // Note per `ext-session-lock-v1`: NEVER commit `wl_surface` before `ack_configure`!
        let lock_surface = session_lock.get_lock_surface(&wl_surface, &output, qh, output_name);

        self.outputs.insert(
            output_name,
            LockedOutputSurface {
                output,
                wl_surface,
                lock_surface,
                viewport,
                fractional_scale,
                logical_width: 0,
                logical_height: 0,
                buffer_scale_int: 1,
                preferred_scale_120: None,
                configured: false,
                deferred_redraw: false,
                slots: [None, None, None],
                backdrop: None,
                media_hit_targets: None,
                proxies_destroyed: false,
            },
        );
    }

    fn current_auth_visual_state(&self, now: Instant) -> AuthVisualState {
        if self.verifying {
            let phase = if self.theme.reduced_motion {
                0.5
            } else {
                self.verifying_started
                    .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                    .unwrap_or(0.0)
                    .fract()
            };
            return AuthVisualState::Verifying {
                char_count: self.verifying_char_count,
                spinner_phase: phase,
            };
        }

        if let Some(err_t0) = self.error_started {
            let elapsed = now.saturating_duration_since(err_t0);
            if elapsed < ERROR_BANNER_DURATION {
                let shake = crate::renderer::error_shake_offset_px(
                    elapsed.as_secs_f64(),
                    SHAKE_DURATION.as_secs_f64(),
                    self.theme.reduced_motion,
                );
                return AuthVisualState::Error {
                    failed_attempts: self.failed_attempts,
                    shake_offset_px: shake,
                };
            }
        }

        if !self.password.is_empty() {
            AuthVisualState::Typing {
                char_count: self.password.char_count(),
            }
        } else {
            let breath = if self.theme.reduced_motion {
                0.25
            } else {
                (now.saturating_duration_since(self.start_instant).as_secs_f64() / 3.8).fract()
            };
            AuthVisualState::Idle {
                breath_phase: breath,
            }
        }
    }

    fn is_animating(&self, now: Instant) -> bool {
        if self.verifying {
            return !self.theme.reduced_motion;
        }
        if let Some(err_t0) = self.error_started
            && now.saturating_duration_since(err_t0) < SHAKE_DURATION
            && !self.theme.reduced_motion
        {
            return true;
        }
        false
    }

    fn render_all_configured_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(shm) = self.shm.clone() else {
            return;
        };
        let now = Instant::now();
        let clock = ClockSnapshot::now_for_locale(self.locale);
        let auth_visual = self.current_auth_visual_state(now);

        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for name in keys {
            self.render_single_output(name, &shm, qh, &clock, &auth_visual);
        }
        self.needs_redraw = false;
    }

    fn render_single_output(
        &mut self,
        output_name: u32,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<Self>,
        clock: &ClockSnapshot,
        auth_visual: &AuthVisualState,
    ) {
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };
        if !out.configured || out.logical_width == 0 || out.logical_height == 0 {
            return;
        }

        let (phys_w, phys_h, scale_factor) = out.physical_dimensions();

        // Rebuild cached wallpaper backdrop only if physical output resolution changed,
        // sharing the decoded source `Pixbuf` across all configured outputs.
        let needs_backdrop = out
            .backdrop
            .as_ref()
            .is_none_or(|b| b.dimensions() != (phys_w, phys_h));
        if needs_backdrop {
            if self.decoded_wallpaper.is_none() {
                let pb = self
                    .wallpaper_path
                    .as_deref()
                    .and_then(|p| load_wallpaper_pixbuf(p).ok());
                self.decoded_wallpaper = Some(pb);
            }
            let shared_pb = self.decoded_wallpaper.as_ref().and_then(|o| o.as_ref());
            let Some(out) = self.outputs.get_mut(&output_name) else {
                return;
            };
            match BackdropCache::build_with_pixbuf(
                phys_w,
                phys_h,
                scale_factor,
                &self.theme,
                shared_pb,
            ) {
                Ok(cache) => out.backdrop = Some(cache),
                Err(err) => {
                    tracing::error!(error = %err, "failed to build lockscreen backdrop");
                    return;
                }
            }
        }
        let Some(out) = self.outputs.get_mut(&output_name) else {
            return;
        };

        // Pick a free triple-buffer slot (`0`, `1`, or `2`). If all 3 buffers are still held by
        // the compositor, never overwrite/destroy busy slot 0; defer redraw until `wl_buffer.release`.
        let Some(chosen_idx) = select_free_buffer_slot(&out.slots) else {
            out.deferred_redraw = true;
            self.needs_redraw = true;
            return;
        };
        out.deferred_redraw = false;

        let needs_alloc = out.slots[chosen_idx]
            .as_ref()
            .is_none_or(|s| s.width != phys_w || s.height != phys_h);
        if needs_alloc {
            match ShmBufferSlot::allocate(shm, qh, output_name, chosen_idx, phys_w, phys_h) {
                Ok(slot) => out.slots[chosen_idx] = Some(slot),
                Err(err) => {
                    tracing::error!(error = %err, "failed to allocate Wayland SHM lock buffer");
                    return;
                }
            }
        }

        let (Some(backdrop), Some(slot)) = (&out.backdrop, &mut out.slots[chosen_idx]) else {
            return;
        };

        let params = LockFrameParams {
            theme: &self.theme,
            username: &self.username,
            clock,
            auth_state: auth_visual.clone(),
            caps_lock_active: self.caps_lock_active,
            layout_short_name: self.active_layout_short.as_deref(),
            scale_factor,
            locale: self.locale,
        };
        let active_media = if self.hide_media {
            None
        } else {
            self.status_snapshot.media.as_ref()
        };
        let extras = LockFrameExtras {
            battery: self.status_snapshot.battery.as_ref(),
            media: active_media,
            hovered_media_btn: if self.pointer_output == Some(output_name) {
                self.hovered_media_btn
            } else {
                None
            },
        };

        let targets = match render_into_shm_buffer_full(
            slot.as_mut_slice(),
            backdrop,
            &params,
            self.last_error_message.as_deref(),
            extras,
        ) {
            Ok(t) => t,
            Err(err) => {
                tracing::error!(error = %err, "failed to paint lockscreen SHM buffer");
                return;
            }
        };
        out.media_hit_targets = targets;

        if let Some(vp) = &out.viewport {
            vp.set_destination(out.logical_width as i32, out.logical_height as i32);
            out.wl_surface.set_buffer_scale(1);
        } else {
            out.wl_surface
                .set_buffer_scale(out.buffer_scale_int.clamp(1, 4));
        }

        slot.busy = true;
        out.wl_surface.attach(Some(&slot.buffer), 0, 0);
        out.wl_surface.damage_buffer(0, 0, phys_w, phys_h);
        out.wl_surface.commit();
    }

    fn submit_password(&mut self) {
        if self.verifying || self.password.is_empty() {
            return;
        }
        let char_count = self.password.char_count();
        let mut secret_guard = ZeroizeVecOnDrop(self.password.take_secret_bytes());
        self.error_started = None;
        self.last_error_message = None;
        self.verifying = true;
        self.verifying_started = Some(Instant::now());
        self.verifying_char_count = char_count;
        self.needs_redraw = true;

        let tx = self.pam_tx.clone();
        let wake_fd = Arc::clone(&self.pam_wakeup_write);
        if let Err(err) = thread::Builder::new()
            .name("niridesk-lock-pam".to_string())
            .spawn(move || {
                let res = match authenticate_current_user(&mut secret_guard.0) {
                    Ok(()) => PamResultMsg::Authenticated,
                    Err(err) => PamResultMsg::Rejected(err),
                };
                drop(secret_guard);
                let _ = tx.send(res);
                let one = [1_u8];
                // SAFETY: `wake_fd` is ref-counted via `Arc<OwnedFd>` so it stays valid until after write.
                unsafe {
                    let _ = libc::write(wake_fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
                }
            })
        {
            // Recover immediately so a thread-spawn failure (e.g., EAGAIN / RLIMIT_NPROC) NEVER
            // leaves `self.verifying = true` forever (permanent lockscreen wedge). Note that
            // `secret_guard` was moved into the closure or dropped on `Err`; if spawn failed it
            // stays owned by this scope and is zeroized immediately on return.
            tracing::error!(error = %err, "failed to spawn PAM verification worker thread");
            self.recover_from_pam_spawn_failure(&err);
        }
    }

    /// Reset verifying state and surface a sanitized, single-language error when the PAM worker
    /// thread cannot be spawned so the user can retry unlocking without restarting the session.
    fn recover_from_pam_spawn_failure(&mut self, err: &io::Error) {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        self.error_started = Some(Instant::now());
        let raw = format!("failed to spawn niridesk-lock-pam thread: {}", err.kind());
        self.last_error_message = sanitize_pam_error_message(self.locale, &raw);
        self.needs_redraw = true;
    }

    /// Apply a completed PAM worker result to `LockerState`, returning `true` when authenticated.
    fn apply_pam_result(&mut self, msg: PamResultMsg) -> bool {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        match msg {
            PamResultMsg::Authenticated => {
                self.password.clear();
                self.last_error_message = None;
                true
            }
            PamResultMsg::Rejected(err) => {
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.error_started = Some(Instant::now());
                self.last_error_message =
                    sanitize_pam_error_message(self.locale, &err.to_string());
                self.needs_redraw = true;
                false
            }
        }
    }
}

/// Run the live native `ext-session-lock-v1` Wayland session locker until PAM authentication succeeds.
pub fn run_wayland_session_locker(
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    username: String,
) -> Result<(), SessionLockError> {
    let locale = load_visual_config(None, None, None).locale;
    run_wayland_session_locker_with_locale(theme, wallpaper_path, username, locale)
}

/// Run the live native `ext-session-lock-v1` Wayland session locker with an explicit `UiLocale`.
pub fn run_wayland_session_locker_with_locale(
    theme: ResolvedTheme,
    wallpaper_path: Option<PathBuf>,
    username: String,
    locale: UiLocale,
) -> Result<(), SessionLockError> {
    let xkb = XkbKeyboardState::new().ok_or(SessionLockError::XkbInitFailed)?;
    let (pam_wakeup_read, pam_wakeup_write) = create_nonblocking_pipe()?;
    let (pam_tx, pam_rx) = mpsc::channel::<PamResultMsg>();
    let wakeup_arc = Arc::new(pam_wakeup_write);
    let hide_media = load_visual_config(None, None, None).hide_media;
    let status_worker = LockStatusWorker::spawn(hide_media, Arc::clone(&wakeup_arc));
    let initial_status = status_worker
        .as_ref()
        .map(LockStatusWorker::snapshot)
        .unwrap_or_default();

    let conn = Connection::connect_to_env()?;
    let mut event_queue: EventQueue<LockerState> = conn.new_event_queue();
    let qh = event_queue.handle();

    let mut state = LockerState {
        theme,
        wallpaper_path,
        decoded_wallpaper: None,
        username,
        locale,
        compositor: None,
        shm: None,
        seat: None,
        seat_global_name: None,
        keyboard: None,
        pointer: None,
        pointer_output: None,
        pointer_logical_pos: (0.0, 0.0),
        hovered_media_btn: None,
        lock_manager: None,
        fractional_manager: None,
        viewporter: None,
        session_lock: None,
        pending_outputs: Vec::new(),
        outputs: HashMap::new(),
        xkb,
        password: SecretPasswordBuffer::new(),
        caps_lock_active: false,
        active_layout_short: None,
        repeat_rate_hz: 35,
        repeat_delay_ms: 250,
        held_backspace_key: None,
        held_backspace_since: None,
        last_backspace_repeat: None,
        is_locked: false,
        lock_finished: false,
        unlocked_cleanly: false,
        verifying: false,
        verifying_started: None,
        verifying_char_count: 0,
        failed_attempts: 0,
        error_started: None,
        last_error_message: None,
        start_instant: Instant::now(),
        needs_redraw: false,
        hide_media,
        status_snapshot: initial_status,
        status_worker,
        pam_tx,
        pam_wakeup_write: wakeup_arc,
    };

    let _registry = conn.display().get_registry(&qh, ());
    event_queue.roundtrip(&mut state)?;

    if state.compositor.is_none() {
        return Err(SessionLockError::MissingGlobal("wl_compositor"));
    }
    if state.shm.is_none() {
        return Err(SessionLockError::MissingGlobal("wl_shm"));
    }
    let lock_mgr = state
        .lock_manager
        .as_ref()
        .ok_or(SessionLockError::MissingGlobal(
            "ext_session_lock_manager_v1",
        ))?
        .clone();

    // Acquire session lock and immediately create lock surfaces for all connected outputs!
    let session_lock = lock_mgr.lock(&qh, ());
    state.session_lock = Some(session_lock);

    let initial_outputs = std::mem::take(&mut state.pending_outputs);
    for (out_name, wl_out) in initial_outputs {
        state.bind_lock_surface_for_output(out_name, wl_out, &qh);
    }

    // Roundtrip to receive `configure` (and `preferred_scale`), render 4K buffers, and receive `locked`.
    event_queue.roundtrip(&mut state)?;
    if state.needs_redraw {
        state.render_all_configured_outputs(&qh);
        event_queue.roundtrip(&mut state)?;
    }

    if state.lock_finished && !state.is_locked {
        return Err(SessionLockError::LockRejectedByCompositor);
    }

    let mut pam_authenticated_pending_unlock = false;
    let mut last_rendered_minute = ClockSnapshot::now_for_locale(state.locale).hh_mm;
    let mut drain_buf = [0_u8; 64];

    loop {
        // 1. Check PAM background worker completion.
        while let Ok(msg) = pam_rx.try_recv() {
            if state.apply_pam_result(msg) {
                pam_authenticated_pending_unlock = true;
            }
        }

        // 1b. Pull latest off-thread battery & MPRIS status snapshot (non-blocking).
        state.sync_status_snapshot();

        // Per `ext_session_lock_v1` spec: `unlock_and_destroy` MUST ONLY be called after `locked` event!
        if pam_authenticated_pending_unlock && state.is_locked {
            if let Some(lock) = state.session_lock.take() {
                lock.unlock_and_destroy();
            }
            state.unlocked_cleanly = true;
            // Synchronize cleanly with compositor before tearing down surfaces and exiting!
            event_queue.roundtrip(&mut state)?;
            for (_, out) in state.outputs.drain() {
                out.destroy_all();
            }
            if let Some(kbd) = state.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
            if let Some(ptr) = state.pointer.take()
                && wayland_client::Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
            state.status_worker = None;
            let _ = conn.flush();
            return Ok(());
        }

        if state.lock_finished && !state.unlocked_cleanly {
            return Err(SessionLockError::LockRejectedByCompositor);
        }

        // 2. Handle held Backspace auto-repeat.
        let now = Instant::now();
        if let Some(held_t0) = state.held_backspace_since
            && !state.verifying
            && state.repeat_rate_hz > 0
        {
            let delay = Duration::from_millis(state.repeat_delay_ms.max(120) as u64);
            if now.saturating_duration_since(held_t0) >= delay {
                let interval =
                    Duration::from_micros((1_000_000 / state.repeat_rate_hz.max(1)) as u64);
                let due = state
                    .last_backspace_repeat
                    .is_none_or(|last| now.saturating_duration_since(last) >= interval);
                if due {
                    state.last_backspace_repeat = Some(now);
                    if state.password.pop_char() {
                        state.needs_redraw = true;
                    }
                }
            }
        }

        // 3. Check wall-clock minute rollover, expired auth error banner, or active animation frame.
        if let Some(err_t0) = state.error_started
            && now.saturating_duration_since(err_t0) >= ERROR_BANNER_DURATION
        {
            state.error_started = None;
            state.last_error_message = None;
            state.needs_redraw = true;
        }
        let cur_clock = ClockSnapshot::now_for_locale(state.locale);
        if cur_clock.hh_mm != last_rendered_minute {
            last_rendered_minute = cur_clock.hh_mm.clone();
            state.needs_redraw = true;
        }
        if state.is_animating(now) {
            state.needs_redraw = true;
        }

        if state.needs_redraw {
            state.render_all_configured_outputs(&qh);
        }

        conn.flush()?;

        // 4. Compute optimal `poll` timeout (`16ms` during active shake/spinner, `35ms` when
        // holding Backspace, otherwise sleep ~1000ms for 0.0% idle CPU!).
        let poll_timeout_ms = if state.is_animating(now) {
            16
        } else if state.held_backspace_since.is_some() {
            30
        } else if let Some(err_t0) = state.error_started
            && now.saturating_duration_since(err_t0) < ERROR_BANNER_DURATION
        {
            250
        } else {
            1000
        };

        // Drain already-buffered Wayland events before `prepare_read()` so we never block in `poll`
        // while events are waiting in the client queue.
        let Some(guard) = event_queue.prepare_read() else {
            event_queue.dispatch_pending(&mut state)?;
            continue;
        };
        let mut pfds = [
            libc::pollfd {
                fd: conn.as_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: pam_wakeup_read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        // SAFETY: Both `conn` and `pam_wakeup_read` are valid open file descriptors.
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, poll_timeout_ms) };
        if prc < 0 {
            drop(guard);
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(SessionLockError::Io(err));
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            // SAFETY: Drain wakeup pipe bytes.
            unsafe {
                while libc::read(
                    pam_wakeup_read.as_raw_fd(),
                    drain_buf.as_mut_ptr().cast::<libc::c_void>(),
                    drain_buf.len(),
                ) > 0
                {}
            }
        }

        if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(err))
                    if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(SessionLockError::Backend(err)),
            }
        } else {
            drop(guard);
        }

        event_queue.dispatch_pending(&mut state)?;
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for LockerState {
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
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat_global_name = Some(name);
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(8), qh, ()));
                }
                "ext_session_lock_manager_v1" if state.lock_manager.is_none() => {
                    state.lock_manager = Some(registry.bind::<ExtSessionLockManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "wp_fractional_scale_manager_v1" if state.fractional_manager.is_none() => {
                    state.fractional_manager =
                        Some(registry.bind::<WpFractionalScaleManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                }
                "wp_viewporter" if state.viewporter.is_none() => {
                    state.viewporter =
                        Some(registry.bind::<WpViewporter, _, _>(name, version.min(1), qh, ()));
                }
                "wl_output" => {
                    // Handles BOTH startup outputs AND monitors hotplugged while session is locked!
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        name,
                    );
                    if state.session_lock.is_some() {
                        state.bind_lock_surface_for_output(name, output, qh);
                    } else {
                        state.pending_outputs.push((name, output));
                    }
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

delegate_noop!(LockerState: wl_compositor::WlCompositor);
delegate_noop!(LockerState: ignore wl_shm::WlShm);
delegate_noop!(LockerState: wl_shm_pool::WlShmPool);
delegate_noop!(LockerState: ignore wl_surface::WlSurface);
delegate_noop!(LockerState: ExtSessionLockManagerV1);
delegate_noop!(LockerState: WpFractionalScaleManagerV1);
delegate_noop!(LockerState: WpViewporter);
delegate_noop!(LockerState: WpViewport);

impl Dispatch<wl_output::WlOutput, u32> for LockerState {
    fn event(
        state: &mut Self,
        _output: &wl_output::WlOutput,
        event: wl_output::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Scale { factor } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.buffer_scale_int = factor.max(1);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, (u32, usize)> for LockerState {
    fn event(
        state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        &(output_name, slot_idx): &(u32, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && let Some(out) = state.outputs.get_mut(&output_name)
        {
            if let Some(slot) = out.slots.get_mut(slot_idx).and_then(Option::as_mut) {
                slot.busy = false;
            }
            if out.deferred_redraw {
                out.deferred_redraw = false;
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for LockerState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(out) = state.outputs.get_mut(output_name)
        {
            out.preferred_scale_120 = Some(scale);
            if out.configured {
                state.needs_redraw = true;
            }
        }
    }
}

impl Dispatch<ExtSessionLockV1, ()> for LockerState {
    fn event(
        state: &mut Self,
        _proxy: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => {
                state.is_locked = true;
            }
            ext_session_lock_v1::Event::Finished => {
                state.lock_finished = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, u32> for LockerState {
    fn event(
        state: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        output_name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            lock_surface.ack_configure(serial);
            if let Some(out) = state.outputs.get_mut(output_name) {
                out.logical_width = width.max(1);
                out.logical_height = height.max(1);
                out.configured = true;
            }
            // Per `ext-session-lock-v1`: attach and commit non-null buffer immediately after first `ack_configure`!
            if let Some(shm) = state.shm.clone() {
                let clock = ClockSnapshot::now_for_locale(state.locale);
                let auth_vis = state.current_auth_visual_state(Instant::now());
                state.render_single_output(*output_name, &shm, qh, &clock, &auth_vis);
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for LockerState {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            let has_kbd = caps.contains(wl_seat::Capability::Keyboard);
            if has_kbd && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            } else if !has_kbd
                && let Some(kbd) = state.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }

            let has_ptr = caps.contains(wl_seat::Capability::Pointer);
            if has_ptr && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            } else if !has_ptr {
                state.pointer_output = None;
                if state.hovered_media_btn.take().is_some() {
                    state.needs_redraw = true;
                }
                if let Some(ptr) = state.pointer.take()
                    && wayland_client::Proxy::version(&ptr) >= 3
                {
                    ptr.release();
                }
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for LockerState {
    fn event(
        state: &mut Self,
        _ptr: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                let target_out = state
                    .outputs
                    .iter()
                    .find(|(_, out)| out.wl_surface == surface)
                    .map(|(&name, _)| name);
                state.pointer_output = target_out;
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_output = None;
                if state.hovered_media_btn.take().is_some() {
                    state.needs_redraw = true;
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_logical_pos = (surface_x, surface_y);
                state.update_pointer_hover();
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } if button == LINUX_BTN_LEFT => {
                if let Some(action) = state.hit_test_pointer_media_button() {
                    state.dispatch_media_action(action);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for LockerState {
    fn event(
        state: &mut Self,
        _kbd: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                let _ = state.xkb.load_keymap_from_fd(fd.as_fd(), size);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                state
                    .xkb
                    .update_modifiers(mods_depressed, mods_latched, mods_locked, group);
                let caps = state.xkb.is_caps_lock_active();
                let next_layout = state.xkb.active_layout_short_name();
                if caps != state.caps_lock_active || next_layout != state.active_layout_short {
                    state.caps_lock_active = caps;
                    state.active_layout_short = next_layout;
                    state.needs_redraw = true;
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                state.repeat_rate_hz = rate.clamp(0, 100);
                state.repeat_delay_ms = delay.clamp(100, 2000);
            }
            wl_keyboard::Event::Leave { .. } => {
                state.held_backspace_key = None;
                state.held_backspace_since = None;
                state.last_backspace_repeat = None;
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(key_state),
                ..
            } => {
                match key_state {
                    wl_keyboard::KeyState::Released => state.handle_key_event(key, false),
                    wl_keyboard::KeyState::Pressed => state.handle_key_event(key, true),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl LockerState {
    fn sync_status_snapshot(&mut self) {
        let Some(worker) = self.status_worker.as_ref() else {
            return;
        };
        let next = worker.snapshot();
        if next != self.status_snapshot {
            self.status_snapshot = next;
            if self.status_snapshot.media.is_none() && self.hovered_media_btn.is_some() {
                self.hovered_media_btn = None;
            }
            self.needs_redraw = true;
        }
    }

    fn hit_test_pointer_media_button(&self) -> Option<MediaControlAction> {
        if self.hide_media || self.status_snapshot.media.is_none() {
            return None;
        }
        let out_name = self.pointer_output?;
        let out = self.outputs.get(&out_name)?;
        let targets = out.media_hit_targets?;
        let (lx, ly) = self.pointer_logical_pos;
        let (px, py) = out.logical_to_physical_point(lx, ly);
        targets.hit_test(px, py)
    }

    fn update_pointer_hover(&mut self) {
        let next = self.hit_test_pointer_media_button();
        if next != self.hovered_media_btn {
            self.hovered_media_btn = next;
            self.needs_redraw = true;
        }
    }

    fn dispatch_media_action(&mut self, action: MediaControlAction) {
        if self.hide_media || self.verifying {
            return;
        }
        let target_bus = self
            .status_snapshot
            .media
            .as_ref()
            .map(|m| m.bus_name.clone());
        if let Some(worker) = self.status_worker.as_ref() {
            worker.send_media_command(action.to_media_command(), target_bus);
        }
    }

    fn handle_global_remove(&mut self, name: u32) {
        self.pending_outputs.retain(|(n, _)| *n != name);
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            self.hovered_media_btn = None;
        }
        if let Some(removed) = self.outputs.remove(&name) {
            removed.destroy_all();
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
            self.pointer_output = None;
            self.hovered_media_btn = None;
            if let Some(kbd) = self.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
            if let Some(ptr) = self.pointer.take()
                && wayland_client::Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
        }
    }

    fn handle_key_event(&mut self, key: u32, pressed: bool) {
        if !pressed {
            if self.held_backspace_key == Some(key) || self.xkb.is_backspace_key(key) {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
            }
            return;
        }
        if self.verifying {
            return;
        }

        // Hardware media keys (`XF86AudioPlay`/`Pause`/`Next`/`Prev`) never mutate the password
        // buffer or clear error banners.
        if let Some(media_cmd) = self.xkb.media_key_command(key) {
            if !self.hide_media
                && let Some(worker) = self.status_worker.as_ref()
            {
                let target_bus = self
                    .status_snapshot
                    .media
                    .as_ref()
                    .map(|m| m.bus_name.clone());
                worker.send_media_command(media_cmd, target_bus);
            }
            return;
        }

        match self.xkb.translate_key_press(key) {
            KeyPressAction::Submit => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.submit_password();
            }
            KeyPressAction::Clear => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.xkb.reset_compose();
                self.password.clear();
                self.needs_redraw = true;
            }
            KeyPressAction::Backspace => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = Some(key);
                self.held_backspace_since = Some(Instant::now());
                self.last_backspace_repeat = None;
                let _ = self.password.pop_char();
                self.needs_redraw = true;
            }
            KeyPressAction::InsertText(mut text) => {
                self.error_started = None;
                self.last_error_message = None;
                let changed = self.password.push_utf8(&text);
                // Zeroize temporary decoded UTF-8 string immediately.
                // SAFETY: Zeroing valid UTF-8 bytes yields valid NUL UTF-8 bytes.
                unsafe {
                    crate::security::volatile_zeroize(text.as_bytes_mut());
                }
                if changed {
                    self.needs_redraw = true;
                }
            }
            KeyPressAction::NoOp => {}
        }
    }
}

fn select_free_buffer_slot(slots: &[Option<ShmBufferSlot>; 3]) -> Option<usize> {
    let flags = [
        slots[0].as_ref().is_some_and(|b| b.busy),
        slots[1].as_ref().is_some_and(|b| b.busy),
        slots[2].as_ref().is_some_and(|b| b.busy),
    ];
    select_free_slot_from_flags(&flags)
}

fn select_free_slot_from_flags(busy_flags: &[bool]) -> Option<usize> {
    busy_flags.iter().position(|&busy| !busy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    fn make_test_locker_state(xkb: XkbKeyboardState) -> (LockerState, mpsc::Receiver<PamResultMsg>) {
        let (pam_tx, pam_rx) = mpsc::channel();
        let (_r, w) = create_nonblocking_pipe().unwrap();
        let state = LockerState {
            theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
            wallpaper_path: None,
            decoded_wallpaper: None,
            username: "tester".to_string(),
            locale: UiLocale::EnUs,
            compositor: None,
            shm: None,
            seat: None,
            seat_global_name: None,
            keyboard: None,
            pointer: None,
            pointer_output: None,
            pointer_logical_pos: (0.0, 0.0),
            hovered_media_btn: None,
            lock_manager: None,
            fractional_manager: None,
            viewporter: None,
            session_lock: None,
            pending_outputs: Vec::new(),
            outputs: HashMap::new(),
            xkb,
            password: SecretPasswordBuffer::new(),
            caps_lock_active: false,
            active_layout_short: None,
            repeat_rate_hz: 35,
            repeat_delay_ms: 250,
            held_backspace_key: None,
            held_backspace_since: None,
            last_backspace_repeat: None,
            is_locked: false,
            lock_finished: false,
            unlocked_cleanly: false,
            verifying: false,
            verifying_started: None,
            verifying_char_count: 0,
            failed_attempts: 0,
            error_started: None,
            last_error_message: None,
            start_instant: Instant::now(),
            needs_redraw: false,
            hide_media: false,
            status_snapshot: LockStatusSnapshot::default(),
            status_worker: None,
            pam_tx,
            pam_wakeup_write: Arc::new(w),
        };
        (state, pam_rx)
    }

    #[test]
    fn empty_password_submit_is_noop_and_enus_clock_is_ascii() {
        let xkb = XkbKeyboardState::new().unwrap();
        let (mut state, pam_rx) = make_test_locker_state(xkb);

        state.submit_password();
        assert!(!state.verifying);
        assert_eq!(state.failed_attempts, 0);
        assert!(pam_rx.try_recv().is_err());

        let en_clock = ClockSnapshot::now_for_locale(state.locale);
        assert!(en_clock.date_subtitle.is_ascii());
    }

    #[test]
    fn noop_key_skips_redraw_and_preserves_error_while_backspace_arms_repeat_by_keysym() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);

        let err_time = Instant::now();
        state.error_started = Some(err_time);
        state.needs_redraw = false;

        // Pressing Left Shift (evdev 42 -> NoOp) must neither clear error nor trigger 4K SHM redraw
        state.handle_key_event(42, true);
        assert_eq!(state.error_started, Some(err_time));
        assert!(!state.needs_redraw);

        // Typing 'a' (evdev 30) clears error and schedules redraw
        state.handle_key_event(30, true);
        assert!(state.error_started.is_none());
        assert!(state.needs_redraw);
        assert_eq!(state.password.char_count(), 1);

        // Backspace (evdev 14) arms held_backspace_key + held_backspace_since, release disarms it
        state.handle_key_event(14, true);
        assert_eq!(state.held_backspace_key, Some(14));
        assert!(state.held_backspace_since.is_some());
        assert_eq!(state.password.char_count(), 0);

        state.handle_key_event(14, false);
        assert_eq!(state.held_backspace_key, None);
        assert!(state.held_backspace_since.is_none());

        // Seat GlobalRemove clears seat_global_name and held-backspace state
        state.seat_global_name = Some(9);
        state.held_backspace_key = Some(14);
        state.held_backspace_since = Some(Instant::now());
        state.handle_global_remove(9);
        assert_eq!(state.seat_global_name, None);
        assert_eq!(state.held_backspace_key, None);
        assert!(state.held_backspace_since.is_none());
    }

    #[test]
    fn triple_buffer_slot_selection_never_overwrites_busy_slot_zero() {
        assert_eq!(select_free_slot_from_flags(&[false, false, false]), Some(0));
        assert_eq!(select_free_slot_from_flags(&[true, false, false]), Some(1));
        assert_eq!(select_free_slot_from_flags(&[true, true, false]), Some(2));
        // When all 3 buffers are still held by the compositor, slot 0 is NEVER overwritten.
        assert_eq!(select_free_slot_from_flags(&[true, true, true]), None);
    }

    #[test]
    fn pam_rejection_resets_verifying_state_for_clean_retry_and_xkb_capslock() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.active_layout_short = state.xkb.active_layout_short_name();
        // Single-layout default keymap hides layout pill (`None`)
        assert!(state.active_layout_short.is_none());

        // Simulate in-flight verification interrupted by PAM rejection
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 6;
        let authed = state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "Authentication failure".to_string(),
        }));
        assert!(!authed);
        assert!(!state.verifying);
        assert!(state.verifying_started.is_none());
        assert_eq!(state.verifying_char_count, 0);
        assert_eq!(state.failed_attempts, 1);
        assert!(state.error_started.is_some());
        assert!(state.needs_redraw);

        // CapsLock modifier updates active indicator cleanly
        state.xkb.update_modifiers(0, 0, 2, 0);
        assert!(state.xkb.is_caps_lock_active());

        // Typing after failure clears error state and allows fresh submit
        state.handle_key_event(30, true);
        assert!(state.error_started.is_none());
        assert_eq!(state.password.char_count(), 1);
        assert!(state.apply_pam_result(PamResultMsg::Authenticated));
        assert_eq!(state.password.char_count(), 0);
    }

    #[test]
    fn multi_output_scale_global_remove_compose_reset_and_fail_closed_drop() {
        let (sock_client, _sock_server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(sock_client).unwrap();
        let eq: EventQueue<LockerState> = conn.new_event_queue();
        let qh = eq.handle();
        let registry = conn.display().get_registry(&qh, ());

        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        assert!(xkb.load_compose_from_buffer(
            b"<dead_acute> <e> : \"\xC3\xA9\" eacute\n<dead_acute> <a> : \"\xC3\xA1\" aacute\n",
            "en_US.UTF-8",
        ));

        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(1, 6, &qh, ()));
        let mgr = registry.bind::<ExtSessionLockManagerV1, _, _>(2, 1, &qh, ());
        state.session_lock = Some(mgr.lock(&qh, ()));

        let out_1 = registry.bind::<wl_output::WlOutput, _, _>(10, 4, &qh, 10);
        let out_2 = registry.bind::<wl_output::WlOutput, _, _>(20, 4, &qh, 20);
        state.bind_lock_surface_for_output(10, out_1, &qh);
        state.bind_lock_surface_for_output(20, out_2, &qh);
        assert_eq!(state.outputs.len(), 2);

        {
            let s1 = state.outputs.get_mut(&10).unwrap();
            s1.logical_width = 1920;
            s1.logical_height = 1080;
            s1.configured = true;
            assert_eq!(s1.physical_dimensions(), (1920, 1080, 1.0));
        }

        // Simulate compositor `wl_output.scale` change 1 -> 2 on output 10.
        let out_1_handle = state.outputs.get(&10).unwrap().output.clone();
        <LockerState as Dispatch<wl_output::WlOutput, u32>>::event(
            &mut state,
            &out_1_handle,
            wl_output::Event::Scale { factor: 2 },
            &10,
            &conn,
            &qh,
        );
        assert!(state.needs_redraw);
        assert_eq!(
            state.outputs.get(&10).unwrap().physical_dimensions(),
            (3840, 2160, 2.0)
        );

        // Hot-unplug output 20 via `wl_registry.global_remove` while remaining locked on output 10.
        state.handle_global_remove(20);
        assert_eq!(state.outputs.len(), 1);
        assert!(state.outputs.contains_key(&10));
        assert!(!state.outputs.contains_key(&20));

        // Feed dead-key compose key (`dead_acute` = 0xfe51 -> XKB evdev 40 apostrophe won't compose,
        // so test direct Esc clear resets password + compose & PAM rejection resets compose too).
        state.handle_key_event(30, true); // 'a'
        assert_eq!(state.password.char_count(), 1);
        state.handle_key_event(1, true); // Esc -> KeyPressAction::Clear
        assert_eq!(state.password.char_count(), 0);
        assert!(state.password.raw_storage_bytes().iter().all(|&b| b == 0));

        // Type secret, enter verifying, verify PAM rejection resets verifying state, then test Drop zeroization.
        state.handle_key_event(30, true);
        state.handle_key_event(31, true);
        assert_eq!(state.password.char_count(), 2);
        assert!(state.password.raw_storage_bytes().iter().any(|&b| b != 0));
        let mut pw_ptr_probe = state.password.take_secret_bytes();
        assert_eq!(pw_ptr_probe, b"as");
        assert!(state.password.raw_storage_bytes().iter().all(|&b| b == 0));
        crate::security::volatile_zeroize(&mut pw_ptr_probe);
        assert!(pw_ptr_probe.iter().all(|&b| b == 0));

        state.handle_key_event(30, true);
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 1;
        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "denied".to_string(),
        })));
        assert!(!state.verifying);

        // Fail-closed `Drop` clears any active outputs, session_lock (without unlocking), and password bytes.
        drop(state);
    }

    #[test]
    fn pam_spawn_failure_recovers_verifying_flag_and_surfaces_safe_error_message() {
        let mut xkb = XkbKeyboardState::new().unwrap();
        assert!(xkb.load_default_rmlvo());
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.verifying = true;
        state.verifying_started = Some(Instant::now());
        state.verifying_char_count = 7;

        let err = io::Error::new(io::ErrorKind::WouldBlock, "EAGAIN");
        state.recover_from_pam_spawn_failure(&err);
        assert!(!state.verifying);
        assert!(state.verifying_started.is_none());
        assert_eq!(state.verifying_char_count, 0);
        assert!(state.error_started.is_some());
        assert!(state.needs_redraw);
        assert!(state.last_error_message.is_some());

        // Actionable PAM rejection (faillock) surfaces safe message; generic rejection hides raw text.
        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "Account locked due to pam_faillock".to_string(),
        })));
        assert!(
            state
                .last_error_message
                .as_deref()
                .is_some_and(|m| m.to_ascii_lowercase().contains("locked"))
        );

        assert!(!state.apply_pam_result(PamResultMsg::Rejected(LockAuthError::Rejected {
            message: "opaque-internal-detail".to_string(),
        })));
        assert_eq!(state.last_error_message, None);
    }

    #[test]
    fn pointer_media_hit_testing_scales_fractional_coords_and_respects_hide_media() {
        use crate::media_status::{HitRect, NowPlayingSnapshot};

        let (sock_client, _sock_server) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::from_socket(sock_client).unwrap();
        let eq: EventQueue<LockerState> = conn.new_event_queue();
        let qh = eq.handle();
        let registry = conn.display().get_registry(&qh, ());

        let xkb = XkbKeyboardState::new().unwrap();
        let (mut state, _pam_rx) = make_test_locker_state(xkb);
        state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(1, 6, &qh, ()));
        let mgr = registry.bind::<ExtSessionLockManagerV1, _, _>(2, 1, &qh, ());
        state.session_lock = Some(mgr.lock(&qh, ()));
        state.viewporter = Some(registry.bind::<WpViewporter, _, _>(3, 1, &qh, ()));

        let out_1 = registry.bind::<wl_output::WlOutput, _, _>(11, 4, &qh, 11);
        state.bind_lock_surface_for_output(11, out_1, &qh);
        {
            let s1 = state.outputs.get_mut(&11).unwrap();
            s1.logical_width = 1920;
            s1.logical_height = 1080;
            s1.preferred_scale_120 = Some(150); // 1.25x fractional -> 2400x1350 physical
            s1.configured = true;
            assert_eq!(s1.physical_dimensions(), (2400, 1350, 1.25));
            s1.media_hit_targets = Some(MediaHitTargets {
                card: HitRect::new(1000.0, 500.0, 500.0, 80.0),
                previous: HitRect::new(1350.0, 520.0, 36.0, 36.0),
                play_pause: HitRect::new(1400.0, 520.0, 36.0, 36.0),
                next: HitRect::new(1450.0, 520.0, 36.0, 36.0),
            });
        }

        state.status_snapshot.media = Some(NowPlayingSnapshot {
            bus_name: "org.mpris.MediaPlayer2.mpv".into(),
            player_identity: "mpv".into(),
            title: "Track".into(),
            artist: "Artist".into(),
            playing: true,
        });
        state.pointer_output = Some(11);
        // Logical (1134.4, 538.0 / 1.25 = 430.4) -> physical (1418.0, 538.0) inside `play_pause`!
        state.pointer_logical_pos = (1418.0 / 1.25, 538.0 / 1.25);
        state.update_pointer_hover();
        assert_eq!(state.hovered_media_btn, Some(MediaControlAction::PlayPause));
        assert!(state.needs_redraw);

        // Privacy toggle hides media hit-testing immediately.
        state.hide_media = true;
        assert_eq!(state.hit_test_pointer_media_button(), None);

        drop(state);
    }
}
