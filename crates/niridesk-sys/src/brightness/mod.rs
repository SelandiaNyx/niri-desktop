//! Universal pure-Rust display brightness engine (`BrightnessController`, `BrightnessBackend`)
//! for internal laptop backlights (`/sys/class/backlight/*` + unprivileged `org.freedesktop.login1`
//! `SetBrightness` fallback) and external DDC/CI monitors (direct `/dev/i2c-*` VESA MCCS ioctls,
//! zero `ddcutil` CLI or `libddcutil.so.*` dependency).
//!
//! ## What This Module Owns
//! - Thin facade re-exporting public types, hardware discovery, blocking I/O, DDC/CI protocol
//!   helpers, and the lock-free async controller from cohesive sibling submodules:
//!   - [`types`]: `VCP_FEATURE_LUMINANCE`, `BrightnessError`, `BrightnessBackend`.
//!   - [`backlight`]: multi-backlight sysfs/DRM discovery and blocking sysfs/`logind` I/O.
//!   - [`ddcci`]: pure-Rust `/dev/i2c-<N>` DDC/CI VCP `0x10` framing, ioctls, and bus cooldowns.
//!   - [`controller`]: `<1ms` (`AtomicU8`) state cache and single-slot coalesced async writer.
//!
//! ## What This Module Does NOT Own
//! - Niri display layout configuration (`niri.rs`) or hardware gamma/night-light LUTs (`niridesk-wayland`).
//!
//! ## Degradation & Safety Boundaries
//! - Absent backlights, missing `/dev/i2c-*` nodes, or unreadable I2C permissions cleanly degrade to
//!   `BrightnessBackend::Unavailable` / `BrightnessError::NoDisplayAvailable` without panicking.
//! - Laptop sysfs writes clamp raw values to `>= 1` whenever `percent > 0` so panels never go black
//!   at `1%`.

mod backlight;
mod controller;
mod ddcci;
mod types;

#[cfg(test)]
mod tests;

pub use backlight::{
    ddcutil_cli_available, detect_brightness_backend, read_hardware_brightness_blocking,
    write_hardware_brightness_blocking,
};
pub use controller::BrightnessController;
pub use ddcci::{
    DDC_CI_SLAVE_ADDR, encode_vcp_get_request, encode_vcp_set_request,
    enumerate_i2c_bus_numbers_in, has_any_i2c_dev_in, parse_vcp_get_reply,
};
pub use types::{BrightnessBackend, BrightnessError, VCP_FEATURE_LUMINANCE};
