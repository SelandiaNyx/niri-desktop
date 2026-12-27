//! Pure formatting, sanitization, secret masking, and validation helpers for `settings_panel`.
//!
//! ## What This Module Owns
//! - Single-language preset display labels (`preset_single_lang_label`) and stable profile IDs.
//! - Untrusted display-text sanitization (`sanitize_display_text`): strips Unicode Bidi formatters
//!   and C0/C1 control characters after collapsing whitespace, and trims trailing spaces before
//!   truncation ellipsis `'…'`.
//! - Secret-like display masking (`mask_secret_like_display_value`) layered over
//!   `niridesk_sys::redact_ai_secrets` so accidentally pasted API keys are never shown verbatim
//!   in the provider status strip.
//! - Raw-vs-display separated validation (`validate_settings_inputs`) and pure workspace profile
//!   patching (`build_updated_workspace`).
//! - GTK feedback label styling (`apply_cfg_feedback`).
//!
//! ## What This Module Does NOT Own
//! - GTK widget tree construction or signal wiring (`widgets.rs`).
//! - Persistence or network probing (`niridesk_sys::ai`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AiConnectionSettings, AiProfile, AiProviderPreset, AiWorkspaceConfig, redact_ai_secrets,
    text_sanitize::is_bidi_or_invisible_format, validate_and_classify_endpoint,
};

use super::CfgFeedback;

/// Maximum Unicode scalar values rendered for the model token in the English status strip.
pub(super) const MAX_STATUS_MODEL_CHARS: usize = 64;

/// Trimmed raw form values validated for persistence (never display-sanitized or truncated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ValidatedSettingsInput {
    pub(super) endpoint: String,
    pub(super) model: String,
    pub(super) api_key_env: String,
}

pub(crate) fn preset_single_lang_label(preset: AiProviderPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (AiProviderPreset::Ollama, _) => "Ollama",
        (AiProviderPreset::OpenAiCompatible, _) => "OpenAI",
        (AiProviderPreset::Gemini, UiLocale::ZhCn) => "Gemini",
        (AiProviderPreset::Gemini, UiLocale::EnUs) => "Google Gemini",
        (AiProviderPreset::DeepSeek, _) => "DeepSeek",
        (AiProviderPreset::Custom, UiLocale::ZhCn) => "自定义",
        (AiProviderPreset::Custom, UiLocale::EnUs) => "Custom",
    }
}

pub(super) const fn preset_profile_id(preset: AiProviderPreset) -> &'static str {
    match preset {
        AiProviderPreset::Ollama => "ollama",
        AiProviderPreset::OpenAiCompatible => "openai",
        AiProviderPreset::Gemini => "google",
        AiProviderPreset::DeepSeek => "deepseek",
        AiProviderPreset::Custom => "custom",
    }
}

/// Sanitize untrusted text strictly for single-line GTK label display.
///
/// Whitespace (`ch.is_whitespace()`, including `\r`, `\n`, `\t`, VT, FF, NEL, and Unicode
/// whitespace) is collapsed BEFORE checking `ch.is_control()` so control whitespace separates
/// words instead of gluing them together.
/// Trailing spaces are trimmed before appending `'…'`, keeping output `<= max_chars` scalars.
#[cfg(test)]
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let cleaned = strip_bidi_controls_and_collapse_ws(raw);
    truncate_with_ellipsis(&cleaned, max_chars)
}

fn strip_bidi_controls_and_collapse_ws(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    let mut pending_space = false;

    for ch in raw.chars() {
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        // Check `is_whitespace()` BEFORE skipping remaining controls so `\r`, `\n`, `\t`,
        // VT (`\x0B`), FF (`\x0C`), NEL (`\u{0085}`), and Unicode spaces separate words.
        if ch.is_whitespace() {
            if !cleaned.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            cleaned.push(' ');
            pending_space = false;
        }
        cleaned.push(ch);
    }
    cleaned
}

fn truncate_with_ellipsis(cleaned: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if cleaned.chars().count() <= max_chars {
        return cleaned.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = cleaned.chars().take(keep).collect();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Mask bare API-key-shaped tokens (e.g. `sk-...`, `AIza...`, `ghp_...`) in display strings
/// while leaving ordinary model identifiers (`gpt-4o-mini`, `qwen2.5-coder:7b`) intact.
pub(super) fn mask_secret_like_display_value(raw: &str, known_secret: Option<&str>) -> String {
    let scrubbed = redact_ai_secrets(raw, known_secret);
    let mut tokens: Vec<String> = Vec::new();
    for tok in scrubbed.split_whitespace() {
        if looks_like_bare_api_key(tok) {
            tokens.push("[REDACTED]".to_string());
        } else {
            tokens.push(tok.to_string());
        }
    }
    tokens.join(" ")
}

fn looks_like_bare_api_key(token: &str) -> bool {
    const PREFIXES: &[(&str, usize)] = &[
        ("sk-", 20),
        ("AIza", 20),
        ("ghp_", 20),
        ("gho_", 20),
        ("ghs_", 20),
        ("ghr_", 20),
        ("glpat-", 16),
        ("xoxb-", 16),
        ("xoxp-", 16),
        ("xoxa-", 16),
        ("xoxr-", 16),
        ("xoxs-", 16),
    ];
    let token = token.trim_matches(|ch: char| {
        matches!(
            ch,
            '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '`' | '<' | '>' | ',' | ';'
        )
    });
    PREFIXES.iter().any(|(prefix, min_len)| {
        token.len() >= *min_len
            && token.starts_with(prefix)
            && !token.contains('/')
            && !token.contains(':')
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

/// Format the provider status strip label with strict single-language purity and safe display
/// sanitization/redaction for the English model identifier.
pub(super) fn format_provider_status_text(
    preset: AiProviderPreset,
    raw_model: &str,
    known_secret: Option<&str>,
    locale: UiLocale,
) -> String {
    let pname = preset_single_lang_label(preset, locale);
    let cleaned = strip_bidi_controls_and_collapse_ws(raw_model);
    // Keep arbitrary ASCII model identifiers out of `zh_CN` status text so strict
    // single-language copy audits remain 100% pure Chinese.
    if locale.is_zh() {
        if cleaned.is_empty() {
            format!("当前推理服务：{pname}（默认）")
        } else {
            format!("当前推理服务：{pname}")
        }
    } else {
        // Mask secrets AFTER stripping Bidi/controls and BEFORE truncating so long pasted
        // API keys become `[REDACTED]` instead of leaking their first 63 characters + '…'.
        let display_model = if cleaned.is_empty() {
            "default".to_string()
        } else {
            let masked = mask_secret_like_display_value(&cleaned, known_secret);
            truncate_with_ellipsis(&masked, MAX_STATUS_MODEL_CHARS)
        };
        format!("Provider: {pname} · {display_model}")
    }
}

/// Validate a strict POSIX environment variable identifier (`^[A-Za-z_][A-Za-z0-9_]{0,63}$`).
fn is_valid_posix_env_var_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    bytes.len() <= 64
        && (first.is_ascii_alphabetic() || first == b'_')
        && rest.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Validate raw entry values and return trimmed raw strings suitable for saving without
/// display-layer truncation or redaction.
pub(super) fn validate_settings_inputs(
    raw_endpoint: &str,
    raw_model: &str,
    raw_api_env: &str,
) -> Result<ValidatedSettingsInput, CfgFeedback> {
    let endpoint = raw_endpoint.trim().to_string();
    let model = raw_model.trim().to_string();
    let api_key_env = raw_api_env.trim().to_string();

    if validate_and_classify_endpoint(&endpoint).is_err() {
        return Err(CfgFeedback::InvalidUrl);
    }
    if strip_bidi_controls_and_collapse_ws(&model).is_empty() {
        return Err(CfgFeedback::EmptyModel);
    }
    if !api_key_env.is_empty() && !is_valid_posix_env_var_name(&api_key_env) {
        return Err(CfgFeedback::InvalidApiKeyEnv);
    }
    Ok(ValidatedSettingsInput {
        endpoint,
        model,
        api_key_env,
    })
}

/// Return a cloned workspace config with the active profile updated to `input`, preserving
/// any existing inline `api_key` and `system_prompt` and leaving sibling profiles untouched.
pub(super) fn build_updated_workspace(
    prev_ws: &AiWorkspaceConfig,
    preset: AiProviderPreset,
    input: ValidatedSettingsInput,
) -> AiWorkspaceConfig {
    let profile_id = preset_profile_id(preset);
    let mut ws = prev_ws.clone();
    let prev_settings = ws
        .profiles
        .iter()
        .find(|pr| pr.id == profile_id)
        .map(|pr| &pr.settings);
    let new_settings = AiConnectionSettings {
        provider: if preset == AiProviderPreset::Ollama {
            "ollama".to_string()
        } else {
            "openai-compatible".to_string()
        },
        endpoint: input.endpoint,
        model: input.model,
        api_key_env: input.api_key_env,
        api_key: prev_settings.and_then(|s| s.api_key.clone()),
        system_prompt: prev_settings
            .map(|s| s.system_prompt.clone())
            .unwrap_or_default(),
    };
    if let Some(existing) = ws.profiles.iter_mut().find(|pr| pr.id == profile_id) {
        existing.settings = new_settings;
    } else {
        ws.profiles.push(AiProfile {
            id: profile_id.to_string(),
            name: preset_single_lang_label(preset, UiLocale::EnUs).to_string(),
            settings: new_settings,
        });
    }
    ws.active_profile = profile_id.to_string();
    ws
}

pub(super) fn apply_cfg_feedback(lbl: &gtk4::Label, state: Option<&CfgFeedback>, loc: UiLocale) {
    lbl.remove_css_class("error");
    lbl.remove_css_class("success");
    match state {
        None => lbl.set_visible(false),
        Some(CfgFeedback::InvalidUrl) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "接口地址校验未通过：远程接口须使用 HTTPS，本地接口支持 HTTP",
                "Invalid endpoint URL: remote hosts require HTTPS",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::EmptyModel) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "模型名称不能为空",
                "Model identifier must not be empty",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::InvalidApiKeyEnv) => {
            lbl.add_css_class("error");
            lbl.set_text(tr(
                loc,
                "密钥环境变量名格式无效：须以英文字母或下划线开头，仅含字母、数字和下划线（最多 64 个字符）",
                "Invalid API key variable name: start with an ASCII letter or underscore, using only letters, digits, or underscores (max 64 chars)",
            ));
            lbl.set_visible(true);
        }
        Some(CfgFeedback::Saved) => {
            lbl.add_css_class("success");
            lbl.set_text(tr(loc, "接口配置已保存", "Configuration saved"));
            lbl.set_visible(true);
        }
    }
}
