//! Profile edits in ai-workspace.json. The endpoint, model and explicit credential
//! selection belong to a single recipient. Never migrate implicit credentials to a
//! new receiver, normalize unrelated profiles, or rewrite legacy conversations.
//! All file operations run on a worker and use the same locked image for review and edit.

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::Path;

use crate::json_document::{Array, Change, Object, update};
use crate::managed_file::Image;

use super::config::{AiConnectionSettings, AiError, AiWorkspaceConfig, built_in_ai_profiles};
use super::sanitize::{is_bidi_format_char, is_valid_env_var_name};
use super::security::validate_and_classify_endpoint;

const LIMIT: usize = 2 * 1024 * 1024;
const MAX_PROFILES: usize = 256;
const MAX_FIELDS: usize = 512;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

impl AiConnectionSettings {
    pub fn valid_model(raw: &str) -> bool {
        let model = raw.trim();
        !model.is_empty()
            && model.chars().count() <= 256
            && !model
                .chars()
                .any(|c| c.is_control() || is_bidi_format_char(c))
    }

    pub fn same_destination(&self, candidate: &Self) -> bool {
        let resolve = |s| super::streaming::resolve_chat_completions_url(s).ok();
        resolve(self).is_some_and(|url| Some(url) == resolve(candidate))
    }

    /// Entries represent only explicitly editable fields. A key entered via the
    /// environment must not be shadowed by a previously stored inline credential.
    pub fn inherit_private_fields(&mut self, old: &Self) {
        self.api_key = None;
        self.system_prompt.clear();
        if self.same_destination(old) {
            self.system_prompt.clone_from(&old.system_prompt);
            if self.api_key_env == old.api_key_env {
                self.api_key.clone_from(&old.api_key);
            }
        }
    }
}

fn parse(raw: Option<&str>) -> io::Result<AiWorkspaceConfig> {
    let Some(text) = raw else {
        return Ok(AiWorkspaceConfig::default());
    };
    let root = Object::parse(text, MAX_FIELDS)?;
    let mut cfg: AiWorkspaceConfig = serde_json::from_str(text).map_err(|_| invalid())?;
    if cfg.version != 1 || cfg.profiles.len() > MAX_PROFILES {
        return Err(invalid());
    }
    if let Some(profiles) = root.get("profiles") {
        let records = Array::parse(profiles, MAX_PROFILES)?;
        let mut ids = HashSet::new();
        for (index, profile) in cfg.profiles.iter().enumerate() {
            if profile.id.is_empty() || !ids.insert(&profile.id) {
                return Err(invalid());
            }
            let row = Object::parse(records.get(index).ok_or_else(invalid)?, MAX_FIELDS)?;
            Object::parse(row.get("settings").ok_or_else(invalid)?, MAX_FIELDS)?;
        }
    }
    if cfg.profiles.is_empty() {
        cfg.profiles = built_in_ai_profiles();
    }
    if !cfg.profiles.iter().any(|p| p.id == cfg.active_profile)
        && let Some(first) = cfg.profiles.first()
    {
        cfg.active_profile.clone_from(&first.id);
    }
    Ok(cfg)
}

fn json(value: &impl serde::Serialize) -> io::Result<String> {
    serde_json::to_string(value).map_err(|_| invalid())
}

fn patch_settings(
    raw: &str,
    old: &AiConnectionSettings,
    next: &AiConnectionSettings,
) -> io::Result<String> {
    let old_text = json(old)?;
    let next_text = json(next)?;
    let before = Object::parse(&old_text, MAX_FIELDS)?;
    let after = Object::parse(&next_text, MAX_FIELDS)?;
    let mut out = raw.to_owned();
    // Missing fields retain their existing defaults. Changed optional fields
    // disappear when the new recipient is not allowed to inherit them.
    for key in [
        "provider",
        "endpoint",
        "model",
        "api_key_env",
        "api_key",
        "system_prompt",
    ] {
        if before.get(key) != after.get(key) {
            out = Object::parse(&out, MAX_FIELDS)?.set(key, after.get(key))?;
        }
    }
    Ok(out)
}

fn render(
    raw: Option<&str>,
    current: &AiWorkspaceConfig,
    next: &AiWorkspaceConfig,
) -> io::Result<String> {
    let selected = next.active_profile_entry().ok_or_else(invalid)?;
    let settings = &selected.settings;
    if !AiConnectionSettings::valid_model(&settings.model)
        || validate_and_classify_endpoint(&settings.endpoint).is_err()
        || (!settings.api_key_env.is_empty() && !is_valid_env_var_name(&settings.api_key_env))
    {
        return Err(invalid());
    }
    let old = current.profiles.iter().position(|p| p.id == selected.id);
    let mut allowed = current.clone();
    allowed.active_profile.clone_from(&selected.id);
    if let Some(index) = old {
        allowed.profiles[index].settings.clone_from(settings);
    } else {
        allowed.profiles.push(selected.clone());
    }
    if allowed != *next {
        return Err(invalid());
    }
    let mut permitted = settings.clone();
    if let Some(index) = old {
        permitted.inherit_private_fields(&current.profiles[index].settings);
    } else {
        permitted.api_key = None;
        permitted.system_prompt.clear();
    }
    if permitted != *settings {
        return Err(invalid());
    }
    // The built-in workspace contains an explicit empty active_chats map.
    // Deserializing an omitted generic JSON value produces null instead.
    let Some(input) = raw else {
        return json(next);
    };
    let root = Object::parse(input, MAX_FIELDS)?;
    let array = Array::parse(root.get("profiles").unwrap_or("[]"), MAX_PROFILES)?;
    let profiles = if array.get(0).is_none() {
        json(&next.profiles)?
    } else if let Some(index) = old {
        let record = Object::parse(array.get(index).ok_or_else(invalid)?, MAX_FIELDS)?;
        let text = patch_settings(
            record.get("settings").ok_or_else(invalid)?,
            &current.profiles[index].settings,
            settings,
        )?;
        let patched = record.set("settings", Some(&text))?;
        array.set(index, Some(&patched))?
    } else {
        array.set(current.profiles.len(), Some(&json(selected)?))?
    };
    let patched = root.set("profiles", Some(&profiles))?;
    let output =
        Object::parse(&patched, MAX_FIELDS)?.set("active_profile", Some(&json(&selected.id)?))?;
    // No silent loss of fields outside this API's contract.
    if &parse(Some(&output))? != next {
        return Err(invalid());
    }
    Ok(output)
}

impl AiWorkspaceConfig {
    pub fn load_from(path: &Path) -> Result<Self, AiError> {
        let file = Image::read(path, LIMIT)?;
        Ok(parse(file.as_ref().map(|img| img.text.as_str()))?)
    }

    /// Save a reviewed profile, or undo the last edit. The UI must use this
    /// compare-and-swap form to avoid clobbering an external editor's change.
    pub fn change_profile(&self, path: &Path, next: Option<&Self>) -> Result<Self, AiError> {
        Ok(update(path, LIMIT, parse, |current, raw| {
            if self != current {
                return Err(ErrorKind::AlreadyExists.into());
            }
            let Some(next) = next else {
                return Ok(Change::Undo);
            };
            if current == next {
                return Ok(Change::Keep);
            }
            Ok(Change::Write(render(raw, current, next)?))
        })?)
    }

    /// Explicit initial import for compatibility. Subsequent writes may only
    /// edit one profile and must preserve opaque local extensions.
    pub fn save_to(&self, path: &Path) -> Result<(), AiError> {
        let expected = Self::load_from(path)?;
        update(path, LIMIT, parse, |current, raw| {
            if current != &expected {
                return Err(ErrorKind::AlreadyExists.into());
            }
            if raw.is_none() {
                let value = json(self)?;
                if parse(Some(&value))? != *self {
                    return Err(invalid());
                }
                return Ok(Change::Write(value));
            }
            Ok(Change::Write(render(raw, current, self)?))
        })?;
        Ok(())
    }
}
