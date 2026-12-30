//! Display-option sanitization/clamping and runtime playback/audio/layer IPC handlers for
//! `daemon::app_commands`.

use super::DaemonApp;
use crate::daemon::apply_layer_to_output;
use crate::fit::{
    FitDisplayOptions, WallpaperFitMode, WallpaperLayer, resolve_effective_fit_mode,
    sanitize_bg_hex,
};
use crate::ipc::{
    IpcResponse, MediaKind, SetFitModeRequest, WallpaperEvent, normalize_output_target,
};

/// Apply optional display overrides to `display`, guarding `align_x`/`align_y` (`-1.0..=1.0`)
/// and `zoom` (`0.5..=2.5`) against non-finite or out-of-range values.
pub(super) fn apply_sanitized_display_options(
    display: &mut FitDisplayOptions,
    fit_mode: Option<WallpaperFitMode>,
    align_x: Option<f64>,
    align_y: Option<f64>,
    zoom: Option<f64>,
    bg_color: Option<&str>,
    blur_backdrop: Option<bool>,
) {
    if let Some(mode) = fit_mode {
        display.fit_mode = mode;
    }
    if let Some(ax) = align_x
        && ax.is_finite()
    {
        display.align_x = ax.clamp(-1.0, 1.0);
    }
    if let Some(ay) = align_y
        && ay.is_finite()
    {
        display.align_y = ay.clamp(-1.0, 1.0);
    }
    if let Some(z) = zoom
        && z.is_finite()
        && z > 0.0
    {
        display.zoom = z.clamp(0.5, 2.5);
    }
    if let Some(bg) = bg_color {
        display.bg_color = sanitize_bg_hex(bg);
    }
    if let Some(blur) = blur_backdrop {
        display.blur_backdrop = blur;
    }
}

impl DaemonApp {
    pub(super) fn handle_set_paused(&mut self, paused: bool, output: Option<&str>) -> IpcResponse {
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                if self.managed.is_some()
                    && (out.media_kind != Some(MediaKind::Video) || out.mpv.is_none())
                {
                    continue;
                }
                out.paused = paused;
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_paused(paused);
                }
                if !paused {
                    out.needs_redraw = true;
                }
                let _ = self.event_tx.send(WallpaperEvent::PausedChanged {
                    output: out.output_name.clone(),
                    paused,
                });
            }
        }
        IpcResponse::Ok {
            message: format!("paused={paused}"),
        }
    }

    pub(super) fn handle_set_audio(
        &mut self,
        muted: Option<bool>,
        volume: Option<u8>,
        output: Option<&str>,
    ) -> IpcResponse {
        let keys = self.matching_output_keys(output);
        for key in keys {
            let audio_allowed = self.audio_allowed(key);
            if let Some(out) = self.outputs.get_mut(&key) {
                if let Some(m) = muted {
                    out.muted = m || !audio_allowed;
                }
                if let Some(v) = volume {
                    out.volume = v.min(100);
                }
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_audio(out.muted, out.volume);
                }
            }
        }
        IpcResponse::Ok {
            message: "audio updated".to_string(),
        }
    }

    pub(super) fn handle_set_speed(&mut self, speed: f64, output: Option<&str>) -> IpcResponse {
        let clamped = if speed.is_finite() {
            speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                out.speed = clamped;
                if let Some(ref mut mpv) = out.mpv {
                    let _ = mpv.set_speed(clamped);
                }
            }
        }
        IpcResponse::Ok {
            message: format!("speed={clamped:.2}"),
        }
    }

    pub(super) fn handle_set_fit_mode(&mut self, req: SetFitModeRequest) -> IpcResponse {
        let keys = self.matching_output_keys(req.output.as_deref());
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                apply_sanitized_display_options(
                    &mut out.display,
                    Some(req.fit_mode),
                    req.align_x,
                    req.align_y,
                    req.zoom,
                    req.bg_color.as_deref(),
                    req.blur_backdrop,
                );
                if let Some(finite) = req.finite_playback {
                    out.finite_playback = finite;
                    if let Some(ref mut mpv) = out.mpv {
                        let _ = mpv.set_finite_playback(finite);
                    }
                    // If switched back from finite to looping while parked at EOF, reload cleanly.
                    if !finite
                        && out.at_eof
                        && let Some(ref path) = out.active_path.clone()
                        && let Some(ref mut mpv) = out.mpv
                    {
                        let _ = mpv.load_file(path);
                        out.at_eof = false;
                    }
                }

                let (pw, ph, _) = out.physical_geometry();
                if let Some(ref mut mpv) = out.mpv {
                    out.effective_fit_mode = mpv
                        .apply_display_options(&out.display, Some((pw, ph)))
                        .unwrap_or(WallpaperFitMode::Contain);
                } else {
                    out.effective_fit_mode = resolve_effective_fit_mode(
                        out.display.fit_mode,
                        out.media_dims,
                        Some((pw, ph)),
                    );
                    if let Some(ref mut rend) = out.renderer {
                        let _ = rend.render_static_into_curr(&mut self.egl, &out.display);
                    }
                }
                out.needs_redraw = true;
            }
        }
        IpcResponse::Ok {
            message: format!("fit_mode={}", req.fit_mode.as_str()),
        }
    }

    pub(super) fn handle_set_layer(
        &mut self,
        layer: WallpaperLayer,
        output: Option<&str>,
    ) -> IpcResponse {
        if normalize_output_target(output).is_none() {
            self.config.default_layer = layer;
        }
        let keys = self.matching_output_keys(output);
        for key in keys {
            if let Some(out) = self.outputs.get_mut(&key) {
                apply_layer_to_output(out, layer);
                out.needs_redraw = true;
            }
        }
        IpcResponse::Ok {
            message: format!("layer={}", layer.as_str()),
        }
    }
}
