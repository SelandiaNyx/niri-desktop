//! Unit tests for `niridesk_sys::system_ops::config_manager`.
//!
//! - **Submodule layout**:
//!   - `catalog_and_io`: Catalog discovery, TOML/INI/JSONC/shell/Lua/size validation, Polkit argv guards, and live host catalog self-check.
//!   - `diff_and_rollback`: Diff preview, backup sequence/pruning, one-click undo, isolated drop-ins, symlink guards, and oversized read limits.

mod catalog_and_io;
mod diff_and_rollback;
