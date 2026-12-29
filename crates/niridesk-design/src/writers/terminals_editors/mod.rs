//! Terminal, shell, editor, and file-manager theme renderers. No process control.
//!
//! ## Module Map
//! - `alacritty_fish`: Alacritty `alacritty.toml` and Fish `niridesk_theme.fish`.
//! - `nvim_yazi`: Neovim `niridesk_palette.lua` and Yazi
//!   v26.9.1 `theme.toml`.

mod alacritty_fish;
mod nvim_yazi;

#[cfg(test)]
mod tests;

pub use alacritty_fish::{render_alacritty_toml, render_fish_theme};
pub use nvim_yazi::{render_nvim_palette_lua, render_yazi_theme_toml};
