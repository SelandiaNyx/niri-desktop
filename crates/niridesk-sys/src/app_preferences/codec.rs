//! Schema and field-level edits for the three application preference files.
//! A tolerant reader can skip damaged siblings on launch. Before any edit or
//! undo the target record itself must decode strictly. A lossy read must never
//! seed a whole-file write. Unknown fields survive even a reset to defaults.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::apps_and_store::GpuLaunchMode;
use crate::device_tree::{
    APP_LAUNCH_PROFILES_FILENAME, AppLaunchProfile, MAX_PROFILE_JSON_BYTES,
    validate_app_launch_profile, validate_env_var_name, validate_env_var_value,
};
use crate::managed_file::{Image, anchored, open_dir};
use crate::system_ops::current_unix_ms;
use crate::text_sanitize::is_bidi_or_invisible_format;

use crate::json_document::Object;
use super::{AppPreference as Value, PreferenceError as Error, PreferenceKind as Kind};

pub(super) const MAX_APPS: usize = 2048;
const MAX_FIELDS: usize = 256;

impl Kind {
    pub(super) fn filename(self) -> &'static str {
        match self {
            Kind::Cpu => "cpu_affinity_prefs.json",
            Kind::Gpu => "gpu_app_prefs.json",
            Kind::Launch => APP_LAUNCH_PROFILES_FILENAME,
        }
    }

    pub(super) fn limit(self) -> usize {
        match self {
            Kind::Launch => MAX_PROFILE_JSON_BYTES as usize,
            _ => 512 * 1024,
        }
    }

    pub(super) fn default_value(self) -> Value {
        match self {
            Kind::Cpu => Value::Cpu(Vec::new()),
            Kind::Gpu => Value::Gpu(GpuLaunchMode::Auto),
            Kind::Launch => Value::Launch(AppLaunchProfile::default()),
        }
    }
}

pub(super) fn validate_id(id: &str) -> Result<(), Error> {
    if id.is_empty()
        || id.trim() != id
        || id.len() > 256
        || id.contains("..")
        || id.contains(['/', '\\'])
        || id
            .chars()
            .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub(super) fn normalize(mut value: Value) -> Result<Value, Error> {
    match &mut value {
        Value::Cpu(ids) => {
            if ids.iter().any(|&id| id >= libc::CPU_SETSIZE as u32) {
                return Err(Error::Invalid);
            }
            ids.sort_unstable();
            ids.dedup();
        }
        Value::Launch(profile) => {
            validate_app_launch_profile(profile).map_err(|_| Error::Invalid)?
        }
        Value::Gpu(_) => {}
    }
    Ok(value)
}

fn gpu(mode: &str, strict: bool) -> Result<Value, Error> {
    let value = GpuLaunchMode::from_legacy_str(mode);
    // Preserve a mode from a future version instead of replacing it with auto.
    if strict && value == GpuLaunchMode::Auto && !mode.trim().eq_ignore_ascii_case("auto") {
        return Err(Error::Malformed);
    }
    Ok(Value::Gpu(value))
}

fn decode(kind: Kind, raw: &str, strict: bool) -> Result<Value, Error> {
    if kind == Kind::Gpu && raw.starts_with('"') {
        return gpu(&serde_json::from_str::<String>(raw)?, strict);
    }
    let fields = Object::parse(raw, MAX_FIELDS)?;
    if kind != Kind::Launch
        && let Some(ts) = fields.get("updated_at_ms")
    {
        let _: u64 = serde_json::from_str(ts)?;
    }
    let value = match kind {
        Kind::Cpu => {
            let mut ids: Vec<u32> = serde_json::from_str(fields.get("cpus").unwrap_or("[]"))?;
            if !strict {
                ids.retain(|&id| id < libc::CPU_SETSIZE as u32);
            }
            Value::Cpu(ids)
        }
        Kind::Gpu => {
            let Some(raw_mode) = fields.get("mode") else {
                return Ok(kind.default_value());
            };
            return gpu(&serde_json::from_str::<String>(raw_mode)?, strict);
        }
        Kind::Launch => {
            if let Some(env) = fields.get("custom_env") {
                Object::parse(env, MAX_FIELDS)?;
            }
            let mut recipe: AppLaunchProfile = serde_json::from_str(raw)?;
            if !strict {
                recipe.custom_env.retain(|k, v| {
                    validate_env_var_name(k).is_ok() && validate_env_var_value(v).is_ok()
                });
            }
            Value::Launch(recipe)
        }
    };
    normalize(value).map_err(|_| Error::Malformed)
}

pub(super) fn strict_value(kind: Kind, record: Option<&str>) -> Result<Value, Error> {
    match record {
        Some(raw) => decode(kind, raw, true),
        None => Ok(kind.default_value()),
    }
}

/// Preserve the original spelling of untouched keys, including historical
/// opaque desktop IDs returned by the diagnostic state reader. Only validated
/// IDs are ever used by the launcher or accepted for preference mutations.
fn read_records(state: &Path, kind: Kind, trusted_ids_only: bool) -> Vec<(String, Value)> {
    let Ok(dir) = open_dir(state) else {
        return Vec::new();
    };
    let Ok(Some(image)) = Image::read(&anchored(&dir).join(kind.filename()), kind.limit()) else {
        return Vec::new();
    };
    let Ok(root) = Object::parse(&image.text, MAX_APPS) else {
        return Vec::new();
    };
    root.iter()
        .filter_map(|(id, raw)| {
            if trusted_ids_only && validate_id(id).is_err() {
                return None;
            }
            let value = decode(kind, raw, false).ok()?;
            match &value {
                Value::Cpu(ids) if ids.is_empty() => return None,
                Value::Launch(profile) if profile.is_default() => return None,
                _ => {}
            }
            Some((id.to_owned(), value))
        })
        .collect()
}

pub(crate) fn load_preferences(state: &Path, kind: Kind) -> Vec<(String, Value)> {
    read_records(state, kind, true)
}

pub(crate) fn diagnostic_gpu_records(state: &Path) -> HashMap<String, GpuLaunchMode> {
    read_records(state, Kind::Gpu, false)
        .into_iter()
        .filter_map(|(id, value)| {
            if let Value::Gpu(mode) = value {
                Some((id, mode))
            } else {
                None
            }
        })
        .collect()
}

fn set(text: &mut String, key: &str, value: Option<&str>) -> Result<(), Error> {
    *text = Object::parse(text, MAX_FIELDS)?.set(key, value)?;
    Ok(())
}

fn patch_env(
    text: &mut String,
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
) -> Result<(), Error> {
    if before == after {
        return Ok(());
    }
    if after.is_empty() {
        return set(text, "custom_env", None);
    }
    let mut env = Object::parse(text, MAX_FIELDS)?
        .get("custom_env")
        .unwrap_or("{}")
        .to_owned();
    for key in before.keys().filter(|k| !after.contains_key(*k)) {
        set(&mut env, key, None)?;
    }
    for (key, val) in after {
        if before.get(key) != Some(val) {
            set(&mut env, key, Some(&serde_json::to_string(val)?))?;
        }
    }
    set(text, "custom_env", Some(&env))
}

/// The caller has validated both values and already skipped semantic no-ops.
/// A record with only extensions remains as an object when its controls reset.
pub(super) fn patch_record(
    raw: Option<&str>,
    before: &Value,
    after: &Value,
) -> Result<Option<String>, Error> {
    let mut text = raw
        .filter(|r| !r.starts_with('"'))
        .unwrap_or("{}")
        .to_owned();
    let clear = *after == after.kind().default_value();
    match (before, after) {
        (Value::Gpu(_), Value::Gpu(mode)) => {
            set(
                &mut text,
                "mode",
                (!clear).then_some(serde_json::to_string(mode)?.as_str()),
            )?;
        }
        (Value::Cpu(_), Value::Cpu(cpus)) => {
            set(
                &mut text,
                "cpus",
                (!clear).then_some(serde_json::to_string(cpus)?.as_str()),
            )?;
        }
        (Value::Launch(old), Value::Launch(new)) => {
            for (key, a, b) in [
                ("gamemode", old.gamemode, new.gamemode),
                ("mangohud", old.mangohud, new.mangohud),
                ("force_wayland", old.force_wayland, new.force_wayland),
            ] {
                if clear || a != b {
                    set(&mut text, key, b.then_some("true"))?;
                }
            }
            if clear {
                set(&mut text, "custom_env", None)?;
            } else {
                patch_env(&mut text, &old.custom_env, &new.custom_env)?;
            }
        }
        _ => return Err(Error::Invalid),
    }
    if after.kind() != Kind::Launch {
        set(
            &mut text,
            "updated_at_ms",
            (!clear).then_some(&current_unix_ms().to_string()),
        )?;
    }
    if Object::parse(&text, MAX_FIELDS)?.empty() {
        Ok(None)
    } else {
        Ok(Some(text))
    }
}
