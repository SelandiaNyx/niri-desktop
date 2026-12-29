//! Protocol-1 opt-in performance review. The opaque revision belongs to the
//! shell worker and binds the reviewed local file and power-service state.
//! No paths, commands, free-form profile names or unbounded lists on the wire.

use super::PerfMode;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PerformanceAction {
    Inspect,
    SetMode { revision: [u8; 32], mode: PerfMode },
    SetAuto { revision: [u8; 32], enabled: bool },
    Undo { revision: [u8; 32] },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerformanceSettings {
    pub mode: PerfMode,
    pub auto_enabled: bool,
}

/// The power daemon has three hardware preferences. Gaming is a desktop
/// policy which may request Performance, never a fourth hardware profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerProfile {
    Saver,
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const fn for_mode(mode: PerfMode) -> Self {
        match mode {
            PerfMode::Eco => Self::Saver,
            PerfMode::Balanced => Self::Balanced,
            PerfMode::Performance | PerfMode::Gaming => Self::Performance,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Saver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerStatus {
    pub active: PowerProfile,
    pub saver: bool,
    pub balanced: bool,
    pub performance: bool,
    pub held_elsewhere: bool,
    pub degraded: Option<bool>,
}

impl PowerStatus {
    pub fn supports(self, profile: PowerProfile) -> bool {
        match profile {
            PowerProfile::Saver => self.saver,
            PowerProfile::Balanced => self.balanced,
            PowerProfile::Performance => self.performance,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerformanceUndo {
    pub saved: PerformanceSettings,
    /// None means restore preferences only. Never overwrite an external
    /// change or reconstruct a previous power profile from a saved mode.
    pub restore_power: Option<PowerProfile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerformanceReview {
    pub revision: [u8; 32],
    pub saved: PerformanceSettings,
    pub power: Option<PowerStatus>,
    pub temporary_game: bool,
    pub undo: Option<PerformanceUndo>,
}

impl PerformanceReview {
    pub fn effective_mode(self) -> PerfMode {
        if self.temporary_game {
            PerfMode::Gaming
        } else {
            self.saved.mode
        }
    }
}
