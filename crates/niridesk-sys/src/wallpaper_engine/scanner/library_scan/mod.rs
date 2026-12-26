//! Bounded recursive wallpaper library scanner, Steam Workshop `431960` `project.json` parser,
//! standalone media descriptor, fast image dimension sniffer, and Bidi-safe metadata utilities.
//!
//! - **Submodule layout**:
//!   - `scan_roots.rs` — Fixed local + Steam Workshop `431960` root discovery, SHA-256 local dedup,
//!     isolated root scan, and bounded recursive traversal (`scan_dir_recursive`).
//!   - `project_parser.rs` — Workshop `project.json` parsing (with `application` rejection &
//!     canonical child-path confinement) and standalone media file description.
//!   - `metadata.rs` — Whitespace-first Bidi/control text sanitization, bounded fast image header
//!     sniffing, and resolution/aspect classification.
//!   - `tests.rs` — Unit tests for Bidi sanitization, scan depth/item bounds, traversal guards,
//!     and resolution/aspect classification.
//! - **Explicitly does NOT touch**: Steam VDF parsing or SHA-256 import/dedup (`dedup_and_import.rs`),
//!   shared model enums (`models.rs`), or `wallpaper.json` persistence (`state.rs`).
//! - **Compatibility boundary**: Re-exports the exact public and `pub(super)` entry points
//!   previously exposed by `library_scan.rs`.

mod metadata;
mod project_parser;
mod scan_roots;

#[cfg(test)]
mod tests;

pub(super) use metadata::is_bidi_or_format_char;
pub use project_parser::{describe_standalone_media_file, parse_workshop_project_dir};
#[cfg(test)]
pub(super) use scan_roots::scan_dir_recursive;
pub use scan_roots::{scan_wallpaper_library, scan_wallpaper_roots_isolated};
