//! Shell domain pipelines executed on the GTK4 main loop: clipboard SQLite WAL ingestion &
//! desktop app launching, SwayNC notification rule evaluation & drawer/toast sync, mixed-media
//! wallpaper handoff, screen recording/OCR capture feedback, and AI Assistant session streaming.
//!
//! ## What This Module Owns
//! - [`ShellCoordinator::ingest_clipboard_bytes`] & app/clipboard `UiEvent` handlers.
//! - [`ShellCoordinator::ingest_notification`] & notification/D-Bus `UiEvent` handlers.
//! - Wallpaper cycling/apply/display-reload & `WallpaperBackdropUpdated` 650ms external handoff.
//! - MPRIS media, screen recording status, and OCR capture result handling.
//! - AI Assistant Drawer conversation CRUD, workspace config persistence, diagnostics prompt
//!   injection (`format_ai_system_diagnostics`), and SSE/NDJSON stream delta updates.
//!
//! ## What This Module Does NOT Own
//! - Layer-Shell window presentation/deferred unmaps (`surfaces_lifecycle`).
//! - CSS provider compilation (`theme_engine`), IPC framing (`ipc_dispatch`), or Tokio loops.
//!
//! ## Concurrency & Safety Invariants
//! - `ingest_clipboard_bytes` enforces `MAX_CLIPBOARD_BYTES` and filters secret selections
//!   (`x-kde-passwordManagerHint`) before writing SQLite WAL or broadcasting previews.
//! - `ingest_notification` tracks `active_dbus_ext_ids` and `sync_tag_to_ext_id` (capped at 256)
//!   so D-Bus `NotificationClosed` is emitted at most once per notification lifecycle.
//! - `WallpaperBackdropUpdated` verifies both `wallpaper_external_active` and the monotonic
//!   `selandia-wallpaper` unmap sequence before suspending static textures after 650ms.
//! - `active_ai_request_id` drops late `AiStreamStarted`/`AiStreamChunk` events after cancel or
//!   conversation switch.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonEvent, OsdPayload, ShellSurface, SurfaceAction, UiLocale};
use selandia_sys::{
    AiSessionManager, AiStreamEvent, AiWorkspaceConfig, NewNotification, NotificationEvalInput,
    launch_desktop_app,
};
use selandia_wayland::{MAX_CLIPBOARD_BYTES, is_secret_selection};

use super::surfaces_lifecycle::schedule_coalesced_ui_flush;
use super::theme_engine::{ThemeUpdateParams, schedule_deferred_theme_housekeeping};
use super::{MAX_ARCHIVED_NOTIFICATIONS, ShellCoordinator};
use crate::notifications_dbus::{IncomingDbusNotification, OutboundNotificationSignal};
use crate::state::{BackendCommand, OmniMode, ShellModel, UiEvent, now_epoch_ms};
use crate::surfaces::toast::ToastItem;

impl ShellCoordinator {
    /// Ingest a clipboard item into SQLite WAL (ignoring `x-kde-passwordManagerHint` secrets and `>16MiB` blobs).
    pub fn ingest_clipboard_bytes(&mut self, mime_type: String, payload: Vec<u8>) {
        if payload.is_empty() || payload.len() > MAX_CLIPBOARD_BYTES {
            return;
        }
        if is_secret_selection(std::slice::from_ref(&mime_type), Some(&payload)) {
            return;
        }

        let now = now_epoch_ms();
        if let Ok(entry_id) = self.model.store.record_clipboard(&mime_type, &payload, now) {
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
            let preview = if mime_type.starts_with("image/") {
                format!("[{} · {}B]", mime_type, payload.len())
            } else {
                String::from_utf8_lossy(&payload[..payload.len().min(256)])
                    .chars()
                    .filter(|&c| c != '\0')
                    .take(64)
                    .collect()
            };
            let _ = self.event_tx.send(DaemonEvent::ClipboardUpdated {
                entry_id,
                mime_type,
                preview,
            });
            if self.is_omniray_open() && self.omniray.current_mode() == OmniMode::Clipboard {
                self.omniray_clip_dirty = true;
            }
        }
    }

    /// Evaluate SwayNC-compatible `NotificationRuleEngine`, persist non-ignored notifications,
    /// prune excess history, push `DaemonEvent::NotificationAdded`, and display Toast unless muted or DND.
    pub fn ingest_notification(
        &mut self,
        notif: IncomingDbusNotification,
        assigned_ext_id: u32,
        show_toast: bool,
    ) {
        // Refresh rules periodically or when non-burst so Studio rule edits apply live
        if !self.model.ephemeral && (assigned_ext_id == 1 || assigned_ext_id.is_multiple_of(16)) {
            self.model.reload_notification_rules();
        }

        let decision = self.model.notif_rules.evaluate(&NotificationEvalInput {
            app_name: &notif.app_name,
            summary: &notif.summary,
            body: &notif.body,
            category: &notif.category,
            desktop_entry: &notif.desktop_entry,
            urgency: notif.urgency,
        });

        if !decision.archive_to_drawer && !decision.show_popup {
            return;
        }
        let effective_urgency = decision.effective_urgency;

        let effective_ext_id = if let Some(ref tag) = notif.sync_tag {
            if let Some(&prev_ext) = self.model.sync_tag_to_ext_id.get(tag) {
                if let Some(&prev_db) = self.model.ext_id_to_db_id.get(&prev_ext) {
                    let _ = self.model.store.delete_notification(prev_db);
                }
                prev_ext
            } else {
                if self.model.sync_tag_to_ext_id.len() >= 256 {
                    self.model.sync_tag_to_ext_id.clear();
                }
                self.model
                    .sync_tag_to_ext_id
                    .insert(tag.clone(), assigned_ext_id);
                assigned_ext_id
            }
        } else {
            if notif.replaces_id != 0
                && let Some(&prev_db) = self.model.ext_id_to_db_id.get(&notif.replaces_id)
            {
                let _ = self.model.store.delete_notification(prev_db);
            }
            assigned_ext_id
        };
        if effective_ext_id > 0 {
            self.model.active_dbus_ext_ids.insert(effective_ext_id);
        }

        let mut db_id = -1_i64;
        if decision.archive_to_drawer {
            if effective_ext_id.is_multiple_of(32)
                && let Ok(existing) = self
                    .model
                    .store
                    .list_notifications(MAX_ARCHIVED_NOTIFICATIONS + 32, false)
                && existing.len() >= MAX_ARCHIVED_NOTIFICATIONS
            {
                for stale in existing.into_iter().skip(MAX_ARCHIVED_NOTIFICATIONS - 1) {
                    let _ = self.model.store.delete_notification(stale.id);
                    if let Some(ext_id) = stale.external_id {
                        self.model.ext_id_to_db_id.remove(&ext_id);
                        self.model.active_dbus_ext_ids.remove(&ext_id);
                        self.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                    }
                }
            }

            let drawer_open = self.is_notif_drawer_open();
            db_id = self
                .model
                .store
                .insert_notification(&NewNotification {
                    external_id: Some(effective_ext_id),
                    app_name: notif.app_name.clone(),
                    app_icon: notif.app_icon.clone(),
                    summary: notif.summary.clone(),
                    body: notif.body.clone(),
                    category: notif.category.clone(),
                    urgency: effective_urgency,
                    actions: notif.actions.clone(),
                    timestamp_ms: now_epoch_ms(),
                    read: drawer_open,
                })
                .unwrap_or(0);

            let replaced_existing = self
                .model
                .ext_id_to_db_id
                .insert(effective_ext_id, db_id)
                .is_some();
            if drawer_open {
                self.model.snapshot.unread_notifications = 0;
            } else if replaced_existing || effective_ext_id.is_multiple_of(32) {
                self.model.snapshot.unread_notifications =
                    self.model.store.unread_notification_count().unwrap_or(0);
            } else {
                self.model.snapshot.unread_notifications =
                    self.model.snapshot.unread_notifications.saturating_add(1);
            }

            let _ = self.event_tx.send(DaemonEvent::NotificationAdded {
                id: effective_ext_id,
                app_name: notif.app_name.clone(),
                summary: notif.summary.clone(),
                urgency: effective_urgency,
            });

            self.rail.sync_notification_badge_only(&self.model);
            self.notif_drawer_dirty = true;
        }

        if show_toast && decision.show_popup && !self.model.snapshot.dnd_enabled {
            let timeout_ms = if notif.expire_timeout_ms > 0 {
                i64::from(notif.expire_timeout_ms).clamp(1500, 15_000)
            } else if effective_urgency == 0 {
                4000
            } else {
                5500
            };
            self.toast.push_toast(ToastItem {
                db_id,
                external_id: effective_ext_id,
                app_name: notif.app_name,
                summary: notif.summary,
                body: notif.body,
                urgency: effective_urgency,
                actions: notif.actions,
                remaining_ms: timeout_ms,
                sticky_critical: effective_urgency >= 2 && notif.expire_timeout_ms == 0,
            });
        }
    }
}

fn bump_wallpaper_seq(guard: &mut ShellCoordinator) -> u64 {
    let next_seq = guard
        .surface_unmap_seq
        .get("selandia-wallpaper")
        .copied()
        .unwrap_or(0)
        .wrapping_add(1);
    guard.surface_unmap_seq.insert("selandia-wallpaper", next_seq);
    next_seq
}

/// Pure race-guard predicate: returns `true` when an async wallpaper color-extraction result
/// belongs to an outdated wallpaper switch (generation mismatch OR path mismatch).
pub(crate) fn is_stale_wallpaper_color_result(
    active_gen: u64,
    expected_path: Option<&str>,
    current_wallpaper_path: Option<&str>,
    incoming_gen: Option<u64>,
    incoming_path: &str,
) -> bool {
    if let Some(generation_id) = incoming_gen
        && generation_id != active_gen
    {
        return true;
    }
    if let Some(exp) = expected_path
        && exp != incoming_path
    {
        return true;
    }
    if expected_path.is_none()
        && let Some(cur) = current_wallpaper_path
        && !cur.is_empty()
        && cur != incoming_path
    {
        return true;
    }
    false
}

/// Lightweight scaled RGBA8 decoder invoked ONLY on SHA-256 cache miss inside the shared
/// `selandia_design::extract_or_load_cached_color_field` helper.
fn decode_scaled_rgba_pixbuf(path: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(path, 128, 72, true).ok()?;
    let w = pb.width().max(1) as usize;
    let h = pb.height().max(1) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` stays alive.
    let raw = unsafe { pb.pixels() };
    if raw.len() < rowstride.saturating_mul(h.saturating_sub(1)).saturating_add(w * channels) {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * rowstride..];
        for x in 0..w {
            let off = x * channels;
            let r = row[off];
            let g = row[off + 1];
            let b = row[off + 2];
            let a = if channels >= 4 { row[off + 3] } else { 255 };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some((rgba, w as u32, h as u32))
}

fn is_static_raster_wallpaper_path(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .is_some_and(|e| {
                matches!(
                    e.as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                )
            })
}

impl ShellCoordinator {
    /// Schedule non-blocking static wallpaper color extraction on GLib's thread pool using the
    /// shared `selandia_design::extract_or_load_cached_color_field` SHA-256 disk cache, protected
    /// by monotonic `wallpaper_color_gen` + exact path race guards.
    pub(crate) fn schedule_static_wallpaper_color_extraction(&mut self, path: &str) {
        self.wallpaper_color_gen = self.wallpaper_color_gen.wrapping_add(1);
        self.expected_wallpaper_color_path = Some(path.to_string());
        if self.model.ephemeral {
            return;
        }
        let p = Path::new(path);
        if !is_static_raster_wallpaper_path(p) {
            return;
        }
        let generation_id = self.wallpaper_color_gen;
        let path_owned = path.to_string();
        let ui_tx = self.ui_tx.clone();
        gio::spawn_blocking(move || {
            let cache_dir = selandia_design::default_color_cache_dir();
            if let Some(frame) = selandia_design::extract_or_load_cached_color_field(
                cache_dir.as_deref(),
                Path::new(&path_owned),
                decode_scaled_rgba_pixbuf,
            ) {
                let seeds_hex: Vec<String> = frame.seeds.iter().map(|c| c.to_hex()).collect();
                if !seeds_hex.is_empty() {
                    let _ = ui_tx.send(UiEvent::WallpaperColorFieldReady {
                        generation: Some(generation_id),
                        path: path_owned,
                        seeds_hex,
                    });
                }
            }
        });
    }
}

/// Handle wallpaper selection, display preference sync, and static<->external backdrop handoffs.
pub(super) fn handle_wallpaper_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::CycleWallpaper => {
            let mut guard = rc_coord.borrow_mut();
            bump_wallpaper_seq(&mut guard);
            if !guard.model.wallpaper_catalog.is_empty() {
                guard.wallpaper_external_active = false;
                guard.model.wallpaper_idx =
                    (guard.model.wallpaper_idx + 1) % guard.model.wallpaper_catalog.len();
                let next_path = guard.model.wallpaper_catalog[guard.model.wallpaper_idx]
                    .display()
                    .to_string();
                guard.model.snapshot.wallpaper_path = Some(next_path.clone());
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                if !guard.wallpaper.window.is_visible() {
                    guard.wallpaper.window.set_visible(true);
                }
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&next_path), &theme_clone, true);
                guard.schedule_static_wallpaper_color_extraction(&next_path);
                guard.osd.show_payload(&OsdPayload::WallpaperChanged {
                    path: next_path.clone(),
                });
                if !guard.model.ephemeral {
                    guard
                        .backend
                        .send(BackendCommand::WallpaperApplyPath(next_path));
                }
            } else if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperCycleNext);
            }
        }
        UiEvent::SetWallpaper(path) => {
            let mut guard = rc_coord.borrow_mut();
            bump_wallpaper_seq(&mut guard);
            guard.model.snapshot.wallpaper_path = Some(path.clone());
            let p = Path::new(&path);
            let is_raster = p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .is_some_and(|e| {
                        matches!(
                            e.as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "svg" | "gif"
                        )
                    });
            if is_raster {
                guard.wallpaper_external_active = false;
                if !guard.model.ephemeral {
                    let st = selandia_sys::WallpaperStateFile::load_default();
                    let eff = st.effective_display_for(Some(&path));
                    guard.model.wallpaper_display = eff.clone();
                    guard.wallpaper.apply_display_prefs(eff);
                }
                let theme_clone = guard.model.theme.clone();
                guard.wallpaper.window.set_opacity(1.0);
                guard.wallpaper.window.set_visible(true);
                guard
                    .wallpaper
                    .apply_wallpaper(Some(&path), &theme_clone, true);
                guard.schedule_static_wallpaper_color_extraction(&path);
            } else {
                // External/video wallpaper incoming: bump generation so any in-flight static worker
                // is invalidated and only `selandia-wallpaperd` first-frame results for `path` apply.
                guard.wallpaper_color_gen = guard.wallpaper_color_gen.wrapping_add(1);
                guard.expected_wallpaper_color_path = Some(path.clone());
            }
            if !guard.model.ephemeral {
                guard.backend.send(BackendCommand::WallpaperApplyPath(path));
            }
        }
        UiEvent::WallpaperReloadDisplay => {
            let mut guard = rc_coord.borrow_mut();
            if !guard.model.ephemeral {
                let st = selandia_sys::WallpaperStateFile::load_default();
                let key = st
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(guard.model.snapshot.wallpaper_path.as_deref());
                let eff = st.effective_display_for(key);
                guard.model.wallpaper_display = eff.clone();
                guard.wallpaper.apply_display_prefs(eff);
                guard.backend.send(BackendCommand::WallpaperReloadDisplay);
            }
        }
        UiEvent::WallpaperDisplayUpdated(prefs) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.wallpaper_display = prefs.clone();
            guard.wallpaper.apply_display_prefs(prefs);
        }
        UiEvent::WallpaperBackdropUpdated {
            image_path,
            external_active,
            fallback_notice,
        } => {
            let hide_seq = {
                let mut guard = rc_coord.borrow_mut();
                guard.wallpaper_external_active = external_active;
                let seq = bump_wallpaper_seq(&mut guard);

                if let Some((zh, en)) = fallback_notice {
                    let loc = guard.model.locale();
                    let msg = if loc.is_zh() { zh } else { en };
                    guard.osd.show_payload(&OsdPayload::Custom {
                        icon: crate::surfaces::wallpaper_icon_name().to_string(),
                        label: msg,
                        progress: None,
                    });
                }

                if external_active {
                    let theme_clone = guard.model.theme.clone();
                    // Invalidate any in-flight static wallpaper extraction for a previous image.
                    guard.wallpaper_color_gen = guard.wallpaper_color_gen.wrapping_add(1);
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        guard.expected_wallpaper_color_path = None;
                        // Only load the static handoff preview if our Layer::Background window is
                        // currently visible (`Static -> External`); during `External -> External`
                        // (`mpvpaper` <-> `linux-wallpaperengine`), keep `WallpaperSurface`
                        // suspended so zero stale textures are decoded or retained.
                        if guard.wallpaper.window.is_visible() {
                            guard.wallpaper.window.set_opacity(1.0);
                            guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, false);
                        } else {
                            guard.wallpaper.suspend_for_external();
                        }
                    } else if guard.wallpaper.window.is_visible() {
                        guard.wallpaper.window.set_opacity(1.0);
                        if !guard.wallpaper.has_active_paintable() {
                            guard.wallpaper.apply_wallpaper(None, &theme_clone, false);
                        }
                    } else {
                        guard.wallpaper.suspend_for_external();
                    }

                    if guard.wallpaper.window.is_visible() {
                        // Keep the static fallback visible briefly while mpvpaper/linux-wallpaperengine
                        // initializes and maps its own Layer::Background surface, then unmap ours
                        // and release retained textures so it never occludes or retains stale VRAM.
                        Some(seq)
                    } else {
                        None
                    }
                } else {
                    let was_hidden = !guard.wallpaper.window.is_visible();
                    let theme_clone = guard.model.theme.clone();
                    guard.wallpaper.window.set_opacity(1.0);
                    if let Some(ref p) = image_path {
                        let p_str = p.display().to_string();
                        guard.model.snapshot.wallpaper_path = Some(p_str.clone());
                        guard.wallpaper.apply_wallpaper(Some(&p_str), &theme_clone, true);
                        guard.schedule_static_wallpaper_color_extraction(&p_str);
                    } else if was_hidden || !guard.wallpaper.has_active_paintable() {
                        guard
                            .wallpaper
                            .apply_wallpaper(None, &theme_clone, !was_hidden);
                    }
                    if was_hidden {
                        guard.wallpaper.window.set_visible(true);
                    }
                    None
                }
            };
            if let Some(seq) = hide_seq {
                let weak = Rc::downgrade(rc_coord);
                glib::timeout_add_local_once(Duration::from_millis(650), move || {
                    let Some(strong) = weak.upgrade() else {
                        return;
                    };
                    let should_suspend = {
                        let guard = strong.borrow();
                        guard.wallpaper_external_active
                            && guard
                                .surface_unmap_seq
                                .get("selandia-wallpaper")
                                .copied()
                                == Some(seq)
                    };
                    if should_suspend {
                        strong.borrow_mut().wallpaper.suspend_for_external();
                    }
                });
            }
        }
        UiEvent::WallpaperColorFieldReady {
            generation,
            path,
            seeds_hex,
        } => {
            if seeds_hex.is_empty() {
                return;
            }
            let should_apply_dynamic = {
                let mut guard = rc_coord.borrow_mut();
                if is_stale_wallpaper_color_result(
                    guard.wallpaper_color_gen,
                    guard.expected_wallpaper_color_path.as_deref(),
                    guard.model.snapshot.wallpaper_path.as_deref(),
                    generation,
                    &path,
                ) {
                    return;
                }
                guard.model.user_state.appearance.dynamic_seeds = seeds_hex.clone();
                if !guard.model.ephemeral {
                    let app_path = selandia_sys::AppearanceConfigFile::default_path();
                    let mut app_cfg = selandia_sys::AppearanceConfigFile::load_from(&app_path);
                    app_cfg.dynamic_seeds = seeds_hex.clone();
                    let _ = app_cfg.save_to(&app_path);
                }
                guard
                    .model
                    .user_state
                    .appearance
                    .dynamic_palette_active
                    .then(|| seeds_hex[0].clone())
            };
            if let Some(primary_seed) = should_apply_dynamic {
                let _ = rc_coord
                    .borrow_mut()
                    .apply_theme_and_settings_live(ThemeUpdateParams {
                        dynamic_palette: Some(true),
                        wallpaper_seed: Some(primary_seed),
                        ..ThemeUpdateParams::default()
                    });
                schedule_deferred_theme_housekeeping(rc_coord);
            }
        }
        _ => {
            tracing::error!("unexpected non-wallpaper UiEvent routed to handle_wallpaper_ui_event");
        }
    }
}

/// Handle MPRIS playback forwarding, hardware screen recording state, and OCR capture outcomes.
pub(super) fn handle_media_or_capture_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::MediaControl(cmd) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::MediaControl(cmd));
        }
        UiEvent::ToggleScreenRecord => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ToggleScreenRecord);
        }
        UiEvent::TriggerOcrCapture => {
            let guard = rc_coord.borrow();
            let pref = if guard.model.locale().is_zh() {
                Some("chi_sim+eng".to_string())
            } else {
                Some("eng".to_string())
            };
            let delay_ms = if guard.omniray.window.is_visible() {
                160
            } else {
                0
            };
            guard.backend.send(BackendCommand::RunScreenOcr {
                preferred_lang: pref,
                delay_ms,
            });
        }
        UiEvent::TriggerColorPick => {
            let guard = rc_coord.borrow();
            let delay_ms = if guard.omniray.window.is_visible() {
                160
            } else {
                0
            };
            guard
                .backend
                .send(BackendCommand::RunColorPick { delay_ms });
        }
        UiEvent::ScreenRecordingChanged {
            active,
            elapsed_ms,
            finished,
            error,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let was_active = guard.model.snapshot.recording_active;
            guard.model.snapshot.recording_active = active;
            guard.model.recording_elapsed_ms = elapsed_ms;
            guard.rail.sync_recording_pill(&guard.model);
            let loc = guard.model.locale();

            if let Some(err_msg) = error {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "dialog-error-symbolic".to_string(),
                    label: err_msg,
                    progress: None,
                });
            } else if let Some(res) = finished {
                let path_disp = res.output_path.display();
                let label = match loc {
                    UiLocale::ZhCn => format!("录屏已保存：{path_disp}"),
                    UiLocale::EnUs => format!("Recording saved: {path_disp}"),
                };
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label,
                    progress: None,
                });
            } else if active && !was_active {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "media-record-symbolic".to_string(),
                    label: tr(loc, "硬件屏幕录制已开始", "Screen Recording Started")
                        .to_string(),
                    progress: None,
                });
            }
        }
        UiEvent::OcrCaptureFinished(res) => {
            let mut guard = rc_coord.borrow_mut();
            let loc = guard.model.locale();
            match res {
                Ok(outcome) => {
                    if outcome.text.trim().is_empty() {
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "edit-find-symbolic".to_string(),
                            label: tr(loc, "选区内未识别到文字", "No text detected in region")
                                .to_string(),
                            progress: None,
                        });
                    } else {
                        let bytes = outcome.text.as_bytes().to_vec();
                        guard.ingest_clipboard_bytes(
                            "text/plain;charset=utf-8".to_string(),
                            bytes.clone(),
                        );
                        guard.backend.send(BackendCommand::PublishClipboard {
                            mime_type: "text/plain;charset=utf-8".to_string(),
                            bytes,
                            auto_paste_for_app: None,
                        });
                        let char_cnt = outcome.text.chars().count();
                        let summary = match loc {
                            UiLocale::ZhCn => {
                                format!("OCR 识字完成（共 {char_cnt} 字，已复制）")
                            }
                            UiLocale::EnUs => format!("OCR copied ({char_cnt} chars)"),
                        };
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "edit-copy-symbolic".to_string(),
                            label: summary.clone(),
                            progress: None,
                        });
                        if !guard.model.snapshot.dnd_enabled {
                            let ext_id = guard.model.next_notif_external_id;
                            guard.model.next_notif_external_id =
                                guard.model.next_notif_external_id.wrapping_add(1).max(1);
                            guard.toast.push_toast(ToastItem {
                                db_id: -1,
                                external_id: ext_id,
                                app_name: "OCR".to_string(),
                                summary,
                                body: outcome.text.chars().take(120).collect(),
                                urgency: 1,
                                actions: Vec::new(),
                                remaining_ms: 4500,
                                sticky_critical: false,
                            });
                        }
                    }
                }
                Err(err) => {
                    if !err.contains("cancelled") {
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: err,
                            progress: None,
                        });
                    }
                }
            }
        }
        UiEvent::ColorPickFinished(res) => {
            let mut guard = rc_coord.borrow_mut();
            let loc = guard.model.locale();
            match res {
                Ok(Some((r, g, b))) => {
                    let hex = format!("#{:02X}{:02X}{:02X}", r, g, b);
                    if !guard.model.ephemeral {
                        let json_path = selandia_sys::default_color_swatches_json_path();
                        let _ = selandia_sys::record_picked_color_swatch(
                            &guard.model.store,
                            Some(&json_path),
                            r,
                            g,
                            b,
                            255,
                        );
                    }
                    let bytes = hex.as_bytes().to_vec();
                    guard.ingest_clipboard_bytes(
                        "text/plain;charset=utf-8".to_string(),
                        bytes.clone(),
                    );
                    guard.backend.send(BackendCommand::PublishClipboard {
                        mime_type: "text/plain;charset=utf-8".to_string(),
                        bytes,
                        auto_paste_for_app: None,
                    });
                    let label = match loc {
                        UiLocale::ZhCn => format!("已复制 {hex}（RGB {r}, {g}, {b}）"),
                        UiLocale::EnUs => format!("Copied {hex} (RGB {r}, {g}, {b})"),
                    };
                    guard.osd.show_payload(&OsdPayload::Custom {
                        icon: format!("color-swatch:{hex}"),
                        label,
                        progress: None,
                    });
                }
                Ok(None) => {}
                Err(err) => {
                    if !err.contains("cancelled") {
                        guard.osd.show_payload(&OsdPayload::Custom {
                            icon: "dialog-warning-symbolic".to_string(),
                            label: err,
                            progress: None,
                        });
                    }
                }
            }
        }
        _ => {
            tracing::error!(
                "unexpected non-media/capture UiEvent routed to handle_media_or_capture_event"
            );
        }
    }
}

fn refresh_omniray_clipboard_if_open(guard: &mut ShellCoordinator) {
    guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
    if guard.is_surface_key_open("selandia-omniray")
        && guard.omniray.current_mode() == OmniMode::Clipboard
    {
        guard.omniray.refresh_results(&guard.model);
    }
}

/// Handle desktop app launching and Omni-Ray clipboard persistence/copy actions.
pub(super) fn handle_app_or_clipboard_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::LaunchDesktopApp { app, gpu_mode } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            if !guard.model.ephemeral {
                // Pass `gpu_mode` directly (`GpuLaunchMode::Auto` unless user explicitly forced
                // dGPU via Shift+Enter): `launch_desktop_app` freshly reads `gpu_app_prefs.json`,
                // `cpu_affinity_prefs.json`, and `app_launch_profiles.json` from disk so Studio
                // changes (including dGPU -> Auto downgrades) take effect immediately without restart.
                if launch_desktop_app(&app, gpu_mode).is_ok() {
                    let _ = guard
                        .model
                        .store
                        .record_app_launch(&app.desktop_id, now_epoch_ms());
                }
            }
            drop(guard);
            let mut mguard = rc_coord.borrow_mut();
            mguard.model.omni_data_gen = mguard.model.omni_data_gen.wrapping_add(1);
        }
        UiEvent::ActivateClipboardRow {
            row_id,
            mime_type,
            auto_paste,
        } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Clipboard,
                SurfaceAction::Close,
                false,
            );
            let guard = rc_coord.borrow();
            let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) else {
                return;
            };
            let paste_target = auto_paste.then(|| guard.model.snapshot.focused_app_id.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type,
                bytes: payload,
                auto_paste_for_app: paste_target,
            });
        }
        UiEvent::LoadClipboardPreview(row_id) => {
            let guard = rc_coord.borrow();
            if !guard.is_omniray_open() {
                return;
            }
            if let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(row_id) {
                guard
                    .omniray
                    .apply_loaded_clipboard_preview(row_id, &payload, &guard.model);
            }
        }
        UiEvent::TogglePinClipboard { row_id, pinned } => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.set_clipboard_pinned(row_id, pinned);
            refresh_omniray_clipboard_if_open(&mut guard);
        }
        UiEvent::DeleteClipboardRow(row_id) => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.delete_clipboard_entry(row_id);
            refresh_omniray_clipboard_if_open(&mut guard);
        }
        UiEvent::ClearClipboardHistory => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_unpinned_clipboard();
                guard.model.omni_data_gen = guard.model.omni_data_gen.wrapping_add(1);
                guard.backend.send(BackendCommand::ClearWaylandClipboard);
                guard.omniray_clip_dirty = false;
                guard.omniray.clear_transient_caches();
                if guard.is_surface_key_open("selandia-omniray")
                    && guard.omniray.current_mode() == OmniMode::Clipboard
                {
                    guard.omniray.refresh_results(&guard.model);
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::CopyTextAndClose { text, label } => {
            let _ = ShellCoordinator::set_surface_visibility(
                rc_coord,
                &ShellSurface::Launcher,
                SurfaceAction::Close,
                false,
            );
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            guard.osd.show_payload(&OsdPayload::Custom {
                icon: "edit-copy-symbolic".to_string(),
                label,
                progress: None,
            });
        }
        UiEvent::CopyPlainText { text, toast_label } => {
            let mut guard = rc_coord.borrow_mut();
            let bytes = text.into_bytes();
            guard.ingest_clipboard_bytes("text/plain;charset=utf-8".to_string(), bytes.clone());
            guard.backend.send(BackendCommand::PublishClipboard {
                mime_type: "text/plain;charset=utf-8".to_string(),
                bytes,
                auto_paste_for_app: None,
            });
            if let Some(label) = toast_label {
                guard.osd.show_payload(&OsdPayload::Custom {
                    icon: "edit-copy-symbolic".to_string(),
                    label,
                    progress: None,
                });
            }
        }
        UiEvent::WallpaperColorFieldReady {
            generation,
            path,
            seeds_hex,
        } => {
            if seeds_hex.is_empty() {
                return;
            }
            let should_apply_dynamic = {
                let mut guard = rc_coord.borrow_mut();
                if is_stale_wallpaper_color_result(
                    guard.wallpaper_color_gen,
                    guard.expected_wallpaper_color_path.as_deref(),
                    guard.model.snapshot.wallpaper_path.as_deref(),
                    generation,
                    &path,
                ) {
                    return;
                }
                guard.model.user_state.appearance.dynamic_seeds = seeds_hex.clone();
                if !guard.model.ephemeral {
                    let app_path = selandia_sys::AppearanceConfigFile::default_path();
                    let mut app_cfg = selandia_sys::AppearanceConfigFile::load_from(&app_path);
                    app_cfg.dynamic_seeds = seeds_hex.clone();
                    let _ = app_cfg.save_to(&app_path);
                }
                guard
                    .model
                    .user_state
                    .appearance
                    .dynamic_palette_active
                    .then(|| seeds_hex[0].clone())
            };
            if let Some(primary_seed) = should_apply_dynamic {
                let _ = rc_coord
                    .borrow_mut()
                    .apply_theme_and_settings_live(ThemeUpdateParams {
                        dynamic_palette: Some(true),
                        wallpaper_seed: Some(primary_seed),
                        ..ThemeUpdateParams::default()
                    });
                schedule_deferred_theme_housekeeping(rc_coord);
            }
        }
        _ => {
            tracing::error!(
                "unexpected non-app/clipboard UiEvent routed to handle_app_or_clipboard_event"
            );
        }
    }
}

fn sync_notification_unread_and_drawer(guard: &mut ShellCoordinator) {
    guard.model.snapshot.unread_notifications =
        guard.model.store.unread_notification_count().unwrap_or(0);
    guard.rail.sync_notification_badge_only(&guard.model);
    guard.notif_drawer_dirty = true;
    if guard.is_surface_key_open("selandia-notifications") {
        guard.notif_drawer_dirty = false;
        guard.notif_drawer.sync_from_model(&guard.model);
    }
}

/// Handle interactive and D-Bus-driven notification drawer/toast lifecycle events.
pub(super) fn handle_notification_ui_event(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    ev: UiEvent,
) {
    match ev {
        UiEvent::DismissNotification {
            db_id,
            external_id,
            reason,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.delete_notification(db_id);
            }
            if let Some(ext_id) = external_id {
                if db_id >= 0 {
                    guard.model.ext_id_to_db_id.remove(&ext_id);
                    guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                }
                guard.toast.remove_by_external_id(ext_id);
                if guard.model.active_dbus_ext_ids.remove(&ext_id) {
                    let _ = guard
                        .backend
                        .notif_sig_tx
                        .send(OutboundNotificationSignal::Closed { id: ext_id, reason });
                }
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::InvokeNotificationAction {
            db_id,
            external_id,
            action_key,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            if let Some(ext_id) = external_id {
                guard.toast.remove_by_external_id(ext_id);
                let _ = guard.backend.notif_sig_tx.send(
                    OutboundNotificationSignal::ActionInvoked {
                        id: ext_id,
                        action_key,
                    },
                );
            }
            sync_notification_unread_and_drawer(&mut guard);
        }
        UiEvent::MarkNotificationRead(db_id) => {
            let mut guard = rc_coord.borrow_mut();
            if db_id >= 0 {
                let _ = guard.model.store.mark_notification_read(db_id);
            }
            guard.model.snapshot.unread_notifications =
                guard.model.store.unread_notification_count().unwrap_or(0);
            guard.rail.sync_notification_badge_only(&guard.model);
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer.sync_header_only(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::MarkAllNotificationsRead => {
            let mut guard = rc_coord.borrow_mut();
            let _ = guard.model.store.mark_all_notifications_read();
            guard.model.snapshot.unread_notifications = 0;
            guard.rail.sync_notification_badge_only(&guard.model);
            if guard.is_surface_key_open("selandia-notifications") {
                guard.notif_drawer_dirty = false;
                guard.notif_drawer.sync_from_model(&guard.model);
            } else {
                guard.notif_drawer_dirty = true;
            }
        }
        UiEvent::ClearAllNotifications => {
            {
                let mut guard = rc_coord.borrow_mut();
                let _ = guard.model.store.clear_notifications();
                guard.model.snapshot.unread_notifications = 0;
                guard.model.ext_id_to_db_id.clear();
                guard.model.sync_tag_to_ext_id.clear();
                let remaining_ext_ids: Vec<u32> =
                    guard.model.active_dbus_ext_ids.drain().collect();
                for ext_id in remaining_ext_ids {
                    let _ = guard.backend.notif_sig_tx.send(
                        OutboundNotificationSignal::Closed {
                            id: ext_id,
                            reason:
                                crate::notifications_dbus::NotificationCloseReason::DismissedByUser,
                        },
                    );
                }
                guard.toast.clear_all();
                guard.rail.sync_notification_badge_only(&guard.model);
                if guard.is_surface_key_open("selandia-notifications") {
                    guard.notif_drawer_dirty = false;
                    guard.notif_drawer.sync_from_model(&guard.model);
                } else {
                    guard.notif_drawer.clear_cached_cards();
                    guard.notif_drawer_dirty = true;
                }
                guard.idle_theme_trim_scheduled = true;
            }
            schedule_deferred_theme_housekeeping(rc_coord);
        }
        UiEvent::DbusNotificationArrived { notif, assigned_id } => {
            rc_coord
                .borrow_mut()
                .ingest_notification(*notif, assigned_id, true);
            schedule_coalesced_ui_flush(rc_coord);
        }
        UiEvent::DbusNotificationCloseRequested(ext_id) => {
            {
                let mut guard = rc_coord.borrow_mut();
                if let Some(db_id) = guard.model.ext_id_to_db_id.remove(&ext_id) {
                    let _ = guard.model.store.delete_notification(db_id);
                }
                guard.model.active_dbus_ext_ids.remove(&ext_id);
                guard.model.sync_tag_to_ext_id.retain(|_, v| *v != ext_id);
                guard.toast.remove_by_external_id(ext_id);
                guard.model.snapshot.unread_notifications =
                    guard.model.store.unread_notification_count().unwrap_or(0);
                guard.rail.sync_notification_badge_only(&guard.model);
                guard.notif_drawer_dirty = true;
            }
            schedule_coalesced_ui_flush(rc_coord);
        }
        _ => {
            tracing::error!(
                "unexpected non-notification UiEvent routed to handle_notification_ui_event"
            );
        }
    }
}

fn format_ai_system_diagnostics(model: &ShellModel) -> String {
    let mut out = String::from("[Selandia System Diagnostics]\n");
    out.push_str(&format!(
        "Theme: {} (dark={}, edge={})\n",
        model.snapshot.active_theme_preset,
        model.snapshot.dark_mode,
        model.snapshot.rail_edge.as_slug()
    ));
    out.push_str(&format!(
        "PerfMode: {} (auto={}), Volume: {}% (muted={}), RunningWindows: {}, TrayItems: {}\n",
        model.snapshot.perf_mode.as_slug(),
        model.snapshot.perf_auto,
        model.snapshot.audio_volume_percent,
        model.snapshot.audio_muted,
        model.snapshot.running_window_count,
        model.snapshot.tray_item_count,
    ));
    if let Some(ref app_id) = model.snapshot.focused_app_id {
        out.push_str(&format!(
            "FocusedWindow: {} ({})\n",
            app_id,
            model.snapshot.focused_title.as_deref().unwrap_or("")
        ));
    }
    if let Some(ref tele) = model.telemetry {
        out.push_str(&format!(
            "CPU: {:.1}% @ {}MHz, RAM: {:.1}%\n",
            tele.cpu.usage_percent, tele.cpu.cur_freq_mhz, tele.memory.usage_percent
        ));
        if let Some(gpu) = tele.primary_gpu() {
            out.push_str(&format!(
                "GPU ({}): {:.1}% busy, VRAM {} / {} B\n",
                gpu.info.model_name, gpu.busy_percent, gpu.vram_used_bytes, gpu.vram_total_bytes
            ));
        }
    }
    out
}

/// Handle AI Assistant Drawer conversation management, prompt enrichment, and streaming tokens.
pub(super) fn handle_ai_ui_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::AiNewConversation => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let loc = guard.model.locale();
            if let Some(profile) = guard.model.ai_workspace.active_profile_entry() {
                let mgr = AiSessionManager::new(&guard.model.store);
                if let Ok(conv) =
                    mgr.create_conversation(profile, tr(loc, "新对话", "New Chat"))
                {
                    guard.ai_drawer.set_active_conversation_id(Some(conv.id));
                }
            }
            guard.ai_drawer.sync_from_model(&guard.model);
            guard.ai_drawer.grab_initial_focus();
        }
        UiEvent::AiSelectConversation(cid) => {
            let guard = rc_coord.borrow();
            guard.ai_drawer.set_active_conversation_id(Some(cid));
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiDeleteConversation(cid) => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
            let mgr = AiSessionManager::new(&guard.model.store);
            let _ = mgr.delete_conversation(&cid);
            guard.ai_drawer.set_active_conversation_id(None);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiCancelStream => {
            let mut guard = rc_coord.borrow_mut();
            guard.active_ai_request_id = None;
            let _ = guard.ai_drawer.cancel_active_stream(&guard.model);
        }
        UiEvent::AiSaveWorkspaceConfig(ws) => {
            let mut guard = rc_coord.borrow_mut();
            guard.model.ai_workspace = *ws;
            if !guard.model.ephemeral {
                let _ = guard
                    .model
                    .ai_workspace
                    .save_to(&AiWorkspaceConfig::default_path());
            }
            guard
                .ai_drawer
                .populate_config_entries_from_workspace(&guard.model);
            guard.ai_drawer.sync_from_model(&guard.model);
        }
        UiEvent::AiSubmitPrompt {
            prompt,
            attach_clipboard,
            attach_diagnostics,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let Some(profile) = guard.model.ai_workspace.active_profile_entry().cloned() else {
                return;
            };
            let mut full_prompt = String::new();
            if attach_clipboard
                && let Ok(rows) = guard.model.store.recent_clipboard_summaries(1)
                && let Some(top) = rows.first()
                && !top.mime_type.starts_with("image/")
                && let Ok(Some(payload)) = guard.model.store.get_clipboard_payload(top.id)
            {
                let clip_str = String::from_utf8_lossy(&payload[..payload.len().min(8192)]);
                if !clip_str.trim().is_empty() {
                    full_prompt.push_str("[Clipboard Context]\n```\n");
                    full_prompt.push_str(clip_str.trim());
                    full_prompt.push_str("\n```\n\n");
                }
            }
            if attach_diagnostics {
                full_prompt.push_str(&format_ai_system_diagnostics(&guard.model));
                full_prompt.push('\n');
            }
            full_prompt.push_str(&prompt);

            let mgr = AiSessionManager::new(&guard.model.store);
            let conv_row = if let Some(cid) = guard.ai_drawer.active_conversation_id()
                && let Ok(existing) = mgr.list_conversations(None, 500)
                && let Some(found) = existing.into_iter().find(|c| c.id == cid)
            {
                found
            } else {
                let title_snippet: String = prompt.chars().take(28).collect();
                let Ok(created) = mgr.create_conversation(&profile, &title_snippet) else {
                    return;
                };
                guard
                    .ai_drawer
                    .set_active_conversation_id(Some(created.id.clone()));
                created
            };

            let _ = mgr.record_user_prompt(&conv_row.id, &full_prompt);
            let fallback_sys = tr(
                guard.model.locale(),
                "你是 Selandia Nyx 空间桌面的原生系统与开发 AI 助手，回答简洁准确。",
                "You are the native system and coding AI assistant of Selandia Nyx on Arch Linux. Be concise and accurate.",
            );
            let Ok(messages) = mgr.build_context_messages(&conv_row, fallback_sys) else {
                return;
            };

            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.ai_drawer.set_connecting(true);
            guard.ai_drawer.sync_from_model(&guard.model);

            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id: conv_row.id,
                settings: Box::new(profile.settings),
                messages,
            });
        }
        UiEvent::AiStreamStarted {
            request_id,
            conversation_id,
            cancel_handle,
        } => {
            let guard = rc_coord.borrow();
            if guard.active_ai_request_id == Some(request_id) {
                guard
                    .ai_drawer
                    .begin_stream_ui(conversation_id, cancel_handle, &guard.model);
            } else {
                cancel_handle.cancel();
            }
        }
        UiEvent::AiStreamChunk {
            request_id,
            conversation_id,
            event,
        } => {
            let mut guard = rc_coord.borrow_mut();
            if guard.active_ai_request_id != Some(request_id) {
                return;
            }
            match event {
                AiStreamEvent::Delta(d) => {
                    guard.ai_drawer.append_stream_delta(false, &d, &guard.model);
                }
                AiStreamEvent::ReasoningDelta(rd) => {
                    guard
                        .ai_drawer
                        .append_stream_delta(true, &rd, &guard.model);
                }
                AiStreamEvent::Done { full_text } => {
                    guard.active_ai_request_id = None;
                    if !full_text.trim().is_empty() {
                        let mgr = AiSessionManager::new(&guard.model.store);
                        let _ = mgr.record_assistant_reply(&conversation_id, &full_text);
                    }
                    guard.ai_drawer.finish_stream_ui(None, &guard.model);
                }
                AiStreamEvent::Error(err_msg) => {
                    guard.active_ai_request_id = None;
                    guard
                        .ai_drawer
                        .finish_stream_ui(Some(err_msg), &guard.model);
                }
            }
        }
        UiEvent::AiStartStream {
            conversation_id,
            settings,
            messages,
        } => {
            let mut guard = rc_coord.borrow_mut();
            let req_id = guard.next_ai_request_id;
            guard.next_ai_request_id = guard.next_ai_request_id.wrapping_add(1).max(1);
            guard.active_ai_request_id = Some(req_id);
            guard.backend.send(BackendCommand::StartAiStream {
                request_id: req_id,
                conversation_id,
                settings,
                messages,
            });
        }
        _ => {
            tracing::error!("unexpected non-AI UiEvent routed to handle_ai_ui_event");
        }
    }
}
