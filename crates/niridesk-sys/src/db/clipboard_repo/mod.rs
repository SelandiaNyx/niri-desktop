//! Clipboard ring-buffer repository (`clipboard_entries`) with content-addressed external blobs,
//! pinned item protection, category filtering, SQL `LIKE` search, and lazy payload hydration.
//!
//! Submodules:
//! - [`types`]: public row/summary DTOs and metadata-only [`ClipboardCategory`] predicates.
//! - `write`: mutating operations guarded by `BEGIN IMMEDIATE`, ring-buffer pruning, and post-commit
//!   unreferenced external blob cleanup.
//! - `query`: read-only queries, SQL `LIKE` escaping, covering-index summary scans, and lazy blob
//!   hydration.
//!
//! Invariants:
//! - Preserves SQLite WAL serialization (`BEGIN IMMEDIATE` on writes) and `payload BLOB NOT NULL`.
//! - Externalizes `> 16 KiB` (and all `image/*`) payloads to `0o600` files in `clipboard_blobs/`
//!   via `schema_migrations` helpers on file-backed WAL stores, keeping `shell.db` compact.
//! - Bounds unpinned entries to `max_clipboard_entries` (default `MAX_CLIPBOARD_ENTRIES = 500`).
//!
//! Does NOT own schema creation/migrations (`schema_migrations.rs`) or Wayland clipboard capture
//! (`niridesk-wayland`).

mod query;
mod types;
mod write;

#[cfg(test)]
mod tests;

pub use types::{ClipboardCategory, ClipboardRow, ClipboardSummary};
