//! Native Wayland idle notification & surface inhibitor (`ext-idle-notify-v1` v2 +
//! `zwp-idle-inhibit-v1`, replacing `swayidle` x2), hardware Kelvin Night Light gamma LUT
//! controller (`zwlr-gamma-control-v1`, replacing `wlsunset`), and compositor background blur
//! region helper (`ext-background-effect-v1`).
//!
//! Thin facade organizing [`idle_watcher`], [`idle_handle`], [`gamma`], and [`blur`] submodules
//! along with shared error types and Kelvin temperature constants.

use std::io;

use thiserror::Error;

mod blur;
mod gamma;
mod idle_handle;
mod idle_watcher;

#[cfg(test)]
mod tests;

pub use self::blur::{
    BlurRegionRect, SurfaceBlurEffect, capabilities_support_blur, probe_compositor_blur_support,
};
pub use self::gamma::{
    GammaRampTable, NightLightController, compute_kelvin_gamma_ramps, kelvin_to_srgb_multipliers,
};
pub use self::idle_handle::IdleWatcherHandle;
pub use self::idle_watcher::{
    IdleEvent, IdlePowerSchedule, IdleStage, IdleTimeoutConfig, IdleWatcher, SurfaceIdleInhibitor,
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

    #[error("invalid protocol state: {0}")]
    InvalidState(&'static str),
}
