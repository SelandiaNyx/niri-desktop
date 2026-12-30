//! Lossless member edits and reverse authorization. Use the shared object
//! and array readers for ranges, including escaped JSON keys. An undo is
//! eligible only if editing the permitted fields in the saved original can
//! reproduce today's bytes exactly. No normalization of extension values.

use std::{
    collections::HashSet,
    io::{self, ErrorKind},
};

use super::{File, LIMIT};
use crate::{
    AppearanceConfigFile,
    apps_and_store::{MigratedNightLightState, MigratedPerformanceState},
    json_document::{Array, Object},
};

const MAX_FIELDS: usize = 4096;
const MAX_EDITS: usize = 32;

impl File {
    pub(super) fn permits(self, key: &str) -> bool {
        if self == Self::Snapshots {
            return super::snapshots::FIELDS.contains(&key);
        }
        if self == Self::Recording {
            return super::recording::FIELDS.contains(&key);
        }
        if self == Self::RailLayout {
            return super::layout::FIELDS.contains(&key);
        }
        let owner = match key {
            "preset"
            | "color_mode"
            | "eye_care"
            | "corner_profile"
            | "reduced_motion"
            | "font"
            | "font_size"
            | "font_scale"
            | "mono_font"
            | "mono_size"
            | "icon_theme"
            | "audio_overamp"
            | "opacity"
            | "wallpaper_colors"
            | "wallpaper_seed"
            | "dynamic_palette_active"
            | "dynamic_variant"
            | "dynamic_seeds"
            | "optical_frost_ring"
            | "hue_nudge_deg"
            | "chroma_scale"
            | "rail_edge"
            | "rail_style"
            | "rail_show_telemetry"
            | "custom_opacity"
            | "stage_ui_residence"
            | "ui_gtk_renderer" => Self::Appearance,
            "placement" => Self::RailPlacement,
            "kind" | "day_start_min" | "night_start_min" | "latitude_deg" => Self::DayNight,
            "enabled" | "kelvin" | "schedule" | "start_hour" | "end_hour" => Self::NightLight,
            "lock_minutes" | "screen_minutes" | "suspend_minutes" => Self::Power,
            "mode"
            | "work_mode"
            | "auto_dynamic"
            | "gaming_pause_wallpaper"
            | "gaming_mute_wallpaper" => Self::Performance,
            _ => return false,
        };
        self == owner
    }
}

fn object(text: &str) -> io::Result<Object<'_>> {
    if text.len() > LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(Object::parse(text, MAX_FIELDS)?)
}

// IgnoredAny keeps unrecognized values opaque. Descend separately, without
// recursive Rust calls, to also reject duplicate decoded keys inside arrays or
// future extension records. Bound both the nesting depth and the walk budget.
fn check_children(root: &Object<'_>) -> io::Result<()> {
    let mut pending: Vec<_> = root.iter().map(|(_, v)| (0, v)).collect();
    let mut budget = 16_384_usize;
    while let Some((depth, raw)) = pending.pop() {
        if depth >= 32 || budget == 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        budget -= 1;
        if raw.starts_with('{') {
            pending.extend(object(raw)?.iter().map(|(_, v)| (depth + 1, v)));
        } else if raw.starts_with('[') {
            let array = Array::parse(raw, MAX_FIELDS)?;
            for index in 0..MAX_FIELDS {
                let Some(element) = array.get(index) else {
                    break;
                };
                pending.push((depth + 1, element));
            }
        }
    }
    Ok(())
}

pub(super) fn known(file: File, text: &str) -> io::Result<String> {
    let members = object(text)?;
    check_children(&members)?;
    // Decode only fixed keys. The domain's reader supplies defaults, while
    // unrelated values (including very large integers) never pass through a
    // floating-point representation. Never log arbitrary JSON or decoder text.
    let mut known = String::from("{");
    for (key, raw) in members.iter().filter(|(key, _)| file.permits(key)) {
        if known.len() > 1 {
            known.push(',');
        }
        known.push_str(&serde_json::to_string(key)?);
        known.push(':');
        known.push_str(raw);
    }
    known.push('}');
    Ok(known)
}

pub(crate) fn validate(file: File, text: &str) -> io::Result<()> {
    // EMPTY stands for absence when reproducing the initial create. The
    // typed reader requires an explicit kind for every actual file.
    if file == File::Recording {
        if text != super::EMPTY {
            super::recording::decode(text)?;
        }
        return Ok(());
    }
    if file == File::DayNight {
        if text != super::EMPTY {
            super::schedule::decode(text)?;
        }
        return Ok(());
    }
    let known = known(file, text)?;
    let valid = if file == File::NightLight {
        serde_json::from_str::<MigratedNightLightState>(&known).is_ok_and(|value| {
            (2500..=6500).contains(&value.kelvin) && value.start_hour < 24 && value.end_hour < 24
        })
    } else if file == File::RailLayout {
        super::layout::decode(text).is_ok()
    } else if file == File::RailPlacement {
        super::rail::decode(&known).is_ok()
    } else if file == File::Snapshots {
        super::snapshots::decode(&known).is_ok()
    } else if file == File::Power {
        super::power::decode(&known).is_ok()
    } else if file == File::Appearance {
        serde_json::from_str::<AppearanceConfigFile>(&known).is_ok()
    } else {
        serde_json::from_str::<MigratedPerformanceState>(&known).is_ok()
    };
    if !valid {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

pub(crate) fn render(file: File, current: &str, changes: &[(&str, String)]) -> io::Result<String> {
    if changes.len() > MAX_EDITS {
        return Err(ErrorKind::InvalidInput.into());
    }
    // Wallpaper behaviour is configured independently from the active
    // profile. A combined patch could make either panel's undo change the other.
    if file == File::Performance
        && let Some((first, _)) = changes.first()
    {
        let wallpaper =
            |key: &str| matches!(key, "gaming_pause_wallpaper" | "gaming_mute_wallpaper");
        if changes
            .iter()
            .any(|(key, _)| wallpaper(key) != wallpaper(first))
        {
            return Err(ErrorKind::InvalidInput.into());
        }
    }
    let mut seen = HashSet::new();
    let mut out = current.to_owned();
    for (name, value) in changes {
        // The capture card has no output-directory editor. A replay or
        // forged undo must not redirect an existing recording profile.
        if file == File::Recording && *name == "output_dir" && current != super::EMPTY {
            return Err(ErrorKind::InvalidInput.into());
        }
        if !file.permits(name) || !seen.insert(name) || value.trim() != value || value.len() > LIMIT
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        // A capsule may include opaque extension numbers outside the f64
        // range. The layout editor compares typed records, and final validation
        // rejects duplicates. Never coerce a preserved extension through Value.
        if file == File::RailLayout && *name == "capsules" {
            out = object(&out)?.set(name, Some(value))?;
            continue;
        }
        let new = serde_json::from_str::<serde_json::Value>(value)
            .map_err(|_| ErrorKind::InvalidInput)?;
        let doc = object(&out)?;
        if doc.get(name).is_some_and(|v| {
            v == value || serde_json::from_str::<serde_json::Value>(v).is_ok_and(|old| old == new)
        }) {
            continue;
        }
        out = doc.set(name, Some(value))?;
    }
    if current != out {
        validate(file, &out)?;
    }
    Ok(out)
}

/// Called only for a receipt whose forward patch has already been verified.
/// The renderer never deletes members, so the current keys cover all changes.
pub(super) fn changes_only(before: &str, current: &str, allowed: &[&str]) -> bool {
    let (Ok(old), Ok(now)) = (object(before), object(current)) else {
        return false;
    };
    now.iter()
        .all(|(key, value)| old.get(key) == Some(value) || allowed.contains(&key))
}

pub(super) fn reproduces(file: File, before: &str, current: &str) -> bool {
    fn replay(file: File, before: &str, current: &str) -> io::Result<String> {
        validate(file, before)?;
        let original = object(before)?;
        let now = object(current)?;
        let changes: Vec<_> = now
            .iter()
            .filter(|(key, value)| original.get(key) != Some(*value))
            .map(|(key, value)| (key, value.to_owned()))
            .collect();
        render(file, before, &changes)
    }
    before != current && replay(file, before, current).is_ok_and(|s| s == current)
}
