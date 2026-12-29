//! Unit Tests for `ai` (SSRF Guard, Secret Redaction, Migration & SSE/NDJSON Streaming):
//!
//! - **What this module owns**: Submodule wiring splitting SSRF/provider tests from
//!   session-history and streaming tests.
//! - **Explicitly does NOT touch**: Uses loopback TCP listeners and in-memory SQLite only.

mod destinations;
mod history_and_stream;
mod ssrf_and_providers;
mod workspace;
