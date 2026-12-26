//! MangoHud 0.8+ 4-preset overlay manager (`~/.config/MangoHud/MangoHud.conf`).
//!
//! - **What this module owns**: Thin facade declaring submodules and re-exporting
//!   [`MangoHudPreset`], [`MangoHudPosition`], [`MangoHudStatus`], config parsing,
//!   preset rendering (preserving custom timing/hotkey/font directives), and safe atomic I/O.
//! - **Submodule layout**:
//!   - `types`: preset/position enums, slug/value parsers, and status snapshot struct.
//!   - `parse`: active preset/position/`pci_dev` parser and preserved user-override extractor.
//!   - `render`: MangoHud 0.8+ 4-preset config renderer with sanitized dynamic `pci_dev`.
//!   - `io`: XDG path resolution, bounded `fs_safe` reads, dynamic GPU PCI fallback, and atomic writes.
//! - **Explicitly does NOT own**: GPU driver discovery (`niridesk_sys::hardware`) or per-app
//!   launch recipes (`device_tree/launch_profiles.rs`).
//! - **Safety invariant**: All config reads go through `fs_safe::read_string_bounded_strict`
//!   with symlink rejection and a 256 KiB cap; all writes are atomic via `fs_safe::atomic_write_bytes_strict`.

mod io;
mod parse;
mod render;
mod types;

#[cfg(test)]
mod tests;

pub use io::{
    apply_mangohud_preset, apply_mangohud_preset_at, default_mangohud_config_path,
    probe_mangohud_status, probe_mangohud_status_at,
};
pub use parse::parse_mangohud_config;
pub use render::render_mangohud_config;
pub use types::{MangoHudPosition, MangoHudPreset, MangoHudStatus};
