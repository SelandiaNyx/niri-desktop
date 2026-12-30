//! Tracks which renderer owns the desktop background. A Stage exit can
//! recover its unselected default without touching an independent video,
//! a pending image or a preview. The parent handles frame-safe teardown.

use gtk4::prelude::*;
use niridesk_design::ResolvedTheme;

use super::WallpaperSurface;
use crate::state::ShellModel;

// A user renderer can be either a loaded Stage image or a separate video
// process. Only the initial procedural backdrop follows the rail lifetime.
// A single owner prevents a late rail exit from covering a playing video.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackdropOwner {
    Gtk,
    StageDefault,
    Media,
}

impl WallpaperSurface {
    /// Request lifetime is separate from frame ownership. A new selection
    /// may fail while the current video is still completing its GTK handoff.
    pub(crate) fn begin_request(&mut self, announce: bool) -> u64 {
        self.announce_request = Some(announce);
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    /// Return whether to announce the selected path, once for the newest
    /// request only. A rejected or duplicate older result has no effect.
    pub(crate) fn finish_request(&mut self, request: u64) -> Option<bool> {
        if request != self.request_id {
            return None;
        }
        self.announce_request.take()
    }

    /// Local preview sessions have no backend image worker. Serialize
    /// their decodes separately without queueing one full image per click.
    pub(crate) fn preview_budget(&self) -> std::sync::Arc<tokio::sync::Semaphore> {
        std::sync::Arc::clone(&self.preview_budget)
    }

    #[cfg(test)]
    pub(crate) fn request_pending(&self) -> bool {
        self.announce_request.is_some()
    }

    pub(crate) fn media_active(&self) -> bool {
        self.owner == BackdropOwner::Media
    }

    pub fn is_using_procedural(&self) -> bool {
        // A theme tick during frame-safe unmap must not seed a new
        // paintable and thereby invalidate the queued suspension.
        !self.renderer_active() && self.using_procedural.get()
    }

    pub(crate) fn renderer_active(&self) -> bool {
        self.owner != BackdropOwner::Gtk
    }

    pub(crate) fn set_renderer_active(&mut self, active: bool) {
        self.owner = if active {
            self.cancel_pending_map();
            BackdropOwner::Media
        } else {
            BackdropOwner::Gtk
        };
    }

    pub(crate) fn yield_default_to_stage(&mut self, model: &ShellModel) {
        // Startup events may arrive after a local SetWallpaper or while a
        // decoder is pending. A procedural preview can still represent a
        // chosen file, even after a failure or with a disconnected volume.
        let selection = &model.user_state.wallpaper.selection;
        if model.ephemeral
            || model.snapshot.wallpaper_path.is_some()
            || !selection.path.is_empty()
            || selection
                .fallback
                .as_deref()
                .is_some_and(|path| !path.is_empty())
            || self.last_path.is_some()
            || !self.is_using_procedural()
        {
            return;
        }
        self.owner = BackdropOwner::StageDefault;
        self.suspend_for_external();
    }

    pub(crate) fn resume_after_stage(&mut self, theme: &ResolvedTheme) {
        if self.owner != BackdropOwner::StageDefault {
            return;
        }
        self.owner = BackdropOwner::Gtk;
        // Invalidate the previous load_seq even if GTK is still waiting
        // for an idle frame. Restore pixels before mapping the window.
        self.apply_wallpaper(None, theme, false);
        self.window.set_opacity(1.0);
        self.show_outputs();
    }
}
