//! Core public types, error enum, and MCCS opcode constants for the pure-Rust display brightness
//! engine (`BrightnessError`, `BrightnessBackend`, `VCP_FEATURE_LUMINANCE`).
//!
//! ## What This Module Owns
//! - Shared public data contracts returned by discovery and hardware I/O (`backlight.rs`),
//!   DDC/CI protocol helpers (`ddcci.rs`), and the async controller (`controller.rs`).
//!
//! ## What This Module Does NOT Own
//! - Sysfs/logind/DRM filesystem discovery or writes (`backlight.rs`).
//! - `/dev/i2c-*` VESA DDC/CI packet I/O (`ddcci.rs`).
//! - Lock-free cache or background coalescing writer tasks (`controller.rs`).
//!
//! ## Degradation & Safety Boundaries
//! - Pure data definitions with zero I/O or panicking paths; absent hardware is represented
//!   explicitly via `BrightnessBackend::Unavailable` and `BrightnessError::NoDisplayAvailable`.

use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// VESA MCCS VCP feature opcode `0x10` (Luminance / Brightness).
pub const VCP_FEATURE_LUMINANCE: u8 = 0x10;

/// Typed errors produced by sysfs, `logind`, and direct `/dev/i2c-*` DDC/CI brightness operations.
#[derive(Debug, Error)]
pub enum BrightnessError {
    #[error("no backlight or DDC/CI display available")]
    NoDisplayAvailable,

    #[error("sysfs backlight I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("DDC/CI I2C error ({status}) on {target}")]
    Ddc { status: i32, target: String },
}

/// Discovered hardware control backend for display luminance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrightnessBackend {
    SysfsBacklight {
        device_name: String,
        sysfs_dir: PathBuf,
        max_raw: u64,
    },
    DdcCi {
        output_name: String,
        i2c_bus: Option<i32>,
    },
    Unavailable,
}

impl BrightnessBackend {
    /// Return the human-readable backlight device or DRM connector name, if available.
    pub fn output_name(&self) -> Option<&str> {
        match self {
            Self::SysfsBacklight { device_name, .. } => Some(device_name.as_str()),
            Self::DdcCi { output_name, .. } => Some(output_name.as_str()),
            Self::Unavailable => None,
        }
    }
}
