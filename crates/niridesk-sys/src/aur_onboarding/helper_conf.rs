//! Lossless `paru.conf` and `yay/config.json` parser, URL validator, patcher, and atomic writer.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::db::state_root_dir;
use crate::fs_safe::{
    atomic_write_bytes_strict, read_bytes_bounded_strict, resolve_xdg_dir_strict,
};
use crate::system_ops::{ConfigBackupMeta, SystemOpsError, create_config_backup_bytes};
use super::{OFFICIAL_AUR_URL, PARU_CONF_REL_PATH, YAY_CONFIG_REL_PATH};

// ============================================================================
// 4. AUR Helper Behavior & Mirror Config (`paru.conf` & `yay/config.json`)
// ============================================================================

/// Curated AUR endpoint preset metadata for Studio UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AurUrlPreset {
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub url: &'static str,
    pub note_zh: &'static str,
    pub note_en: &'static str,
}

const AUR_URL_PRESETS: &[AurUrlPreset] = &[AurUrlPreset {
    label_zh: "AUR 官方源 (默认)",
    label_en: "Official AUR (Default)",
    url: OFFICIAL_AUR_URL,
    note_zh: "AUR 的 RPC 与 Git 接口默认直接走官方源；仅在你有可信镜像时才需填写自定义 HTTPS 地址。",
    note_en: "AUR RPC and git upstream are official by default; use a custom HTTPS mirror only if trusted.",
}];

/// Return curated AUR URL presets (official upstream plus guidance for optional custom HTTPS mirror).
pub fn curated_aur_url_presets() -> &'static [AurUrlPreset] {
    AUR_URL_PRESETS
}

/// Shared behavior and endpoint preferences mapped to `paru.conf` and `yay/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AurHelperPrefs {
    pub bottom_up: bool,
    pub sudo_loop: bool,
    pub devel: bool,
    pub clean_after: bool,
    pub aur_url: Option<String>,
}

/// Strictly validate a custom AUR base URL: `https://` only, no `http://`, no userinfo,
/// no control/whitespace/shell characters, valid ASCII hostname or bracketed IPv6, optional port.
pub fn validate_aur_url(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(SystemOpsError::Validation(
            "AUR URL must be between 1 and 256 characters".into(),
        ));
    }
    if trimmed.starts_with('-')
        || trimmed.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(
                    c,
                    '"' | '\'' | '`' | ';' | '|' | '&' | '<' | '>' | '#' | '\\' | '$' | '?'
                )
        })
    {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL contains invalid whitespace or shell characters: {trimmed:?}"
        )));
    }

    let Some((scheme_raw, rest)) = trimmed.split_once("://") else {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL must begin with https://: {trimmed:?}"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "https" {
        return Err(SystemOpsError::Validation(format!(
            "unsupported AUR URL scheme '{scheme}' (only https:// is permitted)"
        )));
    }
    if rest.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL is missing host: {trimmed:?}"
        )));
    }

    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(SystemOpsError::Validation(format!(
            "AUR URL has empty host or forbidden userinfo: {trimmed:?}"
        )));
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((v6, tail)) = after_open.split_once(']') else {
            return Err(SystemOpsError::Validation(format!(
                "unclosed IPv6 bracket in AUR URL: {trimmed:?}"
            )));
        };
        if v6.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid IPv6 host in AUR URL: {trimmed:?}"
            )));
        }
        if !tail.is_empty() {
            let Some(port_s) = tail.strip_prefix(':') else {
                return Err(SystemOpsError::Validation(format!(
                    "invalid trailing characters after IPv6 host in AUR URL: {trimmed:?}"
                )));
            };
            if port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                return Err(SystemOpsError::Validation(format!(
                    "invalid port in AUR URL: {trimmed:?}"
                )));
            }
        }
    } else {
        let host = authority.rsplit_once(':').map_or(authority, |(h, _)| h);
        if host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid host '{host}' in AUR URL"
            )));
        }
        if let Some((_, port_s)) = authority.rsplit_once(':')
            && port_s.parse::<u16>().ok().filter(|&p| p > 0).is_none()
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid port in AUR URL: {trimmed:?}"
            )));
        }
    }

    Ok(format!("https://{rest}"))
}

fn validate_optional_aur_url(raw: Option<&str>) -> Result<Option<String>, SystemOpsError> {
    match raw {
        None => Ok(None),
        Some(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                validate_aur_url(trimmed).map(Some)
            }
        }
    }
}

fn paru_section_header(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    if trimmed.starts_with('#') {
        return None;
    }
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?.trim();
    (!inner.is_empty()).then_some(inner)
}

fn paru_line_flag_name(line: &str) -> Option<(bool, &str)> {
    let trimmed = line.trim();
    let (active, body) = if let Some(after) = trimmed.strip_prefix('#') {
        (false, after.trim())
    } else {
        (true, trimmed)
    };
    if body.is_empty() || body.contains('=') {
        return None;
    }
    // Strict match: reject prose comments like `# BottomUp makes results appear from bottom`.
    let code_only = body.split('#').next().unwrap_or("").trim();
    if code_only.is_empty() || code_only.contains(char::is_whitespace) {
        return None;
    }
    Some((active, code_only))
}

fn paru_line_kv(line: &str) -> Option<(bool, &str, &str)> {
    let trimmed = line.trim();
    let (active, body) = if let Some(after) = trimmed.strip_prefix('#') {
        (false, after.trim())
    } else {
        (true, trimmed)
    };
    let (k, v) = body.split_once('=')?;
    let key = k.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        return None;
    }
    Some((active, key, v.trim()))
}

/// Parse `~/.config/paru/paru.conf` `[options]` flags into [`AurHelperPrefs`].
pub fn parse_paru_conf(raw: &str) -> AurHelperPrefs {
    let mut prefs = AurHelperPrefs::default();
    let mut in_options = false;

    for line in raw.lines() {
        if let Some(section) = paru_section_header(line) {
            in_options = section.eq_ignore_ascii_case("options");
            continue;
        }
        if !in_options {
            continue;
        }
        if let Some((active, key, val)) = paru_line_kv(line) {
            if active && key.eq_ignore_ascii_case("AurUrl") {
                prefs.aur_url = validate_aur_url(val).ok();
            }
            continue;
        }
        if let Some((active, flag)) = paru_line_flag_name(line) {
            match flag {
                "BottomUp" => prefs.bottom_up = active,
                "SudoLoop" => prefs.sudo_loop = active,
                "Devel" => prefs.devel = active,
                "CleanAfter" => prefs.clean_after = active,
                _ => {}
            }
        }
    }

    prefs
}

/// Losslessly patch `[options]` inside `paru.conf`, preserving all unknown user lines, comments,
/// and other sections (such as `[bin]`).
pub fn patch_paru_conf(existing: &str, prefs: &AurHelperPrefs) -> Result<String, SystemOpsError> {
    let valid_url = validate_optional_aur_url(prefs.aur_url.as_deref())?;
    let flag_targets = [
        ("BottomUp", prefs.bottom_up),
        ("SudoLoop", prefs.sudo_loop),
        ("Devel", prefs.devel),
        ("CleanAfter", prefs.clean_after),
    ];

    let mut lines: Vec<String> = existing
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();

    let mut seen_flags = [false; 4];
    let mut seen_aur_url = false;
    let mut in_options = false;
    let mut options_found = false;
    let mut options_end_idx: Option<usize> = None;

    for (idx, line) in lines.iter_mut().enumerate() {
        if let Some(section) = paru_section_header(line) {
            if in_options && options_end_idx.is_none() {
                options_end_idx = Some(idx);
            }
            in_options = section.eq_ignore_ascii_case("options");
            if in_options {
                options_found = true;
            }
            continue;
        }
        if !in_options {
            continue;
        }
        if let Some((_active, key, old_val)) = paru_line_kv(line)
            && key.eq_ignore_ascii_case("AurUrl")
        {
            seen_aur_url = true;
            *line = match &valid_url {
                Some(url) => format!("AurUrl = {url}"),
                None => format!("#AurUrl = {old_val}"),
            };
            continue;
        }
        if let Some((_active, flag)) = paru_line_flag_name(line) {
            for (fi, (name, desired)) in flag_targets.iter().enumerate() {
                if flag == *name {
                    seen_flags[fi] = true;
                    *line = if *desired {
                        (*name).to_string()
                    } else {
                        format!("#{name}")
                    };
                    break;
                }
            }
        }
    }

    let mut additions = Vec::new();
    for (fi, (name, desired)) in flag_targets.iter().enumerate() {
        if !seen_flags[fi] && *desired {
            additions.push((*name).to_string());
        }
    }
    if !seen_aur_url
        && let Some(url) = valid_url
    {
        additions.push(format!("AurUrl = {url}"));
    }

    if options_found {
        if !additions.is_empty() {
            let insert_at = options_end_idx.unwrap_or(lines.len());
            // Insert before trailing blank lines right above the next section header.
            let mut adj = insert_at;
            while adj > 0 && lines[adj - 1].trim().is_empty() {
                adj -= 1;
            }
            for (offset, item) in additions.into_iter().enumerate() {
                lines.insert(adj + offset, item);
            }
        }
    } else if !additions.is_empty() {
        let mut prefix = vec!["[options]".to_string()];
        prefix.extend(additions);
        if !lines.is_empty() {
            prefix.push(String::new());
        }
        prefix.extend(lines);
        lines = prefix;
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// Parse `~/.config/yay/config.json` into [`AurHelperPrefs`].
pub fn parse_yay_config_json(raw: &str) -> Result<AurHelperPrefs, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(AurHelperPrefs::default());
    }
    let val: Value = serde_json::from_str(trimmed)?;
    let obj = val.as_object().ok_or_else(|| {
        SystemOpsError::Validation("yay config.json root must be a JSON object".into())
    })?;
    let aur_url = obj
        .get("aururl")
        .and_then(Value::as_str)
        .and_then(|s| validate_aur_url(s).ok());
    Ok(AurHelperPrefs {
        bottom_up: obj.get("bottomup").and_then(Value::as_bool).unwrap_or(false),
        sudo_loop: obj.get("sudoloop").and_then(Value::as_bool).unwrap_or(false),
        devel: obj.get("devel").and_then(Value::as_bool).unwrap_or(false),
        clean_after: obj
            .get("cleanAfter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        aur_url,
    })
}

/// Losslessly merge [`AurHelperPrefs`] into `yay`'s `config.json`, preserving all unrelated keys.
pub fn patch_yay_config_json(
    existing: &str,
    prefs: &AurHelperPrefs,
) -> Result<String, SystemOpsError> {
    let valid_url = validate_optional_aur_url(prefs.aur_url.as_deref())?;
    let mut obj: Map<String, Value> = if existing.trim().is_empty() {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(existing).map_err(|e| {
            SystemOpsError::Validation(format!("invalid existing yay config.json: {e}"))
        })?;
        match parsed {
            Value::Object(map) => map,
            _ => {
                return Err(SystemOpsError::Validation(
                    "yay config.json root must be a JSON object".into(),
                ));
            }
        }
    };

    obj.insert("bottomup".to_string(), Value::Bool(prefs.bottom_up));
    obj.insert("sudoloop".to_string(), Value::Bool(prefs.sudo_loop));
    obj.insert("devel".to_string(), Value::Bool(prefs.devel));
    obj.insert("cleanAfter".to_string(), Value::Bool(prefs.clean_after));
    match valid_url {
        Some(url) => {
            obj.insert("aururl".to_string(), Value::String(url));
        }
        None => {
            obj.remove("aururl");
        }
    }

    let mut rendered = serde_json::to_string_pretty(&Value::Object(obj))?;
    rendered.push('\n');
    Ok(rendered)
}

/// Back up (when existing) and atomically write `~/.config/paru/paru.conf` (`0o600`, no symlinks).
pub fn save_paru_conf(prefs: &AurHelperPrefs) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let config_dir = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .map_err(|e| SystemOpsError::PermissionDenied(e.to_string()))?;
    let target = config_dir.join(PARU_CONF_REL_PATH);
    let backups_root = state_root_dir().join("config-backups");
    save_paru_conf_in(&target, &backups_root, prefs)
}

/// Testable backup + atomic write helper for `paru.conf`.
pub fn save_paru_conf_in(
    target: &Path,
    backups_root: &Path,
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let (existing, backup) = match read_bytes_bounded_strict(target, 512 * 1024, true) {
        Ok(bytes) => {
            let meta = create_config_backup_bytes(backups_root, "paru.conf", &bytes)?;
            (String::from_utf8_lossy(&bytes).into_owned(), Some(meta))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    let patched = patch_paru_conf(&existing, prefs)?;
    atomic_write_bytes_strict(target, patched.as_bytes(), 0o600, true)?;
    Ok(backup)
}

/// Back up (when existing) and atomically write `~/.config/yay/config.json` (`0o600`, no symlinks).
pub fn save_yay_config_json(
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let config_dir = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")
        .map_err(|e| SystemOpsError::PermissionDenied(e.to_string()))?;
    let target = config_dir.join(YAY_CONFIG_REL_PATH);
    let backups_root = state_root_dir().join("config-backups");
    save_yay_config_json_in(&target, &backups_root, prefs)
}

/// Testable backup + atomic write helper for `yay/config.json`.
pub fn save_yay_config_json_in(
    target: &Path,
    backups_root: &Path,
    prefs: &AurHelperPrefs,
) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
    let (existing, backup) = match read_bytes_bounded_strict(target, 512 * 1024, true) {
        Ok(bytes) => {
            let meta = create_config_backup_bytes(backups_root, "yay.config_json", &bytes)?;
            (String::from_utf8_lossy(&bytes).into_owned(), Some(meta))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), None),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    let patched = patch_yay_config_json(&existing, prefs)?;
    atomic_write_bytes_strict(target, patched.as_bytes(), 0o600, true)?;
    Ok(backup)
}

