//! AI Provider Presets, `ai-workspace.json` Schema & Legacy Migration (`ai::config`).
//!
//! - **What this file owns**: `AiError`, `AiProviderPreset`, `AiConnectionSettings`, `AiProfile`,
//!   `AiChatMessage`, `LegacyAiConversation`, `AiWorkspaceConfig`, built-in profiles, and
//!   idempotent migration into SQLite WAL `StateStore`.
//! - **Safety boundaries**: Writes `ai-workspace.json` strictly with `O_CREAT|O_EXCL|O_NOFOLLOW`
//!   and `0o600` mode so inline `api_key` values are never world-readable.

use std::env;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::db::{AiConversationRow, StateStore, StoreError, state_root_dir};

use super::LEGACY_AI_MIGRATION_KEY;
use super::sanitize::{
    is_valid_env_var_name, sanitize_single_line_text, validate_ascii_header_token,
};
use super::security::validate_and_classify_endpoint;
use super::session_store::current_unix_ms;

#[derive(Debug, Error)]
pub enum AiError {
    #[error("AI I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("AI store error: {0}")]
    Store(#[from] StoreError),

    #[error("AI JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid AI endpoint or profile setting: {0}")]
    InvalidConfig(String),

    #[error("missing API key in environment variable {0}")]
    MissingApiKeyEnv(String),

    #[error("AI provider error: {0}")]
    Provider(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderPreset {
    #[default]
    Ollama,
    OpenAiCompatible,
    Gemini,
    DeepSeek,
    Custom,
}

impl AiProviderPreset {
    pub const ALL: [Self; 5] = [
        Self::Ollama,
        Self::OpenAiCompatible,
        Self::Gemini,
        Self::DeepSeek,
        Self::Custom,
    ];

    pub const fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Custom => "https://api.openai.com/v1",
        }
    }

    pub const fn default_api_key_env(self) -> &'static str {
        match self {
            Self::Ollama => "",
            Self::OpenAiCompatible => "OPENAI_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
            Self::DeepSeek => "DEEPSEEK_API_KEY",
            Self::Custom => "CUSTOM_AI_API_KEY",
        }
    }

    pub const fn default_model(self) -> &'static str {
        match self {
            Self::Ollama => "qwen2.5-coder:7b",
            Self::OpenAiCompatible => "gpt-4o-mini",
            Self::Gemini => "gemini-2.5-flash",
            Self::DeepSeek => "deepseek-chat",
            Self::Custom => "",
        }
    }

    /// Strict single-language display label (`zh_CN` vs `en_US`).
    pub const fn label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::Ollama, _) => "Ollama",
            (Self::OpenAiCompatible, true) => "OpenAI 兼容接口",
            (Self::OpenAiCompatible, false) => "OpenAI Compatible",
            (Self::Gemini, _) => "Google Gemini",
            (Self::DeepSeek, _) => "DeepSeek",
            (Self::Custom, true) => "自定义服务",
            (Self::Custom, false) => "Custom Endpoint",
        }
    }
}

/// Legacy connection block inside `ai-workspace.json` (`{"provider","endpoint","model","api_key_env"}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiConnectionSettings {
    #[serde(default = "default_openai_provider_str")]
    pub provider: String,
    #[serde(default = "default_ollama_v1_url")]
    pub endpoint: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key_env: String,
    /// Optional inline key (prefer `api_key_env` on disk; redacted from all logs/errors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
}

fn default_openai_provider_str() -> String {
    "openai-compatible".to_string()
}
fn default_ollama_v1_url() -> String {
    "http://127.0.0.1:11434/v1".to_string()
}

impl Default for AiConnectionSettings {
    fn default() -> Self {
        Self::from_preset(AiProviderPreset::Ollama)
    }
}

impl AiConnectionSettings {
    pub fn from_preset(preset: AiProviderPreset) -> Self {
        Self {
            provider: if preset == AiProviderPreset::Ollama {
                "ollama".to_string()
            } else {
                "openai-compatible".to_string()
            },
            endpoint: preset.default_base_url().to_string(),
            model: preset.default_model().to_string(),
            api_key_env: preset.default_api_key_env().to_string(),
            api_key: None,
            system_prompt: String::new(),
        }
    }

    pub fn inferred_preset(&self) -> AiProviderPreset {
        let ep = self.endpoint.to_ascii_lowercase();
        if self.provider == "ollama" || ep.contains(":11434") {
            AiProviderPreset::Ollama
        } else if ep.contains("generativelanguage.googleapis.com") {
            AiProviderPreset::Gemini
        } else if ep.contains("deepseek.com") {
            AiProviderPreset::DeepSeek
        } else if ep.contains("api.openai.com") {
            AiProviderPreset::OpenAiCompatible
        } else {
            AiProviderPreset::Custom
        }
    }

    /// Resolve the effective bearer token from `self.api_key` or `$<self.api_key_env>`.
    pub fn resolve_api_key(&self) -> Result<Option<String>, AiError> {
        if let Some(ref inline) = self.api_key
            && !inline.trim().is_empty()
        {
            let key = inline.trim();
            validate_ascii_header_token(key)?;
            return Ok(Some(key.to_string()));
        }
        let env_name = self.api_key_env.trim();
        if env_name.is_empty() {
            return Ok(None);
        }
        if !is_valid_env_var_name(env_name) {
            // Do not echo the raw value in case a secret or Bidi text was pasted into `api_key_env`.
            return Err(AiError::InvalidConfig(
                "invalid API key environment variable identifier".into(),
            ));
        }
        match env::var(env_name) {
            Ok(val) if !val.trim().is_empty() => {
                let key = val.trim();
                validate_ascii_header_token(key)?;
                Ok(Some(key.to_string()))
            }
            _ => {
                // Local loopback servers (e.g. Ollama / vLLM / llama.cpp) do not require an API key.
                let (_, is_loopback) = validate_and_classify_endpoint(&self.endpoint)?;
                if is_loopback {
                    Ok(None)
                } else {
                    Err(AiError::MissingApiKeyEnv(env_name.to_string()))
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProfile {
    pub id: String,
    pub name: String,
    pub settings: AiConnectionSettings,
}

impl AiProfile {
    /// Return a pure single-language profile name (`zh_CN` vs `en_US`), normalizing any legacy
    /// bilingual template names (such as `"Relay / 中转站"` or `"Imported / 已有连接"`).
    pub fn localized_name(&self, is_zh: bool) -> String {
        match self.id.as_str() {
            "ollama" => "Ollama".to_string(),
            "google" | "gemini" => "Google Gemini".to_string(),
            "deepseek" => "DeepSeek".to_string(),
            "openai" => {
                if is_zh {
                    "OpenAI 接口".to_string()
                } else {
                    "OpenAI API".to_string()
                }
            }
            "relay" => {
                if is_zh {
                    "自定义中转服务".to_string()
                } else {
                    "Custom Relay".to_string()
                }
            }
            "imported" => {
                if is_zh {
                    "已导入连接".to_string()
                } else {
                    "Imported Endpoint".to_string()
                }
            }
            _ => {
                if let Some((en, zh)) = self.name.split_once(" / ") {
                    let chosen = if is_zh { zh } else { en };
                    sanitize_single_line_text(chosen, 120)
                } else {
                    sanitize_single_line_text(&self.name, 120)
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyAiConversation {
    pub id: String,
    pub profile_id: String,
    #[serde(default)]
    pub settings: AiConnectionSettings,
    pub title: String,
    #[serde(default)]
    pub messages: Vec<AiChatMessage>,
}

/// Persistent workspace configuration stored at `~/.local/state/niridesk/ai-workspace.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiWorkspaceConfig {
    #[serde(default = "default_version_1")]
    pub version: u32,
    #[serde(default = "built_in_ai_profiles")]
    pub profiles: Vec<AiProfile>,
    #[serde(default)]
    pub conversations: Vec<LegacyAiConversation>,
    #[serde(default = "default_active_ollama")]
    pub active_profile: String,
    #[serde(default)]
    pub active_chats: Value,
}

fn default_version_1() -> u32 {
    1
}
fn default_active_ollama() -> String {
    "ollama".to_string()
}

pub fn built_in_ai_profiles() -> Vec<AiProfile> {
    vec![
        AiProfile {
            id: "ollama".to_string(),
            name: "Ollama".to_string(),
            settings: AiConnectionSettings::from_preset(AiProviderPreset::Ollama),
        },
        AiProfile {
            id: "google".to_string(),
            name: "Google Gemini".to_string(),
            settings: AiConnectionSettings::from_preset(AiProviderPreset::Gemini),
        },
        AiProfile {
            id: "deepseek".to_string(),
            name: "DeepSeek".to_string(),
            settings: AiConnectionSettings::from_preset(AiProviderPreset::DeepSeek),
        },
        AiProfile {
            id: "openai".to_string(),
            name: "OpenAI API".to_string(),
            settings: AiConnectionSettings::from_preset(AiProviderPreset::OpenAiCompatible),
        },
        AiProfile {
            id: "custom".to_string(),
            name: "Custom Endpoint".to_string(),
            settings: AiConnectionSettings::from_preset(AiProviderPreset::Custom),
        },
    ]
}

impl Default for AiWorkspaceConfig {
    fn default() -> Self {
        Self {
            version: 1,
            profiles: built_in_ai_profiles(),
            conversations: Vec::new(),
            active_profile: default_active_ollama(),
            active_chats: json!({}),
        }
    }
}

impl AiWorkspaceConfig {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("ai-workspace.json")
    }

    pub fn load_from(path: &Path) -> Result<Self, AiError> {
        const MAX_AI_CONFIG_BYTES: usize = 2 * 1024 * 1024;
        let raw =
            match crate::fs_safe::read_string_bounded_strict(path, MAX_AI_CONFIG_BYTES, true) {
                Ok(s) => s,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(Self::default());
                }
                Err(err) => return Err(err.into()),
            };
        let mut cfg: Self = serde_json::from_str(&raw)?;
        if cfg.profiles.is_empty() {
            cfg.profiles = built_in_ai_profiles();
        }
        if !cfg.profiles.iter().any(|p| p.id == cfg.active_profile)
            && let Some(first) = cfg.profiles.first()
        {
            cfg.active_profile = first.id.clone();
        }
        Ok(cfg)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), AiError> {
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        // Create temp file atomically with `O_CREAT|O_EXCL|O_NOFOLLOW` and `0o600` before writing
        // bytes so inline `api_key` values are never world-readable even briefly.
        crate::fs_safe::atomic_write_bytes_strict(path, &bytes, 0o600, true)?;
        Ok(())
    }

    pub fn active_profile_entry(&self) -> Option<&AiProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile)
            .or_else(|| self.profiles.first())
    }

    pub fn active_profile_entry_mut(&mut self) -> Option<&mut AiProfile> {
        let active_id = self.active_profile.clone();
        if self.profiles.iter().any(|p| p.id == active_id) {
            self.profiles.iter_mut().find(|p| p.id == active_id)
        } else {
            self.profiles.first_mut()
        }
    }
}

/// Load `ai-workspace.json` from `state_dir` and idempotently migrate any legacy JSON conversations
/// into SQLite WAL (`ai_conversations` & `ai_messages` in `StateStore`).
pub fn load_and_migrate_ai_workspace(
    state_dir: &Path,
    store: &StateStore,
) -> Result<(AiWorkspaceConfig, usize), AiError> {
    let ws_path = state_dir.join("ai-workspace.json");
    let cfg = AiWorkspaceConfig::load_from(&ws_path)?;

    if store.get_meta(LEGACY_AI_MIGRATION_KEY)?.is_some() {
        return Ok((cfg, 0));
    }

    let now_ms = current_unix_ms();
    let mut imported = 0_usize;
    for conv in &cfg.conversations {
        let clean_title = sanitize_single_line_text(&conv.title, 120);
        store.upsert_ai_conversation(&AiConversationRow {
            id: sanitize_single_line_text(&conv.id, 128),
            profile_id: sanitize_single_line_text(&conv.profile_id, 64),
            title: if clean_title.is_empty() {
                "New Chat".to_string()
            } else {
                clean_title
            },
            model: sanitize_single_line_text(&conv.settings.model, 256),
            system_prompt: conv.settings.system_prompt.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })?;
        for (idx, msg) in conv.messages.iter().enumerate() {
            if matches!(msg.role.as_str(), "system" | "user" | "assistant") {
                store.append_ai_message(
                    &conv.id,
                    &msg.role,
                    &msg.content,
                    now_ms + (idx as i64),
                )?;
            }
        }
        imported += 1;
    }

    store.set_meta(LEGACY_AI_MIGRATION_KEY, "1")?;
    Ok((cfg, imported))
}
