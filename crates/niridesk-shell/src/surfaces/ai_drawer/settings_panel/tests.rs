//! Input validation and GTK transaction tests for `ai_drawer::settings_panel`.
//!
//! ## What This Module Covers
//! - Preset labels, profile IDs, and single-language copy purity (`validate_single_language_copy`).
//! - Canonical 17 Bidi/invisible + 65 C0/DEL/C1 + Unicode whitespace sanitization and UTF-8
//!   truncation/ellipsis boundaries.
//! - Secret-token masking across all bare-key prefixes, header/query scrubbers, and known secrets.
//! - Raw-vs-display separation during validation (SSRF boundaries, empty model, trailing slash)
//!   and workspace profile updates preserving inline `api_key`, `system_prompt`, and siblings.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{AiConnectionSettings, AiProfile, AiProviderPreset, AiWorkspaceConfig};

use super::CfgFeedback;
use super::format_and_validate::{
    MAX_STATUS_MODEL_CHARS, build_updated_workspace, format_provider_status_text,
    mask_secret_like_display_value, preset_profile_id, preset_single_lang_label,
    sanitize_display_text, validate_settings_inputs,
};

type PresetLabelCase = (AiProviderPreset, UiLocale, &'static str);
type MaskCase<'a> = (&'a str, Option<&'a str>, &'a str);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WHITESPACE: [char; 11] = [
    ' ', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2003}', '\u{200A}', '\u{2028}', '\u{2029}',
    '\u{202F}', '\u{205F}', '\u{3000}',
];

const fn eq_bytes(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = {
    assert!(MAX_STATUS_MODEL_CHARS == 64);
    assert!(ALL_17_BIDI.len() == 17);
    assert!(AiProviderPreset::ALL.len() == 5);
    assert!(UiLocale::ALL.len() == 2);
    assert!(eq_bytes(preset_profile_id(AiProviderPreset::Ollama), "ollama"));
    assert!(eq_bytes(preset_profile_id(AiProviderPreset::OpenAiCompatible), "openai"));
    assert!(eq_bytes(preset_profile_id(AiProviderPreset::Gemini), "google"));
    assert!(eq_bytes(preset_profile_id(AiProviderPreset::DeepSeek), "deepseek"));
    assert!(eq_bytes(preset_profile_id(AiProviderPreset::Custom), "custom"));
};

#[test]
fn preset_labels_and_status_strings_pass_single_language_copy_validation() {
    let cases: [PresetLabelCase; 10] = [
        (AiProviderPreset::Ollama, UiLocale::ZhCn, "Ollama"),
        (AiProviderPreset::Ollama, UiLocale::EnUs, "Ollama"),
        (AiProviderPreset::OpenAiCompatible, UiLocale::ZhCn, "OpenAI"),
        (AiProviderPreset::OpenAiCompatible, UiLocale::EnUs, "OpenAI"),
        (AiProviderPreset::Gemini, UiLocale::ZhCn, "Gemini"),
        (AiProviderPreset::Gemini, UiLocale::EnUs, "Google Gemini"),
        (AiProviderPreset::DeepSeek, UiLocale::ZhCn, "DeepSeek"),
        (AiProviderPreset::DeepSeek, UiLocale::EnUs, "DeepSeek"),
        (AiProviderPreset::Custom, UiLocale::ZhCn, "自定义"),
        (AiProviderPreset::Custom, UiLocale::EnUs, "Custom"),
    ];
    for (preset, locale, expected) in cases {
        let label = preset_single_lang_label(preset, locale);
        assert_eq!(label, expected);
        assert_eq!(validate_single_language_copy(locale, label), Ok(()));
    }

    for preset in AiProviderPreset::ALL {
        for locale in UiLocale::ALL {
            for model in ["", "   ", "qwen2.5-coder:7b", "sk-proj-1234567890abcdefghijklmnop"] {
                let status = format_provider_status_text(preset, model, None, locale);
                assert_eq!(
                    validate_single_language_copy(locale, &status),
                    Ok(()),
                    "status {status:?} failed {locale:?} purity"
                );
            }
        }
    }
}

#[test]
fn sanitize_display_text_strips_all_17_bidi_all_65_controls_and_collapses_unicode_ws() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "missing U+{:04X}", ch as u32);
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "");
        assert_eq!(
            sanitize_display_text(&format!("a{ch}b"), 16),
            "ab",
            "expected Bidi U+{:04X} to be stripped",
            ch as u32
        );
    }

    // Adjacent non-format scalars stay intact (or collapse when whitespace).
    for safe in ['\u{061B}', '\u{061D}', '\u{2010}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}'] {
        assert!(!is_bidi_or_invisible_format(safe));
        assert_eq!(
            sanitize_display_text(&format!("a{safe}b"), 16),
            format!("a{safe}b")
        );
    }

    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut control_count = 0_usize;
    for ch in controls {
        control_count += 1;
        let out = sanitize_display_text(&format!("a{ch}b"), 16);
        // Match `niridesk_sys::text_sanitize::sanitize_single_line`: collapse `\t`, `\n`,
        // VT (`\x0B`), FF (`\x0C`), `\r`, and NEL (`\u{0085}`) to `' '` before dropping controls.
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(out, expected, "control U+{:04X}", ch as u32);
    }
    assert_eq!(control_count, 65);

    for ws in UNICODE_WHITESPACE {
        assert!(ws.is_whitespace());
        assert_eq!(sanitize_display_text(&format!("{ws}alpha{ws}{ws}beta{ws}"), 32), "alpha beta");
    }

    let dirty = "  \u{202E}alpha\n\t\u{0000}beta\r\n\u{001B}gamma\u{0085}\u{2066}\u{061C}  delta  ";
    assert_eq!(sanitize_display_text(dirty, 80), "alpha beta gamma delta");
}

#[test]
fn sanitize_display_text_truncation_utf8_cjk_emoji_and_cap_boundaries() {
    assert_eq!(sanitize_display_text("anything", 0), "");
    assert_eq!(sanitize_display_text("", 8), "");
    assert_eq!(sanitize_display_text("a", 1), "a");
    assert_eq!(sanitize_display_text("a ", 1), "a");
    assert_eq!(sanitize_display_text("a\u{200B}", 1), "a");
    assert_eq!(sanitize_display_text("ab", 1), "…");
    assert_eq!(sanitize_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_display_text("🦀a", 1), "…");

    // Trailing spaces immediately before the ellipsis are trimmed while staying <= max_chars.
    assert_eq!(sanitize_display_text("abcde fghij", 7), "abcde…");
    assert_eq!(sanitize_display_text("abcde   fghij", 7), "abcde…");
    assert_eq!(sanitize_display_text("abcde   fghij", 8), "abcde f…");
    assert_eq!(sanitize_display_text("alpha beta", 10), "alpha beta");
    assert_eq!(sanitize_display_text("alpha beta", 9), "alpha be…");

    // Multi-byte UTF-8 scalars (CJK 3-byte, emoji 4-byte) never slice mid-character.
    assert_eq!(sanitize_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_display_text("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_display_text("🦀é你a", 3), "🦀é…");

    // Leading Bidi/control/whitespace noise does not eat into `max_chars`.
    let noisy = format!("{}\x00\x07\t  {}", ALL_17_BIDI.iter().collect::<String>(), "x".repeat(8));
    assert_eq!(sanitize_display_text(&noisy, 8), "xxxxxxxx");
    assert_eq!(sanitize_display_text("short", usize::MAX), "short");
}

#[test]
fn mask_secret_like_display_value_covers_prefixes_boundaries_and_known_secrets() {
    let cases: [MaskCase<'_>; 14] = [
        ("sk-proj-1234567890abcdefghijklmnop", None, "[REDACTED]"),
        ("Bearer topsecret_tok_987654321", None, "Bearer [REDACTED]"),
        ("Basic dXNlcjpwYXNz", None, "Basic [REDACTED]"),
        ("x-goog-api-key:AIzaSyAbCdEfGhIjKlMnOpQr", None, "x-goog-api-key:[REDACTED]"),
        ("X-API-Key: my_header_secret_12345", None, "X-API-Key: [REDACTED]"),
        ("api-key:hdr_secret_12345678", None, "api-key:[REDACTED]"),
        ("https://h/?key=AIza1234567890123456", None, "https://h/?key=[REDACTED]"),
        ("access_token=tok_abc api_key=tok_def apikey=tok_ghi", None, "access_token=[REDACTED] api_key=[REDACTED] apikey=[REDACTED]"),
        ("custom-secret-value", Some("custom-secret-value"), "[REDACTED]"),
        ("keep-me", Some(""), "keep-me"),
        ("qwen2.5-coder:7b", None, "qwen2.5-coder:7b"),
        ("org/sk-12345678901234567890", None, "org/sk-12345678901234567890"),
        ("tag:sk-12345678901234567890", None, "tag:sk-12345678901234567890"),
        ("sk-a ghp_12345678901234567890", None, "sk-a [REDACTED]"),
    ];
    for (raw, known, expected) in cases {
        assert_eq!(mask_secret_like_display_value(raw, known), expected, "raw={raw:?}");
    }

    // Exact minimum length boundaries for every bare-key prefix.
    for (prefix, min_len) in [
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
    ] {
        let short = format!("{prefix}{}", "a".repeat(min_len - prefix.len() - 1));
        let exact = format!("{prefix}{}", "a".repeat(min_len - prefix.len()));
        assert_eq!(
            mask_secret_like_display_value(&short, None),
            short,
            "below min_len for {prefix}"
        );
        assert_eq!(
            mask_secret_like_display_value(&exact, None),
            "[REDACTED]",
            "at min_len for {prefix}"
        );
    }

    // Surrounding punctuation delimiters are stripped before matching bare API key prefixes.
    for wrapped in [
        "(sk-proj-1234567890abcdefghijklmnop)",
        "[sk-proj-1234567890abcdefghijklmnop]",
        "{sk-proj-1234567890abcdefghijklmnop}",
        "\"sk-proj-1234567890abcdefghijklmnop\"",
        "'sk-proj-1234567890abcdefghijklmnop'",
        "`sk-proj-1234567890abcdefghijklmnop`",
        "<sk-proj-1234567890abcdefghijklmnop>",
        "sk-proj-1234567890abcdefghijklmnop,",
        "sk-proj-1234567890abcdefghijklmnop;",
        "(\"sk-proj-1234567890abcdefghijklmnop\"),;",
    ] {
        assert_eq!(
            mask_secret_like_display_value(wrapped, None),
            "[REDACTED]",
            "wrapped={wrapped:?}"
        );
    }
    for safe_wrapped in ["(gpt-4o-mini)", "(sk-short)", "(org/sk-12345678901234567890)"] {
        assert_eq!(mask_secret_like_display_value(safe_wrapped, None), safe_wrapped);
    }
}

#[test]
fn format_provider_status_text_zh_en_parity_bidi_secret_and_truncation() {
    // `zh_CN` keeps arbitrary ASCII model IDs out of status text.
    assert_eq!(
        format_provider_status_text(AiProviderPreset::Ollama, "", None, UiLocale::ZhCn),
        "当前推理服务：Ollama（默认）"
    );
    assert_eq!(
        format_provider_status_text(
            AiProviderPreset::OpenAiCompatible,
            "gpt-4o-mini\u{202E}",
            None,
            UiLocale::ZhCn,
        ),
        "当前推理服务：OpenAI"
    );

    // Both locales strip Bidi/controls before checking emptiness, keeping default parity.
    let bidi_only = "\u{202E}\u{200B}\x00\x07";
    assert_eq!(
        format_provider_status_text(AiProviderPreset::OpenAiCompatible, bidi_only, None, UiLocale::ZhCn),
        "当前推理服务：OpenAI（默认）"
    );
    assert_eq!(
        format_provider_status_text(AiProviderPreset::OpenAiCompatible, bidi_only, None, UiLocale::EnUs),
        "Provider: OpenAI · default"
    );

    // `EnUs` strips Bidi BEFORE masking and BEFORE truncating so long/obfuscated keys redact cleanly.
    let long_key = format!("sk-\u{200B}proj-{}", "a".repeat(MAX_STATUS_MODEL_CHARS + 20));
    assert_eq!(
        format_provider_status_text(
            AiProviderPreset::OpenAiCompatible,
            &format!("\u{202E}{long_key}\n"),
            None,
            UiLocale::EnUs,
        ),
        "Provider: OpenAI · [REDACTED]"
    );
    assert_eq!(
        format_provider_status_text(
            AiProviderPreset::Custom,
            "my\u{200B}inline\u{202E}secret",
            Some("myinlinesecret"),
            UiLocale::EnUs,
        ),
        "Provider: Custom · [REDACTED]"
    );

    // Exact cap vs cap + 1 (ASCII and multi-byte emoji).
    let exact = "m".repeat(MAX_STATUS_MODEL_CHARS);
    assert_eq!(
        format_provider_status_text(AiProviderPreset::DeepSeek, &exact, None, UiLocale::EnUs),
        format!("Provider: DeepSeek · {exact}")
    );
    let over_cjk = "汉".repeat(MAX_STATUS_MODEL_CHARS + 1);
    let en_cjk =
        format_provider_status_text(AiProviderPreset::DeepSeek, &over_cjk, None, UiLocale::EnUs);
    let tail = en_cjk.strip_prefix("Provider: DeepSeek · ").unwrap_or("");
    assert_eq!(tail.chars().count(), MAX_STATUS_MODEL_CHARS);
    assert!(tail.ends_with('…'));

    // Space right before the cut is trimmed before `'…'`.
    let spaced = format!("{} tail", "a".repeat(MAX_STATUS_MODEL_CHARS - 1));
    let en_spaced =
        format_provider_status_text(AiProviderPreset::Gemini, &spaced, None, UiLocale::EnUs);
    let tail_spaced = en_spaced.strip_prefix("Provider: Google Gemini · ").unwrap_or("");
    assert_eq!(tail_spaced, format!("{}…", "a".repeat(MAX_STATUS_MODEL_CHARS - 1)));
}

#[test]
fn validate_settings_inputs_ssrf_boundaries_and_raw_preservation() {
    let invalid_urls = [
        "",
        "   ",
        "http://api.example.com/v1",
        "ftp://api.example.com/v1",
        "file:///etc/passwd",
        "https://user:pass@api.example.com/v1",
        "https://api.example.com/v1?key=1",
        "https://api.example.com/v1#frag",
        "https://api.example.com\\evil",
        "https://api.example.com:0/v1",
        "https://api.example.com:70000/v1",
        "http://169.254.169.254/latest/meta-data",
        "https://169.254.169.254/latest/meta-data",
        "https://0.0.0.0/v1",
        "https://100.100.100.200/v1",
        "https://[::]/v1",
        "https://[fe80::1]/v1",
        "https://[fd00:ec2::254]/v1",
        "https://[::ffff:169.254.169.254]/v1",
        "https://0177.0.0.1/v1",
        "https://127.1/v1",
        "https://2130706433/v1",
        "https://0x7f.0.0.1/v1",
        "https://api.example.com/v1\u{202E}",
        "https://api.example.com/v1\x07",
        "https://[fe80::1%25eth0]/v1",
    ];
    for url in invalid_urls {
        assert_eq!(
            validate_settings_inputs(url, "gpt-4o-mini", "OPENAI_API_KEY"),
            Err(CfgFeedback::InvalidUrl),
            "expected InvalidUrl for {url:?}"
        );
    }

    let overlong = format!("https://api.example.com/{}", "a".repeat(2050));
    assert_eq!(
        validate_settings_inputs(&overlong, "gpt-4o-mini", "OPENAI_API_KEY"),
        Err(CfgFeedback::InvalidUrl)
    );

    for empty_model in ["", "   ", "\t\r\n", "\u{00A0}\u{3000}"] {
        assert_eq!(
            validate_settings_inputs("https://api.openai.com/v1", empty_model, "OPENAI_API_KEY"),
            Err(CfgFeedback::EmptyModel),
            "expected EmptyModel for {empty_model:?}"
        );
    }

    // Valid loopback HTTP and remote HTTPS (trailing slash preserved verbatim).
    for good_url in [
        "http://127.0.0.1:11434",
        "http://localhost:11434/v1/",
        "http://[::1]:11434/v1",
        "https://192.168.1.10:8443/v1",
    ] {
        let res = validate_settings_inputs(good_url, "local-model", "");
        assert!(res.is_ok(), "expected Ok for {good_url:?}");
        if let Ok(v) = res {
            assert_eq!(v.endpoint, good_url);
        }
    }

    // Raw-vs-display separation: long key-shaped model IDs stay trimmed verbatim.
    let long_model = format!("sk-proj-{}", "x".repeat(MAX_STATUS_MODEL_CHARS + 32));
    let validated = validate_settings_inputs(
        "  https://api.openai.com/v1  ",
        &format!("  {long_model}  "),
        "  MY_CUSTOM_OPENAI_KEY  ",
    )
    .expect("valid HTTPS endpoint and non-empty model");
    assert_eq!(validated.endpoint, "https://api.openai.com/v1");
    assert_eq!(validated.model, long_model);
    assert_eq!(validated.api_key_env, "MY_CUSTOM_OPENAI_KEY");

    // Bidi/control-only models are rejected cleanly as `EmptyModel`.
    for empty_bidi_model in [
        "\u{202E}\u{200B}\x00\x07",
        "\u{000B}\u{000C}\u{0085}",
        "\u{2066}\u{FEFF}\u{2069}",
    ] {
        assert_eq!(
            validate_settings_inputs(
                "https://api.openai.com/v1",
                empty_bidi_model,
                "OPENAI_API_KEY",
            ),
            Err(CfgFeedback::EmptyModel),
            "expected EmptyModel for {empty_bidi_model:?}"
        );
    }
    // Non-empty `api_key_env` must be a strict POSIX identifier (`^[A-Za-z_][A-Za-z0-9_]{0,63}$`).
    let max_env = "a".repeat(64);
    let overlong_env = "a".repeat(65);
    for bad_env in [
        "BAD ENV;\u{202E}KEY",
        "BAD ENV",
        "1OPENAI_KEY",
        "OPENAI-API-KEY",
        "OPENAI.KEY",
        "OPENAI_KEY\u{202E}",
        "\u{200B}OPENAI_KEY",
        "OPENAI\x00KEY",
        "OPENAI\nKEY",
        "密钥",
        overlong_env.as_str(),
    ] {
        assert_eq!(
            validate_settings_inputs("https://api.openai.com/v1", "gpt-4o-mini", bad_env),
            Err(CfgFeedback::InvalidApiKeyEnv),
            "expected InvalidApiKeyEnv for {bad_env:?}"
        );
    }
    for good_env in ["", "   ", "_", "a", "my_Key_09", max_env.as_str()] {
        let res = validate_settings_inputs("https://api.openai.com/v1", "gpt-4o-mini", good_env);
        assert_eq!(
            res.map(|v| v.api_key_env),
            Ok(good_env.trim().to_string()),
            "expected Ok for api_key_env {good_env:?}"
        );
    }
}

#[test]
fn build_updated_workspace_inserts_missing_updates_existing_and_preserves_siblings() {
    // Inserting into an empty workspace across all 5 presets.
    let mut ws = AiWorkspaceConfig {
        profiles: Vec::new(),
        ..AiWorkspaceConfig::default()
    };
    for preset in AiProviderPreset::ALL {
        let input = validate_settings_inputs(
            "https://api.example.com/v1",
            "model-v1",
            "EXAMPLE_KEY",
        )
        .expect("valid input");
        ws = build_updated_workspace(&ws, preset, super::format_and_validate::preset_profile_id(preset), input);
        let id = preset_profile_id(preset);
        assert_eq!(ws.active_profile, id);
        let entry = ws.profiles.iter().find(|p| p.id == id).expect("inserted profile");
        assert_eq!(entry.name, preset_single_lang_label(preset, UiLocale::EnUs));
        assert_eq!(
            entry.settings.provider,
            if preset == AiProviderPreset::Ollama {
                "ollama"
            } else {
                "openai-compatible"
            }
        );
        assert_eq!(entry.settings.api_key, None);
        assert_eq!(entry.settings.system_prompt, "");
    }
    assert_eq!(ws.profiles.len(), AiProviderPreset::ALL.len());

    // A recipient change clears private settings while preserving unrelated profiles.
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
    let long_model = format!("org/model-{}", "x".repeat(MAX_STATUS_MODEL_CHARS + 32));
    let validated = validate_settings_inputs(
        "https://api.openai.com/v1",
        &long_model,
        "MY_CUSTOM_OPENAI_KEY",
    )
    .expect("valid input");
    let updated = build_updated_workspace(&prev_ws, AiProviderPreset::OpenAiCompatible, "openai", validated);
    assert_eq!(prev_ws.active_profile, "ollama");
    assert_eq!(updated.active_profile, "openai");
    assert_eq!(updated.profiles.len(), 2);

    let openai = updated.profiles.iter().find(|p| p.id == "openai").expect("openai profile");
    assert_eq!(openai.settings.endpoint, "https://api.openai.com/v1");
    assert_eq!(openai.settings.model, long_model);
    assert_eq!(openai.settings.api_key_env, "MY_CUSTOM_OPENAI_KEY");
    assert!(openai.settings.api_key.is_none());
    assert!(openai.settings.system_prompt.is_empty());
    let same = validate_settings_inputs("https://old.example.com/v1", "another-model", "OLD_KEY").unwrap();
    let safe = build_updated_workspace(&prev_ws, AiProviderPreset::OpenAiCompatible, "openai", same);
    assert_eq!(safe.profiles[1].settings.api_key.as_deref(), Some("inline-secret-retained"));
    assert_eq!(safe.profiles[1].settings.system_prompt, "keep my system prompt");

    let ollama = updated.profiles.iter().find(|p| p.id == "ollama");
    assert_eq!(
        ollama.map(|p| &p.settings),
        prev_ws.profiles.first().map(|p| &p.settings)
    );
}

#[test]
fn address_edit_drops_credential_and_failed_write_keeps_the_draft() {
    use std::{cell::Cell, rc::Rc};
    use gtk4::prelude::*;
    use niridesk_sys::{StateStore, UserDesktopState};

    use crate::state::{ShellModel, UiEvent, WorkspaceEdit};

    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let mut model = ShellModel::new(true, StateStore::open_in_memory().unwrap(), UserDesktopState::default());
        model.ai_workspace = AiWorkspaceConfig::default();
        let loc = Rc::new(Cell::new(UiLocale::ZhCn));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let panel = super::AiSettingsPanel::new(&model, &loc, &tx);
        panel.populate_from_workspace(&model);
        panel.set_expanded(true);
        panel.api_env_entry.set_text("DEMO_TOKEN");
        panel.endpoint_entry.set_text("https://example.invalid/v1");
        assert!(panel.api_env_entry.text().is_empty());
        assert_eq!(*panel.cfg_feedback_state.borrow(), Some(CfgFeedback::Changed));
        loc.set(UiLocale::EnUs);
        panel.sync_from_model(&model, loc.get());
        assert!(panel.cfg_feedback_label.text().starts_with("Address changed"));
        panel.model_entry.set_text("example-model");
        assert!(panel.cfg_feedback_label.text().is_empty());
        panel.save_cfg_btn.emit_clicked();
        panel.save_cfg_btn.emit_clicked();
        assert!(!panel.config_revealer.is_sensitive());
        assert_eq!(*panel.cfg_feedback_state.borrow(), Some(CfgFeedback::Pending));
        let UiEvent::AiSaveWorkspaceConfig(WorkspaceEdit::Save(proposed)) = rx.try_recv().unwrap() else { panic!("wrong transaction"); };
        assert!(rx.try_recv().is_err());
        let profile = proposed.active_profile_entry().unwrap();
        assert!(profile.settings.api_key.is_none());
        assert!(profile.settings.api_key_env.is_empty());
        panel.complete(&model, CfgFeedback::Failed);
        assert!(panel.config_revealer.is_sensitive());
        assert_eq!(panel.model_entry.text(), "example-model");
        assert_eq!(panel.endpoint_entry.text(), "https://example.invalid/v1");
        panel.reload_btn.emit_clicked();
        assert!(matches!(rx.try_recv(), Ok(UiEvent::AiSaveWorkspaceConfig(WorkspaceEdit::Reload))));
        panel.complete(&model, CfgFeedback::Reloaded);
        assert_eq!(*panel.cfg_feedback_state.borrow(), Some(CfgFeedback::Reloaded));
        assert_ne!(panel.endpoint_entry.text(), "https://example.invalid/v1");
    });
}
