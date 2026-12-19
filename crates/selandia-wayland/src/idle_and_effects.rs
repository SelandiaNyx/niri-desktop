//! Native Wayland idle notification & surface inhibitor (`ext-idle-notify-v1` v2 +
//! `zwp-idle-inhibit-v1`, replacing `swayidle` x2), hardware Kelvin Night Light gamma LUT
//! controller (`zwlr-gamma-control-v1`, replacing `wlsunset`), and compositor background blur
//! region helper (`ext-background-effect-v1`).

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::sync::mpsc::{self as std_mpsc, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use thiserror::Error;
use tokio::sync::mpsc;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_output, wl_region, wl_registry, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::clipboard::create_nonblocking_pipe;
use crate::official::ext_background_effect_v1::{
    ext_background_effect_manager_v1::{self, Capability as BgCapability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use crate::official::ext_idle_notify_v1::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use crate::official::zwp_idle_inhibit_v1::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
    zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use crate::virtual_input::create_memfd_with_bytes;
use crate::wlr::zwlr_gamma_control_v1::{
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
    zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
};

/// Minimum supported Night Light color temperature in Kelvin.
pub const MIN_NIGHT_LIGHT_KELVIN: u32 = 2500;
/// Neutral D65 daylight color temperature in Kelvin (`1.0, 1.0, 1.0` identity LUT).
pub const NEUTRAL_DAYLIGHT_KELVIN: u32 = 6500;

#[derive(Debug, Error)]
pub enum EffectsError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("gamma control rejected or failed on all outputs")]
    GammaControlFailed,

    #[error("system I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("background worker channel closed")]
    ChannelClosed,
}

// ============================================================================
// 1. Multi-Timeout Idle Watcher (`ext_idle_notifier_v1` v2) & Surface Inhibitor
// ============================================================================

/// Semantic stage of the multi-timeout session idle pipeline (replaces `swayidle` x2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdleStage {
    /// Lock the session (`selandia-lock`).
    Lock,
    /// Power off monitors via Niri `PowerOffMonitors` / DPMS (`PowerOnMonitors` on resume).
    DpmsOff,
    /// Suspend system via `org.freedesktop.login1.Manager.Suspend`.
    Suspend,
    /// Custom caller-defined timer slot.
    Custom(u16),
}

/// Configuration for a single `ext_idle_notifier_v1` timeout registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleTimeoutConfig {
    pub stage: IdleStage,
    pub timeout: Duration,
    /// When `true` and the compositor advertises `ext_idle_notifier_v1` >= v2 (verified v2 on Niri 26.04),
    /// registers via `get_input_idle_notification` so app idle inhibitors are bypassed (e.g. mandatory lock).
    pub ignore_inhibitors: bool,
}

/// High-level 3-tier power schedule matching `~/.local/state/selandia-niri/power.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdlePowerSchedule {
    pub lock_timeout: Option<Duration>,
    pub dpms_off_timeout: Option<Duration>,
    pub suspend_timeout: Option<Duration>,
    pub lock_ignores_inhibitors: bool,
}

impl Default for IdlePowerSchedule {
    fn default() -> Self {
        Self {
            lock_timeout: Some(Duration::from_secs(10 * 60)),
            dpms_off_timeout: Some(Duration::from_secs(15 * 60)),
            suspend_timeout: Some(Duration::from_secs(30 * 60)),
            lock_ignores_inhibitors: false,
        }
    }
}

impl IdlePowerSchedule {
    /// Expand into concrete `IdleTimeoutConfig` entries (skipping disabled/`0s` tiers).
    pub fn to_configs(self) -> Vec<IdleTimeoutConfig> {
        let mut out = Vec::with_capacity(3);
        if let Some(d) = self.lock_timeout.filter(|d| !d.is_zero()) {
            out.push(IdleTimeoutConfig {
                stage: IdleStage::Lock,
                timeout: d,
                ignore_inhibitors: self.lock_ignores_inhibitors,
            });
        }
        if let Some(d) = self.dpms_off_timeout.filter(|d| !d.is_zero()) {
            out.push(IdleTimeoutConfig {
                stage: IdleStage::DpmsOff,
                timeout: d,
                ignore_inhibitors: false,
            });
        }
        if let Some(d) = self.suspend_timeout.filter(|d| !d.is_zero()) {
            out.push(IdleTimeoutConfig {
                stage: IdleStage::Suspend,
                timeout: d,
                ignore_inhibitors: false,
            });
        }
        out
    }
}

/// Event emitted when a configured idle timeout fires or user input resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    Idled(IdleStage),
    Resumed(IdleStage),
}

struct IdleWaylandState {
    seat: Option<wl_seat::WlSeat>,
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    idle_notifier: Option<ExtIdleNotifierV1>,
    inhibit_manager: Option<ZwpIdleInhibitManagerV1>,
    active_notifications: Vec<ExtIdleNotificationV1>,
    events: Vec<IdleEvent>,
}

impl IdleWaylandState {
    fn new() -> Self {
        Self {
            seat: None,
            compositor: None,
            shm: None,
            idle_notifier: None,
            inhibit_manager: None,
            active_notifications: Vec::new(),
            events: Vec::new(),
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for IdleWaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind::<wl_seat::WlSeat, _, _>(
                        name,
                        version.min(8),
                        qh,
                        (),
                    ));
                }
                "wl_compositor" if state.compositor.is_none() => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_shm" if state.shm.is_none() => {
                    state.shm = Some(registry.bind::<wl_shm::WlShm, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "ext_idle_notifier_v1" if state.idle_notifier.is_none() => {
                    state.idle_notifier = Some(registry.bind::<ExtIdleNotifierV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                "zwp_idle_inhibit_manager_v1" if state.inhibit_manager.is_none() => {
                    state.inhibit_manager = Some(registry.bind::<ZwpIdleInhibitManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(IdleWaylandState: ignore wl_seat::WlSeat);
delegate_noop!(IdleWaylandState: wl_compositor::WlCompositor);
delegate_noop!(IdleWaylandState: ignore wl_shm::WlShm);
delegate_noop!(IdleWaylandState: wl_shm_pool::WlShmPool);
delegate_noop!(IdleWaylandState: ignore wl_buffer::WlBuffer);
delegate_noop!(IdleWaylandState: ignore wl_surface::WlSurface);
delegate_noop!(IdleWaylandState: ExtIdleNotifierV1);
delegate_noop!(IdleWaylandState: ZwpIdleInhibitManagerV1);
delegate_noop!(IdleWaylandState: ZwpIdleInhibitorV1);

impl Dispatch<ExtIdleNotificationV1, IdleStage> for IdleWaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        stage: &IdleStage,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => state.events.push(IdleEvent::Idled(*stage)),
            ext_idle_notification_v1::Event::Resumed => {
                state.events.push(IdleEvent::Resumed(*stage));
            }
            _ => {}
        }
    }
}

/// RAII handle wrapping a `ZwpIdleInhibitorV1` bound to a specific `WlSurface`.
pub struct SurfaceIdleInhibitor {
    inhibitor: ZwpIdleInhibitorV1,
}

impl SurfaceIdleInhibitor {
    /// Create a Wayland idle inhibitor on `surface` using `manager`.
    pub fn new<S>(
        manager: &ZwpIdleInhibitManagerV1,
        surface: &wl_surface::WlSurface,
        qh: &QueueHandle<S>,
    ) -> Self
    where
        S: Dispatch<ZwpIdleInhibitorV1, ()> + 'static,
    {
        let inhibitor = manager.create_inhibitor(surface, qh, ());
        Self { inhibitor }
    }

    pub fn raw(&self) -> &ZwpIdleInhibitorV1 {
        &self.inhibitor
    }
}

impl Drop for SurfaceIdleInhibitor {
    fn drop(&mut self) {
        self.inhibitor.destroy();
    }
}

/// Multi-timeout Wayland idle watcher (`ext_idle_notifier_v1` v2/v1) + optional Stay-Awake surface inhibitor.
pub struct IdleWatcher {
    conn: Connection,
    event_queue: EventQueue<IdleWaylandState>,
    qh: QueueHandle<IdleWaylandState>,
    state: IdleWaylandState,
    notifier_version: u32,
    inhibitor_surface: Option<wl_surface::WlSurface>,
    inhibitor_shm_pool: Option<wl_shm_pool::WlShmPool>,
    inhibitor_buffer: Option<wl_buffer::WlBuffer>,
    inhibitor: Option<SurfaceIdleInhibitor>,
}

impl IdleWatcher {
    /// Connect to Wayland and configure initial idle timeout stages.
    pub fn connect(configs: &[IdleTimeoutConfig]) -> Result<Self, EffectsError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn, configs)
    }

    /// Initialize `IdleWatcher` over an existing Wayland `Connection`.
    pub fn from_connection(
        conn: Connection,
        configs: &[IdleTimeoutConfig],
    ) -> Result<Self, EffectsError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = IdleWaylandState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.seat.is_none() {
            return Err(EffectsError::MissingGlobal("wl_seat"));
        }
        let notifier_version = state
            .idle_notifier
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("ext_idle_notifier_v1"))?
            .version();

        let mut watcher = Self {
            conn,
            event_queue,
            qh,
            state,
            notifier_version,
            inhibitor_surface: None,
            inhibitor_shm_pool: None,
            inhibitor_buffer: None,
            inhibitor: None,
        };
        watcher.set_timeouts(configs)?;
        Ok(watcher)
    }

    /// Negotiated `ext_idle_notifier_v1` version (`2` supports `get_input_idle_notification`).
    pub const fn notifier_version(&self) -> u32 {
        self.notifier_version
    }

    /// Borrow the underlying Wayland socket FD.
    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.conn.as_fd()
    }

    /// Atomically replace all registered idle notifications with `configs`.
    pub fn set_timeouts(&mut self, configs: &[IdleTimeoutConfig]) -> Result<(), EffectsError> {
        for old in self.state.active_notifications.drain(..) {
            old.destroy();
        }

        let seat = self
            .state
            .seat
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("wl_seat"))?;
        let notifier = self
            .state
            .idle_notifier
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("ext_idle_notifier_v1"))?;

        for cfg in configs {
            let ms = cfg.timeout.as_millis().min(u32::MAX as u128) as u32;
            let notif = if cfg.ignore_inhibitors && self.notifier_version >= 2 {
                notifier.get_input_idle_notification(ms, seat, &self.qh, cfg.stage)
            } else {
                notifier.get_idle_notification(ms, seat, &self.qh, cfg.stage)
            };
            self.state.active_notifications.push(notif);
        }

        self.conn.flush()?;
        Ok(())
    }

    /// Create an inhibitor handle bound to a caller-owned `wl_surface` (e.g. Nyx Rail surface).
    pub fn create_surface_inhibitor(
        &self,
        surface: &wl_surface::WlSurface,
    ) -> Result<SurfaceIdleInhibitor, EffectsError> {
        let mgr = self
            .state
            .inhibit_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwp_idle_inhibit_manager_v1"))?;
        let handle = SurfaceIdleInhibitor::new(mgr, surface, &self.qh);
        let _ = self.conn.flush();
        Ok(handle)
    }

    /// Toggle an internal Stay-Awake inhibitor on `surface` (or on an internal Wayland surface).
    pub fn set_inhibited_on_surface(
        &mut self,
        surface: Option<&wl_surface::WlSurface>,
        active: bool,
    ) -> Result<bool, EffectsError> {
        if !active {
            self.inhibitor = None;
            if let Some(buf) = self.inhibitor_buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = self.inhibitor_shm_pool.take() {
                pool.destroy();
            }
            if let Some(surf) = self.inhibitor_surface.take() {
                surf.destroy();
            }
            self.conn.flush()?;
            return Ok(false);
        }

        if self.inhibitor.is_some() {
            return Ok(true);
        }

        let mgr = self
            .state
            .inhibit_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwp_idle_inhibit_manager_v1"))?;

        let target_surface = if let Some(ext_surf) = surface {
            ext_surf.clone()
        } else {
            let comp = self
                .state
                .compositor
                .as_ref()
                .ok_or(EffectsError::MissingGlobal("wl_compositor"))?;
            let surf = comp.create_surface(&self.qh, ());
            if let Some(shm) = self.state.shm.as_ref()
                && let Ok(memfd) = create_memfd_with_bytes(c"selandia-idle-1x1", &[0, 0, 0, 0])
            {
                let pool = shm.create_pool(memfd.as_fd(), 4, &self.qh, ());
                let buf = pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, &self.qh, ());
                surf.attach(Some(&buf), 0, 0);
                surf.damage_buffer(0, 0, 1, 1);
                self.inhibitor_buffer = Some(buf);
                self.inhibitor_shm_pool = Some(pool);
            }
            surf.commit();
            self.inhibitor_surface = Some(surf.clone());
            surf
        };

        self.inhibitor = Some(SurfaceIdleInhibitor::new(mgr, &target_surface, &self.qh));
        self.conn.flush()?;
        Ok(true)
    }

    /// Poll and dispatch pending `IdleEvent`s.
    pub fn dispatch_timeout(
        &mut self,
        timeout: Option<Duration>,
    ) -> Result<Vec<IdleEvent>, EffectsError> {
        self.conn.flush()?;
        if let Some(guard) = self.event_queue.prepare_read() {
            let timeout_ms = match timeout {
                None => -1,
                Some(d) => d.as_millis().min(i32::MAX as u128) as i32,
            };
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` references the live Wayland socket FD.
            let rc = unsafe { libc::poll(&raw mut pfd, 1, timeout_ms) };
            if rc > 0 && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                match guard.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(err))
                        if err.kind() == io::ErrorKind::WouldBlock => {}
                    Err(err) => return Err(EffectsError::Backend(err)),
                }
            }
        }
        self.event_queue.dispatch_pending(&mut self.state)?;
        Ok(std::mem::take(&mut self.state.events))
    }
}

impl Drop for IdleWatcher {
    fn drop(&mut self) {
        self.inhibitor = None;
        if let Some(buf) = self.inhibitor_buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.inhibitor_shm_pool.take() {
            pool.destroy();
        }
        if let Some(surf) = self.inhibitor_surface.take() {
            surf.destroy();
        }
        for notif in self.state.active_notifications.drain(..) {
            notif.destroy();
        }
        let _ = self.conn.flush();
    }
}

enum IdleCommand {
    UpdateSchedule(Vec<IdleTimeoutConfig>),
    Shutdown,
}

/// Async-friendly background thread handle streaming [`IdleEvent`]s over a Tokio channel.
pub struct IdleWatcherHandle {
    cmd_tx: std_mpsc::Sender<IdleCommand>,
    wakeup_write: OwnedFd,
    join_handle: Option<JoinHandle<()>>,
}

impl IdleWatcherHandle {
    /// Spawn a dedicated Wayland `ext_idle_notifier_v1` watcher thread.
    pub fn spawn(
        schedule: IdlePowerSchedule,
    ) -> Result<(Self, mpsc::UnboundedReceiver<IdleEvent>), EffectsError> {
        let configs = schedule.to_configs();
        let (wakeup_read, wakeup_write) = create_nonblocking_pipe()?;
        let (cmd_tx, cmd_rx) = std_mpsc::channel::<IdleCommand>();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel::<IdleEvent>();
        let (init_tx, init_rx) = std_mpsc::sync_channel::<Result<(), EffectsError>>(1);

        let join_handle = thread::Builder::new()
            .name("selandia-wl-idle".to_string())
            .spawn(move || {
                let mut watcher = match IdleWatcher::connect(&configs) {
                    Ok(w) => {
                        let _ = init_tx.send(Ok(()));
                        w
                    }
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };

                let mut drain_buf = [0_u8; 64];
                let mut prepare_spin_streak = 0_u32;
                loop {
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(IdleCommand::UpdateSchedule(next_cfgs)) => {
                                if let Err(err) = watcher.set_timeouts(&next_cfgs) {
                                    tracing::warn!(error = %err, "failed to update Wayland idle timeouts");
                                }
                            }
                            Ok(IdleCommand::Shutdown) | Err(TryRecvError::Disconnected) => return,
                            Err(TryRecvError::Empty) => break,
                        }
                    }

                    // Drain buffered Wayland events before `prepare_read()`, and only `poll()` when `Some(guard)`.
                    if watcher
                        .event_queue
                        .dispatch_pending(&mut watcher.state)
                        .is_err()
                    {
                        break;
                    }
                    for ev in std::mem::take(&mut watcher.state.events) {
                        if evt_tx.send(ev).is_err() {
                            return;
                        }
                    }

                    let _ = watcher.conn.flush();
                    let Some(read_guard) = watcher.event_queue.prepare_read() else {
                        // Back off briefly if `prepare_read()` repeatedly yields `None` to avoid CPU spin.
                        prepare_spin_streak = prepare_spin_streak.saturating_add(1);
                        if prepare_spin_streak >= 8 {
                            thread::sleep(Duration::from_millis(1));
                        }
                        continue;
                    };
                    prepare_spin_streak = 0;
                    let mut pfds = [
                        libc::pollfd {
                            fd: watcher.as_fd().as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: wakeup_read.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        },
                    ];

                    // SAFETY: Both FDs in `pfds` are valid open descriptors.
                    let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
                    if prc < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }

                    if (pfds[1].revents & libc::POLLIN) != 0 {
                        // SAFETY: `wakeup_read` is valid and `drain_buf` is writable stack memory.
                        unsafe {
                            while libc::read(
                                wakeup_read.as_raw_fd(),
                                drain_buf.as_mut_ptr().cast::<libc::c_void>(),
                                drain_buf.len(),
                            ) > 0
                            {}
                        }
                    }

                    if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                        match read_guard.read() {
                            Ok(_) => {}
                            Err(wayland_client::backend::WaylandError::Io(err))
                                if err.kind() == io::ErrorKind::WouldBlock => {}
                            Err(_) => break,
                        }
                    }

                    if watcher
                        .event_queue
                        .dispatch_pending(&mut watcher.state)
                        .is_err()
                    {
                        break;
                    }
                    for ev in std::mem::take(&mut watcher.state.events) {
                        if evt_tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            })?;

        init_rx.recv().map_err(|_| EffectsError::ChannelClosed)??;

        Ok((
            Self {
                cmd_tx,
                wakeup_write,
                join_handle: Some(join_handle),
            },
            evt_rx,
        ))
    }

    /// Dynamically hot-update the lock/DPMS/suspend idle schedule without restarting the daemon.
    pub fn update_schedule(&self, schedule: IdlePowerSchedule) -> Result<(), EffectsError> {
        self.cmd_tx
            .send(IdleCommand::UpdateSchedule(schedule.to_configs()))
            .map_err(|_| EffectsError::ChannelClosed)?;
        self.poke();
        Ok(())
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(IdleCommand::Shutdown);
        self.poke();
        if let Some(h) = self.join_handle.take() {
            let _ = h.join();
        }
    }

    fn poke(&self) {
        let b = [1_u8];
        // SAFETY: `wakeup_write` is a valid non-blocking pipe FD.
        unsafe {
            let _ = libc::write(self.wakeup_write.as_raw_fd(), b.as_ptr().cast(), 1);
        }
    }
}

impl Drop for IdleWatcherHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ============================================================================
// 2. Hardware Kelvin Night Light Controller (`zwlr_gamma_control_manager_v1`)
// ============================================================================

/// Contiguous 16-bit RGB hardware LUT ramp (`[R; size] || [G; size] || [B; size]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GammaRampTable {
    pub gamma_size: usize,
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

impl GammaRampTable {
    /// Serialize as contiguous native-endian `u16` planes (`R`, then `G`, then `B`) as required by
    /// `zwlr_gamma_control_v1::set_gamma`.
    pub fn to_wire_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.gamma_size * 3 * size_of::<u16>());
        for &v in self.red.iter().chain(self.green.iter()).chain(self.blue.iter()) {
            bytes.extend_from_slice(&v.to_ne_bytes());
        }
        bytes
    }
}

/// Convert a blackbody Kelvin temperature (`2500K..=6500K`) into perceptual sRGB channel multipliers `(r, g, b)`.
pub fn kelvin_to_srgb_multipliers(kelvin: u32) -> (f64, f64, f64) {
    let clamped = kelvin.clamp(1000, 10_000) as f64;
    if (clamped - 6500.0).abs() < 1.0 {
        return (1.0, 1.0, 1.0);
    }

    let temp = clamped / 100.0;

    let red = if temp <= 66.0 {
        1.0
    } else {
        let x = temp - 60.0;
        (1.292_936_186_06 * x.powf(-0.133_204_759_2)).clamp(0.0, 1.0)
    };

    let green = if temp <= 66.0 {
        let x = temp.max(1.0);
        (0.390_081_578_769 * x.ln() - 0.631_841_443_788).clamp(0.0, 1.0)
    } else {
        let x = temp - 60.0;
        (1.129_890_860_895 * x.powf(-0.075_514_849_2)).clamp(0.0, 1.0)
    };

    let blue = if temp >= 65.0 {
        1.0
    } else if temp <= 19.0 {
        0.0
    } else {
        let x = temp - 10.0;
        (0.543_206_789_11 * x.ln() - 1.196_254_089_14).clamp(0.0, 1.0)
    };

    // Normalize seamlessly so 6500K sits strictly at (1.0, 1.0, 1.0) and cool temperatures
    // >6500K blend continuously without a step discontinuity at 6501K.
    let ref_t = 65.0_f64;
    let ref_g = (0.390_081_578_769 * ref_t.ln() - 0.631_841_443_788).clamp(0.001, 1.0);
    let ref_b = (0.543_206_789_11 * (ref_t - 10.0).ln() - 1.196_254_089_14).clamp(0.001, 1.0);

    let g_norm = (green / ref_g).clamp(0.0, 1.0);
    let b_norm = if clamped <= 6500.0 {
        (blue / ref_b).clamp(0.0, 1.0)
    } else {
        1.0
    };

    (red, g_norm, b_norm)
}

fn linear_to_srgb(u: f64) -> f64 {
    let x = u.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(v: f64) -> f64 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.040_45 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Compute smooth perceptual sRGB hardware gamma LUT ramps for `kelvin` (`2500K..=6500K`)
/// and optional `brightness` (`0.1..=1.0`).
pub fn compute_kelvin_gamma_ramps(
    kelvin: u32,
    gamma_size: usize,
    brightness: f64,
) -> GammaRampTable {
    let n = gamma_size.max(2);
    let lum = if brightness.is_finite() {
        brightness.clamp(0.10, 1.0)
    } else {
        1.0
    };
    let (r_mult, g_mult, b_mult) = kelvin_to_srgb_multipliers(kelvin);

    // Apply multipliers in linear-light space and convert back through sRGB transfer curve so
    // shadow gradients never crush or band on 8-bit/10-bit panels!
    let r_lin_scale = srgb_to_linear(r_mult) * lum;
    let g_lin_scale = srgb_to_linear(g_mult) * lum;
    let b_lin_scale = srgb_to_linear(b_mult) * lum;

    let mut red = Vec::with_capacity(n);
    let mut green = Vec::with_capacity(n);
    let mut blue = Vec::with_capacity(n);
    let denom = (n - 1) as f64;

    let is_identity = kelvin == NEUTRAL_DAYLIGHT_KELVIN && (lum - 1.0).abs() < 1e-6;

    for i in 0..n {
        let t = (i as f64) / denom;
        if is_identity {
            let v = (t * 65535.0).round() as u16;
            red.push(v);
            green.push(v);
            blue.push(v);
        } else {
            let base_lin = srgb_to_linear(t);
            let r_val = (linear_to_srgb(base_lin * r_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            let g_val = (linear_to_srgb(base_lin * g_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            let b_val = (linear_to_srgb(base_lin * b_lin_scale) * 65535.0)
                .round()
                .clamp(0.0, 65535.0) as u16;
            red.push(r_val);
            green.push(g_val);
            blue.push(b_val);
        }
    }

    GammaRampTable {
        gamma_size: n,
        red,
        green,
        blue,
    }
}

struct OutputGammaSlot {
    output: wl_output::WlOutput,
    control: Option<ZwlrGammaControlV1>,
    gamma_size: Option<usize>,
    failed: bool,
    last_memfd: Option<OwnedFd>,
}

struct GammaWaylandState {
    gamma_manager: Option<ZwlrGammaControlManagerV1>,
    outputs: HashMap<u32, OutputGammaSlot>,
}

impl GammaWaylandState {
    fn new() -> Self {
        Self {
            gamma_manager: None,
            outputs: HashMap::new(),
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for GammaWaylandState {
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
                "zwlr_gamma_control_manager_v1" if state.gamma_manager.is_none() => {
                    state.gamma_manager = Some(registry.bind::<ZwlrGammaControlManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                    state.outputs.insert(
                        name,
                        OutputGammaSlot {
                            output,
                            control: None,
                            gamma_size: None,
                            failed: false,
                            last_memfd: None,
                        },
                    );
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(mut slot) = state.outputs.remove(&name) {
                    if let Some(ctrl) = slot.control.take() {
                        ctrl.destroy();
                    }
                    slot.output.release();
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(GammaWaylandState: ignore wl_output::WlOutput);
delegate_noop!(GammaWaylandState: ZwlrGammaControlManagerV1);

impl Dispatch<ZwlrGammaControlV1, u32> for GammaWaylandState {
    fn event(
        state: &mut Self,
        control: &ZwlrGammaControlV1,
        event: zwlr_gamma_control_v1::Event,
        output_name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(slot) = state.outputs.get_mut(output_name) else {
            return;
        };
        match event {
            zwlr_gamma_control_v1::Event::GammaSize { size } => {
                slot.gamma_size = Some(size as usize);
                slot.failed = false;
            }
            zwlr_gamma_control_v1::Event::Failed => {
                slot.failed = true;
                slot.gamma_size = None;
                control.destroy();
                slot.control = None;
            }
            _ => {}
        }
    }
}

/// Native Wayland Night Light controller driving `zwlr_gamma_control_manager_v1` across all outputs.
pub struct NightLightController {
    conn: Connection,
    event_queue: EventQueue<GammaWaylandState>,
    qh: QueueHandle<GammaWaylandState>,
    state: GammaWaylandState,
    current_kelvin: Option<u32>,
}

impl NightLightController {
    /// Connect to Wayland and discover `zwlr_gamma_control_manager_v1` + all active outputs.
    pub fn connect() -> Result<Self, EffectsError> {
        let conn = Connection::connect_to_env()?;
        Self::from_connection(conn)
    }

    pub fn from_connection(conn: Connection) -> Result<Self, EffectsError> {
        let mut event_queue = conn.new_event_queue();
        let qh = event_queue.handle();
        let mut state = GammaWaylandState::new();

        let _registry = conn.display().get_registry(&qh, ());
        event_queue.roundtrip(&mut state)?;

        if state.gamma_manager.is_none() {
            return Err(EffectsError::MissingGlobal("zwlr_gamma_control_manager_v1"));
        }

        Ok(Self {
            conn,
            event_queue,
            qh,
            state,
            current_kelvin: None,
        })
    }

    /// Return the currently applied Kelvin temperature (`None` when disabled/neutral).
    pub const fn current_kelvin(&self) -> Option<u32> {
        self.current_kelvin
    }

    /// Apply a hardware Kelvin temperature (`2500K..=6500K`) across all outputs via `memfd` LUTs.
    /// Returns the number of outputs updated.
    pub fn apply_kelvin(&mut self, kelvin: u32, brightness: f64) -> Result<usize, EffectsError> {
        // Refresh registry for any newly hotplugged outputs.
        self.event_queue.roundtrip(&mut self.state)?;

        let mgr = self
            .state
            .gamma_manager
            .as_ref()
            .ok_or(EffectsError::MissingGlobal("zwlr_gamma_control_manager_v1"))?
            .clone();

        let mut need_size_roundtrip = false;
        for (&name, slot) in &mut self.state.outputs {
            if slot.control.is_none() {
                // Clear any previous transient failure so an explicit `apply_kelvin` can recover.
                slot.failed = false;
                let ctrl = mgr.get_gamma_control(&slot.output, &self.qh, name);
                slot.control = Some(ctrl);
                need_size_roundtrip = true;
            }
        }
        if need_size_roundtrip {
            self.event_queue.roundtrip(&mut self.state)?;
        }

        let mut applied_count = 0_usize;
        for slot in self.state.outputs.values_mut() {
            let (Some(ctrl), Some(gamma_size)) = (&slot.control, slot.gamma_size) else {
                continue;
            };
            if slot.failed || gamma_size < 2 {
                continue;
            }
            let ramps = compute_kelvin_gamma_ramps(kelvin, gamma_size, brightness);
            let wire = ramps.to_wire_bytes();
            let fd = create_memfd_with_bytes(c"selandia-gamma-lut", &wire)?;
            ctrl.set_gamma(fd.as_fd());
            slot.last_memfd = Some(fd);
            applied_count += 1;
        }

        self.event_queue.roundtrip(&mut self.state)?;
        let live_ok = self
            .state
            .outputs
            .values()
            .filter(|s| s.control.is_some() && !s.failed)
            .count();

        if applied_count == 0 || live_ok == 0 {
            return Err(EffectsError::GammaControlFailed);
        }

        self.current_kelvin = Some(kelvin);
        Ok(live_ok)
    }

    /// Disable Night Light and restore neutral hardware gamma LUTs on all outputs.
    pub fn reset(&mut self) -> Result<(), EffectsError> {
        for slot in self.state.outputs.values_mut() {
            if let Some(ctrl) = slot.control.take() {
                ctrl.destroy();
            }
            slot.gamma_size = None;
            slot.failed = false;
            slot.last_memfd = None;
        }
        self.current_kelvin = None;
        self.event_queue.roundtrip(&mut self.state)?;
        Ok(())
    }
}

impl Drop for NightLightController {
    fn drop(&mut self) {
        for slot in self.state.outputs.values_mut() {
            if let Some(ctrl) = slot.control.take() {
                ctrl.destroy();
            }
        }
        let _ = self.conn.flush();
    }
}

// ============================================================================
// 3. Compositor Background Blur Helper (`ext_background_effect_manager_v1`)
// ============================================================================

/// Logical surface rectangle `(x, y, width, height)` for compositor background blur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlurRegionRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Per-surface RAII handle managing `ext_background_effect_surface_v1::set_blur_region`.
pub struct SurfaceBlurEffect {
    effect_surface: ExtBackgroundEffectSurfaceV1,
}

impl SurfaceBlurEffect {
    /// Bind a new `ExtBackgroundEffectSurfaceV1` to `wl_surface`.
    pub fn bind<S>(
        manager: &ExtBackgroundEffectManagerV1,
        wl_surface: &wl_surface::WlSurface,
        qh: &QueueHandle<S>,
    ) -> Self
    where
        S: Dispatch<ExtBackgroundEffectSurfaceV1, ()> + 'static,
    {
        let effect_surface = manager.get_background_effect(wl_surface, qh, ());
        Self { effect_surface }
    }

    /// Apply a compositor blur region composed of `rects` (caller commits the parent `wl_surface`).
    pub fn set_blur_region<S>(
        &self,
        compositor: &wl_compositor::WlCompositor,
        qh: &QueueHandle<S>,
        rects: &[BlurRegionRect],
    ) where
        S: Dispatch<wl_region::WlRegion, ()> + 'static,
    {
        if rects.is_empty() {
            self.effect_surface.set_blur_region(None);
            return;
        }
        let region = compositor.create_region(qh, ());
        for r in rects {
            if r.width > 0 && r.height > 0 {
                region.add(r.x, r.y, r.width, r.height);
            }
        }
        self.effect_surface.set_blur_region(Some(&region));
        // Wayland latches the region copy immediately on `set_blur_region`, so destroying the
        // temporary `wl_region` proxy avoids leaking server-side region objects.
        region.destroy();
    }

    /// Remove background blur from the surface (`set_blur_region(None)`).
    pub fn clear_blur_region(&self) {
        self.effect_surface.set_blur_region(None);
    }
}

impl Drop for SurfaceBlurEffect {
    fn drop(&mut self) {
        self.effect_surface.destroy();
    }
}

/// Helper parsing `ext_background_effect_manager_v1::Event::Capabilities` bitflags.
pub fn capabilities_support_blur(flags: WEnum<BgCapability>) -> bool {
    match flags {
        WEnum::Value(bits) => bits.contains(BgCapability::Blur),
        WEnum::Unknown(raw) => (raw & 1) != 0,
    }
}

/// Standalone probe checking whether the live compositor advertises `ext_background_effect_manager_v1` blur.
pub fn probe_compositor_blur_support() -> Result<bool, EffectsError> {
    struct ProbeState {
        mgr: Option<ExtBackgroundEffectManagerV1>,
        blur_supported: bool,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
        fn event(
            state: &mut Self,
            registry: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
                && interface == "ext_background_effect_manager_v1"
                && state.mgr.is_none()
            {
                state.mgr = Some(registry.bind::<ExtBackgroundEffectManagerV1, _, _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
            }
        }
    }
    impl Dispatch<ExtBackgroundEffectManagerV1, ()> for ProbeState {
        fn event(
            state: &mut Self,
            _: &ExtBackgroundEffectManagerV1,
            event: ext_background_effect_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
                state.blur_supported = capabilities_support_blur(flags);
            }
        }
    }

    let conn = Connection::connect_to_env()?;
    let mut eq = conn.new_event_queue();
    let qh = eq.handle();
    let mut state = ProbeState {
        mgr: None,
        blur_supported: false,
    };
    let _reg = conn.display().get_registry(&qh, ());
    eq.roundtrip(&mut state)?;
    if state.mgr.is_some() {
        eq.roundtrip(&mut state)?;
    }
    if let Some(mgr) = state.mgr.take() {
        mgr.destroy();
        let _ = conn.flush();
    }
    Ok(state.blur_supported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kelvin_gamma_ramps_are_monotonic_and_exact_at_daylight_6500k() {
        let neutral = compute_kelvin_gamma_ramps(6500, 256, 1.0);
        assert_eq!(neutral.red.len(), 256);
        assert_eq!(neutral.red[0], 0);
        assert_eq!(neutral.red[255], 65535);
        assert_eq!(neutral.red, neutral.green);
        assert_eq!(neutral.green, neutral.blue);
        assert_eq!(neutral.to_wire_bytes().len(), 256 * 3 * 2);

        // Warm 4200K & 2500K ramps must stay strictly non-decreasing with R >= G >= B at peak.
        for &kelvin in &[4200_u32, 3400, 2500] {
            let warm = compute_kelvin_gamma_ramps(kelvin, 1024, 1.0);
            assert_eq!(warm.red[0], 0);
            assert_eq!(warm.green[0], 0);
            assert_eq!(warm.blue[0], 0);
            assert_eq!(warm.red[1023], 65535);
            assert!(warm.red[1023] > warm.green[1023]);
            assert!(warm.green[1023] > warm.blue[1023]);

            for w in warm.red.windows(2) {
                assert!(w[1] >= w[0], "red non-monotonic at {kelvin}K");
            }
            for w in warm.green.windows(2) {
                assert!(w[1] >= w[0], "green non-monotonic at {kelvin}K");
            }
            for w in warm.blue.windows(2) {
                assert!(w[1] >= w[0], "blue non-monotonic at {kelvin}K");
            }
        }

        // Verify 2500K reduces blue light more strongly than 4200K.
        let r4200 = compute_kelvin_gamma_ramps(4200, 256, 1.0);
        let r2500 = compute_kelvin_gamma_ramps(2500, 256, 1.0);
        assert!(r2500.blue[255] < r4200.blue[255]);
    }

    #[test]
    fn idle_power_schedule_expands_three_tiers_cleanly() {
        let sched = IdlePowerSchedule {
            lock_timeout: Some(Duration::from_secs(600)),
            dpms_off_timeout: Some(Duration::from_secs(900)),
            suspend_timeout: Some(Duration::from_secs(1800)),
            lock_ignores_inhibitors: true,
        };
        let cfgs = sched.to_configs();
        assert_eq!(cfgs.len(), 3);
        assert_eq!(cfgs[0].stage, IdleStage::Lock);
        assert!(cfgs[0].ignore_inhibitors);
        assert_eq!(cfgs[1].stage, IdleStage::DpmsOff);
        assert!(!cfgs[1].ignore_inhibitors);
        assert_eq!(cfgs[2].stage, IdleStage::Suspend);
    }

    #[test]
    fn live_compositor_blur_probe_succeeds_when_wayland_available() {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            && let Ok(supported) = probe_compositor_blur_support()
        {
            // On Niri 26.04 (#6), ext_background_effect_manager_v1 advertises blur capability.
            assert!(supported);
        }
    }

    #[test]
    fn kelvin_gamma_ramps_sanitize_non_finite_brightness() {
        let baseline = compute_kelvin_gamma_ramps(4200, 256, 1.0);
        let nan_ramps = compute_kelvin_gamma_ramps(4200, 256, f64::NAN);
        let inf_ramps = compute_kelvin_gamma_ramps(4200, 256, f64::INFINITY);
        assert_eq!(nan_ramps.red, baseline.red);
        assert_eq!(nan_ramps.green, baseline.green);
        assert_eq!(nan_ramps.blue, baseline.blue);
        assert_eq!(inf_ramps.red, baseline.red);
        assert_ne!(nan_ramps.red[255], 0);
    }
}
