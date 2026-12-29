//! Allow only known scalar preferences. The language reader owns locale
//! syntax and each shared document still validates its own complete result.
//! No game IDs, automatic performance holds, fonts, wallpaper samples, clock
//! location, unknown strings or inactive solar settings leave this machine.

use super::{Fields, PortableScope as Scope, invalid};
use crate::{
    LanguageConfigFile,
    json_document::Object,
    preference_document::{File, fields},
};
use niridesk_ipc::{PerfMode, UiLocale};
use serde_json::Value;
use std::io::{self, ErrorKind};

fn file(scope: Scope) -> Option<File> {
    Some(match scope {
        Scope::Appearance => File::Appearance,
        Scope::Performance => File::Performance,
        Scope::NightLight => File::NightLight,
        Scope::Idle => File::Power,
        Scope::DayNight => File::DayNight,
        _ => return None,
    })
}

// sys must remain independent of the GTK design stack. The portable schema
// freezes these public preset IDs at format v2. Never accept arbitrary text.
fn appearance(key: &str, v: &Value) -> bool {
    let range = |min, max| v.as_f64().is_some_and(|n| (min..=max).contains(&n));
    match key {
        "preset" => matches!(
            v.as_str(),
            Some(
                "niridesk_architectural"
                    | "miku_blueprint"
                    | "miku_cyber"
                    | "miku_snow"
                    | "miku_sakura"
                    | "editorial_monograph"
                    | "glacier_tactile"
                    | "obsidian_hud"
                    | "sakura"
                    | "sora"
                    | "lavender"
                    | "mint"
                    | "nordic_frost"
                    | "catppuccin_mocha"
                    | "tokyo_night"
                    | "gruvbox_paper"
                    | "emerald_forest"
                    | "amber_forge"
                    | "dusk_material"
            )
        ),
        "color_mode" => matches!(v.as_str(), Some("dark" | "light")),
        "eye_care" => matches!(v.as_str(), Some("standard" | "comfort" | "night_warm")),
        "corner_profile" => {
            v.is_null()
                || matches!(
                    v.as_str(),
                    Some("architectural_crisp" | "soft_tactile" | "technical_chamfer")
                )
        }
        "font_size" | "mono_size" => range(6.0, 48.0),
        "font_scale" => range(0.85, 1.35),
        "opacity" => range(0.65, 1.0),
        "custom_opacity" | "optical_frost_ring" => v.is_null() || v.is_boolean(),
        "hue_nudge_deg" => v.is_null() || range(-30.0, 30.0),
        "chroma_scale" => v.is_null() || range(0.5, 1.35),
        "reduced_motion" | "rail_show_telemetry" => v.is_boolean(),
        // Already decoded as strict protocol enums in fields::validate.
        "rail_edge" | "rail_style" => v.is_string(),
        _ => false,
    }
}

fn permitted(scope: Scope, key: &str, v: &Value) -> bool {
    match scope {
        Scope::Appearance => appearance(key, v),
        Scope::Performance => {
            matches!(key, "mode" | "work_mode")
                && v.as_str()
                    .is_some_and(|s| PerfMode::from_slug(s).is_some_and(|m| m.as_slug() == s))
        }
        Scope::NightLight => matches!(
            key,
            "enabled" | "kelvin" | "schedule" | "start_hour" | "end_hour"
        ),
        Scope::DayNight => matches!(key, "kind" | "day_start_min" | "night_start_min"),
        Scope::Idle => {
            matches!(key, "lock_minutes" | "screen_minutes" | "suspend_minutes")
                && v.as_u64()
                    .is_some_and(|m| m <= 1440 && (m > 0 || key != "lock_minutes"))
        }
        Scope::Language => {
            key == "ui_language"
                && v.as_str()
                    .is_some_and(|s| UiLocale::try_from_code(s).is_some_and(|l| l.as_code() == s))
        }
        _ => false,
    }
}

pub(super) fn project(scope: Scope, text: &str) -> io::Result<Fields> {
    let source = Object::parse(text, 4096)?;
    if let Some(f) = file(scope) {
        fields::validate(f, text)?;
    } else if scope == Scope::Language {
        serde_json::from_str::<LanguageConfigFile>(text).map_err(|_| invalid())?;
    } else {
        return Err(invalid());
    }
    let off = if scope == Scope::DayNight {
        let raw = source.get("kind").ok_or_else(invalid)?;
        match serde_json::from_str::<String>(raw)?.as_str() {
            "solar_latitude" => return Err(ErrorKind::PermissionDenied.into()),
            "fixed_clock" => false,
            "off" => true,
            _ => return Err(invalid()),
        }
    } else {
        false
    };
    let mut out = Fields::new();
    for (key, raw) in source.iter() {
        if off && key != "kind" || raw.len() > 128 || key.len() > 32 {
            continue;
        }
        // Large opaque extensions must survive even when they are not
        // representable in Value. Never put a decoder error in the report.
        if let Ok(value) = serde_json::from_str(raw)
            && permitted(scope, key, &value)
        {
            out.insert(key.to_owned(), value);
        }
    }
    Ok(out)
}

pub(super) fn patch(scope: Scope, original: Option<&str>, next: &Fields) -> io::Result<String> {
    let existing = original
        .map(|text| project(scope, text))
        .transpose()?
        .unwrap_or_default();
    let current = original.unwrap_or("{}\n");
    let members = Object::parse(current, 4096)?;
    let mut changes = Vec::new();
    for (key, value) in next {
        // Do not replace a custom, unavailable or out-of-range local value.
        // Day/night clock times may be inactive in the current mode. They
        // are still validated by the same document decoder.
        if members.get(key).is_some() && !existing.contains_key(key) && scope != Scope::DayNight {
            return Err(invalid());
        }
        if !permitted(scope, key, value) {
            return Err(invalid());
        }
        if existing.get(key) != Some(value) {
            changes.push((key.as_str(), serde_json::to_string(value)?));
        }
    }
    if let Some(f) = file(scope) {
        return fields::render(f, current, &changes);
    }
    match changes.as_slice() {
        [] => Ok(current.to_string()),
        [("ui_language", value)] => Ok(members.set("ui_language", Some(value))?),
        _ => Err(invalid()),
    }
}
