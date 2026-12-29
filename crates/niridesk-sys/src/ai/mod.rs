//! Native async AI assistant backend (`ai`).
//!
//! - **Submodule layout**:
//!   - `config`: Provider presets, `ai-workspace.json` schema, and idempotent legacy migration.
//!   - `sanitize`: Canonical 17-char Bidi/control sanitization, token checks, and secret redaction.
//!   - `session_store`: SQLite WAL multi-turn conversation helper (`AiSessionManager`).
//!   - `security`: Endpoint SSRF guard, IPv4/IPv6/NAT64 blocking, and DNS/redirect-pinned client.
//!   - `sse_parse`: OpenAI SSE / Ollama NDJSON line parser (`ParsedStreamChunk`).
//!   - `streaming`: Pure-Rust `reqwest` + `rustls` token streamer with cancel handle.
//! - **Explicitly does NOT touch**: Never logs inline API keys or allows non-loopback `http://`.

mod config;
mod sanitize;
mod security;
mod session_store;
mod sse_parse;
mod streaming;
mod workspace;

#[cfg(test)]
mod tests;

pub(super) const LEGACY_AI_MIGRATION_KEY: &str = "migrated_legacy_ai_workspace_v1";
pub(super) const BLOCKED_METADATA_HOSTS: &[&str] = &[
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];

pub use config::{
    AiChatMessage, AiConnectionSettings, AiError, AiProfile, AiProviderPreset, AiWorkspaceConfig,
    LegacyAiConversation, built_in_ai_profiles, load_and_migrate_ai_workspace,
};
pub use sanitize::redact_ai_secrets;
pub use security::validate_and_classify_endpoint;
pub use session_store::AiSessionManager;
pub use sse_parse::{ParsedStreamChunk, parse_sse_or_ndjson_line};
pub use streaming::{AiCancelHandle, AiStreamEvent, stream_chat_completion, stream_chat_with_cancel};
