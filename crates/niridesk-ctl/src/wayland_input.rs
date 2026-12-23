//! Pure-Rust Wayland virtual pointer (`zwlr_virtual_pointer_manager_v1`) and
//! virtual keyboard (`zwp_virtual_keyboard_manager_v1`) driver for Monkey Testing.
//!
//! Safety: Refuses to inject physical-equivalent Wayland input events into a physical
//! host desktop session; only activates when authorized via `NIRIDESK_PRIVATE_PROBE=1`,
//! `NIRIDESK_MONKEY_ALLOW_WAYLAND_INPUT=1`, or verified virtual nested Niri outputs (`winit`/`headless`).

use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

// Kernel-verified Linux `evdev` hardware keycodes (`<linux/input-event-codes.h>`).
pub const EVDEV_KEY_ESC: u32 = 1;
pub const EVDEV_KEY_BACKSPACE: u32 = 14;
pub const EVDEV_KEY_TAB: u32 = 15;
pub const EVDEV_KEY_T: u32 = 20;
pub const EVDEV_KEY_LEFTBRACE: u32 = 26;
pub const EVDEV_KEY_RIGHTBRACE: u32 = 27;
pub const EVDEV_KEY_ENTER: u32 = 28;
pub const EVDEV_KEY_A: u32 = 30;
pub const EVDEV_KEY_D: u32 = 32;
pub const EVDEV_KEY_H: u32 = 35;
pub const EVDEV_KEY_J: u32 = 36;
pub const EVDEV_KEY_K: u32 = 37;
pub const EVDEV_KEY_L: u32 = 38;
pub const EVDEV_KEY_X: u32 = 45;
pub const EVDEV_KEY_C: u32 = 46;
pub const EVDEV_KEY_V: u32 = 47;
pub const EVDEV_KEY_N: u32 = 49;
pub const EVDEV_KEY_SPACE: u32 = 57;
pub const EVDEV_KEY_HOME: u32 = 102;
pub const EVDEV_KEY_UP: u32 = 103;
pub const EVDEV_KEY_PAGEUP: u32 = 104;
pub const EVDEV_KEY_LEFT: u32 = 105;
pub const EVDEV_KEY_RIGHT: u32 = 106;
pub const EVDEV_KEY_END: u32 = 107;
pub const EVDEV_KEY_DOWN: u32 = 108;
pub const EVDEV_KEY_PAGEDOWN: u32 = 109;
pub const EVDEV_KEY_DELETE: u32 = 111;

/// Complete XKB v1 US QWERTY keymap (`xkb_keycode = evdev + 8`) covering all ASCII letters,
/// digits, brackets, modifiers, Escape, Return, Tab, BackSpace, Delete, Space, and navigation keys.
pub const MINIMAL_XKB_KEYMAP: &str = r#"xkb_keymap {
xkb_keycodes "minimal" {
    minimum = 8;
    maximum = 255;
    <ESC>  = 9;
    <AE01> = 10;
    <AE02> = 11;
    <AE03> = 12;
    <AE04> = 13;
    <AE05> = 14;
    <AE06> = 15;
    <AE07> = 16;
    <AE08> = 17;
    <AE09> = 18;
    <AE10> = 19;
    <BKSP> = 22;
    <TAB>  = 23;
    <AD01> = 24;
    <AD02> = 25;
    <AD03> = 26;
    <AD04> = 27;
    <AD05> = 28;
    <AD06> = 29;
    <AD07> = 30;
    <AD08> = 31;
    <AD09> = 32;
    <AD10> = 33;
    <AD11> = 34;
    <AD12> = 35;
    <RTRN> = 36;
    <LCTL> = 37;
    <AC01> = 38;
    <AC02> = 39;
    <AC03> = 40;
    <AC04> = 41;
    <AC05> = 42;
    <AC06> = 43;
    <AC07> = 44;
    <AC08> = 45;
    <AC09> = 46;
    <LFSH> = 50;
    <AB01> = 52;
    <AB02> = 53;
    <AB03> = 54;
    <AB04> = 55;
    <AB05> = 56;
    <AB06> = 57;
    <AB07> = 58;
    <LALT> = 64;
    <SPCE> = 65;
    <HOME> = 110;
    <UP>   = 111;
    <PGUP> = 112;
    <LEFT> = 113;
    <RGHT> = 114;
    <END>  = 115;
    <DOWN> = 116;
    <PGDN> = 117;
    <DELE> = 119;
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
    key <AE03> { [ 3, numbersign ] };
    key <AE04> { [ 4, dollar ] };
    key <AE05> { [ 5, percent ] };
    key <AE06> { [ 6, asciicircum ] };
    key <AE07> { [ 7, ampersand ] };
    key <AE08> { [ 8, asterisk ] };
    key <AE09> { [ 9, parenleft ] };
    key <AE10> { [ 0, parenright ] };
    key <BKSP> { [ BackSpace ] };
    key <TAB>  { [ Tab ] };
    key <AD01> { [ q, Q ] };
    key <AD02> { [ w, W ] };
    key <AD03> { [ e, E ] };
    key <AD04> { [ r, R ] };
    key <AD05> { [ t, T ] };
    key <AD06> { [ y, Y ] };
    key <AD07> { [ u, U ] };
    key <AD08> { [ i, I ] };
    key <AD09> { [ o, O ] };
    key <AD10> { [ p, P ] };
    key <AD11> { [ bracketleft, braceleft ] };
    key <AD12> { [ bracketright, braceright ] };
    key <RTRN> { [ Return ] };
    key <AC01> { [ a, A ] };
    key <AC02> { [ s, S ] };
    key <AC03> { [ d, D ] };
    key <AC04> { [ f, F ] };
    key <AC05> { [ g, G ] };
    key <AC06> { [ h, H ] };
    key <AC07> { [ j, J ] };
    key <AC08> { [ k, K ] };
    key <AC09> { [ l, L ] };
    key <AB01> { [ z, Z ] };
    key <AB02> { [ x, X ] };
    key <AB03> { [ c, C ] };
    key <AB04> { [ v, V ] };
    key <AB05> { [ b, B ] };
    key <AB06> { [ n, N ] };
    key <AB07> { [ m, M ] };
    key <SPCE> { [ space ] };
    key <LFSH> { [ Shift_L ] };
    key <LCTL> { [ Control_L ] };
    key <LALT> { [ Alt_L ] };
    key <HOME> { [ Home ] };
    key <UP>   { [ Up ] };
    key <PGUP> { [ Prior ] };
    key <LEFT> { [ Left ] };
    key <RGHT> { [ Right ] };
    key <END>  { [ End ] };
    key <DOWN> { [ Down ] };
    key <PGDN> { [ Next ] };
    key <DELE> { [ Delete ] };
    modifier_map Shift   { <LFSH> };
    modifier_map Control { <LCTL> };
    modifier_map Mod1    { <LALT> };
};
};
"#;

fn is_probe_authorized_with(
    allow_wayland: Option<&str>,
    private_probe: Option<&str>,
    is_nested: impl FnOnce() -> bool,
) -> bool {
    if allow_wayland == Some("1") || private_probe == Some("1") {
        return true;
    }
    is_nested()
}

/// Check whether live Wayland virtual input injection is safely authorized in the current environment.
pub fn is_isolated_wayland_probe_authorized() -> bool {
    let allow = std::env::var("NIRIDESK_MONKEY_ALLOW_WAYLAND_INPUT").ok();
    let priv_probe = std::env::var("NIRIDESK_PRIVATE_PROBE").ok();
    is_probe_authorized_with(
        allow.as_deref(),
        priv_probe.as_deref(),
        is_active_wayland_display_nested_niri,
    )
}

fn verify_nested_niri_outputs_json(line: &str) -> bool {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let Some(outputs_obj) = val
        .get("Ok")
        .and_then(|ok| ok.get("Outputs"))
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };

    !outputs_obj.is_empty()
        && outputs_obj.keys().all(|name| {
            let lower = name.to_ascii_lowercase();
            lower.starts_with("winit") || lower.starts_with("headless")
        })
}

fn verify_nested_niri_outputs_on_socket(niri_sock: &Path) -> bool {
    let Ok(mut stream) = StdUnixStream::connect(niri_sock) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));
    if stream.write_all(b"\"Outputs\"\n").is_err() || stream.flush().is_err() {
        return false;
    }

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return false;
    }

    verify_nested_niri_outputs_json(&line)
}

/// Inspect the Niri IPC socket corresponding to `$WAYLAND_DISPLAY` to verify whether all outputs
/// on that Wayland display are virtual nested outputs (`winit*` / `headless*`) rather than
/// physical DRM connectors (`DP-*`, `HDMI-*`, `eDP-*`).
pub fn is_active_wayland_display_nested_niri() -> bool {
    let Some(wl_display) = std::env::var("WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
    else {
        return false;
    };

    let Some(niri_sock) = find_niri_socket_for_wayland_display(&wl_display) else {
        return false;
    };

    verify_nested_niri_outputs_on_socket(&niri_sock)
}

fn find_niri_socket_for_wayland_display(wl_display: &str) -> Option<PathBuf> {
    let wl_base = Path::new(wl_display)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(wl_display);

    if let Some(env_sock) = std::env::var_os("NIRI_SOCKET").map(PathBuf::from)
        && env_sock.exists()
    {
        let fname = env_sock
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if fname.contains(&format!(".{wl_base}.")) {
            return Some(env_sock);
        }
    }

    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)?;
    let prefix = format!("niri.{wl_base}.");
    let entries = fs::read_dir(&runtime_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with(&prefix) && name_str.ends_with(".sock") {
            return Some(entry.path());
        }
    }
    None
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

        if let Some(dy) = scroll_dy {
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
        self.event_queue
            .roundtrip(&mut self.state)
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

/// Map common X11/GDK keyvals used by `MonkeyAction::SyntheticKey` to Linux evdev keycodes.
pub const fn gdk_keyval_to_evdev(keyval: u32) -> u32 {
    match keyval {
        0xff1b => EVDEV_KEY_ESC,
        0xff08 => EVDEV_KEY_BACKSPACE,
        0xff09 => EVDEV_KEY_TAB,
        0xff0d => EVDEV_KEY_ENTER,
        0x0020 => EVDEV_KEY_SPACE,
        0xff51 => EVDEV_KEY_LEFT,
        0xff52 => EVDEV_KEY_UP,
        0xff53 => EVDEV_KEY_RIGHT,
        0xff54 => EVDEV_KEY_DOWN,
        0xffff => EVDEV_KEY_DELETE,
        0x0071 | 0x0051 => 16,          // q / Q
        0x0077 | 0x0057 => 17,          // w / W
        0x0065 | 0x0045 => 18,          // e / E
        0x0074 | 0x0054 => EVDEV_KEY_T, // t / T
        0x0061 | 0x0041 => EVDEV_KEY_A, // a / A
        0x0064 | 0x0044 => EVDEV_KEY_D, // d / D
        0x0068 | 0x0048 => EVDEV_KEY_H, // h / H
        0x006a | 0x004a => EVDEV_KEY_J, // j / J
        0x006b | 0x004b => EVDEV_KEY_K, // k / K
        0x006c | 0x004c => EVDEV_KEY_L, // l / L
        0x0078 | 0x0058 => EVDEV_KEY_X, // x / X
        0x0063 | 0x0043 => EVDEV_KEY_C, // c / C
        0x0076 | 0x0056 => EVDEV_KEY_V, // v / V
        0x006e | 0x004e => EVDEV_KEY_N, // n / N
        0x0031 => 2,                    // 1
        0x0032 => 3,                    // 2
        _ => EVDEV_KEY_A,
    }
}

fn create_keymap_memfd() -> Result<(OwnedFd, u32), String> {
    let name = CString::new("niridesk-monkey-xkb").map_err(|e| e.to_string())?;
    // SAFETY: `name` is a valid NUL-terminated C string; `MFD_CLOEXEC | MFD_ALLOW_SEALING` prevents
    // FD leaks and permits sealing the read-only keymap required by strict Wayland compositors.
    let raw_fd = unsafe {
        libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
    };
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
    use std::io::Seek;
    file.seek(std::io::SeekFrom::Start(0))
        .map_err(|e| format!("rewind keymap memfd failed: {e}"))?;
    let owned_fd = OwnedFd::from(file);
    use std::os::fd::AsRawFd;
    // SAFETY: Seal the keymap memfd immutable for `zwp_virtual_keyboard_v1::keymap`.
    unsafe {
        let _ = libc::fcntl(
            owned_fd.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE,
        );
    }
    let size = u32::try_from(payload.len()).map_err(|e| e.to_string())?;
    Ok((owned_fd, size))
}

fn now_ms() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_millis() & 0xffff_ffff) as u32)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek};
    use std::os::unix::net::UnixListener;

    #[test]
    fn safety_gate_authorizes_explicit_env_and_nested_outputs_but_blocks_physical_outputs() {
        assert!(is_probe_authorized_with(Some("1"), None, || false));
        assert!(is_probe_authorized_with(None, Some("1"), || false));
        assert!(is_probe_authorized_with(None, None, || true));
        assert!(!is_probe_authorized_with(Some("0"), Some("false"), || false));

        // Direct JSON output validation
        assert!(verify_nested_niri_outputs_json(
            r#"{"Ok":{"Outputs":{"winit-1":{},"headless-0":{}}}}"#
        ));
        assert!(!verify_nested_niri_outputs_json(
            r#"{"Ok":{"Outputs":{"DP-1":{}}}}"#
        ));
        assert!(!verify_nested_niri_outputs_json(
            r#"{"Ok":{"Outputs":{"winit-1":{},"HDMI-A-1":{}}}}"#
        ));
        assert!(!verify_nested_niri_outputs_json(r#"{"Ok":{"Outputs":{}}}"#));
        assert!(!verify_nested_niri_outputs_json(r#"{"Err":"nope"}"#));

        // Live Unix socket handshake verification
        let sock_dir = std::env::temp_dir().join(format!(
            "niridesk-ctl-wli-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&sock_dir).unwrap();
        let sock_path = sock_dir.join("niri-mock.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();

        let srv = std::thread::spawn(move || {
            for reply in [
                "{\"Ok\":{\"Outputs\":{\"headless-1\":{}}}}\n",
                "{\"Ok\":{\"Outputs\":{\"DP-1\":{}}}}\n",
            ] {
                if let Ok((stream, _)) = listener.accept() {
                    let mut reader = BufReader::new(&stream);
                    let mut req = String::new();
                    let _ = reader.read_line(&mut req);
                    assert_eq!(req.trim(), "\"Outputs\"");
                    let mut w = &stream;
                    let _ = w.write_all(reply.as_bytes());
                }
            }
        });

        assert!(verify_nested_niri_outputs_on_socket(&sock_path));
        assert!(!verify_nested_niri_outputs_on_socket(&sock_path));
        let _ = srv.join();
        assert!(!verify_nested_niri_outputs_on_socket(&sock_dir.join("missing.sock")));
        let _ = fs::remove_dir_all(&sock_dir);
    }

    #[test]
    fn keymap_memfd_and_evdev_table_cover_control_and_fallback_keys() {
        let (fd, size) = create_keymap_memfd().expect("create keymap memfd");
        assert_eq!(size as usize, MINIMAL_XKB_KEYMAP.len() + 1);
        let mut file = fs::File::from(fd);
        file.rewind().unwrap();
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).unwrap();
        assert_eq!(buf.last(), Some(&0), "Wayland keymap memfd must end with NUL byte");
        assert_eq!(&buf[..buf.len() - 1], MINIMAL_XKB_KEYMAP.as_bytes());

        assert_eq!(gdk_keyval_to_evdev(0xff1b), EVDEV_KEY_ESC);
        assert_eq!(gdk_keyval_to_evdev(0xff0d), EVDEV_KEY_ENTER);
        assert_eq!(gdk_keyval_to_evdev(0x0020), EVDEV_KEY_SPACE);
        assert_eq!(gdk_keyval_to_evdev(0x9999_9999), EVDEV_KEY_A);
    }
}
