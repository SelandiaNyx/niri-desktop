//! Terminal, shell, editor, and file-manager theme renderers plus Neovim live `SIGUSR1` reload.
//!
//! ## Module Map
//! - `alacritty_fish`: Alacritty `alacritty.toml` and Fish `niridesk_theme.fish`.
//! - `nvim_yazi`: Neovim `niridesk_palette.lua` (+ `/proc`-checked `SIGUSR1` reload) and Yazi
//!   v26.9.1 `theme.toml`.

mod alacritty_fish;
mod nvim_yazi;

#[cfg(test)]
mod tests;

pub use alacritty_fish::{render_alacritty_toml, render_fish_theme};
pub(crate) use nvim_yazi::is_live_nvim_palette_target;
pub use nvim_yazi::{render_nvim_palette_lua, render_yazi_theme_toml, signal_nvim_theme_reload};
