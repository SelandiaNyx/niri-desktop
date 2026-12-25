//! Focused pure unit tests for `ai_drawer::settings_panel`.
//!
//! ## What This Module Covers
//! - Bidi/control display sanitization (whitespace collapsed before `is_control()`, trailing space
//!   trimmed before `'…'`), strict `zh_CN` purity, and secret-token masking in status text.
//! - Raw-vs-display separation during validation and workspace profile updates that preserve
//!   existing inline `api_key` and `system_prompt` fields.

use niridesk_ipc::UiLocale;
use niridesk_sys::{AiConnectionSettings, AiProfile, AiProviderPreset, AiWorkspaceConfig};

use super::CfgFeedback;
use super::format_and_validate::{
    MAX_STATUS_MODEL_CHARS, build_updated_workspace, format_provider_status_text,
    mask_secret_like_display_value, sanitize_display_text, validate_settings_inputs,
};

#[test]
fn sanitize_display_text_and_status_strip_bidi_controls_and_mask_secrets() {
    // Whitespace (`\n`, `\t`, `\r`, `\u{00A0}`) must collapse to ASCII space BEFORE control stripping,
    // and Bidi override/isolate/mark + NUL/ESC/C1 controls must disappear cleanly.
    let dirty = "  \u{202E}alpha\n\t\u{0000}beta\r\n\u{001B}gamma\u{0085}\u{2066}\u{061C}  delta  ";
    assert_eq!(sanitize_display_text(dirty, 80), "alpha beta gamma delta");

    // Truncation trims trailing space immediately before '…' and stays within max_chars.
    let spaced = "abcde fghij";
    assert_eq!(sanitize_display_text(spaced, 7), "abcde…");
    assert!(sanitize_display_text(spaced, 7).chars().count() <= 7);
    assert_eq!(sanitize_display_text("anything", 0), "");

    // Secret-like tokens and known inline secrets are masked while normal model IDs stay intact.
    let fake_key = "sk-proj-1234567890abcdefghijklmnop";
    assert_eq!(
        mask_secret_like_display_value(fake_key, None),
        "[REDACTED]"
    );
    assert_eq!(
        mask_secret_like_display_value("Bearer topsecret_tok_987654321", None),
        "Bearer [REDACTED]"
    );
    assert_eq!(
        mask_secret_like_display_value("custom-secret-value", Some("custom-secret-value")),
        "[REDACTED]"
    );
    assert_eq!(
        mask_secret_like_display_value("qwen2.5-coder:7b", None),
        "qwen2.5-coder:7b"
    );

    // `zh_CN` status text stays strictly pure Chinese with no leaked ASCII model ID.
    let zh = format_provider_status_text(
        AiProviderPreset::OpenAiCompatible,
        "gpt-4o-mini\u{202E}",
        None,
        UiLocale::ZhCn,
    );
    assert_eq!(zh, "当前推理服务：OpenAI");

    // `en_US` status text sanitizes controls/Bidi, bounds length, and masks pasted API keys.
    let long_key = format!("sk-proj-{}", "a".repeat(MAX_STATUS_MODEL_CHARS + 20));
    let en_secret = format_provider_status_text(
        AiProviderPreset::OpenAiCompatible,
        &format!("\u{202E}{long_key}\n"),
        None,
        UiLocale::EnUs,
    );
    assert_eq!(en_secret, "Provider: OpenAI · [REDACTED]");

    let long_model = "m".repeat(MAX_STATUS_MODEL_CHARS + 20);
    let en_long = format_provider_status_text(
        AiProviderPreset::DeepSeek,
        &long_model,
        None,
        UiLocale::EnUs,
    );
    let tail = en_long.strip_prefix("Provider: DeepSeek · ").unwrap_or("");
    assert_eq!(tail.chars().count(), MAX_STATUS_MODEL_CHARS);
    assert!(tail.ends_with('…'));
}

#[test]
fn validate_and_build_workspace_preserves_raw_values_and_existing_secrets() {
    // Reject remote plain HTTP and empty model with the exact feedback variants.
    assert_eq!(
        validate_settings_inputs("http://api.example.com/v1", "gpt-4o-mini", "OPENAI_API_KEY"),
        Err(CfgFeedback::InvalidUrl)
    );
    assert_eq!(
        validate_settings_inputs("https://api.openai.com/v1", "   ", "OPENAI_API_KEY"),
        Err(CfgFeedback::EmptyModel)
    );

    // Long raw model IDs and endpoints are trimmed verbatim (never truncated to display width).
    let long_model = format!("org/model-{}", "x".repeat(MAX_STATUS_MODEL_CHARS + 32));
    let validated = validate_settings_inputs(
        "  https://api.openai.com/v1  ",
        &format!("  {long_model}  "),
        "  MY_CUSTOM_OPENAI_KEY  ",
    )
    .expect("valid HTTPS endpoint and non-empty model");
    assert_eq!(validated.endpoint, "https://api.openai.com/v1");
    assert_eq!(validated.model, long_model);
    assert_eq!(validated.api_key_env, "MY_CUSTOM_OPENAI_KEY");

    let prev_ws = AiWorkspaceConfig {
        active_profile: "ollama".to_string(),
        profiles: vec![
            AiProfile {
                id: "ollama".to_string(),
                name: "Ollama".to_string(),
                settings: AiConnectionSettings::from_preset(AiProviderPreset::Ollama),
            },
            AiProfile {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                settings: AiConnectionSettings {
                    provider: "openai-compatible".to_string(),
                    endpoint: "https://old.example.com/v1".to_string(),
                    model: "old-model".to_string(),
                    api_key_env: "OLD_KEY".to_string(),
                    api_key: Some("inline-secret-retained".to_string()),
                    system_prompt: "keep my system prompt".to_string(),
                },
            },
        ],
        ..AiWorkspaceConfig::default()
    };

    let updated = build_updated_workspace(&prev_ws, AiProviderPreset::OpenAiCompatible, validated);
    assert_eq!(updated.active_profile, "openai");
    assert_eq!(updated.profiles.len(), 2);

    let openai = updated.profiles.iter().find(|p| p.id == "openai");
    assert!(openai.is_some());
    if let Some(p) = openai {
        assert_eq!(p.settings.endpoint, "https://api.openai.com/v1");
        assert_eq!(p.settings.model, long_model);
        assert_eq!(p.settings.api_key_env, "MY_CUSTOM_OPENAI_KEY");
        assert_eq!(
            p.settings.api_key.as_deref(),
            Some("inline-secret-retained")
        );
        assert_eq!(p.settings.system_prompt, "keep my system prompt");
    }

    // Sibling profile must remain untouched.
    let ollama = updated.profiles.iter().find(|p| p.id == "ollama");
    assert_eq!(
        ollama.map(|p| &p.settings),
        prev_ws.profiles.first().map(|p| &p.settings)
    );
}
