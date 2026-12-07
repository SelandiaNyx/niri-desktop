//! Pure-Rust Wayland virtual pointer (`zwlr_virtual_pointer_manager_v1`) and
//! virtual keyboard (`zwp_virtual_keyboard_manager_v1`) stress driver for Wave 3 Monkey Testing.
//!
//! Safety: Refuses to inject physical-equivalent Wayland input events unless explicitly
//! running inside an isolated nested compositor probe (`SELANDIA_PRIVATE_PROBE=1` or
//! `SELANDIA_MONKEY_ALLOW_WAYLAND_INPUT=1`).

use std::ffi::CString;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::{SystemTime, UNIX_EPOCH};

use wayland_client::protocol::wl_keyboard::KeyState;
use wayland_client::protocol::wl_pointer::{Axis, ButtonState};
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

/// Minimal valid XKB v1 keymap covering Escape, Return, Tab, BackSpace, Arrows, Space, and ASCII letters/digits.
const MINIMAL_XKB_KEYMAP: &str = r#"xkb_keymap {
xkb_keycodes "minimal" {
    minimum = 8;
    maximum = 255;
    <ESC>  = 9;
    <AE01> = 10;
    <AE02> = 11;
    <BKSP> = 22;
    <TAB>  = 23;
    <AD01> = 24;
    <AD02> = 25;
    <AD03> = 26;
    <RTRN> = 36;
    <AC01> = 38;
    <LFSH> = 50;
    <AB04> = 55;
    <SPCE> = 65;
    <LCTL> = 37;
    <LALT> = 64;
    <UP>   = 111;
    <LEFT> = 113;
    <RGHT> = 114;
    <DOWN> = 116;
};
xkb_types "minimal" {
    virtual_modifiers NumLock;
    type "ONE_LEVEL" {
        modifiers= none;
        level_name[Level1]= "Any";
    };
    type "TWO_LEVEL" {
        modifiers= Shift;
        map[Shift]= Level2;
        level_name[Level1]= "Base";
        level_name[Level2]= "Shift";
    };
};
xkb_compatibility "minimal" {
    interpret Any+AnyOf(all) {
        action= SetMods(modifiers=modMapMods,clearLocks);
    };
};
xkb_symbols "minimal" {
    key <ESC>  { [ Escape ] };
    key <AE01> { [ 1, exclam ] };
    key <AE02> { [ 2, at ] };
    key <BKSP> { [ BackSpace ] };
    key <TAB>  { [ Tab ] };
    key <AD01> { [ q, Q ] };
    key <AD02> { [ w, W ] };
    key <AD03> { [ e, E ] };
    key <RTRN> { [ Return ] };
    key <AC01> { [ a, A ] };
    key <AB04> { [ v, V ] };
    key <SPCE> { [ space ] };
    key <LFSH> { [ Shift_L ] };
    key <LCTL> { [ Control_L ] };
    key <LALT> { [ Alt_L ] };
    key <UP>   { [ Up ] };
    key <LEFT> { [ Left ] };
    key <RGHT> { [ Right ] };
    key <DOWN> { [ Down ] };
    modifier_map Shift   { <LFSH> };
    modifier_map Control { <LCTL> };
    modifier_map Mod1    { <LALT> };
};
};
"#;

/// Check whether live Wayland virtual input injection is safely authorized in the current environment.
pub fn is_isolated_wayland_probe_authorized() -> bool {
    if std::env::var("SELANDIA_MONKEY_ALLOW_WAYLAND_INPUT").ok().as_deref() == Some("1") {
        return true;
    }
    let private_probe = std::env::var("SELANDIA_PRIVATE_PROBE").ok().as_deref() == Some("1");
    let isolated_state = std::env::var("XDG_STATE_HOME")
        .ok()
        .is_some_and(|p| p.contains("selandia-smoke-") || p.contains("selandia-monkey-"));
    private_probe && isolated_state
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

/// Connected Wayland virtual pointer + keyboard injector for isolated nested-compositor fuzzing.
pub struct WaylandVirtualInput {
    conn: Connection,
    event_queue: wayland_client::EventQueue<RegistryState>,
    state: RegistryState,
    pointer: Option<ZwlrVirtualPointerV1>,
    keyboard: Option<ZwpVirtualKeyboardV1>,
}

impl WaylandVirtualInput {
    /// Connect to `$WAYLAND_DISPLAY` only if isolated probe authorization is active.
    pub fn try_connect_authorized() -> Result<Option<Self>, String> {
        if !is_isolated_wayland_probe_authorized() {
            return Ok(None);
        }
        let conn = Connection::connect_to_env()
            .map_err(|e| format!("Wayland virtual input connect error: {e}"))?;
        let mut event_queue = conn.new_event_queue::<RegistryState>();
        let qh = event_queue.handle();
        let _registry = conn.display().get_registry(&qh, ());
        let mut state = RegistryState::default();
        event_queue
            .roundtrip(&mut state)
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

        event_queue
            .roundtrip(&mut state)
            .map_err(|e| format!("Wayland virtual device init error: {e}"))?;

        Ok(Some(Self {
            conn,
            event_queue,
            state,
            pointer,
            keyboard,
        }))
    }

    /// Inject absolute pointer motion and optional left-button (`BTN_LEFT = 0x110`) click or vertical scroll.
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

        if let Some(dy) = scroll_dy {
            ptr.axis(t.wrapping_add(3), Axis::VerticalScroll, dy);
            ptr.frame();
        }

        self.conn
            .flush()
            .map_err(|e| format!("Wayland virtual pointer flush error: {e}"))?;
        let _ = self.event_queue.dispatch_pending(&mut self.state);
        Ok(())
    }

    /// Inject a Linux evdev keycode press + release sequence.
    pub fn inject_key(&mut self, evdev_key: u32, mods_depressed: u32) -> Result<(), String> {
        let Some(kb) = &self.keyboard else {
            return Ok(());
        };
        let t = now_ms();
        kb.modifiers(mods_depressed, 0, 0, 0);
        kb.key(
            t,
            evdev_key,
            WEnum::Value(KeyState::Pressed).into(),
        );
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

/// Map common X11/GDK keyvals used by `MonkeyAction::SyntheticKey` to Linux evdev keycodes.
pub const fn gdk_keyval_to_evdev(keyval: u32) -> u32 {
    match keyval {
        0xff1b => 1,   // Escape -> KEY_ESC
        0xff08 => 14,  // BackSpace -> KEY_BACKSPACE
        0xff09 => 15,  // Tab -> KEY_TAB
        0xff0d => 28,  // Return -> KEY_ENTER
        0x0020 => 57,  // Space -> KEY_SPACE
        0xff51 => 105, // Left -> KEY_LEFT
        0xff52 => 103, // Up -> KEY_UP
        0xff53 => 106, // Right -> KEY_RIGHT
        0xff54 => 108, // Down -> KEY_DOWN
        0x0071 | 0x0051 => 16, // q / Q
        0x0077 | 0x0057 => 17, // w / W
        0x0065 | 0x0045 => 18, // e / E
        0x0061 | 0x0041 => 30, // a / A
        0x0076 | 0x0056 => 47, // v / V
        0x0031 => 2,           // 1
        0x0032 => 3,           // 2
        _ => 30,               // KEY_A safe printable fallback
    }
}

fn create_keymap_memfd() -> Result<(OwnedFd, u32), String> {
    let name = CString::new("selandia-monkey-xkb").map_err(|e| e.to_string())?;
    // SAFETY: `name` is a valid NUL-terminated C string; `MFD_CLOEXEC` prevents FD leaks across exec.
    let raw_fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw_fd < 0 {
        return Err(format!(
            "memfd_create failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `raw_fd` is a newly created valid file descriptor owned exclusively here.
    let owned = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let mut file = std::fs::File::from(owned);
    let mut payload = Vec::with_capacity(MINIMAL_XKB_KEYMAP.len() + 1);
    payload.extend_from_slice(MINIMAL_XKB_KEYMAP.as_bytes());
    payload.push(0); // XKB v1 Wayland keymaps include trailing NUL byte in size.
    file.write_all(&payload)
        .map_err(|e| format!("write keymap memfd failed: {e}"))?;
    let size = u32::try_from(payload.len()).map_err(|e| e.to_string())?;
    Ok((OwnedFd::from(file), size))
}

fn now_ms() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_millis() & 0xffff_ffff) as u32)
        .unwrap_or(0)
}
