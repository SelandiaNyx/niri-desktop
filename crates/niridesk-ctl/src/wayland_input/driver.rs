//! Wayland client driver for `zwlr_virtual_pointer_v1` and `zwp_virtual_keyboard_v1`.
//!
//! - **What this file owns**: `RegistryState`, `Dispatch` impls, `WaylandVirtualInput`,
//!   `Drop` cleanup, and monotonic `now_ms()` event timestamps.
//! - **Explicitly does NOT touch**: Authorization policy (`safety_gate.rs`) or XKB keymap
//!   definition (`keymap.rs`).

use std::os::fd::{AsFd, AsRawFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use wayland_client::backend::WaylandError;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::KeyState;
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use super::keymap::create_keymap_memfd;
use super::safety_gate::is_isolated_wayland_probe_authorized;

const ROUNDTRIP_TIMEOUT: Duration = Duration::from_secs(5);
/// Finite vertical scroll clamp keeping wire `wl_fixed_t` (24.8 signed) far from overflow.
const MAX_SCROLL_DY: f64 = 10_000.0;

pub(super) fn sanitize_scroll_dy(dy: f64) -> Option<f64> {
    dy.is_finite().then(|| dy.clamp(-MAX_SCROLL_DY, MAX_SCROLL_DY))
}

#[derive(Default)]
struct RegistryState {
    seat: Option<WlSeat>,
    pointer_mgr: Option<ZwlrVirtualPointerManagerV1>,
    keyboard_mgr: Option<ZwpVirtualKeyboardManagerV1>,
}

impl Dispatch<WlRegistry, ()> for RegistryState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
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
                    state.seat = Some(registry.bind::<WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "zwlr_virtual_pointer_manager_v1" if state.pointer_mgr.is_none() => {
                    state.pointer_mgr = Some(
                        registry.bind::<ZwlrVirtualPointerManagerV1, _, _>(
                            name,
                            version.min(2),
                            qh,
                            (),
                        ),
                    );
                }
                "zwp_virtual_keyboard_manager_v1" if state.keyboard_mgr.is_none() => {
                    state.keyboard_mgr = Some(
                        registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ),
                    );
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlSeat, ()> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &WlSeat,
        _event: <WlSeat as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrVirtualPointerManagerV1,
        _event: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrVirtualPointerV1,
        _event: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardManagerV1, ()> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpVirtualKeyboardManagerV1,
        _event: <ZwpVirtualKeyboardManagerV1 as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpVirtualKeyboardV1, ()> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpVirtualKeyboardV1,
        _event: <ZwpVirtualKeyboardV1 as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCallback, Arc<AtomicBool>> for RegistryState {
    fn event(
        _state: &mut Self,
        _proxy: &WlCallback,
        event: wl_callback::Event,
        done: &Arc<AtomicBool>,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. }) {
            done.store(true, Ordering::Release);
        }
    }
}

/// Bounded `wl_display.sync` roundtrip using `poll(2)` so a frozen compositor cannot hang forever.
fn roundtrip_bounded(
    conn: &Connection,
    event_queue: &mut wayland_client::EventQueue<RegistryState>,
    state: &mut RegistryState,
    timeout: Duration,
) -> Result<(), String> {
    let done = Arc::new(AtomicBool::new(false));
    let qh = event_queue.handle();
    let _cb = conn.display().sync(&qh, Arc::clone(&done));
    let deadline = Instant::now() + timeout;
    let mut stalled_without_read = false;

    while !done.load(Ordering::Acquire) {
        let dispatched = event_queue
            .dispatch_pending(state)
            .map_err(|e| format!("Wayland roundtrip dispatch error: {e}"))?;
        if done.load(Ordering::Acquire) {
            break;
        }
        conn.flush()
            .map_err(|e| format!("Wayland roundtrip flush error: {e}"))?;
        let Some(guard) = event_queue.prepare_read() else {
            if dispatched == 0 && stalled_without_read {
                return Err("Wayland roundtrip could not acquire read lock".to_string());
            }
            stalled_without_read = true;
            continue;
        };
        stalled_without_read = false;
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err("Wayland roundtrip timed out".to_string());
        }
        let timeout_ms = i32::try_from(rem.as_millis()).unwrap_or(i32::MAX).max(1);
        let mut pfd = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN | libc::POLLERR,
            revents: 0,
        };
        // SAFETY: `pfd` is an initialized `libc::pollfd` of length `1`, and
        // `guard.connection_fd()` remains live and borrowed for the entire `poll` call.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc == 0 {
            return Err("Wayland roundtrip timed out".to_string());
        }
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            drop(guard);
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(format!("Wayland roundtrip poll error: {err}"));
        }
        match guard.read() {
            Ok(0) if (pfd.revents & (libc::POLLHUP | libc::POLLNVAL)) != 0 => {
                return Err("Wayland compositor closed connection".to_string());
            }
            Ok(_) => {}
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("Wayland roundtrip read error: {e}")),
        }
    }
    Ok(())
}

/// Connected Wayland virtual pointer + keyboard injector for isolated nested-compositor verification.
pub struct WaylandVirtualInput {
    conn: Connection,
    event_queue: wayland_client::EventQueue<RegistryState>,
    state: RegistryState,
    pointer: Option<ZwlrVirtualPointerV1>,
    keyboard: Option<ZwpVirtualKeyboardV1>,
}

impl WaylandVirtualInput {
    /// Connect to `$WAYLAND_DISPLAY` only if isolated probe authorization or nested Niri is active.
    pub fn try_connect_authorized() -> Result<Option<Self>, String> {
        if !is_isolated_wayland_probe_authorized() {
            return Ok(None);
        }
        if std::env::var_os("WAYLAND_DISPLAY")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            return Ok(None);
        }

        let conn = Connection::connect_to_env()
            .map_err(|e| format!("Wayland virtual input connect error: {e}"))?;
        let mut event_queue = conn.new_event_queue::<RegistryState>();
        let qh = event_queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = RegistryState::default();
        roundtrip_bounded(&conn, &mut event_queue, &mut state, ROUNDTRIP_TIMEOUT)
            .map_err(|e| format!("Wayland registry roundtrip error: {e}"))?;

        let pointer = state
            .pointer_mgr
            .as_ref()
            .map(|mgr| mgr.create_virtual_pointer(state.seat.as_ref(), &qh, ()));

        let keyboard = if let (Some(kmgr), Some(seat)) = (&state.keyboard_mgr, &state.seat) {
            let vk = kmgr.create_virtual_keyboard(seat, &qh, ());
            let (fd, size) = create_keymap_memfd()?;
            // WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 = 1
            vk.keymap(1, fd.as_fd(), size);
            Some(vk)
        } else {
            None
        };

        roundtrip_bounded(&conn, &mut event_queue, &mut state, ROUNDTRIP_TIMEOUT)
            .map_err(|e| format!("Wayland virtual device init error: {e}"))?;

        Ok(Some(Self {
            conn,
            event_queue,
            state,
            pointer,
            keyboard,
        }))
    }

    pub const fn has_keyboard(&self) -> bool {
        self.keyboard.is_some()
    }

    pub const fn has_pointer(&self) -> bool {
        self.pointer.is_some()
    }

    /// Inject absolute pointer motion and optional button click or vertical scroll.
    pub fn inject_pointer(
        &mut self,
        x: u32,
        y: u32,
        extent_w: u32,
        extent_h: u32,
        click_button: Option<u32>,
        scroll_dy: Option<f64>,
    ) -> Result<(), String> {
        let Some(ptr) = &self.pointer else {
            return Ok(());
        };
        let t = now_ms();
        let w = extent_w.max(1);
        let h = extent_h.max(1);
        ptr.motion_absolute(t, x.min(w - 1), y.min(h - 1), w, h);
        ptr.frame();

        if let Some(btn) = click_button {
            let linux_btn = match btn {
                1 => 0x110, // BTN_LEFT
                2 => 0x112, // BTN_MIDDLE
                3 => 0x111, // BTN_RIGHT
                other => other,
            };
            ptr.button(t.wrapping_add(1), linux_btn, ButtonState::Pressed);
            ptr.frame();
            ptr.button(t.wrapping_add(2), linux_btn, ButtonState::Released);
            ptr.frame();
        }

        if let Some(dy) = scroll_dy.and_then(sanitize_scroll_dy) {
            // Niri initializes its per-frame `AxisFrame` on the first timestamped `axis` request
            // and ignores `axis_source` when no frame exists yet, so emit `axis` -> `axis_source`
            // -> `frame` in order.
            ptr.axis(t.wrapping_add(3), Axis::VerticalScroll, dy);
            ptr.axis_source(AxisSource::Wheel);
            ptr.frame();
        }

        self.conn
            .flush()
            .map_err(|e| format!("Wayland virtual pointer flush error: {e}"))?;
        let _ = self.event_queue.dispatch_pending(&mut self.state);
        Ok(())
    }

    /// Inject a Linux evdev keycode press + release sequence and flush.
    pub fn inject_key(&mut self, evdev_key: u32, mods_depressed: u32) -> Result<(), String> {
        let Some(kb) = &self.keyboard else {
            return Ok(());
        };
        let t = now_ms();
        kb.modifiers(mods_depressed, 0, 0, 0);
        kb.key(t, evdev_key, WEnum::Value(KeyState::Pressed).into());
        kb.key(
            t.wrapping_add(1),
            evdev_key,
            WEnum::Value(KeyState::Released).into(),
        );
        if mods_depressed != 0 {
            kb.modifiers(0, 0, 0, 0);
        }
        self.conn
            .flush()
            .map_err(|e| format!("Wayland virtual keyboard flush error: {e}"))?;
        let _ = self.event_queue.dispatch_pending(&mut self.state);
        Ok(())
    }

    /// Inject a Linux evdev keycode press + release sequence and synchronize with the compositor
    /// via a full `wl_display.sync` roundtrip so the keystroke has been processed before returning.
    pub fn inject_key_roundtrip(
        &mut self,
        evdev_key: u32,
        mods_depressed: u32,
    ) -> Result<(), String> {
        let Some(kb) = &self.keyboard else {
            return Err(
                "zwp_virtual_keyboard_manager_v1 was not advertised by Wayland compositor"
                    .to_string(),
            );
        };
        let t = now_ms();
        kb.modifiers(mods_depressed, 0, 0, 0);
        kb.key(t, evdev_key, WEnum::Value(KeyState::Pressed).into());
        kb.key(
            t.wrapping_add(2),
            evdev_key,
            WEnum::Value(KeyState::Released).into(),
        );
        if mods_depressed != 0 {
            kb.modifiers(0, 0, 0, 0);
        }
        roundtrip_bounded(
            &self.conn,
            &mut self.event_queue,
            &mut self.state,
            ROUNDTRIP_TIMEOUT,
        )
        .map_err(|e| format!("Wayland virtual keyboard roundtrip error: {e}"))?;
        Ok(())
    }
}

impl Drop for WaylandVirtualInput {
    fn drop(&mut self) {
        if let Some(ptr) = self.pointer.take() {
            ptr.destroy();
        }
        if let Some(kb) = self.keyboard.take() {
            kb.destroy();
        }
        let _ = self.conn.flush();
    }
}

pub(super) fn now_ms() -> u32 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let epoch = EPOCH.get_or_init(Instant::now);
    (Instant::now().saturating_duration_since(*epoch).as_millis() & 0xffff_ffff) as u32
}
