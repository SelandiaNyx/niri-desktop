//! Smart wallpaper policies: library filtering, fullscreen/maximized window occlusion detection,
//! PipeWire/gaming smart audio mute decisions, and playlist interval/EOF/shuffle scheduling.
//!
//! - **What this facade owns**: Thin re-exports uniting `filter`, `occlusion_and_mute`, and
//!   `scheduler`.
//! - **Explicitly does NOT own**: Direct process spawning or IPC (`controller/`), file I/O
//!   (`state/`, `scanner/`), or GTK UI widgets (`niridesk-studio`).

mod filter;
mod occlusion_and_mute;
mod scheduler;

#[cfg(test)]
mod tests;

pub use filter::{
    PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter,
    filter_wallpaper_items,
};
pub use occlusion_and_mute::{
    compute_output_occlusion, is_wallpaper_sink_input, should_auto_mute_wallpaper,
};
pub(crate) use scheduler::PlaylistScheduler;
