//! Universal Multi-Terminal Emulator & Shell Configuration Engine (`terminal_config`).
//!
//! - **What this file owns**: Thin facade re-exporting all public APIs across:
//!   - [`models`]: constants, `TerminalKind`, `InstalledTerminalInfo`, `TerminalStudioPrefs`,
//!     `TerminalStudioState`, and `TerminalApplyOutcome`.
//!   - [`alacritty_codec`]: Alacritty `>= 0.13` TOML override renderer and lossless `[general] import` patcher.
//!   - [`other_codecs`]: Foot, Kitty, and Ghostty override renderers and lossless include patchers.
//!   - [`state_and_ops`]: state persistence, PATH/shell/Starship probing, apply/reset transactions, and detached launch.
//! - **Explicitly does NOT touch**: Never writes `/etc`, never executes `pkexec`, never wipes
//!   unrelated user imports or tables in terminal configs, never removes unrelated keys in
//!   `components.json`, and never mutates live `$HOME` inside unit tests.
//! - **Fault-isolation & safety boundaries**: Uses `atomic_write_file` (symlink rejection, `sync_all`)
//!   and `create_config_backup_bytes` prior to overwriting existing config files; escapes TOML strings
//!   safely; clamps numeric ranges; removes include lines on reset so terminals never error on missing files.

mod alacritty_codec;
mod models;
mod other_codecs;
mod state_and_ops;

#[cfg(test)]
mod tests;

pub use alacritty_codec::{patch_alacritty_toml_imports, render_alacritty_overrides_toml};
pub use models::{
    ALACRITTY_OVERRIDES_IMPORT_STR, ALACRITTY_OVERRIDES_REL, ALACRITTY_THEME_IMPORT_STR,
    FOOT_OVERRIDES_REL, GHOSTTY_OVERRIDES_REL, InstalledTerminalInfo, KITTY_OVERRIDES_REL,
    TerminalApplyOutcome, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState,
};
pub use other_codecs::{
    patch_foot_ini_include, patch_ghostty_config_include, patch_kitty_conf_include,
    render_foot_overrides_ini, render_ghostty_overrides_conf, render_kitty_overrides_conf,
};
pub use state_and_ops::{
    apply_terminal_studio_prefs, apply_terminal_studio_prefs_in, launch_test_terminal,
    load_terminal_studio_prefs, load_terminal_studio_prefs_in, probe_terminal_studio_state,
    probe_terminal_studio_state_in, reset_terminal_overrides, reset_terminal_overrides_in,
    set_default_terminal_emulator, set_default_terminal_emulator_in,
};
