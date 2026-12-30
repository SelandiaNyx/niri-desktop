//! Project only existing, explicitly editable keys onto their typed defaults.
//! The factory review owns the cross-file receipt. Domain editors retain their
//! separate history and see the same changed file revision under the state lock.

use super::{File, appearance, fields};
use crate::{
    AppearanceConfigFile,
    apps_and_store::{MigratedNightLightState, MigratedPerformanceState, MigratedPowerState},
    json_document::Object,
};
use niridesk_ipc::PerfMode;
use serde_json::Value;
use std::io::{self, ErrorKind};

/// The exact, displayable scalar changes. No unrelated extension records or
/// source paths are given to the UI. The private receipt retains full bytes.
pub(crate) struct Projection {
    pub proposal: String,
    pub fields: Vec<(&'static str, String, String)>,
}

fn managed(file: File) -> &'static [&'static str] {
    match file {
        // Schedule, rail modules and physical output choices are independent of style presets.
        File::DayNight | File::RailPlacement | File::RailLayout | File::Recording | File::Snapshots => &[],
        File::Appearance => appearance::EDITABLE,
        File::Performance => &["mode", "work_mode", "auto_dynamic"],
        File::NightLight => &["enabled", "kelvin"],
        File::Power => &["lock_minutes", "screen_minutes", "suspend_minutes"],
    }
}

fn displayable(value: &Value) -> bool {
    match value {
        Value::String(s) => {
            s.chars().count() <= 128
                && !s
                    .chars()
                    .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
        }
        Value::Array(_) | Value::Object(_) => false,
        _ => true,
    }
}

pub(crate) fn reset(file: File, current: &str) -> io::Result<Projection> {
    fields::validate(file, current)?;
    let defaults = match file {
        File::DayNight | File::RailPlacement | File::RailLayout | File::Recording | File::Snapshots => {
            return Err(ErrorKind::InvalidInput.into());
        }
        File::Appearance => serde_json::to_value(AppearanceConfigFile::default())?,
        File::Performance => serde_json::to_value(MigratedPerformanceState::default())?,
        File::Power => serde_json::to_value(MigratedPowerState::default())?,
        File::NightLight => serde_json::to_value(MigratedNightLightState::default())?,
    };
    let object = Object::parse(current, 4096)?;
    let mut changes = Vec::new();
    let mut details = Vec::new();
    for &key in managed(file) {
        // Keep user-provided color samples, independent of whether dynamic
        // extraction is enabled. No restoration should discard a custom list.
        if matches!(key, "wallpaper_seed" | "dynamic_seeds") {
            continue;
        }
        let Some(raw) = object.get(key) else { continue };
        let old = serde_json::from_str::<Value>(raw)?;
        let next = defaults.get(key).ok_or(ErrorKind::InvalidData)?;
        if matches!(key, "mode" | "work_mode")
            && old.as_str().and_then(PerfMode::from_slug).is_none()
        {
            return Err(ErrorKind::InvalidData.into());
        }
        if &old == next {
            continue;
        }
        if !displayable(&old) || !displayable(next) || raw.len() > 1024 {
            return Err(ErrorKind::InvalidData.into());
        }
        let new = serde_json::to_string(next)?;
        changes.push((key, new.clone()));
        details.push((key, raw.to_string(), new));
    }
    let proposal = fields::render(file, current, &changes)?;
    Ok(Projection {
        proposal,
        fields: details,
    })
}
