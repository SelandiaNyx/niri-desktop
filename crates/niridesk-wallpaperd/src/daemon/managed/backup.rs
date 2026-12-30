//! Keep the last committed player and its display settings until every target
//! has presented the candidate. The GL snapshot lives on the same output.
//! Rollback never reopens a path which may have changed in the meantime.

use crate::daemon::{WaylandOutputState, apply_layer_to_output};
use crate::fit::FitDisplayOptions;
use crate::ipc::{LoadRequest, MediaKind, OutputStatus};
use crate::mpv_player::MpvPlayer;
use crate::renderer::EglState;

pub(super) struct Backup {
    pub(super) status: OutputStatus,
    previous: Option<MpvPlayer>,
    display: FitDisplayOptions,
    fallback_image: Option<String>,
    at_eof: bool,
    color_sampled: bool,
    pending_initial_load: bool,
}

impl Backup {
    pub(super) fn available(out: &WaylandOutputState) -> bool {
        // Check all surfaces before pausing a single player. A previous
        // transition still using its backup FBO is busy, not a decode error.
        !out.crossfade.uses_previous_snapshot()
            && out
                .renderer
                .as_ref()
                .is_some_and(|renderer| out.active_path.is_none() || renderer.has_curr_frame())
    }

    pub(super) fn capture(out: &mut WaylandOutputState) -> Option<Self> {
        if !Self::available(out) {
            return None;
        }
        let status = out.to_status();
        if let Some(player) = out.mpv.as_mut()
            && player.set_paused(true).is_err()
        {
            let _ = player.set_paused(status.paused);
            return None;
        }
        if !out
            .renderer
            .as_mut()?
            .hold_texture(out.media_kind == Some(MediaKind::Image))
        {
            if let Some(player) = out.mpv.as_mut() {
                let _ = player.set_paused(status.paused);
            }
            return None;
        }
        // A new player per preparation isolates even two successive loads
        // of the same filename. No late event from the old player can satisfy
        // the candidate receipt. Keep any old callback for pacing until
        // the compositor permits a new swap on this surface.
        Some(Self {
            status,
            previous: out.mpv.take(),
            display: out.display.clone(),
            fallback_image: out.fallback_image.clone(),
            at_eof: out.at_eof,
            color_sampled: out.color_sampled_for_current,
            pending_initial_load: out.pending_initial_load,
        })
    }

    pub(super) fn restore(self, out: &mut WaylandOutputState, egl: &mut EglState, submitted: bool) {
        let candidate = out.mpv.take();
        out.release_player(candidate, egl);
        if let Some(renderer) = out.renderer.as_mut() {
            renderer.finish_texture(egl, false);
            if self.status.active_path.is_some() {
                renderer.discard_prepared_frame();
            } else {
                renderer.discard_uninstalled_frame();
            }
        }
        if self.status.active_path.is_none() && submitted {
            out.withdraw_candidate();
        }
        let old = self.status;
        out.mpv = self.previous;
        out.display = self.display;
        out.active_path = old.active_path;
        out.fallback_image = self.fallback_image;
        out.media_kind = old.media_kind;
        out.media_dims = old.media_width.zip(old.media_height);
        out.effective_fit_mode = old.effective_fit_mode;
        out.paused = old.paused;
        out.muted = old.muted;
        out.volume = old.volume;
        out.speed = old.speed;
        out.finite_playback = old.finite_playback;
        out.requested_hwdec = old.requested_hwdec;
        out.at_eof = self.at_eof;
        out.color_sampled_for_current = self.color_sampled;
        out.pending_initial_load = self.pending_initial_load;
        out.crossfade.cancel();
        out.frames.rollback(out.active_path.is_some());
        out.needs_redraw = true;
        if let Some(player) = out.mpv.as_mut() {
            let _ = player.set_paused(out.paused);
        }
    }

    /// Release the original playback controls only at commit. If either
    /// command fails to queue, all the candidate players will be discarded.
    pub(super) fn activate(
        &self,
        out: &mut WaylandOutputState,
        load: &LoadRequest,
        audible: bool,
    ) -> bool {
        if out.media_kind == Some(MediaKind::Image) {
            out.paused = false;
            out.muted = true;
            return out.mpv.is_none();
        }
        let Some(player) = out.mpv.as_mut() else {
            return false;
        };
        out.paused = load.paused.unwrap_or(self.status.paused);
        out.muted = !audible || load.muted.unwrap_or(self.status.muted);
        player.set_audio(out.muted, out.volume).is_ok() && player.set_paused(out.paused).is_ok()
    }

    pub(super) fn commit(
        self,
        out: &mut WaylandOutputState,
        egl: &mut EglState,
        load: &LoadRequest,
    ) {
        out.release_player(self.previous, egl);
        if let Some(renderer) = out.renderer.as_mut() {
            renderer.finish_texture(egl, true);
        }
        if let Some(layer) = load.layer {
            apply_layer_to_output(out, layer);
        }
        out.fallback_image = load.fallback_image.clone();
        out.needs_redraw = true;
    }
}
