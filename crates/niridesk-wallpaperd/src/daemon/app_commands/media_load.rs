//! Media path / `hwdec` / crossfade validators and static/video loading onto Wayland outputs
//! for `daemon::app_commands`.

use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use super::DaemonApp;
use super::controls::apply_sanitized_display_options;
use crate::daemon::{apply_layer_to_output, is_bidi_format_char};
use crate::fit::{WallpaperFitMode, resolve_effective_fit_mode};
use crate::image_decode::{MediaKind, classify_media_path, decode_static_image};
use crate::ipc::{IpcResponse, LoadRequest, WallpaperEvent, normalize_output_target};
use crate::mpv_player::{MpvInitConfig, MpvPlayer};

pub(super) const MAX_MEDIA_PATH_BYTES: usize = 4096;
pub(super) const MAX_CROSSFADE_MS: u64 = 5_000;

pub(in crate::daemon) fn validate_wallpaper_media_path(raw: &str) -> Result<(), &'static str> {
    if raw.len() > MAX_MEDIA_PATH_BYTES {
        return Err("wallpaper path exceeds 4096 bytes");
    }
    if raw
        .chars()
        .any(|c| c == '\0' || c.is_control() || is_bidi_format_char(c))
    {
        return Err("wallpaper path must contain no NUL, control, or Bidi format characters");
    }
    if raw.trim().is_empty() {
        return Err("wallpaper path must be non-empty");
    }
    // Reject `..` traversal components while permitting filenames that merely contain `..`
    // (e.g., `sky..2.mp4`), since `Path::components()` splits strictly on path separators.
    if Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("wallpaper path must not contain parent directory (..) traversal segments");
    }
    Ok(())
}

pub(super) fn sanitize_hwdec_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b',' | b'-' | b'+'))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

pub(super) fn clamp_crossfade_ms(ms: u64) -> u64 {
    ms.min(MAX_CROSSFADE_MS)
}

impl DaemonApp {
    pub(super) fn handle_load(&mut self, load: LoadRequest) -> IpcResponse {
        if let Err(msg) = validate_wallpaper_media_path(&load.path) {
            return IpcResponse::Error {
                message: msg.to_string(),
            };
        }
        if let Some(ref fb) = load.fallback_image
            && let Err(msg) = validate_wallpaper_media_path(fb)
        {
            return IpcResponse::Error {
                message: msg.to_string(),
            };
        }

        let path = PathBuf::from(&load.path);
        if !path.is_file() {
            return IpcResponse::Error {
                message: format!("wallpaper file does not exist: {}", load.path),
            };
        }

        if normalize_output_target(load.output.as_deref()).is_none() {
            self.default_media = Some(load.clone());
        }

        let keys = self.matching_output_keys(load.output.as_deref());
        if keys.is_empty() {
            return IpcResponse::Ok {
                message: format!("queued '{}' for next configured output", load.path),
            };
        }

        let kind = classify_media_path(&path);
        let decoded_image = if kind == MediaKind::Image {
            match decode_static_image(&path) {
                Ok(img) => Some(img),
                Err(err) => {
                    return IpcResponse::Error {
                        message: err.to_string(),
                    };
                }
            }
        } else {
            None
        };

        let mut loaded_count = 0_usize;
        let mut last_err: Option<String> = None;
        for key in keys {
            match self.apply_load_to_output(key, &load, kind, decoded_image.as_ref()) {
                Ok(()) => loaded_count += 1,
                Err(err) => last_err = Some(err),
            }
        }

        if loaded_count == 0
            && let Some(err) = last_err
        {
            IpcResponse::Error { message: err }
        } else {
            IpcResponse::Ok {
                message: format!("loaded '{}' onto {loaded_count} output(s)", load.path),
            }
        }
    }

    pub(in crate::daemon) fn apply_load_to_output(
        &mut self,
        key: u32,
        load: &LoadRequest,
        kind: MediaKind,
        decoded_image: Option<&crate::image_decode::DecodedImage>,
    ) -> Result<(), String> {
        let Some(out) = self.outputs.get_mut(&key) else {
            return Err("output no longer exists".to_string());
        };

        apply_sanitized_display_options(
            &mut out.display,
            load.fit_mode,
            load.align_x,
            load.align_y,
            load.zoom,
            load.bg_color.as_deref(),
            load.blur_backdrop,
        );
        if let Some(finite) = load.finite_playback {
            out.finite_playback = finite;
        }
        if let Some(paused) = load.paused {
            out.paused = paused;
        }
        if let Some(muted) = load.muted {
            out.muted = muted;
        }
        if let Some(vol) = load.volume {
            out.volume = vol.min(100);
        }
        if let Some(speed) = load.speed
            && speed.is_finite()
        {
            out.speed = speed.clamp(0.25, 4.0);
        }
        if let Some(ref hw) = load.hwdec
            && let Some(clean) = sanitize_hwdec_token(hw)
        {
            out.requested_hwdec = clean;
        }
        if let Some(layer) = load.layer {
            apply_layer_to_output(out, layer);
        }
        out.fallback_image = load
            .fallback_image
            .as_deref()
            .filter(|fb| validate_wallpaper_media_path(fb).is_ok())
            .map(ToOwned::to_owned);

        let crossfade_ms = clamp_crossfade_ms(
            load.crossfade_ms
                .unwrap_or(self.config.default_crossfade_ms),
        );
        let (pw, ph, _) = out.physical_geometry();

        // Capture snapshot of currently displayed frame before replacing so there is NEVER a black flash.
        let had_prev = if let Some(ref mut rend) = out.renderer {
            if self.managed.is_some() {
                let had = rend
                    .snapshot_current_to_previous(&mut self.egl)
                    .map_err(|_| "could not protect previous frame".to_string())?;
                if out.active_path.is_some() && !had {
                    return Err("previous frame unavailable".to_string());
                }
                had
            } else {
                rend.snapshot_current_to_previous(&mut self.egl)
                    .unwrap_or(false)
            }
        } else {
            false
        };

        out.active_path = Some(load.path.clone());
        out.media_kind = Some(kind);
        out.at_eof = false;
        out.pending_initial_load = false;
        out.color_sampled_for_current = false;

        match kind {
            MediaKind::Image => {
                // Stop & destroy any libmpv player when showing a static image (0 background threads!).
                if let Some(mut mpv) = out.mpv.take() {
                    if let Some(ref rend) = out.renderer
                        // SAFETY: `rend.egl_surface()` is a valid live `EGLSurface` owned by `out`.
                        && unsafe { self.egl.make_current(rend.egl_surface()) }.is_ok()
                    {
                        // SAFETY: EGL context is current.
                        unsafe { mpv.free_render_context() };
                    }
                    drop(mpv);
                }
                let Some(img) = decoded_image else {
                    if let Some(ref mut rend) = out.renderer {
                        rend.rollback_snapshot_on_error();
                    }
                    return Err("missing decoded image payload".to_string());
                };
                out.media_dims = Some((img.width, img.height));
                out.effective_fit_mode = resolve_effective_fit_mode(
                    out.display.fit_mode,
                    out.media_dims,
                    Some((pw, ph)),
                );
                if let Some(ref mut rend) = out.renderer {
                    if let Err(err) = rend.upload_static_image(&mut self.egl, img) {
                        rend.rollback_snapshot_on_error();
                        return Err(err.to_string());
                    }
                    if let Err(err) = rend.render_static_into_curr(&mut self.egl, &out.display) {
                        rend.rollback_snapshot_on_error();
                        return Err(err.to_string());
                    }
                }
                if had_prev && crossfade_ms > 0 {
                    out.crossfade.begin_blend(Instant::now(), crossfade_ms);
                } else {
                    out.crossfade.cancel();
                }
                out.needs_redraw = true;
                let _ = self.event_tx.send(WallpaperEvent::MediaLoaded {
                    output: out.output_name.clone(),
                    path: load.path.clone(),
                    kind: MediaKind::Image,
                    width: img.width,
                    height: img.height,
                });
                let frame = crate::color_sample::sample_static_image_color_field(
                    Path::new(&load.path),
                    img,
                );
                out.color_sampled_for_current = true;
                let _ = self.event_tx.send(crate::color_sample::frame_to_color_field_event(
                    out.output_name.clone(),
                    load.path.clone(),
                    &frame,
                    true,
                ));
                Ok(())
            }
            MediaKind::Video => {
                if let Some(ref mut rend) = out.renderer {
                    rend.clear_static_texture(&mut self.egl);
                }

                // Lazily create `MpvPlayer` + OpenGL render context on this output's EGL context.
                if out.mpv.is_none() {
                    let init_cfg = MpvInitConfig {
                        hwdec: out.requested_hwdec.clone(),
                        headless_audio_null: false,
                        muted: out.muted,
                        volume: out.volume,
                        speed: out.speed,
                        finite_playback: out.finite_playback,
                    };
                    let mut mpv = MpvPlayer::new(&init_cfg, Some(self.wakeup_write_fd))
                        .map_err(|e| e.to_string())?;
                    if let Some(ref mut rend) = out.renderer {
                        let egl_surface = rend.egl_surface();
                        // SAFETY: `egl_surface` is a valid live EGLSurface owned by `out`.
                        if let Err(err) = unsafe { self.egl.make_current(egl_surface) } {
                            rend.rollback_snapshot_on_error();
                            return Err(err.to_string());
                        }
                        // SAFETY: EGL context is current and `wl_display_ptr` lives for daemon lifetime.
                        if let Err(err) = unsafe {
                            mpv.init_opengl_render_context(
                                self.egl.wl_display_ptr(),
                                self.egl.gles_dl_handle(),
                            )
                        } {
                            rend.rollback_snapshot_on_error();
                            return Err(err.to_string());
                        }
                    }
                    out.mpv = Some(mpv);
                }

                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_hwdec(&out.requested_hwdec);
                    let _ = mpv.set_finite_playback(out.finite_playback);
                    let _ = mpv.set_audio(out.muted, out.volume);
                    let _ = mpv.set_speed(out.speed);
                    let _ = mpv.set_paused(out.paused);
                    out.effective_fit_mode = mpv
                        .apply_display_options(&out.display, Some((pw, ph)))
                        .unwrap_or(WallpaperFitMode::Contain);
                    if let Err(err) = mpv.load_file(&load.path) {
                        if let Some(ref mut rend) = out.renderer {
                            rend.rollback_snapshot_on_error();
                        }
                        return Err(err.to_string());
                    }
                }

                out.media_dims = None;
                if had_prev && crossfade_ms > 0 {
                    // Hold previous snapshot at 100% until mpv delivers frame 1 of the new video!
                    out.crossfade.arm_after_snapshot(crossfade_ms);
                } else {
                    out.crossfade.cancel();
                }
                out.needs_redraw = true;
                Ok(())
            }
        }
    }
}
