//! Async persistence and validated `niridesk-wallpaperd` IPC request builders for
//! `"wallpapers-output-assign"`.
//!
//! - **What this file owns**:
//!   - [`build_validated_load_request`] & [`build_validated_fit_request`]: enforce safe connector
//!     names/paths and finite clamped geometry floats before IPC serialization.
//!   - [`save_outputs_state`] & [`notify_daemon_reload`]: shared async helpers reused by single-row
//!     persistence, `Sync All Displays`, and `Independent Shuffle`.
//!   - [`build_persist_outputs_fn`]: returns the per-row [`PersistOutputFn`] closure.
//! - **Explicitly does NOT own**: GTK widget creation or button signal wiring.
//! - **Fault-isolation boundary**: Skips disk/IPC entirely in `read_only_mode`; poisoned output
//!   names/paths are logged (sanitized) and dropped without crashing or forwarding raw controls.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::{
    WallpaperBackendController, WallpaperDisplayPrefs, WallpaperOutputOverride,
    WallpaperSelectionEntry, WallpaperdClient, WallpaperdLoadRequest, WallpaperdSetFitModeRequest,
};
use tokio::sync::Mutex;

use super::super::super::WallpaperDomainShared;
use super::super::helpers::{resolve_playable_path_for_selection, to_wd_fit};
use super::super::output_row::PersistOutputFn;
use super::copy_and_sanitize::{
    ASSIGNMENT_LOG_TOKEN_MAX_CHARS, clamp_finite_f64, format_save_output_error,
    is_safe_output_name, is_safe_wallpaper_path, sanitize_assignment_display_text,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Builds a validated `WallpaperdLoadRequest` with finite clamped geometry floats.
///
/// Returns `None` if `output_name` or `path_str` contains control characters, Unicode Bidi format
/// controls, is empty, or (for `output_name`) has leading/trailing whitespace.
pub(super) fn build_validated_load_request(
    output_name: &str,
    path_str: String,
    eff: &WallpaperDisplayPrefs,
    audio_and_playback: Option<(bool, u8, bool)>,
) -> Option<WallpaperdLoadRequest> {
    if !is_safe_output_name(output_name) || !is_safe_wallpaper_path(&path_str) {
        return None;
    }
    let mut req = WallpaperdLoadRequest::new(path_str);
    req.output = Some(output_name.to_string());
    req.fit_mode = Some(to_wd_fit(eff.fit_mode()));
    req.align_x = Some(clamp_finite_f64(eff.clamped_align_x(), -1.0, 1.0, 0.0));
    req.align_y = Some(clamp_finite_f64(eff.clamped_align_y(), -1.0, 1.0, 0.0));
    req.zoom = Some(clamp_finite_f64(eff.clamped_zoom(), 0.5, 2.5, 1.0));
    req.bg_color = Some(eff.sanitized_bg_hex());
    req.blur_backdrop = Some(eff.blur_backdrop);
    if let Some((finite_playback, volume, muted)) = audio_and_playback {
        req.finite_playback = Some(finite_playback);
        req.volume = Some(volume.min(100));
        req.muted = Some(muted);
    }
    Some(req)
}

/// Builds a validated `WallpaperdSetFitModeRequest` with finite clamped geometry floats.
///
/// Returns `None` if `output_name` fails [`is_safe_output_name`].
pub(super) fn build_validated_fit_request(
    output_name: &str,
    eff: &WallpaperDisplayPrefs,
    finite_playback: bool,
) -> Option<WallpaperdSetFitModeRequest> {
    if !is_safe_output_name(output_name) {
        return None;
    }
    Some(WallpaperdSetFitModeRequest {
        fit_mode: to_wd_fit(eff.fit_mode()),
        align_x: Some(clamp_finite_f64(eff.clamped_align_x(), -1.0, 1.0, 0.0)),
        align_y: Some(clamp_finite_f64(eff.clamped_align_y(), -1.0, 1.0, 0.0)),
        zoom: Some(clamp_finite_f64(eff.clamped_zoom(), 0.5, 2.5, 1.0)),
        bg_color: Some(eff.sanitized_bg_hex()),
        blur_backdrop: Some(eff.blur_backdrop),
        finite_playback: Some(finite_playback),
        output: Some(output_name.to_string()),
    })
}

/// Persists `outputs_snap` under the controller mutex on a blocking worker and returns the live
/// `wallpaperd` socket path without blocking the Tokio async executor thread.
pub(super) async fn save_outputs_state(
    ctrl: &Arc<Mutex<WallpaperBackendController>>,
    outputs_snap: BTreeMap<String, WallpaperOutputOverride>,
) -> Result<PathBuf, String> {
    let mut guard = Arc::clone(ctrl).lock_owned().await;
    tokio::task::spawn_blocking(move || {
        guard.state_mut().outputs = outputs_snap;
        if let Err(err) = guard.save_state() {
            return Err(err.to_string());
        }
        Ok(guard.wallpaperd_socket_path().to_path_buf())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Best-effort bounded notification asking `niridesk-shell` to reload the wallpaper display.
pub(super) async fn notify_daemon_reload(sock: &Path) {
    let _ = tokio::time::timeout(
        Duration::from_millis(800),
        IpcClient::send_oneshot(sock, DaemonRequest::WallpaperReloadDisplay),
    )
    .await;
}

/// Creates the per-output persistence callback passed to each `output_row`.
pub(super) fn build_persist_outputs_fn(
    runtime: &StudioRuntime,
    shared: &WallpaperDomainShared,
    primary_name: &Rc<RefCell<Option<String>>>,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> PersistOutputFn {
    let rt = runtime.clone();
    let sh = shared.clone();
    let prim_ref = Rc::clone(primary_name);
    let coord_o = coord.clone();
    Rc::new(
        move |output_name: String,
              pinned_sel: Option<WallpaperSelectionEntry>,
              reload_all: bool| {
            if rt.read_only_mode {
                return;
            }
            let (outputs_snap, full_state_snap, is_primary) = {
                let g = sh.wp_state.borrow();
                let is_p = prim_ref
                    .borrow()
                    .as_deref()
                    .is_none_or(|p| p == output_name);
                (g.outputs.clone(), g.clone(), is_p)
            };
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            let lib_items = sh.library_items.borrow().clone();
            let coord_p = coord_o.clone();
            coord_o.spawn_scoped(
                &rt,
                async move {
                    let wd_sock = save_outputs_state(&ctrl, outputs_snap).await?;

                    // Push live per-output update to `niridesk-wallpaperd` if running.
                    let client =
                        WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                    if client.ping().await.is_ok() {
                        let safe_out = sanitize_assignment_display_text(
                            &output_name,
                            ASSIGNMENT_LOG_TOKEN_MAX_CHARS,
                        );
                        if let Some(sel) = pinned_sel {
                            let sel_bg = sel.clone();
                            let path_opt = tokio::task::spawn_blocking(move || {
                                resolve_playable_path_for_selection(&sel_bg, &lib_items)
                            })
                            .await
                            .unwrap_or_else(|err| {
                                tracing::warn!(%err, output = %safe_out, "wallpaper path resolve task failed");
                                None
                            });
                            if let Some(path_str) = path_opt {
                                let eff = full_state_snap.effective_display_for_output(
                                    Some(&sel.path),
                                    Some(&output_name),
                                );
                                let audio = (
                                    full_state_snap.playlist.is_finite_playback(),
                                    full_state_snap.audio.volume,
                                    full_state_snap.audio.muted,
                                );
                                if let Some(req) = build_validated_load_request(
                                    &output_name,
                                    path_str,
                                    &eff,
                                    Some(audio),
                                ) {
                                    if let Err(err) = client.load(req).await {
                                        tracing::warn!(%err, output = %safe_out, "wallpaperd load failed");
                                    }
                                } else {
                                    tracing::warn!(output = %safe_out, "skipped wallpaperd load due to invalid output or path");
                                }
                            }
                        } else {
                            let eff_sel = full_state_snap
                                .effective_selection_for_output(Some(&output_name));
                            let eff = full_state_snap.effective_display_for_output(
                                eff_sel.map(|s| s.path.as_str()),
                                Some(&output_name),
                            );
                            if let Some(req) = build_validated_fit_request(
                                &output_name,
                                &eff,
                                full_state_snap.playlist.is_finite_playback(),
                            ) {
                                if let Err(err) = client.set_fit_mode(req).await {
                                    tracing::warn!(%err, output = %safe_out, "wallpaperd set_fit_mode failed");
                                }
                            } else {
                                tracing::warn!(output = %safe_out, "skipped wallpaperd set_fit_mode due to invalid output name");
                            }
                            if reload_all
                                && let Some(global_sel) = full_state_snap.selection.as_ref()
                            {
                                let sel_bg = global_sel.clone();
                                let path_opt = tokio::task::spawn_blocking(move || {
                                    resolve_playable_path_for_selection(&sel_bg, &lib_items)
                                })
                                .await
                                .unwrap_or_else(|err| {
                                    tracing::warn!(%err, output = %safe_out, "wallpaper reload path resolve task failed");
                                    None
                                });
                                if let Some(path_str) = path_opt {
                                    let audio = (
                                        full_state_snap.playlist.is_finite_playback(),
                                        full_state_snap.audio.volume,
                                        full_state_snap.audio.muted,
                                    );
                                    if let Some(req) = build_validated_load_request(
                                        &output_name,
                                        path_str,
                                        &eff,
                                        Some(audio),
                                    ) {
                                        if let Err(err) = client.load(req).await {
                                            tracing::warn!(%err, output = %safe_out, "wallpaperd reload load failed");
                                        }
                                    } else {
                                        tracing::warn!(output = %safe_out, "skipped wallpaperd reload load due to invalid output or path");
                                    }
                                }
                            }
                        }
                    }

                    if is_primary || reload_all {
                        notify_daemon_reload(&sock).await;
                    }
                    Ok::<(), String>(())
                },
                move |res| {
                    if let Err(err) = res {
                        let msg = format_save_output_error(&err, loc);
                        coord_p.toast(&msg);
                    }
                },
            );
        },
    )
}
