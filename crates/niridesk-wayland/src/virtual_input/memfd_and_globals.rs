//! Paste chord classification, sealed `memfd` allocation for immutable XKB keymaps,
//! monotonic millisecond timestamps, and Wayland registry global dispatch state.

use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;
use wayland_client::protocol::{wl_output, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};

use crate::misc::zwp_virtual_keyboard_v1::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use crate::wlr::zwlr_virtual_pointer_v1::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use super::keymap_consts::TERMINAL_APP_IDS;

/// Selected paste chord dispatched by [`super::VirtualKeyboard::inject_paste_for_app`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteChord {
    /// Standard GUI application paste (`Ctrl+V`).
    CtrlV,
    /// Terminal emulator paste (`Ctrl+Shift+V`).
    CtrlShiftV,
}

/// Pointer scroll axis orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Error)]
pub enum VirtualInputError {
    #[error("Wayland connection failed: {0}")]
    Connect(#[from] wayland_client::ConnectError),

    #[error("Wayland dispatch failed: {0}")]
    Dispatch(#[from] wayland_client::DispatchError),

    #[error("Wayland backend error: {0}")]
    Backend(#[from] wayland_client::backend::WaylandError),

    #[error("compositor missing required global '{0}'")]
    MissingGlobal(&'static str),

    #[error("system I/O error creating virtual input buffer: {0}")]
    Io(#[from] io::Error),
}

/// Check whether `focused_app_id` matches a terminal emulator (`Alacritty`, `kitty`, `foot`,
/// `com.mitchellh.ghostty`, `org.wezfurlong.wezterm`, `xterm`, `konsole`, etc.).
pub fn is_terminal_app_id(focused_app_id: Option<&str>) -> bool {
    let Some(raw) = focused_app_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    TERMINAL_APP_IDS.iter().any(|candidate| {
        if raw.eq_ignore_ascii_case(candidate) {
            return true;
        }
        // Only match reverse-DNS tail segments for names >= 4 chars so short identifiers like
        // `"st"` or `"rio"` never falsely match unrelated app IDs (e.g. `com.example.st`).
        candidate.len() >= 4
            && raw
                .rsplit('.')
                .next()
                .is_some_and(|tail| tail.eq_ignore_ascii_case(candidate))
    })
}

/// Select `Ctrl+Shift+V` for terminal emulators and `Ctrl+V` for all other Wayland/XWayland windows.
pub fn paste_chord_for_app(focused_app_id: Option<&str>) -> PasteChord {
    if is_terminal_app_id(focused_app_id) {
        PasteChord::CtrlShiftV
    } else {
        PasteChord::CtrlV
    }
}

/// Allocate a sealed, `CLOEXEC` anonymous `memfd` containing `bytes` (rewound to offset 0).
///
/// Uses `MFD_ALLOW_SEALING` + `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL` so the
/// immutable XKB keymap payload shared with the compositor cannot be truncated or mutated.
pub fn create_memfd_with_bytes(name: &CStr, bytes: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: `name` is a valid C string; `MFD_CLOEXEC` prevents leaking across exec and
    // `MFD_ALLOW_SEALING` enables immutable sealing after the write completes.
    let raw_fd = unsafe {
        libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING)
    };
    if raw_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `memfd_create` returned a fresh valid FD owned by `fd`.
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

    let mut written = 0_usize;
    while written < bytes.len() {
        let slice = &bytes[written..];
        // SAFETY: `fd` is valid and `slice` points to initialized bytes.
        let n = unsafe {
            libc::write(
                fd.as_raw_fd(),
                slice.as_ptr().cast::<libc::c_void>(),
                slice.len(),
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "memfd write returned 0 bytes",
            ));
        }
        written += n as usize;
    }

    // SAFETY: Rewind cursor to byte 0 for Wayland compositor `mmap`/read.
    let pos = unsafe { libc::lseek(fd.as_raw_fd(), 0, libc::SEEK_SET) };
    if pos < 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: No writable mappings exist; sealing prevents truncation/growth/mutation (`SIGBUS`).
    let seal_rc = unsafe {
        libc::fcntl(
            fd.as_raw_fd(),
            libc::F_ADD_SEALS,
            libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE | libc::F_SEAL_SEAL,
        )
    };
    if seal_rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

pub(super) fn monotonic_ms() -> u32 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack `timespec`.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
    if rc == 0 {
        let ms = (ts.tv_sec as u64)
            .wrapping_mul(1000)
            .wrapping_add((ts.tv_nsec as u64) / 1_000_000);
        ms as u32
    } else {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u32)
            .unwrap_or(0)
    }
}

pub(super) struct InputGlobalsState {
    pub(super) seat: Option<wl_seat::WlSeat>,
    pub(super) outputs: Vec<wl_output::WlOutput>,
    pub(super) vkbd_manager: Option<ZwpVirtualKeyboardManagerV1>,
    pub(super) vptr_manager: Option<ZwlrVirtualPointerManagerV1>,
}

impl InputGlobalsState {
    pub(super) fn new() -> Self {
        Self {
            seat: None,
            outputs: Vec::new(),
            vkbd_manager: None,
            vptr_manager: None,
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for InputGlobalsState {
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
                "wl_output" => {
                    state.outputs.push(registry.bind::<wl_output::WlOutput, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    ));
                }
                "zwp_virtual_keyboard_manager_v1" if state.vkbd_manager.is_none() => {
                    state.vkbd_manager = Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                "zwlr_virtual_pointer_manager_v1" if state.vptr_manager.is_none() => {
                    state.vptr_manager = Some(registry.bind::<ZwlrVirtualPointerManagerV1, _, _>(
                        name,
                        version.min(2),
                        qh,
                        (),
                    ));
                }
                _ => {}
            }
        }
    }
}

delegate_noop!(InputGlobalsState: ignore wl_seat::WlSeat);
delegate_noop!(InputGlobalsState: ignore wl_output::WlOutput);
delegate_noop!(InputGlobalsState: ZwpVirtualKeyboardManagerV1);
delegate_noop!(InputGlobalsState: ZwpVirtualKeyboardV1);
delegate_noop!(InputGlobalsState: ZwlrVirtualPointerManagerV1);
delegate_noop!(InputGlobalsState: ZwlrVirtualPointerV1);
