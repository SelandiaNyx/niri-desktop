//! Keep the last committed player and its display settings until every target
//! has presented the candidate. The GL snapshot lives on the same output.
//! Rollback never reopens a path which may have changed in the meantime.

use crate::daemon::{WaylandOutputState, apply_layer_to_output};
use crate::fit::FitDisplayOptions;
use crate::ipc::{LoadRequest, OutputStatus};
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
    pub(super) fn capture(out: &mut WaylandOutputState) -> Option<Self> {
        // There is only one backup FBO. Do not overwrite an unfinished
        // transition or try to turn a partially rendered frame into a backup.
        let renderer = out.renderer.as_ref()?;
        if out.crossfade.uses_previous_snapshot()
            || (out.active_path.is_some() && !renderer.has_curr_frame())
        {
            return None;
        }
        let status = out.to_status();
        if let Some(player) = out.mpv.as_mut() {
            player.set_paused(true).ok()?;
        }
        // A new player per preparation isolates even two successive loads
        // of the same filename. No late event from the old player can satisfy
        // the candidate receipt.
        out.frame_callback = None;
        out.frame_ready = true;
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

    pub(super) fn restore(self, out: &mut WaylandOutputState, egl: &mut EglState) {
        let candidate = out.mpv.take();
        out.release_player(candidate, egl);
        if let Some(renderer) = out.renderer.as_mut() {
            renderer.discard_prepared_frame();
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
        out.frame_callback = None;
        out.frame_ready = true;
        out.needs_redraw = true;
        if let Some(player) = out.mpv.as_mut() {
            let _ = player.set_paused(out.paused);
        }
    }

    /// Release the original playback controls only at commit. If either
    /// command fails to queue, all the candidate players will be discarded.
    pub(super) fn activate(&self, out: &mut WaylandOutputState, load: &LoadRequest) -> bool {
        let Some(player) = out.mpv.as_mut() else {
            return false;
        };
        out.paused = load.paused.unwrap_or(self.status.paused);
        out.muted = load.muted.unwrap_or(self.status.muted);
        player.set_audio(out.muted, out.volume).is_ok() && player.set_paused(out.paused).is_ok()
    }

    pub(super) fn commit(
        self,
        out: &mut WaylandOutputState,
        egl: &mut EglState,
        load: &LoadRequest,
    ) {
        out.release_player(self.previous, egl);
        if let Some(layer) = load.layer {
            apply_layer_to_output(out, layer);
        }
        out.fallback_image = load.fallback_image.clone();
        out.needs_redraw = true;
    }
}
