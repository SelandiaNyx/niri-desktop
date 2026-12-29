//! Reviewed local day/night appearance plan under the trusted state root.
//! Only the active mode's fields are patched. Neither the current appearance
//! nor the independent night-light temperature schedule is ever changed here.
//! All entry points that touch disk must run off the UI thread.

use super::{Document, File, fields};
use crate::json_document::Object;
use std::{
    io::{self, ErrorKind},
    path::Path,
};

#[cfg(test)]
mod tests;

const KEYS: &[&str] = &["kind", "day_start_min", "night_start_min", "latitude_deg"];
const MAX_BYTES: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DayNightMode {
    #[default]
    Off,
    FixedClock,
    SolarLatitude,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayNightSettings {
    pub mode: DayNightMode,
    pub day_start_min: u16,
    pub night_start_min: u16,
    pub latitude_deg: f64,
}

impl Default for DayNightSettings {
    fn default() -> Self {
        Self {
            mode: DayNightMode::Off,
            day_start_min: 7 * 60,
            night_start_min: 19 * 60,
            latitude_deg: 35.0,
        }
    }
}

impl DayNightSettings {
    pub fn is_valid(self) -> bool {
        self.day_start_min < 1440
            && self.night_start_min < 1440
            && (self.mode != DayNightMode::FixedClock || self.day_start_min != self.night_start_min)
            && (-90.0..=90.0).contains(&self.latitude_deg)
    }
}

// The JSON reader has already checked the number grammar. Accept historical
// decimal and exponent forms only when they denote an exact minute. A float
// cast would silently accept e.g. 419.999999999999999999 as 420.
fn minute(raw: &str) -> Option<u16> {
    let (part, power) = match raw.split_once(['e', 'E']) {
        Some((part, exponent)) => (part, exponent.parse::<i32>().ok()?),
        None => (raw, 0),
    };
    let (whole, fraction) = part.split_once('.').unwrap_or((part, ""));
    let digits = format!("{whole}{fraction}");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    let number = digits.trim_end_matches('0');
    let scale = power
        .checked_sub(i32::try_from(fraction.len()).ok()?)?
        .checked_add(i32::try_from(digits.len() - number.len()).ok()?)?;
    let multiplier = 10_u16.checked_pow(u32::try_from(scale).ok()?)?;
    let n = number.parse::<u16>().ok()?.checked_mul(multiplier)?;
    (n < 1440).then_some(n)
}

pub(super) fn decode(raw: &str) -> io::Result<DayNightSettings> {
    if raw.len() > MAX_BYTES {
        return Err(ErrorKind::FileTooLarge.into());
    }
    let filtered = fields::known(File::DayNight, raw)?;
    let source = Object::parse(&filtered, KEYS.len())?;
    let kind = source.get("kind").ok_or(ErrorKind::InvalidData)?;
    let mode = match serde_json::from_str::<String>(kind).ok().as_deref() {
        Some("off") => DayNightMode::Off,
        Some("fixed_clock") => DayNightMode::FixedClock,
        Some("solar_latitude") => DayNightMode::SolarLatitude,
        _ => return Err(ErrorKind::InvalidData.into()),
    };
    let defaults = DayNightSettings::default();
    let clock = |key: &str, default: u16| match source.get(key) {
        Some(value) => minute(value).ok_or(ErrorKind::InvalidData),
        None if mode == DayNightMode::FixedClock => Err(ErrorKind::InvalidData),
        None => Ok(default),
    };
    let values = DayNightSettings {
        mode,
        day_start_min: clock("day_start_min", defaults.day_start_min)?,
        night_start_min: clock("night_start_min", defaults.night_start_min)?,
        latitude_deg: match source.get("latitude_deg") {
            Some(raw) => raw.parse::<f64>().map_err(|_| ErrorKind::InvalidData)?,
            None if mode == DayNightMode::SolarLatitude => {
                return Err(ErrorKind::InvalidData.into());
            }
            None => defaults.latitude_deg,
        },
    };
    if !values.is_valid() {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(values)
}

#[derive(Clone)]
pub struct DayNightDocument {
    document: Document,
    values: DayNightSettings,
}

impl DayNightDocument {
    pub fn open_in(root: &Path) -> io::Result<Self> {
        Self::project(Document::open_in(root, File::DayNight)?)
    }

    fn project(document: Document) -> io::Result<Self> {
        let values = if document.snapshot.is_some() {
            decode(document.raw())?
        } else {
            DayNightSettings::default()
        };
        Ok(Self { document, values })
    }

    pub fn values(&self) -> DayNightSettings {
        self.values
    }

    pub fn revision(&self) -> [u8; 32] {
        self.document.revision()
    }

    pub fn check_current(&self) -> io::Result<()> {
        self.document.check_current()
    }

    pub fn save(&self, next: DayNightSettings) -> io::Result<Self> {
        if !next.is_valid() {
            return Err(ErrorKind::InvalidInput.into());
        }
        let mut changes = Vec::new();
        if next.mode != self.values.mode {
            let kind = match next.mode {
                DayNightMode::Off => "off",
                DayNightMode::FixedClock => "fixed_clock",
                DayNightMode::SolarLatitude => "solar_latitude",
            };
            changes.push(("kind", serde_json::to_string(kind)?));
        }
        // When changing mode, persist its required defaults if they were
        // merely displayed suggestions. Inactive fields remain byte-identical.
        let known = fields::known(File::DayNight, self.document.raw())?;
        let existing = Object::parse(&known, KEYS.len())?;
        if next.mode == DayNightMode::FixedClock {
            for (key, old, new) in [
                (
                    "day_start_min",
                    self.values.day_start_min,
                    next.day_start_min,
                ),
                (
                    "night_start_min",
                    self.values.night_start_min,
                    next.night_start_min,
                ),
            ] {
                if old != new || existing.get(key).is_none() {
                    changes.push((key, new.to_string()));
                }
            }
        }
        if next.mode == DayNightMode::SolarLatitude
            && (self.values.latitude_deg != next.latitude_deg
                || existing.get("latitude_deg").is_none())
        {
            changes.push(("latitude_deg", next.latitude_deg.to_string()));
        }
        Self::project(self.document.patch(&changes)?)
    }

    pub fn undo_preview(&self) -> Option<DayNightSettings> {
        if !self.document.undo_changes_only(KEYS) {
            return None;
        }
        match self.document.undo.as_ref()?.original() {
            None => Some(DayNightSettings::default()),
            Some(text) => decode(text).ok(),
        }
    }

    pub fn undo(&self) -> io::Result<Self> {
        self.undo_preview().ok_or(ErrorKind::NotFound)?;
        Self::project(self.document.undo()?)
    }
}
