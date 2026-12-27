//! Focused unit tests for `doctor::redact` edge cases (tabs, quoted headers, escaped quotes,
//! cloud/API/dev secret token prefixes, false-positive guards, and Rust `::` paths).
//!
//! - **Owns**: Module wiring and shared imports for `pii_and_paths` and `secrets_and_edges`.
//! - **Does NOT own**: Live host mutations or archive generation tests.

use super::{RedactionContext, audit_no_pii_leaks, redact_text};

mod pii_and_paths;
mod secrets_and_edges;
