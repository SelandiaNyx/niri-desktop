//! `DaemonApp` mpv event pumping, EGL/GLES frame rendering, poll timeout, and teardown logic.

use std::path::Path;
use std::time::Instant;

use wayland_client::{Proxy, QueueHandle};

use crate::image_decode::{MediaKind, classify_media_path, decode_static_image};
use crate::ipc::{LoadRequest, WallpaperEvent};
use crate::mpv_player::{MpvEvent, MpvPlayer};

use super::DaemonApp;

impl DaemonApp {
    /// Poll all per-output `libmpv` event queues non-blockingly and translate `MPV_EVENT_END_FILE`
    /// (`MPV_END_FILE_REASON_EOF`), dimension reconfigs, and fallback error recovery.
    pub(super) fn process_mpv_events(&mut self) {
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        let mut fallback_loads: Vec<(u32, String)> = Vec::new();

        for key in keys {
            if self.reserved(key) {
                continue;
            }
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            let events = match out.mpv.as_mut() {
                Some(mpv) => mpv.poll_events(),
                None => continue,
            };

            let (pw, ph, _) = out.physical_geometry();
            for ev in events {
                match ev {
                    MpvEvent::FileLoaded { path } => {
                        let dims = out.mpv.as_ref().and_then(MpvPlayer::video_dims);
                        if let Some((w, h)) = dims {
                            out.media_dims = Some((w, h));
                        }
                        if let Some(p) = path {
                            let (w, h) = out.media_dims.unwrap_or((0, 0));
                            let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                                output: out.output_name.clone(),
                                path: p,
                                kind: MediaKind::Video,
                                width: w,
                                height: h,
                            });
                        }
                    }
                    MpvEvent::VideoReconfig { width, height } => {
                        if let (Some(w), Some(h)) = (width, height) {
                            out.media_dims = Some((w, h));
                            if let Some(ref mut mpv) = out.mpv {
                                out.effective_fit_mode = mpv
                                    .apply_display_options(&out.display, Some((pw, ph)))
                                    .unwrap_or(out.effective_fit_mode);
                            }
                            out.needs_redraw = true;
                        }
                    }
                    MpvEvent::PlaybackRestart => {
                        out.needs_redraw = true;
                    }
                    MpvEvent::EndFileEof { path } => {
                        // Last decoded frame stays pinned in `curr_target` FBO (zero black flash!).
                        out.at_eof = true;
                        let eof_path = path
                            .or_else(|| out.active_path.clone())
                            .unwrap_or_default();
                        tracing::info!(
                            "video EOF on output={} path={}",
                            out.output_name,
                            eof_path
                        );
                        let _ = self.event_tx.send(WallpaperEvent::VideoEof {
                            output: out.output_name.clone(),
                            path: eof_path,
                        });
                    }
                    MpvEvent::EndFileError { path, error } => {
                        let err_path = path
                            .or_else(|| out.active_path.clone())
                            .unwrap_or_default();
                        tracing::warn!(
                            "libmpv playback error on output={} path={}: {}",
                            out.output_name,
                            err_path,
                            error
                        );
                        let _ = self.event_tx.send(WallpaperEvent::MediaError {
                            output: out.output_name.clone(),
                            path: err_path,
                            error,
                        });
                        if let Some(ref fallback) = out.fallback_image
                            && Path::new(fallback).is_file()
                        {
                            fallback_loads.push((key, fallback.clone()));
                        } else if let Some(ref mut rend) = out.renderer {
                            rend.rollback_snapshot_on_error();
                            out.crossfade.cancel();
                            out.needs_redraw = true;
                        }
                    }
                    MpvEvent::HwdecChanged(hw) => {
                        tracing::debug!(
                            "output={} active hwdec={:?}",
                            out.output_name,
                            hw
                        );
                    }
                    MpvEvent::Shutdown => {}
                }
            }
        }

        for (key, fb_path) in fallback_loads {
            if let Ok(img) = decode_static_image(Path::new(&fb_path)) {
                let mut req = LoadRequest::new(fb_path);
                req.crossfade_ms = Some(self.config.default_crossfade_ms);
                let _ = self.apply_load_to_output(key, &req, MediaKind::Image, Some(&img));
            }
        }
    }

    /// Render any outputs with pending frames, active video updates, or active 300ms crossfades.
    ///
    /// When an output is paused (or displaying a settled static image) and not crossfading,
    /// NO frame callbacks are requested, keeping CPU/GPU utilization near 0%.
    pub(super) fn render_ready_outputs(&mut self, qh: &QueueHandle<Self>) {
        // Trigger initial wallpaper load on freshly configured outputs.
        if let Some(default_req) = self.default_media.clone() {
            let pending_keys: Vec<u32> = self
                .outputs
                .iter()
                .filter(|(_, o)| o.configured && o.pending_initial_load)
                .map(|(&k, _)| k)
                .collect();
            if !pending_keys.is_empty() {
                let kind = classify_media_path(Path::new(&default_req.path));
                let decoded = if kind == MediaKind::Image {
                    decode_static_image(Path::new(&default_req.path)).ok()
                } else {
                    None
                };
                for key in pending_keys {
                    let _ =
                        self.apply_load_to_output(key, &default_req, kind, decoded.as_ref());
                }
            }
        }

        let now = Instant::now();
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for key in keys {
            if self.reserved(key) {
                continue;
            }
            let Some(out) = self.outputs.get_mut(&key) else {
                continue;
            };
            if (self.managed.is_some() && out.active_path.is_none())
                || !out.configured
                || out.closed
                || !out.frame_ready
            {
                continue;
            }

            let mpv_wants_update = out.mpv.as_ref().is_some_and(|m| {
                (!out.paused || out.crossfade.uses_previous_snapshot())
                    && !out.at_eof
                    && m.take_render_update_pending()
            });
            let animating_crossfade = out.crossfade.is_animating();

            if !out.needs_redraw && !mpv_wants_update && !animating_crossfade {
                continue;
            }

            if out.renderer.is_none() {
                continue;
            }
            out.apply_surface_scale_state();

            let mut mpv_swapped = false;
            if let (Some(rend), Some(mpv)) = (out.renderer.as_mut(), out.mpv.as_mut())
                && !out.at_eof
            {
                // Initialize mpv render context lazily if output configured after Load.
                if !mpv.has_render_context()
                    // SAFETY: `rend.egl_surface()` is a valid live `EGLSurface` owned by `out`.
                    && unsafe { self.egl.make_current(rend.egl_surface()) }.is_ok()
                {
                    // SAFETY: EGL context is current.
                    let _ = unsafe {
                        mpv.init_opengl_render_context(
                            self.egl.wl_display_ptr(),
                            self.egl.gles_dl_handle(),
                        )
                    };
                }

                let force = out.needs_redraw && !out.crossfade.uses_previous_snapshot();
                if (!out.paused || force || out.crossfade.uses_previous_snapshot())
                    && let Ok(rendered) = rend.render_mpv_into_curr(&mut self.egl, mpv, force)
                    && rendered
                {
                    mpv_swapped = true;
                    if mpv.has_rendered_frame_for_current() {
                        out.crossfade.notify_first_frame_ready(now);
                        if !out.color_sampled_for_current {
                            out.color_sampled_for_current = true;
                            if let Some(rgba) = rend.sample_curr_target_rgba(
                                &mut self.egl,
                                niridesk_design::SAMPLE_WIDTH as i32,
                                niridesk_design::SAMPLE_HEIGHT as i32,
                            ) {
                                let frame =
                                    crate::color_sample::sample_video_first_frame_color_field(
                                        &rgba,
                                    );
                                let _ = self.event_tx.send(
                                    crate::color_sample::frame_to_color_field_event(
                                        out.output_name.clone(),
                                        out.active_path.clone().unwrap_or_default(),
                                        &frame,
                                        true,
                                    ),
                                );
                            }
                        }
                    }
                }
            }

            let mix = out.crossfade.sample(now);
            let bg_rgb = out.display.bg_rgb_f32();

            // Request the next compositor frame callback ONLY if we still have ongoing animation
            // (active crossfade or unpaused video playback); paused/static surfaces stay idle at 0%!
            let keep_ticking = out.crossfade.is_animating()
                || (out.media_kind == Some(MediaKind::Video) && !out.paused && !out.at_eof);
            if keep_ticking {
                let cb = out.wl_surface.frame(qh, key);
                out.frame_callback = Some(cb);
                out.frame_ready = false;
            } else {
                out.frame_ready = true;
            }

            let swap_mpv = if mpv_swapped { out.mpv.as_ref() } else { None };
            if let Some(ref mut rend) = out.renderer {
                if let Err(err) = rend.present(&mut self.egl, mix, bg_rgb, swap_mpv) {
                    tracing::warn!("present failed on output {}: {err}", out.output_name);
                }
                if !out.crossfade.uses_previous_snapshot() && rend.has_prev_target() {
                    rend.release_previous_target(&mut self.egl);
                }
            }
            out.needs_redraw = false;
        }
    }

    pub(super) fn compute_poll_timeout_ms(&self) -> i32 {
        // Active crossfades tick via compositor frame callbacks, with a 16ms safety ceiling
        // in case a compositor throttles hidden background callbacks.
        if self
            .outputs
            .iter()
            .any(|(&key, o)| !self.reserved(key) && o.crossfade.is_animating())
        {
            return 16;
        }
        // If any unpaused video has a pending mpv callback/event already queued, return immediately.
        if self.outputs.iter().any(|(&key, o)| {
            !self.reserved(key)
                && o.frame_ready
                && !o.paused
                && o.mpv.as_ref().is_some_and(MpvPlayer::has_pending_work)
        }) {
            return 0;
        }
        // Completely idle (paused or static settled image): block indefinitely until Wayland/IPC/mpv wakes us!
        -1
    }

    pub(super) fn teardown_all(&mut self) {
        self.cancel_reservation(false);
        let keys: Vec<u32> = self.outputs.keys().copied().collect();
        for key in keys {
            if let Some(mut out) = self.outputs.remove(&key) {
                out.teardown(&mut self.egl);
            }
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
        }
        self.egl.destroy_programs_if_current();
    }
}
