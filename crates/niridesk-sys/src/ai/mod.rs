//! Native async AI assistant backend (`ai`).
//!
//! - **Submodule layout**:
//!   - `config`: Provider presets, `ai-workspace.json` schema, and idempotent legacy migration.
//!   - `session_store`: SQLite WAL multi-turn conversation helper (`AiSessionManager`).
//!   - `security`: Endpoint SSRF guard, non-canonical IPv4 blocking, and secret redaction.
//!   - `streaming`: Pure-Rust `reqwest` + `rustls` SSE / NDJSON token streamer with cancel handle.
//! - **Explicitly does NOT touch**: Never logs inline API keys or allows non-loopback `http://`.

mod config;
mod security;
mod session_store;
mod streaming;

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
pub use security::{redact_ai_secrets, validate_and_classify_endpoint};
pub use session_store::AiSessionManager;
pub use streaming::{
    AiCancelHandle, AiStreamEvent, ParsedStreamChunk, parse_sse_or_ndjson_line,
    stream_chat_completion,
};
