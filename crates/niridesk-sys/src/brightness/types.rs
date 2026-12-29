//! Brightness values and opaque, short-lived identities. The display label
//! never authorizes I/O. Only a target from discovery can be read or changed.
//! A level describes the actual control in its own units, including zero.

use std::path::PathBuf;
use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum BrightnessError {
    #[error("no connected display control")]
    NoDisplayAvailable,
    #[error("select a display first")]
    Ambiguous,
    #[error("read this display before adjusting")]
    NotRead,
    #[error("display is asleep")]
    Sleeping,
    #[error("display mapping could not be verified")]
    Unverified,
    #[error("optional display utility unavailable")]
    MissingTool,
    #[error("access denied")]
    Permission,
    #[error("display did not return a valid level")]
    Unreadable,
    #[error("the target or its level changed")]
    Changed,
    #[error("choose brightness between one and one hundred percent")]
    InvalidLevel,
    #[error("the display is busy")]
    Busy,
    #[error("unable to confirm the requested level")]
    Unconfirmed,
    #[error("brightness worker is unavailable")]
    Unavailable,
}

pub(super) type Result<T> = std::result::Result<T, BrightnessError>;

/// Display metadata only. There is intentionally no way to write through
/// this enum or to construct a live control from persisted settings.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    pub fn output_name(&self) -> Option<&str> {
        match self {
            Self::SysfsBacklight { device_name, .. } => Some(device_name),
            Self::DdcCi { output_name, .. } => Some(output_name),
            Self::Unavailable => None,
        }
    }
}

/// A fingerprint of this sysfs instance and (for DDC) the connector, full
/// EDID and bus endpoints. It is never persisted or used as a path.
pub type BrightnessKey = [u8; 32];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Link {
    Panel { attr: (u64, u64) },
    External { bus: u8 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrightnessDevice {
    pub(super) backend: BrightnessBackend,
    pub(super) link: Link,
    pub(super) key: BrightnessKey,
}

impl BrightnessDevice {
    pub fn backend(&self) -> &BrightnessBackend {
        &self.backend
    }
    pub fn key(&self) -> BrightnessKey {
        self.key
    }
    pub fn is_external(&self) -> bool {
        matches!(self.link, Link::External { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrightnessProblem {
    pub name: String,
    pub reason: BrightnessError,
    pub(super) external: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrightnessInventory {
    pub devices: Vec<BrightnessDevice>,
    pub problems: Vec<BrightnessProblem>,
}

impl BrightnessInventory {
    pub fn find(&self, key: BrightnessKey) -> Result<&BrightnessDevice> {
        let mut found = self.devices.iter().filter(|d| d.key == key);
        let Some(first) = found.next() else {
            return Err(BrightnessError::Changed);
        };
        if found.next().is_some() {
            return Err(BrightnessError::Ambiguous);
        }
        Ok(first)
    }

    /// Never choose the first responding bus or the largest raw range. A
    /// broken second display does not turn the first into a user's choice.
    pub fn single(&self) -> Result<&BrightnessDevice> {
        use BrightnessError::*;
        match self.devices.as_slice() {
            [d] if self.problems.is_empty()
                || (!d.is_external()
                    && self
                        .problems
                        .iter()
                        .all(|p| p.external && p.reason == Sleeping)) =>
            {
                Ok(d)
            }
            [] => Err(self
                .problems
                .first()
                .map_or(NoDisplayAvailable, |p| p.reason)),
            _ => Err(Ambiguous),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Level {
    pub raw: u64,
    pub max: u64,
}

impl Level {
    pub fn checked(raw: u64, max: u64) -> Result<Self> {
        if max == 0 || raw > max {
            return Err(BrightnessError::Unreadable);
        }
        Ok(Self { raw, max })
    }
    pub fn percent(self) -> u8 {
        let max = u128::from(self.max);
        ((u128::from(self.raw) * 100 + max / 2) / max) as u8
    }
    pub fn for_percent(self, percent: u8) -> Self {
        // Round once. Do not let a non-zero setting black out small panels.
        let raw = (u128::from(percent.clamp(1, 100)) * u128::from(self.max) + 50) / 100;
        Self {
            raw: (raw as u64).max(1),
            max: self.max,
        }
    }
    pub fn step(self, delta: i16) -> Self {
        if delta == 0 || (delta < 0 && self.raw == 0) {
            return self;
        }
        // One key press must advance a coarse-grained panel by at least one step.
        let pct = (i32::from(self.percent()) + i32::from(delta)).clamp(1, 100) as u8;
        let mut next = self.for_percent(pct);
        if delta > 0 {
            next.raw = next.raw.max(self.raw.saturating_add(1).min(self.max));
        } else {
            next.raw = next.raw.min(self.raw.saturating_sub(1).max(1));
        }
        next
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrightnessReading {
    pub(super) device: BrightnessDevice,
    pub(super) level: Level,
}

impl BrightnessReading {
    pub fn device(&self) -> &BrightnessDevice {
        &self.device
    }
    pub fn percent(&self) -> u8 {
        self.level.percent()
    }
    pub fn raw(&self) -> (u64, u64) {
        (self.level.raw, self.level.max)
    }
}
