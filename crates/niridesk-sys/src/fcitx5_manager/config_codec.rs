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
    validate_fcitx5_token,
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
                        cfg.page_size = n.clamp(3, 10);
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

/// Parse `conf/pinyin.conf` and `conf/cloudpinyin.conf` into [`Fcitx5PinyinConfig`].
pub fn parse_fcitx5_pinyin_config(
    pinyin_raw: Option<&str>,
    cloud_raw: Option<&str>,
    pinyin_available: bool,
) -> Fcitx5PinyinConfig {
    let mut cfg = Fcitx5PinyinConfig {
        pinyin_available,
        ..Default::default()
    };

    if let Some(raw) = pinyin_raw {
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
            if section.is_empty() || section == "Pinyin" {
                match key {
                    "CloudPinyinEnabled" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.cloud_pinyin_enabled = b;
                        }
                    }
                    "FuzzyPinyin" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.fuzzy_pinyin = b;
                        }
                    }
                    "Prediction" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.prediction_enabled = b;
                        }
                    }
                    "EmojiEnabled" => {
                        if let Some(b) = parse_fcitx_bool(val) {
                            cfg.emoji_enabled = b;
                        }
                    }
                    "PageSize" => {
                        if let Ok(n) = val.parse::<u8>() {
                            cfg.page_size = n.clamp(3, 10);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(raw) = cloud_raw {
        for raw_line in raw.lines() {
            let line = raw_line.trim();
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with(';')
                || line.starts_with('[')
            {
                continue;
            }
            if let Some((k_raw, v_raw)) = line.split_once('=')
                && k_raw.trim() == "Backend"
            {
                let v = strip_bidi_and_control(v_raw, 64);
                if !v.is_empty() {
                    cfg.cloud_backend = v;
                }
            }
        }
    }

    cfg
}

/// Render updated `conf/pinyin.conf` and `conf/cloudpinyin.conf` contents losslessly.
pub fn render_fcitx5_pinyin_configs(
    existing_pinyin: &str,
    existing_cloud: &str,
    cfg: &Fcitx5PinyinConfig,
) -> Result<(String, String), SystemOpsError> {
    let clean = cfg.sanitized()?;
    let pinyin_updates = [
        ("PageSize", clean.page_size.to_string()),
        (
            "CloudPinyinEnabled",
            format_fcitx_bool(clean.cloud_pinyin_enabled).to_string(),
        ),
        (
            "FuzzyPinyin",
            format_fcitx_bool(clean.fuzzy_pinyin).to_string(),
        ),
        (
            "Prediction",
            format_fcitx_bool(clean.prediction_enabled).to_string(),
        ),
        (
            "EmojiEnabled",
            format_fcitx_bool(clean.emoji_enabled).to_string(),
        ),
    ];
    let pinyin_target_section = if existing_pinyin.lines().any(|l| l.trim() == "[Pinyin]") {
        "Pinyin"
    } else {
        ""
    };
    let pinyin_out = patch_ini_section_keys(existing_pinyin, pinyin_target_section, &pinyin_updates);
    let cloud_updates = [("Backend", clean.cloud_backend)];
    let cloud_out = patch_ini_section_keys(existing_cloud, "", &cloud_updates);
    Ok((pinyin_out, cloud_out))
}

/// Losslessly rewrite `[Groups/0]`, `[Groups/0/Items/*]`, and `[GroupOrder]` entry `0` inside
/// `~/.config/fcitx5/profile` while preserving any additional user groups (`[Groups/1..]` and
/// non-0 `[GroupOrder]` entries) and always ensuring a `keyboard-*` fallback exists.
pub fn render_fcitx5_profile_ims(
    existing: &str,
    ims: &[String],
    default_layout: &str,
) -> Result<String, SystemOpsError> {
    let layout = if default_layout.trim().is_empty() {
        "us"
    } else {
        default_layout.trim()
    };
    validate_fcitx5_token(layout, "keyboard layout")?;

    let mut clean_ims: Vec<String> = Vec::new();
    for raw in ims {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_fcitx5_token(trimmed, "input method id")?;
        if !clean_ims.iter().any(|existing_im| existing_im == trimmed) {
            clean_ims.push(trimmed.to_string());
        }
    }
    if !clean_ims.iter().any(|im| im.starts_with("keyboard-")) {
        clean_ims.insert(0, format!("keyboard-{layout}"));
    }

    let default_im = clean_ims
        .iter()
        .find(|im| !im.starts_with("keyboard-"))
        .or_else(|| clean_ims.first())
        .cloned()
        .unwrap_or_else(|| format!("keyboard-{layout}"));

    // Preserve any existing group name on `[Groups/0]` (e.g. "Default" or "默认").
    let mut group_name = "Default".to_string();
    let mut other_sections: Vec<String> = Vec::new();
    let mut extra_group_orders: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut in_group0 = false;
    let mut in_group_order = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = trimmed[1..trimmed.len() - 1].to_string();
            in_group0 = section == "Groups/0" || section.starts_with("Groups/0/");
            in_group_order = section == "GroupOrder";
            if !in_group0 && !in_group_order {
                other_sections.push(line.replace(['\r', '\0'], ""));
            }
            continue;
        }
        if section == "Groups/0" {
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "Name"
            {
                let clean = strip_bidi_and_control(v, 160);
                if !clean.is_empty() {
                    group_name = clean;
                }
            }
            continue;
        }
        if in_group0 {
            continue;
        }
        if in_group_order {
            if let Some((k, _)) = trimmed.split_once('=')
                && k.trim() != "0"
                && !trimmed.is_empty()
            {
                extra_group_orders.push(line.replace(['\r', '\0'], ""));
            }
            continue;
        }
        if !section.is_empty() {
            other_sections.push(line.replace(['\r', '\0'], ""));
        }
    }

    let mut out = String::new();
    out.push_str("[Groups/0]\n");
    out.push_str(&format!("Name={group_name}\n"));
    out.push_str(&format!("Default Layout={layout}\n"));
    out.push_str(&format!("DefaultIM={default_im}\n"));

    for (idx, im) in clean_ims.iter().enumerate() {
        out.push_str(&format!("\n[Groups/0/Items/{idx}]\n"));
        out.push_str(&format!("Name={im}\n"));
    }

    if !other_sections.is_empty() {
        out.push('\n');
        for line in &other_sections {
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str("\n[GroupOrder]\n");
    out.push_str(&format!("0={group_name}\n"));
    for extra in extra_group_orders {
        out.push_str(&extra);
        out.push('\n');
    }
    Ok(out)
}
