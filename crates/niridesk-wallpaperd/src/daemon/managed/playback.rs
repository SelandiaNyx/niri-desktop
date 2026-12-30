//! Per-output evidence for a fresh image or libmpv load. File acceptance or
//! dimensions alone cannot confirm a visible video. Require an actual frame,
//! EGL swap and the matching compositor callback. That callback is a surface
//! handoff signal, not a guarantee of physical scanout.

use std::time::Instant;

use wayland_client::QueueHandle;

use crate::daemon::{DaemonApp, WaylandOutputState};
use crate::mpv_player::MpvEvent;
use crate::renderer::EglState;

#[derive(Default)]
pub(super) struct Receipt {
    loaded: bool,
    decoded: bool,
    waiting: bool,
    displayed: bool,
}

impl Receipt {
    pub(super) fn decoded(&self) -> bool {
        self.decoded
    }

    /// This is called only after a complete decode, checked texture upload
    /// and successful static fit pass into the current presentation FBO.
    pub(super) fn note_image(&mut self) {
        self.loaded = true;
        self.decoded = true;
    }

    pub(super) fn submitted(&self) -> bool {
        self.waiting || self.displayed
    }

    pub(super) fn displayed(&self) -> bool {
        self.displayed
    }

    pub(super) fn frame_done(&mut self) {
        // The Wayland dispatcher already matched the exact callback proxy.
        // During the initial zero-mix frame, only the previous source is visible.
        self.displayed |= std::mem::take(&mut self.waiting);
    }

    pub(super) fn observe(&mut self, event: MpvEvent, expected: &str) -> Result<(), ()> {
        match event {
            MpvEvent::FileLoaded { path } if !self.loaded && path.as_deref() == Some(expected) => {
                self.loaded = true;
            }
            MpvEvent::FileLoaded { .. }
            | MpvEvent::Shutdown
            | MpvEvent::EndFileError { .. }
            | MpvEvent::EndFileEof { .. } => return Err(()),
            MpvEvent::VideoReconfig { .. }
            | MpvEvent::PlaybackRestart
            | MpvEvent::HwdecChanged(_) => {}
        }
        Ok(())
    }

    pub(super) fn decode(
        &mut self,
        out: &mut WaylandOutputState,
        egl: &mut EglState,
        path: &str,
    ) -> Result<(), ()> {
        let (pw, ph, _) = out.physical_geometry();
        let player = out.mpv.as_mut().ok_or(())?;
        if player.current_path() != Some(path) || !player.has_render_context() {
            return Err(());
        }
        for event in player.poll_events() {
            self.observe(event, path)?;
        }
        if self.decoded || !self.loaded {
            return Ok(());
        }
        let Some((w, h)) = player.video_dims().filter(|(w, h)| *w > 0 && *h > 0) else {
            return Ok(());
        };
        if out.media_dims != Some((w, h)) {
            out.media_dims = Some((w, h));
            out.effective_fit_mode = player
                .apply_display_options(&out.display, Some((pw, ph)))
                .unwrap_or(out.effective_fit_mode);
        }
        // Never force a redraw here. An empty FBO counts as a successful
        // forced render before the first MPV_RENDER_UPDATE_FRAME.
        let renderer = out.renderer.as_mut().ok_or(())?;
        let _ = player.take_render_update_pending();
        if renderer
            .render_mpv_into_curr(egl, player, false)
            .map_err(|_| ())?
        {
            if !player.has_rendered_frame_for_current() || !renderer.can_present_frame(egl) {
                return Err(());
            }
            self.note_decode();
        }
        Ok(())
    }

    pub(super) fn present(
        &mut self,
        key: u32,
        out: &mut WaylandOutputState,
        egl: &mut EglState,
        qh: &QueueHandle<DaemonApp>,
        now: Instant,
    ) -> Result<(), ()> {
        if self.displayed || out.frames.pending() {
            return Ok(());
        }
        out.apply_surface_scale_state();
        let renderer = out.renderer.as_mut().ok_or(())?;
        if !self.decoded || !renderer.can_present_frame(egl) {
            return Err(());
        }
        if !out.frames.request_receipt(|| out.wl_surface.frame(qh, key)) {
            return Ok(());
        }
        out.crossfade.notify_first_frame_ready(now);
        let mix = out.crossfade.sample(now);
        renderer
            .present(egl, mix, out.display.bg_rgb_f32(), out.mpv.as_ref())
            .map_err(|_| ())?;
        self.swapped(mix);
        if out.mpv.is_none() && !renderer.pass_succeeded(egl) {
            return Err(());
        }
        Ok(())
    }

    pub(super) fn note_decode(&mut self) {
        self.decoded = self.loaded;
    }

    pub(super) fn swapped(&mut self, mix: f32) {
        self.waiting = self.loaded && self.decoded && mix > 0.0;
    }
}
