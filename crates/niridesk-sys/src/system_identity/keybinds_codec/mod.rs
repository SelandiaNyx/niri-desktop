//! Studio-managed custom Niri keybind codec and validation helpers.
//!
//! Responsibility:
//! - Define [`CustomKeybindEntry`], marker delimiters, and bounded safety limits for
//!   `conf/custom-binds.kdl` (plus legacy fallback reads from `conf/local.kdl`).
//! - Coordinate strict chord/argv/title validation and Bidi/control sanitization (`validate`),
//!   UTF-8-safe comment/string-aware KDL parsing (`kdl_parse`), and marker-preserving KDL
//!   rendering/upsert with bounded `fs_safe` loading (`kdl_upsert`).
//!
//! Does NOT touch: Staging, `niri validate`, atomic disk writes, or system identity D-Bus calls.
//! Fault-isolation boundary: Malformed or duplicated marker blocks fail loudly with
//! [`crate::system_ops::SystemOpsError::Validation`] rather than corrupting user manual overrides
//! in `conf/local.kdl`.

use serde::{Deserialize, Serialize};

mod kdl_lex;
mod kdl_parse;
mod kdl_upsert;
mod validate;

#[cfg(test)]
mod tests;

pub use kdl_parse::parse_custom_keybinds_from_local_kdl;
pub(super) use kdl_parse::find_marker_line_span;
pub use kdl_upsert::{load_custom_keybinds, upsert_custom_keybinds_in_local_kdl};
pub use validate::{split_command_args, validate_custom_keybind_chord};
pub(super) use validate::is_bidi_format_char;

/// Beginning delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_BEGIN_MARKER: &str = "// BEGIN NIRIDESK-CUSTOM-BINDS";
/// Ending delimiter for Studio-managed custom Niri keybinds inside `conf/custom-binds.kdl`
/// (and legacy `conf/local.kdl` blocks prior to migration).
pub const CUSTOM_BINDS_END_MARKER: &str = "// END NIRIDESK-CUSTOM-BINDS";

pub(super) const CUSTOM_BINDS_REL_PATH: &str = "conf/custom-binds.kdl";
pub(super) const LEGACY_LOCAL_REL_PATH: &str = "conf/local.kdl";
pub(super) const CUSTOM_BINDS_FILE_HEADER: &str = "\
// NiriDesk · Studio-Managed Custom Keybinds\n\
// Responsibility: Exclusively stores custom keybinds created, validated (`niri validate`), and\n\
//   persisted by NiriDesk Studio (`crates/niridesk-sys/src/system_identity/keybinds_codec`).\n\
// Does NOT touch: Core modular keybinds (`conf/binds/*.kdl`), GPU render guard\n\
//   (`conf/render-guard.kdl`), or user manual overrides (`conf/local.kdl`).\n\
// Fault-isolation boundary: Safe to delete, clear, or reset independently without affecting\n\
//   GPU render-guard rules, user overrides, or built-in desktop shortcuts.\n";

/// Maximum KDL file / buffer size accepted by the custom keybind codec.
pub(super) const MAX_CUSTOM_BINDS_BYTES: usize = 512 * 1024;
/// Maximum number of custom keybind entries rendered or parsed from one managed block.
pub(super) const MAX_CUSTOM_BIND_ENTRIES: usize = 256;
/// Maximum raw command line string length accepted by [`split_command_args`].
pub(super) const MAX_COMMAND_RAW_BYTES: usize = 16 * 1024;
/// Maximum argv token count for one custom keybind command.
pub(super) const MAX_COMMAND_ARGS: usize = 128;
/// Maximum byte length of a single argv token.
pub(super) const MAX_COMMAND_ARG_BYTES: usize = 4096;
/// Maximum display character length of a sanitized `hotkey-overlay-title`.
pub(super) const MAX_TITLE_CHARS: usize = 256;
/// Maximum byte length accepted for a keybind chord.
pub(super) const MAX_CHORD_LEN: usize = 128;
/// Maximum byte length accepted for one `+`-separated chord token.
pub(super) const MAX_CHORD_TOKEN_LEN: usize = 64;
/// Maximum `+`-separated token count in a keybind chord.
pub(super) const MAX_CHORD_TOKENS: usize = 12;
/// Maximum `#` delimiter depth recognized for KDL raw strings (`#"..."#`, `##"..."##`, ...).
pub(super) const MAX_KDL_RAW_HASHES: usize = 16;

/// Studio-managed custom Niri keybind entry stored inside `conf/custom-binds.kdl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomKeybindEntry {
    pub chord: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub allow_when_locked: bool,
    #[serde(default)]
    pub title: String,
}
