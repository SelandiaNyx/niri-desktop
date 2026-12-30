//! Lightweight borderless GTK4 Pin-to-Screen floating sticker window (`niridesk-capture pin
//! <FILE>`, `--pin` flag on capture commands, and toolbar "Pin / 贴图" action).
//!
//! ## Submodules
//! - `state`: `CAPTURE_PRGNAME`, RAII `ScanInFlightGuard`, `PinViewState` math, CLI parsers, and copy inventory.
//! - `actions`: copy/save/OCR/QR async worker callbacks and hover button factory.
//! - `window`: borderless GTK4 sticker window setup, Cairo draw callback, gestures, shortcuts, and loop.
//! - `tests`: clamping, parser, prgname, concurrency guard, and single-language copy unit tests.

mod actions;
mod state;
#[cfg(test)]
mod tests;
mod window;

pub use self::state::{
    CAPTURE_PRGNAME, PIN_OPACITY_MAX, PIN_OPACITY_MIN, PIN_OPACITY_STEP, PIN_SCALE_MAX,
    PIN_SCALE_MIN, PIN_SCALE_STEP, PinViewState, ScanInFlightGuard, ScanInFlightPermit,
    clamp_pin_opacity, clamp_pin_scale, collect_pin_ui_copy, ensure_capture_prgname,
    parse_opacity_milli, parse_scale_milli,
};
pub use self::window::{run_pin_file, run_pin_window};
pub(crate) use self::window::{run_pin_file_with_options, run_pin_window_with_options};

#[cfg(test)]
use self::state::PIN_MIN_WINDOW_PX;
