//! Lossless Parsers & Renderers for Fcitx5 Core, ClassicUI, Pinyin & Profile Files
//! (`fcitx5_manager::config_codec`).
//!
//! - **What this file owns**: Pure string-to-struct parsing and lossless rendering for
//!   `config`, `conf/classicui.conf`, `conf/pinyin.conf`, `conf/cloudpinyin.conf`, and `profile`.
//! - **Safety invariants**: Always preserves unknown sections, comments, extra groups (`Groups/1+`),
//!   and guarantees a `keyboard-*` fallback exists inside `profile`.

use std::collections::BTreeMap;

use crate::system_ops::SystemOpsError;

use super::ini_primitives::{
    format_fcitx_bool, format_fcitx_font_value, parse_fcitx_bool, patch_ini_section_keys,
    replace_ini_indexed_section, strip_bidi_and_control, unquote_fcitx_value,
};
use super::models::{Fcitx5CoreConfig, Fcitx5PinyinConfig, Fcitx5ShareInputState, Fcitx5UiConfig};

/// Parse `~/.config/fcitx5/config` losslessly into [`Fcitx5CoreConfig`].
pub fn parse_fcitx5_core_config(raw: &str) -> Fcitx5CoreConfig {
    let mut cfg = Fcitx5CoreConfig::default();
    let mut trigger_map: BTreeMap<u32, String> = BTreeMap::new();
    let mut section = String::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        if section == "Hotkey/TriggerKeys" {
            if let Ok(idx) = key.parse::<u32>() {
                let clean = strip_bidi_and_control(val, 160);
                if !clean.is_empty() {
                    trigger_map.insert(idx, clean);
                }
            }
        } else if section == "Behavior" {
            match key {
                "ShareInputState" => {
                    cfg.share_input_state = Fcitx5ShareInputState::from_fcitx_value(val);
                }
                "DefaultPageSize" => {
                    if let Ok(n) = val.parse::<u8>() {
                        cfg.page_size = n.clamp(1, 10);
                    }
                }
                "PreeditEnabledByDefault" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.preedit_enabled_by_default = b;
                    }
                }
                "ShowInputMethodInformation" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.show_im_info_on_focus = b;
                    }
                }
                "ActiveByDefault" => {
                    if let Some(b) = parse_fcitx_bool(val) {
                        cfg.active_by_default = b;
                    }
                }
                _ => {}
            }
        }
    }

    if !trigger_map.is_empty() {
        cfg.trigger_keys = trigger_map.into_values().collect();
    }
    cfg
}

/// Losslessly patch `~/.config/fcitx5/config` content with `cfg`.
pub fn render_fcitx5_core_config(
    existing: &str,
    cfg: &Fcitx5CoreConfig,
) -> Result<String, SystemOpsError> {
    let clean = cfg.sanitized()?;
    let with_keys =
        replace_ini_indexed_section(existing, "Hotkey/TriggerKeys", &clean.trigger_keys);
    let updates = [
        (
            "ActiveByDefault",
            format_fcitx_bool(clean.active_by_default).to_string(),
        ),
        (
            "ShareInputState",
            clean.share_input_state.as_fcitx_value().to_string(),
        ),
        (
            "PreeditEnabledByDefault",
            format_fcitx_bool(clean.preedit_enabled_by_default).to_string(),
        ),
        (
            "ShowInputMethodInformation",
            format_fcitx_bool(clean.show_im_info_on_focus).to_string(),
        ),
        ("DefaultPageSize", clean.page_size.to_string()),
    ];
    Ok(patch_ini_section_keys(&with_keys, "Behavior", &updates))
}

/// Parse `~/.config/fcitx5/conf/classicui.conf` losslessly into [`Fcitx5UiConfig`].
pub fn parse_fcitx5_ui_config(raw: &str) -> Fcitx5UiConfig {
    let mut cfg = Fcitx5UiConfig::default();
    let mut section = String::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        if !section.is_empty() {
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = v_raw.trim();

        match key {
            "Vertical Candidate List" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.vertical_candidate_list = b;
                }
            }
            "Theme" if !val.is_empty() => {
                let clean = strip_bidi_and_control(&unquote_fcitx_value(val), 160);
                if !clean.is_empty() {
                    cfg.theme = clean;
                }
            }
            "Font" => cfg.font = strip_bidi_and_control(&unquote_fcitx_value(val), 160),
            "PerScreenDPI" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.per_screen_dpi = b;
                }
            }
            "EnableFractionalScale" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.enable_fractional_scale = b;
                }
            }
            "PreferTextIcon" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.prefer_text_icon = b;
                }
            }
            "UseInputMethodLanguageToDisplayText" => {
                if let Some(b) = parse_fcitx_bool(val) {
                    cfg.use_im_lang_for_text = b;
                }
            }
            _ => {}
        }
    }
    cfg
}

/// Losslessly patch `~/.config/fcitx5/conf/classicui.conf` content with `cfg`.
pub fn render_fcitx5_ui_config(
    existing: &str,
    cfg: &Fcitx5UiConfig,
) -> Result<String, SystemOpsError> {
    let clean = cfg.sanitized()?;
    let mut updates = vec![
        (
            "Vertical Candidate List",
            format_fcitx_bool(clean.vertical_candidate_list).to_string(),
        ),
        ("Theme", clean.theme),
        (
            "PerScreenDPI",
            format_fcitx_bool(clean.per_screen_dpi).to_string(),
        ),
        (
            "EnableFractionalScale",
            format_fcitx_bool(clean.enable_fractional_scale).to_string(),
        ),
        (
            "PreferTextIcon",
            format_fcitx_bool(clean.prefer_text_icon).to_string(),
        ),
        (
            "UseInputMethodLanguageToDisplayText",
            format_fcitx_bool(clean.use_im_lang_for_text).to_string(),
        ),
    ];
    if !clean.font.is_empty() {
        updates.push(("Font", format_fcitx_font_value(&clean.font)));
    }
    let patched = patch_ini_section_keys(existing, "", &updates);
    if clean.font.is_empty() {
        let mut in_top = true;
        let filtered: Vec<&str> = patched
            .lines()
            .filter(|l| {
                let t = l.trim();
                if t.starts_with('[') && t.ends_with(']') {
                    in_top = false;
                    return true;
                }
                !(in_top && (t.starts_with("Font=") || t.starts_with("Font ")))
            })
            .collect();
        let mut out = filtered.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        return Ok(out);
    }
    Ok(patched)
}

/// The public import parser also understands older sectioned snippets.
/// Live state and all writes use the add-ons' effective, canonical keys.
pub fn parse_fcitx5_pinyin_config(
    pinyin_raw: Option<&str>,
    cloud_raw: Option<&str>,
    pinyin_available: bool,
) -> Fcitx5PinyinConfig {
    use super::batch::{pinyin::effective, validation::get};
    let mut cfg = effective(pinyin_raw, cloud_raw, pinyin_available);
    let raw = pinyin_raw.unwrap_or_default();
    let cloud = cloud_raw.unwrap_or_default();
    if get(raw, "", "PageSize").is_none()
        && let Some(n) = get(raw, "Pinyin", "PageSize").and_then(|s| s.parse::<u8>().ok())
    {
        cfg.page_size = n.clamp(3, 10);
    }
    if get(raw, "", "SymbolsEnabled").is_none() {
        cfg.emoji_enabled = get(raw, "", "EmojiEnabled")
            .or_else(|| get(raw, "Pinyin", "EmojiEnabled"))
            .and_then(parse_fcitx_bool)
            .unwrap_or(cfg.emoji_enabled);
    }
    if let Some(name) = get(cloud, "", "Backend").or_else(|| get(cloud, "CloudPinyin", "Backend")) {
        cfg.cloud_backend = strip_bidi_and_control(name, 64);
    }
    cfg
}

/// Render only the effective changes. A disabled cloud switch leaves the
/// entire provider configuration unchanged, even when the selector is invalid.
pub fn render_fcitx5_pinyin_configs(
    existing_pinyin: &str,
    existing_cloud: &str,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(String, String), SystemOpsError> {
    let mut clean = cfg.sanitized()?;
    if super::batch::validation::get(existing_cloud, "", "Backend")
        == Some(cfg.cloud_backend.as_str())
    {
        // Sanitizing another field must not canonicalize a vendor's bytes.
        clean.cloud_backend.clone_from(&cfg.cloud_backend);
    }
    Ok(super::batch::pinyin::compatibility(
        existing_pinyin,
        existing_cloud,
        &clean,
    )?)
}
