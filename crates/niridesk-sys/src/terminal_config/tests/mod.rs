//! Unit tests for `terminal_config`, split by concern:
//!
//! - [`parse_and_render`]: lossless TOML/INI/Kitty/Ghostty patchers, override renderers, and
//!   `TerminalKind` identifier parsing.
//! - [`safety_and_shells`]: sanitization, control/Bidi/delimiter rejection, symlink safety,
//!   `components.json` key preservation, apply/reset round-trips, and shell discovery.

mod parse_and_render;
mod safety_and_shells;
