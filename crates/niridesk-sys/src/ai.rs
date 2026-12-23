//! Native async AI assistant backend, `ai-workspace.json` reader/migrator, SQLite WAL multi-turn
//! session store, and zero-TLS-crate `curl` SSE / NDJSON token streamer with cancellation handle.

use std::env;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::db::{AiConversationRow, AiMessageRow, StateStore, StoreError, state_root_dir};

const LEGACY_AI_MIGRATION_KEY: &str = "migrated_legacy_ai_workspace_v1";
const BLOCKED_METADATA_HOSTS: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];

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

// ============================================================================
// 1. Provider Presets & `ai-workspace.json` Schema + Migration
// ============================================================================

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
            return Err(AiError::InvalidConfig(format!(
                "invalid API key environment variable identifier: {env_name}"
            )));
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
                    if is_zh {
                        zh.trim().to_string()
                    } else {
                        en.trim().to_string()
                    }
                } else {
                    self.name.clone()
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
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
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
        store.upsert_ai_conversation(&AiConversationRow {
            id: conv.id.clone(),
            profile_id: conv.profile_id.clone(),
            title: conv.title.clone(),
            model: conv.settings.model.clone(),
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

/// High-level SQLite session helper for creating/continuing conversations in the `Mod+A` AI Drawer.
pub struct AiSessionManager<'a> {
    store: &'a StateStore,
}

impl<'a> AiSessionManager<'a> {
    pub fn new(store: &'a StateStore) -> Self {
        Self { store }
    }

    pub fn create_conversation(
        &self,
        profile: &AiProfile,
        title: &str,
    ) -> Result<AiConversationRow, AiError> {
        static CONV_SEQ: AtomicU64 = AtomicU64::new(1);
        let now_ms = current_unix_ms();
        let seq = CONV_SEQ.fetch_add(1, Ordering::Relaxed);
        let id = format!("conv-{now_ms}-{:04x}-{seq}", std::process::id() & 0xffff);
        let clean_title = if title.trim().is_empty() {
            "New Chat"
        } else {
            title.trim()
        };
        let row = AiConversationRow {
            id,
            profile_id: profile.id.clone(),
            title: clean_title.chars().take(120).collect(),
            model: profile.settings.model.clone(),
            system_prompt: profile.settings.system_prompt.clone(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        };
        self.store.upsert_ai_conversation(&row)?;
        Ok(row)
    }

    pub fn list_conversations(
        &self,
        profile_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AiConversationRow>, AiError> {
        Ok(self.store.list_ai_conversations(profile_filter, limit)?)
    }

    pub fn load_messages(&self, conversation_id: &str) -> Result<Vec<AiMessageRow>, AiError> {
        Ok(self.store.list_ai_messages(conversation_id)?)
    }

    pub fn record_user_prompt(
        &self,
        conversation_id: &str,
        prompt: &str,
    ) -> Result<i64, AiError> {
        Ok(self
            .store
            .append_ai_message(conversation_id, "user", prompt, current_unix_ms())?)
    }

    pub fn record_assistant_reply(
        &self,
        conversation_id: &str,
        reply: &str,
    ) -> Result<i64, AiError> {
        Ok(self
            .store
            .append_ai_message(conversation_id, "assistant", reply, current_unix_ms())?)
    }

    pub fn delete_conversation(&self, conversation_id: &str) -> Result<bool, AiError> {
        Ok(self.store.delete_ai_conversation(conversation_id)?)
    }

    /// Assemble the complete multi-turn `[system, ...history]` message array ready for streaming.
    pub fn build_context_messages(
        &self,
        conversation: &AiConversationRow,
        fallback_system_prompt: &str,
    ) -> Result<Vec<AiChatMessage>, AiError> {
        let rows = self.store.list_ai_messages(&conversation.id)?;
        let mut out = Vec::with_capacity(rows.len() + 1);
        let sys = if !conversation.system_prompt.trim().is_empty() {
            conversation.system_prompt.trim()
        } else {
            fallback_system_prompt.trim()
        };
        if !sys.is_empty() {
            out.push(AiChatMessage {
                role: "system".to_string(),
                content: sys.to_string(),
            });
        }
        for r in rows {
            out.push(AiChatMessage {
                role: r.role,
                content: r.content,
            });
        }
        Ok(out)
    }
}

// ============================================================================
// 2. Endpoint Validation, SSRF Guard & Secret Redaction
// ============================================================================

fn is_valid_env_var_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') || s.len() > 128 {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn validate_ascii_header_token(key: &str) -> Result<(), AiError> {
    if key.bytes().all(|b| (33..=126).contains(&b)) {
        Ok(())
    } else {
        Err(AiError::InvalidConfig(
            "API key contains whitespace or non-ASCII control characters".into(),
        ))
    }
}

/// Scrub secret tokens, `Bearer ...`, `Basic ...`, `x-api-key: ...`, and `api_key=...`
/// from any diagnostic string without halting early after an already-redacted `[REDACTED]` prefix.
pub fn redact_ai_secrets(text: &str, known_secret: Option<&str>) -> String {
    let mut out = text.to_string();
    if let Some(sec) = known_secret
        && !sec.is_empty()
    {
        out = out.replace(sec, "[REDACTED]");
    }
    for prefix in [
        "Bearer ",
        "bearer ",
        "Basic ",
        "basic ",
        "x-api-key: ",
        "X-Api-Key: ",
        "api_key=",
        "key=",
    ] {
        let mut search_from = 0usize;
        while let Some(rel_idx) = out[search_from..].find(prefix) {
            let token_start = search_from + rel_idx + prefix.len();
            let rest = &out[token_start..];
            if rest.starts_with("[REDACTED]") {
                search_from = token_start + "[REDACTED]".len();
                continue;
            }
            let token_len = rest
                .chars()
                .take_while(|c| !c.is_whitespace() && !matches!(*c, '"' | '\'' | '&' | ',' | ';'))
                .map(char::len_utf8)
                .sum::<usize>();
            if token_len == 0 {
                search_from = token_start;
                continue;
            }
            out.replace_range(token_start..token_start + token_len, "[REDACTED]");
            search_from = token_start + "[REDACTED]".len();
        }
    }
    out
}

/// Validate `base_url` against SSRF / credential-in-URL hazards and return `(trimmed_url, is_loopback)`.
/// Allows `http://` ONLY for loopback addresses (`127.0.0.1`, `localhost`, `[::1]`); remote hosts require `https://`.
pub fn validate_and_classify_endpoint(raw_url: &str) -> Result<(String, bool), AiError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(AiError::InvalidConfig("invalid HTTP(S) endpoint URL".into()));
    }

    let (scheme, after_scheme) = if let Some(rest) = trimmed.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Err(AiError::InvalidConfig(
            "endpoint URL must start with https:// or http://".into(),
        ));
    };

    if after_scheme.contains('?') || after_scheme.contains('#') {
        return Err(AiError::InvalidConfig(
            "endpoint URL must not contain query parameters or fragments".into(),
        ));
    }

    let authority = after_scheme.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(AiError::InvalidConfig(
            "endpoint URL must not embed credentials".into(),
        ));
    }

    let host_lower = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((ipv6_host, port_part)) = bracketed.split_once(']') else {
            return Err(AiError::InvalidConfig("unclosed IPv6 bracket in URL".into()));
        };
        if !port_part.is_empty() {
            let Some(p) = port_part.strip_prefix(':') else {
                return Err(AiError::InvalidConfig(
                    "invalid trailing characters after IPv6 host in URL".into(),
                ));
            };
            if p.parse::<u16>().ok().filter(|&n| n > 0).is_none() {
                return Err(AiError::InvalidConfig("invalid port in URL".into()));
            }
        }
        if ipv6_host.contains('%') {
            return Err(AiError::InvalidConfig(
                "IPv6 zone IDs are blocked by SSRF policy".into(),
            ));
        }
        ipv6_host.to_ascii_lowercase()
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        if port_str.parse::<u16>().ok().filter(|&n| n > 0).is_none() {
            return Err(AiError::InvalidConfig("invalid port in URL".into()));
        }
        h.to_ascii_lowercase()
    } else {
        authority.to_ascii_lowercase()
    };

    let clean_host = host_lower.trim_end_matches('.');
    if clean_host.is_empty() || BLOCKED_METADATA_HOSTS.contains(&clean_host) {
        return Err(AiError::InvalidConfig(
            "endpoint host is blocked by SSRF policy".into(),
        ));
    }

    let is_loopback = if clean_host == "localhost" {
        true
    } else if let Ok(ip) = clean_host.parse::<IpAddr>() {
        check_ip_loopback_and_ssrf(ip)?
    } else if is_non_canonical_ipv4_literal(clean_host) {
        return Err(AiError::InvalidConfig(
            "non-canonical IPv4 literal blocked by SSRF policy".into(),
        ));
    } else {
        false
    };

    if scheme == "http" && !is_loopback {
        return Err(AiError::InvalidConfig(
            "remote AI endpoints must use https://".into(),
        ));
    }

    Ok((trimmed.to_string(), is_loopback))
}

fn parse_inet_aton_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x") {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') {
        if !part.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return None;
        }
        return u32::from_str_radix(part, 8).ok();
    }
    if !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u32>().ok()
}

/// Detect non-canonical `inet_aton` IPv4 forms (`2130706433`, `0177.0.0.1`, `0x7f.0.0.1`, `127.1`)
/// that standard `IpAddr::from_str` rejects while `curl` resolves directly without DNS.
fn is_non_canonical_ipv4_literal(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return false;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if !(1..=4).contains(&parts.len()) {
        return false;
    }
    let mut vals = Vec::with_capacity(parts.len());
    for part in &parts {
        let Some(v) = parse_inet_aton_part(part) else {
            return false;
        };
        vals.push(v);
    }
    match vals.as_slice() {
        [_] => true,
        [a, b] => *a <= 0xff && *b <= 0x00ff_ffff,
        [a, b, c] => *a <= 0xff && *b <= 0xff && *c <= 0xffff,
        [a, b, c, d] => *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff,
        _ => false,
    }
}

fn check_ip_loopback_and_ssrf(ip: IpAddr) -> Result<bool, AiError> {
    let normalized = match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    };
    match normalized {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return Ok(true);
            }
            if v4.is_unspecified() || v4.is_link_local() || v4.is_multicast() || v4.is_broadcast() {
                return Err(AiError::InvalidConfig(
                    "link-local or unspecified IP blocked by SSRF policy".into(),
                ));
            }
            Ok(false)
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return Ok(true);
            }
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            if v6 == Ipv6Addr::UNSPECIFIED || v6.is_multicast() || is_link_local {
                return Err(AiError::InvalidConfig(
                    "link-local or unspecified IPv6 blocked by SSRF policy".into(),
                ));
            }
            Ok(false)
        }
    }
}

// ============================================================================
// 3. Async `curl -sS -N --no-buffer` SSE & NDJSON Streamer + Cancellation Handle
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiStreamEvent {
    /// Incremental assistant content delta.
    Delta(String),
    /// Incremental reasoning/thinking delta (e.g. DeepSeek-R1 `reasoning_content`).
    ReasoningDelta(String),
    /// Stream completed cleanly with the concatenated assistant reply.
    Done { full_text: String },
    /// Sanitized error message (any secret tokens redacted).
    Error(String),
}

/// Handle capable of cancelling an in-flight `curl` AI streaming request immediately.
#[derive(Clone)]
pub struct AiCancelHandle {
    cancelled: Arc<AtomicBool>,
    cancel_tx: watch::Sender<bool>,
}

impl AiCancelHandle {
    fn new() -> Self {
        let (cancel_tx, _rx) = watch::channel(false);
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_tx,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _ = self.cancel_tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.cancel_tx.subscribe()
    }
}

async fn wait_for_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedStreamChunk {
    Delta(String),
    ReasoningDelta(String),
    Done,
    Error(String),
    Ignore,
}

/// Parse a single line from an OpenAI-compatible SSE (`data: {...}`) or Ollama NDJSON stream.
pub fn parse_sse_or_ndjson_line(raw_line: &str) -> ParsedStreamChunk {
    let mut events = parse_sse_or_ndjson_events(raw_line);
    if let Some(pos) = events
        .iter()
        .position(|ev| matches!(ev, ParsedStreamChunk::Delta(_)))
    {
        events.swap_remove(pos)
    } else {
        events.into_iter().next().unwrap_or(ParsedStreamChunk::Ignore)
    }
}

/// Parse a single SSE/NDJSON line into 0..=2 ordered events (emitting `ReasoningDelta` before
/// `Delta` when both `reasoning_content` and `content` arrive in the same chunk).
fn parse_sse_or_ndjson_events(raw_line: &str) -> Vec<ParsedStreamChunk> {
    let line = raw_line.trim();
    if line.is_empty()
        || line.starts_with(':')
        || line.starts_with("event:")
        || line.starts_with("id:")
    {
        return Vec::new();
    }

    let json_slice = if let Some(after_data) = line.strip_prefix("data:") {
        let payload = after_data.trim();
        if payload == "[DONE]" {
            return vec![ParsedStreamChunk::Done];
        }
        payload
    } else if line.starts_with('{') {
        line
    } else {
        return Vec::new();
    };

    let Ok(val) = serde_json::from_str::<Value>(json_slice) else {
        return Vec::new();
    };

    // 1. Provider error object `{"error": {"message": "..."}}` or `{"error": "..."}`
    if let Some(err_val) = val.get("error") {
        let msg = err_val
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err_val.as_str())
            .unwrap_or("upstream AI provider returned an error");
        return vec![ParsedStreamChunk::Error(msg.to_string())];
    }

    let mut out = Vec::new();

    // 2. OpenAI-compatible SSE `choices[0].delta.{reasoning_content, content}`
    if let Some(choice0) = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(delta) = choice0.get("delta") {
            if let Some(reasoning) = delta.get("reasoning_content").and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                out.push(ParsedStreamChunk::ReasoningDelta(reasoning.to_string()));
            }
            if let Some(content) = delta.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                out.push(ParsedStreamChunk::Delta(content.to_string()));
            }
        }
        // Non-streaming fallback if upstream returned `choices[0].message.content`
        if out.is_empty()
            && let Some(content) = choice0
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
                && !content.is_empty()
        {
            out.push(ParsedStreamChunk::Delta(content.to_string()));
        }
        return out;
    }

    // 3. Native Ollama NDJSON `{"message":{"content":"..."},"done":false}`
    if let Some(content) = val
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        && !content.is_empty()
    {
        out.push(ParsedStreamChunk::Delta(content.to_string()));
        return out;
    }
    if val.get("done").and_then(Value::as_bool) == Some(true) {
        out.push(ParsedStreamChunk::Done);
    }

    out
}

fn resolve_chat_completions_url(settings: &AiConnectionSettings) -> Result<(String, bool), AiError> {
    let (base, _is_loopback) = validate_and_classify_endpoint(&settings.endpoint)?;
    // Determine whether to hit native Ollama `/api/chat` vs OpenAI `/chat/completions`:
    // - If `provider == "ollama"` AND base does NOT end with `/v1`, use `<base>/api/chat` (native Ollama).
    // - If base ends with `/v1` or `/openai` or `provider != "ollama"`, use `<base>/chat/completions`.
    let use_native_ollama = settings.provider == "ollama" && !base.ends_with("/v1");
    if use_native_ollama {
        let full = if base.ends_with("/api/chat") {
            base
        } else {
            format!("{base}/api/chat")
        };
        Ok((full, true))
    } else {
        let full = if base.ends_with("/chat/completions") {
            base
        } else {
            format!("{base}/chat/completions")
        };
        Ok((full, false))
    }
}

fn escape_curl_config_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// Build the stdin `--config -` document for `curl` so neither API keys nor chat payloads
/// are exposed in `/proc/<pid>/cmdline`.
fn build_curl_stdin_config(
    target_url: &str,
    api_key: Option<&str>,
    json_body: &str,
) -> String {
    let mut cfg = String::with_capacity(json_body.len() + 256);
    cfg.push_str(&format!("url = \"{}\"\n", escape_curl_config_quoted(target_url)));
    cfg.push_str("request = \"POST\"\n");
    cfg.push_str("header = \"Content-Type: application/json\"\n");
    cfg.push_str("header = \"Accept: text/event-stream, application/x-ndjson, application/json\"\n");
    if let Some(key) = api_key {
        cfg.push_str(&format!(
            "header = \"Authorization: Bearer {}\"\n",
            escape_curl_config_quoted(key)
        ));
    }
    cfg.push_str(&format!(
        "data-binary = \"{}\"\n",
        escape_curl_config_quoted(json_body)
    ));
    cfg
}

/// Stream a multi-turn chat completion asynchronously using system `curl` (`-sS -N --no-buffer -K -`)
/// over a `tokio::sync::mpsc` channel, returning `(receiver, cancel_handle)`.
pub fn stream_chat_completion(
    settings: &AiConnectionSettings,
    messages: Vec<AiChatMessage>,
) -> Result<(mpsc::Receiver<AiStreamEvent>, AiCancelHandle), AiError> {
    let model = settings.model.trim();
    if model.is_empty() || model.chars().any(char::is_control) {
        return Err(AiError::InvalidConfig("model name must not be empty".into()));
    }
    if messages.is_empty() {
        return Err(AiError::InvalidConfig(
            "messages array must contain at least one message".into(),
        ));
    }

    let (target_url, _is_ollama_native) = resolve_chat_completions_url(settings)?;
    let api_key = settings.resolve_api_key()?;
    let request_json = serde_json::to_string(&json!({
        "model": model,
        "messages": messages,
        "stream": true,
    }))?;

    let curl_stdin_doc = build_curl_stdin_config(&target_url, api_key.as_deref(), &request_json);
    let cancel_handle = AiCancelHandle::new();
    let task_cancel = cancel_handle.clone();
    let mut cancel_rx = cancel_handle.subscribe();
    let (tx, rx) = mpsc::channel(128);

    tokio::spawn(async move {
        if task_cancel.is_cancelled() {
            return;
        }
        // `-q` MUST be the first argument to ignore `~/.curlrc` (prevents proxy/trace exfiltration
        // of bearer headers). Restrict both initial requests and redirects to HTTP/HTTPS.
        let mut child = match Command::new("curl")
            .args([
                "-q",
                "--disable",
                "--proto",
                "=http,https",
                "--proto-redir",
                "=http,https",
                "-sS",
                "-N",
                "--no-buffer",
                "--max-time",
                "120",
                "--connect-timeout",
                "15",
                "--config",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(err) => {
                let _ = tx
                    .send(AiStreamEvent::Error(format!("failed to spawn curl: {err}")))
                    .await;
                return;
            }
        };

        if let Some(mut stdin) = child.stdin.take() {
            let write_res = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel_rx) => {
                    let _ = child.kill().await;
                    return;
                }
                res = stdin.write_all(curl_stdin_doc.as_bytes()) => res,
            };
            if let Err(err) = write_res {
                let _ = child.kill().await;
                let clean = redact_ai_secrets(&err.to_string(), api_key.as_deref());
                let _ = tx.send(AiStreamEvent::Error(clean)).await;
                return;
            }
            let shut_res = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel_rx) => {
                    let _ = child.kill().await;
                    return;
                }
                res = stdin.shutdown() => res,
            };
            let _ = shut_res;
            drop(stdin);
        }

        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill().await;
            return;
        };
        let stderr_pipe = child.stderr.take();

        const MAX_SSE_LINE_BYTES: usize = 1024 * 1024;
        const MAX_RESPONSE_TEXT_BYTES: usize = 16 * 1024 * 1024;

        let mut reader = BufReader::new(stdout);
        let mut raw_line = Vec::with_capacity(512);
        let mut full_text = String::new();
        let mut done_emitted = false;

        loop {
            if task_cancel.is_cancelled() {
                let _ = child.kill().await;
                return;
            }

            raw_line.clear();
            let read_res = tokio::select! {
                biased;
                _ = wait_for_cancel(&mut cancel_rx) => {
                    let _ = child.kill().await;
                    return;
                }
                res = async {
                    use tokio::io::AsyncReadExt;
                    let mut limited = (&mut reader).take((MAX_SSE_LINE_BYTES + 1) as u64);
                    limited.read_until(b'\n', &mut raw_line).await
                } => res,
            };

            match read_res {
                Ok(0) => break,
                Ok(n) if n > MAX_SSE_LINE_BYTES => {
                    let _ = tx
                        .send(AiStreamEvent::Error(
                            "AI stream line exceeded 1 MiB safety limit".into(),
                        ))
                        .await;
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return;
                }
                Ok(_) => {
                    let text_line = String::from_utf8_lossy(&raw_line);
                    for chunk in parse_sse_or_ndjson_events(&text_line) {
                        match chunk {
                            ParsedStreamChunk::Delta(delta) => {
                                if full_text.len().saturating_add(delta.len())
                                    > MAX_RESPONSE_TEXT_BYTES
                                {
                                    let _ = tx
                                        .send(AiStreamEvent::Error(
                                            "AI response exceeded 16 MiB safety limit".into(),
                                        ))
                                        .await;
                                    let _ = child.kill().await;
                                    let _ = child.wait().await;
                                    return;
                                }
                                full_text.push_str(&delta);
                                let send_ok = tokio::select! {
                                    biased;
                                    _ = wait_for_cancel(&mut cancel_rx) => {
                                        let _ = child.kill().await;
                                        return;
                                    }
                                    res = tx.send(AiStreamEvent::Delta(delta)) => res.is_ok(),
                                };
                                if !send_ok {
                                    let _ = child.kill().await;
                                    return;
                                }
                            }
                            ParsedStreamChunk::ReasoningDelta(r_delta) => {
                                let send_ok = tokio::select! {
                                    biased;
                                    _ = wait_for_cancel(&mut cancel_rx) => {
                                        let _ = child.kill().await;
                                        return;
                                    }
                                    res = tx.send(AiStreamEvent::ReasoningDelta(r_delta)) => res.is_ok(),
                                };
                                if !send_ok {
                                    let _ = child.kill().await;
                                    return;
                                }
                            }
                            ParsedStreamChunk::Done => {
                                done_emitted = true;
                                let _ = tx
                                    .send(AiStreamEvent::Done {
                                        full_text: full_text.clone(),
                                    })
                                    .await;
                                break;
                            }
                            ParsedStreamChunk::Error(err_msg) => {
                                let clean = redact_ai_secrets(&err_msg, api_key.as_deref());
                                let _ = tx.send(AiStreamEvent::Error(clean)).await;
                                let _ = child.kill().await;
                                return;
                            }
                            ParsedStreamChunk::Ignore => {}
                        }
                    }
                    if done_emitted {
                        // Terminate `curl` immediately on SSE `Done` so keepalive proxies cannot stall `wait()`.
                        let _ = child.kill().await;
                        break;
                    }
                }
                Err(err) => {
                    let clean = redact_ai_secrets(&err.to_string(), api_key.as_deref());
                    let _ = tx.send(AiStreamEvent::Error(clean)).await;
                    let _ = child.kill().await;
                    return;
                }
            }
        }

        let status = child.wait().await;
        if task_cancel.is_cancelled() {
            return;
        }

        if let Ok(exit) = status
            && !exit.success()
            && !done_emitted
        {
            let mut stderr_bytes = Vec::new();
            if let Some(err_stream) = stderr_pipe {
                let mut err_limited = tokio::io::AsyncReadExt::take(err_stream, 4096);
                let _ = tokio::io::AsyncReadExt::read_to_end(&mut err_limited, &mut stderr_bytes).await;
            }
            let stderr_text = String::from_utf8_lossy(&stderr_bytes);
            let raw_msg = if stderr_text.trim().is_empty() {
                format!("curl exited with status {exit}")
            } else {
                stderr_text.trim().to_string()
            };
            let clean = redact_ai_secrets(&raw_msg, api_key.as_deref());
            let _ = tx.send(AiStreamEvent::Error(clean)).await;
            return;
        }

        if !done_emitted {
            let _ = tx.send(AiStreamEvent::Done { full_text }).await;
        }
    });

    Ok((rx, cancel_handle))
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn endpoint_ssrf_guard_and_secret_redaction_work() {
        // Local loopback HTTP allowed
        let (u1, loop1) = validate_and_classify_endpoint("http://127.0.0.1:11434/v1/").unwrap();
        assert_eq!(u1, "http://127.0.0.1:11434/v1");
        assert!(loop1);

        // Remote HTTPS allowed
        let (u2, loop2) =
            validate_and_classify_endpoint("https://api.deepseek.com/v1").unwrap();
        assert_eq!(u2, "https://api.deepseek.com/v1");
        assert!(!loop2);

        // Remote cleartext HTTP rejected
        assert!(validate_and_classify_endpoint("http://api.openai.com/v1").is_err());

        // Cloud metadata & link-local SSRF rejected
        assert!(validate_and_classify_endpoint("http://169.254.169.254/latest").is_err());
        assert!(validate_and_classify_endpoint("https://metadata.google.internal/v1").is_err());

        // Secret redaction
        let scrubbed = redact_ai_secrets(
            "Failed with Authorization: Bearer sk-super-secret-12345 and key=my_raw_secret",
            Some("my_raw_secret"),
        );
        assert!(!scrubbed.contains("sk-super-secret-12345"));
        assert!(!scrubbed.contains("my_raw_secret"));
        assert!(scrubbed.contains("Bearer [REDACTED]"));
    }

    #[test]
    fn migrates_legacy_ai_workspace_and_persists_multi_turn_sqlite_sessions() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-ai-migrate-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&tmp).unwrap();

        let legacy_json = json!({
            "version": 1,
            "profiles": [
                {
                    "id": "relay",
                    "name": "Relay / 中转站",
                    "settings": {
                        "provider": "openai-compatible",
                        "endpoint": "https://api.deepseek.com/v1",
                        "model": "deepseek-chat",
                        "api_key_env": "DEEPSEEK_API_KEY"
                    }
                }
            ],
            "conversations": [
                {
                    "id": "legacy-chat-1",
                    "profile_id": "relay",
                    "settings": {
                        "provider": "openai-compatible",
                        "endpoint": "https://api.deepseek.com/v1",
                        "model": "deepseek-chat",
                        "api_key_env": "DEEPSEEK_API_KEY"
                    },
                    "title": "Arch Kernel Tuning",
                    "messages": [
                        {"role": "user", "content": "Check xe VA-API"},
                        {"role": "assistant", "content": "Intel Arc B580 uses iHD."}
                    ]
                }
            ],
            "active_profile": "relay",
            "active_chats": {}
        });
        fs::write(
            tmp.join("ai-workspace.json"),
            serde_json::to_vec(&legacy_json).unwrap(),
        )
        .unwrap();

        let store = StateStore::open_in_memory().unwrap();
        let (ws, imported) = load_and_migrate_ai_workspace(&tmp, &store).unwrap();
        assert_eq!(imported, 1);

        // Single-language localized profile name (zero mixed "Relay / 中转站")
        let p = ws.active_profile_entry().unwrap();
        assert_eq!(p.localized_name(true), "自定义中转服务");
        assert_eq!(p.localized_name(false), "Custom Relay");

        // Second call is idempotent (0 duplicate imports)
        let (_, imported_again) = load_and_migrate_ai_workspace(&tmp, &store).unwrap();
        assert_eq!(imported_again, 0);

        let mgr = AiSessionManager::new(&store);
        let convs = mgr.list_conversations(None, 20).unwrap();
        assert_eq!(convs.len(), 1);
        assert_eq!(convs[0].title, "Arch Kernel Tuning");

        let msgs = mgr.load_messages("legacy-chat-1").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[1].content, "Intel Arc B580 uses iHD.");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loads_live_user_ai_workspace_json_readonly() {
        let live_path = AiWorkspaceConfig::default_path();
        if !live_path.is_file() {
            return;
        }
        let cfg = AiWorkspaceConfig::load_from(&live_path).expect("parse live ai-workspace.json");
        assert!(!cfg.profiles.is_empty());
        assert!(cfg.active_profile_entry().is_some());
    }

    #[tokio::test]
    async fn streams_live_sse_tokens_over_curl_and_supports_mid_stream_cancellation() {
        if !env::var_os("PATH")
            .is_some_and(|p| env::split_paths(&p).any(|d| d.join("curl").is_file()))
        {
            return;
        }

        // 1. Test complete SSE streaming including CJK, quotes, and reasoning delta
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0_u8; 4096];
            let n = sock.read(&mut req_buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&req_buf[..n]).into_owned();
            assert!(
                req_text.contains("Authorization: Bearer test-secret-token"),
                "curl must send Authorization header via stdin config"
            );
            assert!(
                req_text.contains("你好"),
                "curl must send UTF-8 JSON body accurately"
            );

            let sse_response = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考中...\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"空间 \"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"NiriDesk Ready!\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            sock.write_all(sse_response.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        });

        let settings = AiConnectionSettings {
            provider: "openai-compatible".to_string(),
            endpoint: format!("http://127.0.0.1:{port}/v1"),
            model: "local-test-model".to_string(),
            api_key_env: String::new(),
            api_key: Some("test-secret-token".to_string()),
            system_prompt: String::new(),
        };
        let (mut rx, _cancel) = stream_chat_completion(
            &settings,
            vec![AiChatMessage {
                role: "user".to_string(),
                content: "你好 \"NiriDesk\"".to_string(),
            }],
        )
        .unwrap();

        let mut reasoning = String::new();
        let mut deltas = String::new();
        let mut final_text = String::new();
        while let Some(ev) = rx.recv().await {
            match ev {
                AiStreamEvent::ReasoningDelta(r) => reasoning.push_str(&r),
                AiStreamEvent::Delta(d) => deltas.push_str(&d),
                AiStreamEvent::Done { full_text } => {
                    final_text = full_text;
                    break;
                }
                AiStreamEvent::Error(e) => panic!("unexpected stream error: {e}"),
            }
        }
        server_task.await.unwrap();
        assert_eq!(reasoning, "思考中...");
        assert_eq!(deltas, "空间 NiriDesk Ready!");
        assert_eq!(final_text, "空间 NiriDesk Ready!");

        // 2. Test immediate cancellation of a slow/hanging SSE stream
        let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_port = slow_listener.local_addr().unwrap().port();
        let slow_server = tokio::spawn(async move {
            let (mut sock, _) = slow_listener.accept().await.unwrap();
            let mut buf = [0_u8; 1024];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"chunk1\"}}]}\n\n",
                )
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });

        let slow_settings = AiConnectionSettings {
            endpoint: format!("http://127.0.0.1:{slow_port}/v1"),
            ..settings
        };
        let (mut slow_rx, cancel_handle) = stream_chat_completion(
            &slow_settings,
            vec![AiChatMessage {
                role: "user".to_string(),
                content: "hang".to_string(),
            }],
        )
        .unwrap();

        let first = tokio::time::timeout(std::time::Duration::from_secs(2), slow_rx.recv())
            .await
            .expect("first chunk timeout")
            .expect("first chunk");
        assert_eq!(first, AiStreamEvent::Delta("chunk1".to_string()));

        cancel_handle.cancel();
        let after_cancel =
            tokio::time::timeout(std::time::Duration::from_secs(1), slow_rx.recv())
                .await
                .expect("cancel must terminate curl within 1s");
        assert!(after_cancel.is_none());
        slow_server.abort();
    }

    #[test]
    fn ssrf_blocks_ipv6_zone_ids_and_non_canonical_ipv4_literals() {
        assert!(validate_and_classify_endpoint("https://[fe80::1%eth0]/v1").is_err());
        assert!(validate_and_classify_endpoint("https://[::1%lo]:11434/v1").is_err());
        assert!(validate_and_classify_endpoint("https://0177.0.0.1/v1").is_err());
        assert!(validate_and_classify_endpoint("https://2852039166/v1").is_err());
        assert!(validate_and_classify_endpoint("https://0xa9fea9fe/v1").is_err());
        assert!(validate_and_classify_endpoint("https://127.1/v1").is_err());

        // Unique conversation IDs even within the same millisecond
        let store = StateStore::open_in_memory().unwrap();
        let mgr = AiSessionManager::new(&store);
        let prof = AiProfile {
            id: "test".into(),
            name: "Test".into(),
            settings: AiConnectionSettings {
                provider: "openai-compatible".into(),
                endpoint: "http://127.0.0.1:11434/v1".into(),
                model: "m".into(),
                api_key_env: String::new(),
                api_key: None,
                system_prompt: String::new(),
            },
        };
        let c1 = mgr.create_conversation(&prof, "A").unwrap();
        let c2 = mgr.create_conversation(&prof, "B").unwrap();
        assert_ne!(c1.id, c2.id);
    }

    #[tokio::test]
    async fn fault_injection_corrupt_ai_json_and_malformed_sse_ndjson_streams() {
        // 1. Corrupt / truncated `ai-workspace.json` returns explicit deserialize error
        let tmp = env::temp_dir().join(format!(
            "niridesk-ai-fault-{}-{}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let bad_cfg = tmp.join("ai-workspace.json");
        fs::write(&bad_cfg, b"{\"version\": 2, \"profiles\": [").unwrap();
        assert!(AiWorkspaceConfig::load_from(&bad_cfg).is_err());
        let _ = fs::remove_dir_all(&tmp);

        // 2. Unit parser resilience against malformed / partial / comment SSE & NDJSON lines
        assert_eq!(parse_sse_or_ndjson_line(""), ParsedStreamChunk::Ignore);
        assert_eq!(parse_sse_or_ndjson_line(": keep-alive"), ParsedStreamChunk::Ignore);
        assert_eq!(
            parse_sse_or_ndjson_line("data: {truncated_json"),
            ParsedStreamChunk::Ignore
        );
        assert_eq!(
            parse_sse_or_ndjson_line("{not_valid_ndjson"),
            ParsedStreamChunk::Ignore
        );
        assert_eq!(
            parse_sse_or_ndjson_line(
                r#"{"message":{"content":"NiriDesk"},"done":false}"#
            ),
            ParsedStreamChunk::Delta("NiriDesk".to_string())
        );
        assert_eq!(
            parse_sse_or_ndjson_line(r#"{"done":true}"#),
            ParsedStreamChunk::Done
        );

        if !env::var_os("PATH")
            .is_some_and(|p| env::split_paths(&p).any(|d| d.join("curl").is_file()))
        {
            return;
        }

        // 3. Fault-injected live HTTP SSE stream mixing garbage/corrupt chunks + valid recovery
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0_u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                ": ping\n\n",
                "data: {corrupt_half_frame\n\n",
                "data: {\"choices\":[{\"delta\":{}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = sock.write_all(body.as_bytes()).await;
            let _ = sock.shutdown().await;
        });

        let settings = AiConnectionSettings {
            provider: "openai-compatible".to_string(),
            endpoint: format!("http://127.0.0.1:{port}/v1"),
            model: "m".to_string(),
            api_key_env: String::new(),
            api_key: None,
            system_prompt: String::new(),
        };
        let (mut rx, _cancel) = stream_chat_completion(
            &settings,
            vec![AiChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
        )
        .unwrap();

        let mut got = String::new();
        let mut saw_done = false;
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("fault stream timeout")
        {
            match ev {
                AiStreamEvent::Delta(d) => got.push_str(&d),
                AiStreamEvent::Done { full_text } => {
                    assert_eq!(full_text, "recovered");
                    saw_done = true;
                    break;
                }
                AiStreamEvent::Error(e) => panic!("malformed SSE lines must not fail stream: {e}"),
                AiStreamEvent::ReasoningDelta(_) => {}
            }
        }
        assert!(saw_done);
        assert_eq!(got, "recovered");
        let _ = srv.await;

        // 4. Mid-stream cancellation on hanging NDJSON (Ollama) endpoint
        let ndjson_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ndjson_port = ndjson_listener.local_addr().unwrap().port();
        let ndjson_srv = tokio::spawn(async move {
            let (mut sock, _) = ndjson_listener.accept().await.unwrap();
            let mut buf = [0_u8; 2048];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\r\n{corrupt_ndjson\n{\"message\":{\"content\":\"ndjson-ok\"},\"done\":false}\n",
                )
                .await;
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        });

        let ndjson_settings = AiConnectionSettings {
            provider: "ollama".to_string(),
            endpoint: format!("http://127.0.0.1:{ndjson_port}"),
            model: "qwen".to_string(),
            api_key_env: String::new(),
            api_key: None,
            system_prompt: String::new(),
        };
        let (mut nrx, ncancel) = stream_chat_completion(
            &ndjson_settings,
            vec![AiChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
        )
        .unwrap();

        let first = tokio::time::timeout(std::time::Duration::from_secs(2), nrx.recv())
            .await
            .expect("ndjson chunk timeout")
            .expect("ndjson chunk");
        assert_eq!(first, AiStreamEvent::Delta("ndjson-ok".to_string()));
        ncancel.cancel();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(1), nrx.recv())
            .await
            .expect("ndjson cancel timeout");
        assert!(ended.is_none());
        ndjson_srv.abort();
    }

    #[tokio::test]
    async fn sse_chunked_utf8_crlf_interleaved_reasoning_and_multi_secret_redaction_work() {
        use tokio::io::AsyncWriteExt;

        // 1. Multi-occurrence redaction never stops after an initial `[REDACTED]`
        let scrubbed = redact_ai_secrets(
            "Bearer [REDACTED] retry failed with Authorization: Bearer sk-second-leak&key=k999 and x-api-key: xk-secret",
            Some("sk-raw"),
        );
        assert!(!scrubbed.contains("sk-second-leak"));
        assert!(!scrubbed.contains("k999"));
        assert!(!scrubbed.contains("xk-secret"));

        // 2. Same-delta reasoning_content + content + `data:` without space + CRLF
        let dual = parse_sse_or_ndjson_events(
            "data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"think\",\"content\":\"reply\"}}]}\r\n",
        );
        assert_eq!(
            dual,
            vec![
                ParsedStreamChunk::ReasoningDelta("think".into()),
                ParsedStreamChunk::Delta("reply".into()),
            ]
        );

        // 3. Split multi-byte UTF-8 (`猫` = E7 8C AB) across two TCP chunks + CRLF
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0_u8; 2048];
            let _ = sock.read(&mut req_buf).await;
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                )
                .await;
            // First chunk splits right inside `猫` (`E7 8C` before flush)
            let p1 = b"data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"step1\",\"content\":\"\xE7\x8C";
            let _ = sock.write_all(p1).await;
            let _ = sock.flush().await;
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
            // Complete UTF-8 byte `AB` + CRLF + `[DONE]`
            let p2 = b"\xAB\"}}]}\r\ndata: [DONE]\r\n";
            let _ = sock.write_all(p2).await;
            let _ = sock.shutdown().await;
        });

        let settings = AiConnectionSettings {
            provider: "openai-compatible".to_string(),
            endpoint: format!("http://127.0.0.1:{port}/v1"),
            model: "test-model".to_string(),
            api_key_env: String::new(),
            api_key: None,
            system_prompt: String::new(),
        };
        let (mut rx, _cancel) = stream_chat_completion(
            &settings,
            vec![AiChatMessage {
                role: "user".to_string(),
                content: "hi".to_string(),
            }],
        )
        .unwrap();

        let mut events = Vec::new();
        while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("chunked utf8 stream timeout")
        {
            events.push(ev);
        }
        assert_eq!(
            events,
            vec![
                AiStreamEvent::ReasoningDelta("step1".into()),
                AiStreamEvent::Delta("猫".into()),
                AiStreamEvent::Done {
                    full_text: "猫".into()
                },
            ]
        );
        let _ = srv.await;
    }
}
