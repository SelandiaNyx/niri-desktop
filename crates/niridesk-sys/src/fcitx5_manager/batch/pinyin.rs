//! Pinyin and Cloud Pinyin are separate add-ons. Edit exact upstream keys
//! only, preserving spelling, whitespace and provider settings elsewhere.
//! Both the transaction planner and the pure compatibility renderer use this
//! codec. Consent and process state are checked at the transaction boundary.

use super::super::ini_primitives::{format_fcitx_bool, parse_fcitx_bool};
use super::*;
use validation::{get, put};

pub(in crate::fcitx5_manager) fn effective(
    raw: Option<&str>,
    cloud: Option<&str>,
    available: bool,
) -> Fcitx5PinyinConfig {
    let text = raw.unwrap_or_default();
    let flag = |section, key, default| {
        get(text, section, key)
            .and_then(parse_fcitx_bool)
            .unwrap_or(default)
    };
    Fcitx5PinyinConfig {
        pinyin_available: available,
        cloud_pinyin_enabled: flag("", "CloudPinyinEnabled", false),
        // Missing and third-party settings must not light up any named
        // provider. Only an explicit UI choice may introduce a new one.
        cloud_backend: get(cloud.unwrap_or_default(), "", "Backend")
            .unwrap_or_default()
            .into(),
        fuzzy_pinyin: flag("Fuzzy", "C_CH", false),
        emoji_enabled: flag("", "SymbolsEnabled", true),
        prediction_enabled: flag("", "Prediction", false),
        page_size: get(text, "", "PageSize")
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|v| (3..=10).contains(v))
            .unwrap_or(7),
    }
}

/// Reconstruct only fields belonging to pinyin.conf. Provider choice
/// belongs to a different file and is rechecked by the review guard.
pub(super) fn local(original: &str, config: &Fcitx5PinyinConfig) -> Result<String> {
    let old = effective(Some(original), None, true);
    let mut text = original.to_string();
    if !(3..=10).contains(&config.page_size) {
        return Err(Problem::InvalidChoice);
    }
    if old.page_size != config.page_size {
        text = put(&text, "", "PageSize", Some(&config.page_size.to_string()));
    }
    for (section, key, before, after) in [
        (
            "",
            "CloudPinyinEnabled",
            old.cloud_pinyin_enabled,
            config.cloud_pinyin_enabled,
        ),
        (
            "",
            "Prediction",
            old.prediction_enabled,
            config.prediction_enabled,
        ),
        (
            "",
            "SymbolsEnabled",
            old.emoji_enabled,
            config.emoji_enabled,
        ),
        ("Fuzzy", "C_CH", old.fuzzy_pinyin, config.fuzzy_pinyin),
    ] {
        if before != after {
            text = put(&text, section, key, Some(format_fcitx_bool(after)));
        }
    }

    Ok(text)
}

pub(in crate::fcitx5_manager) fn render(
    original: &str,
    cloud: &str,
    config: &Fcitx5PinyinConfig,
) -> Result<(String, String)> {
    let old = effective(Some(original), Some(cloud), true);
    let text = local(original, config)?;
    // A default on one installation is not a guarantee about another.
    // Pin the chosen recipient on first enable, without touching an inactive
    // configuration or reformatting an already selected third-party value.
    let first_choice = !old.cloud_pinyin_enabled && get(cloud, "", "Backend").is_none();
    let changed = old.cloud_backend != config.cloud_backend;
    if config.cloud_pinyin_enabled
        && (changed || !old.cloud_pinyin_enabled)
        && !matches!(
            config.cloud_backend.as_str(),
            "Google" | "GoogleCN" | "Baidu"
        )
    {
        return Err(Problem::InvalidChoice);
    }
    let provider = if config.cloud_pinyin_enabled && (changed || first_choice) {
        put(cloud, "", "Backend", Some(&config.cloud_backend))
    } else {
        cloud.to_owned()
    };
    Ok((text, provider))
}

pub(in crate::fcitx5_manager) fn compatibility(
    text: &str,
    cloud: &str,
    config: &Fcitx5PinyinConfig,
) -> Result<(String, String)> {
    for (slot, raw) in [(Slot::Pinyin, text), (Slot::CloudPinyin, cloud)] {
        validation::text(raw)?;
        validation::existing(slot, raw)?;
    }
    let (text, provider) = render(text, cloud, config)?;
    validation::text(&text)?;
    validation::text(&provider)?;
    Ok((text, provider))
}
