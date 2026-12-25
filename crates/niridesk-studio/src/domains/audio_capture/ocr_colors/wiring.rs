//! Signal wiring and off-thread task orchestration for Domain 4 card `"capture-ocr-swatches"`.
//!
//! - **What this file owns**:
//!   - Startup `is_niridesk_capture_available` probe when native capture wasn't detected eagerly.
//!   - `ocr_install_btn` navigation, `copy_ocr_btn` clipboard copy, `run_ocr_btn` async OCR
//!     execution, and `pick_color_btn` Niri IPC + SQLite WAL swatch persistence.
//! - **Does NOT own**: Widget construction (`mod.rs`), swatch grid layout (`swatch_detail.rs`), or
//!   sanitization/error formatting logic (`copy_and_sanitize.rs`).
//! - **Lifecycle & security boundaries**: Captures `glib::WeakRef` for every GTK widget across
//!   signal handlers and async completion closures (including `btn.downgrade()` and
//!   [`WeakSwatchDetail`]) so zero strong reference cycles survive domain teardown. External error
//!   and swatch display strings pass through [`sanitize_ocr_display_text`] / [`format_ocr_error`] /
//!   [`format_pick_color_error`].

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    StateStore, default_color_swatches_json_path, default_state_db_path,
    is_niridesk_capture_available, load_swatches_json, record_picked_color_swatch, run_screen_ocr,
};

use super::copy_and_sanitize::{
    MAX_HEX_CHARS, PickColorErr, format_ocr_engine_badge, format_ocr_error,
    format_pick_color_error, format_swatch_count_badge, ocr_engine_tooltip,
    sanitize_ocr_display_text,
};
use super::swatch_detail::{SwatchDetail, populate_swatch_flow};
use crate::domains::{DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Borrowed handles to widgets wired in [`wire_ocr_colors_widgets`].
pub(super) struct OcrColorsWidgets<'a> {
    pub(super) ocr_lang_badge: &'a gtk4::Label,
    pub(super) ocr_title: &'a gtk4::Label,
    pub(super) copy_ocr_btn: &'a gtk4::Button,
    pub(super) run_ocr_btn: &'a gtk4::Button,
    pub(super) ocr_install_btn: &'a gtk4::Button,
    pub(super) ocr_view: &'a gtk4::TextView,
    pub(super) pick_color_btn: &'a gtk4::Button,
    pub(super) detail: &'a SwatchDetail,
    pub(super) swatch_flow: &'a gtk4::FlowBox,
    pub(super) swatch_count_badge: &'a gtk4::Label,
    pub(super) status_lbl: &'a gtk4::Label,
}

/// Runtime backend flags used to steer probes and OCR language selection.
#[derive(Clone, Copy)]
pub(super) struct OcrCapabilities {
    pub(super) native_capture_available: bool,
    pub(super) has_tesseract: bool,
    pub(super) has_chi_sim: bool,
}

/// Connect all signals and scoped background tasks for `"capture-ocr-swatches"` using weak GTK
/// references exclusively.
pub(super) fn wire_ocr_colors_widgets(
    w: &OcrColorsWidgets<'_>,
    caps: OcrCapabilities,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    // Navigate to Repo Search when OCR packs are absent.
    {
        let coord_ocr = coord.clone();
        w.ocr_install_btn.connect_clicked(move |_| {
            coord_ocr.navigate_to(niridesk_ipc::StudioTab::PackagesSecurity, "pkg-repo-search");
        });
    }

    // Deferred PATH probe if native `niridesk-capture` wasn't flagged during initial load.
    if !caps.native_capture_available {
        let badge_w = w.ocr_lang_badge.downgrade();
        let title_w = w.ocr_title.downgrade();
        let run_w = w.run_ocr_btn.downgrade();
        let inst_w = w.ocr_install_btn.downgrade();
        let ro_p = runtime.read_only_mode;
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(is_niridesk_capture_available)
                    .await
                    .unwrap_or(false)
            },
            move |cap_ok| {
                if !cap_ok {
                    return;
                }
                let (bk, bt) =
                    format_ocr_engine_badge(true, caps.has_tesseract, caps.has_chi_sim, loc);
                if let Some(badge) = badge_w.upgrade() {
                    set_badge_state(&badge, bk, bt);
                }
                if let Some(title) = title_w.upgrade() {
                    title.set_tooltip_text(Some(ocr_engine_tooltip(true, loc)));
                }
                if let Some(inst) = inst_w.upgrade() {
                    inst.set_visible(false);
                }
                if !ro_p
                    && let Some(run_btn) = run_w.upgrade()
                {
                    run_btn.set_sensitive(true);
                    run_btn.set_tooltip_text(None);
                }
            },
        );
    }

    // Wire Copy OCR Text.
    {
        let buf_w = w.ocr_view.buffer().downgrade();
        let st_w = w.status_lbl.downgrade();
        let coord_c = coord.clone();
        w.copy_ocr_btn.connect_clicked(move |_| {
            let Some(buf) = buf_w.upgrade() else {
                return;
            };
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            if text.trim().is_empty() {
                coord_c.toast(tr(loc, "当前没有可复制的识别文本。", "No OCR text to copy."));
                return;
            }
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&text);
            }
            let msg = tr(loc, "已复制识字文本至剪贴板。", "Copied OCR text to clipboard.");
            if let Some(st_lbl) = st_w.upgrade() {
                st_lbl.set_text(msg);
                st_lbl.set_tooltip_text(Some(msg));
            }
            coord_c.toast(msg);
        });
    }

    // Wire Offline Screen OCR.
    {
        let rt = runtime.clone();
        let buf_w = w.ocr_view.buffer().downgrade();
        let st_w = w.status_lbl.downgrade();
        let coord_c = coord.clone();
        w.run_ocr_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let ocr_lang = if caps.has_chi_sim {
                "chi_sim+eng"
            } else {
                "eng"
            };
            let buf_done_w = buf_w.clone();
            let st_done_w = st_w.clone();
            let btn_done_w = btn.downgrade();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    run_screen_ocr(Some(ocr_lang), true)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(out) => {
                            if let Some(buf_done) = buf_done_w.upgrade() {
                                buf_done.set_text(&out.text);
                            }
                            let msg = tr(
                                loc,
                                "识字完成，文本已自动复制至剪贴板。",
                                "OCR complete; recognized text copied to clipboard.",
                            );
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(msg);
                                st_done.set_tooltip_text(Some(msg));
                            }
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = format_ocr_error(&err, loc);
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&msg);
                                st_done.set_tooltip_text(Some(&msg));
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire Screen Color Picker.
    {
        let rt = runtime.clone();
        let flow_w = w.swatch_flow.downgrade();
        let st_w = w.status_lbl.downgrade();
        let badge_w = w.swatch_count_badge.downgrade();
        let detail_w = w.detail.downgrade();
        let coord_c = coord.clone();
        w.pick_color_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                let msg = tr(
                    loc,
                    "未连接到 Niri 合成器，无法取色。",
                    "Niri compositor IPC unavailable for color picking.",
                );
                if let Some(st_lbl) = st_w.upgrade() {
                    st_lbl.set_text(msg);
                    st_lbl.set_tooltip_text(Some(msg));
                }
                coord_c.toast(msg);
                return;
            };
            btn.set_sensitive(false);
            let flow_done_w = flow_w.clone();
            let st_done_w = st_w.clone();
            let badge_done_w = badge_w.clone();
            let detail_done_w = detail_w.clone();
            let btn_done_w = btn.downgrade();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let picked_rgb = client
                        .pick_color()
                        .await
                        .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                    let (r, g, b) = picked_rgb.ok_or(PickColorErr::Cancelled)?;
                    tokio::task::spawn_blocking(move || {
                        let json_path = default_color_swatches_json_path();
                        let store = StateStore::open_wal(default_state_db_path())
                            .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                        let picked =
                            record_picked_color_swatch(&store, Some(&json_path), r, g, b, 255)
                                .map_err(|e| PickColorErr::Failed(e.to_string()))?;
                        let list = load_swatches_json(&json_path);
                        Ok::<_, PickColorErr>((picked, list))
                    })
                    .await
                    .map_err(|e| PickColorErr::Failed(e.to_string()))?
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok((picked, list)) => {
                            let safe_hex =
                                sanitize_ocr_display_text(&picked.info.hex, MAX_HEX_CHARS);
                            if let Some(display) = gdk4::Display::default() {
                                display.clipboard().set_text(&safe_hex);
                            }
                            if let Some(flow_done) = flow_done_w.upgrade() {
                                populate_swatch_flow(
                                    &flow_done,
                                    &list,
                                    &st_done_w,
                                    &detail_done_w,
                                    loc,
                                );
                            }
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                badge_done
                                    .set_text(&format_swatch_count_badge(list.len().min(24), loc));
                            }
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&safe_hex);
                                st_done.set_tooltip_text(Some(&safe_hex));
                            }
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("已取色并复制：{safe_hex}"),
                                UiLocale::EnUs => format!("Picked & copied {safe_hex}"),
                            });
                        }
                        Err(err) => {
                            let msg = format_pick_color_error(&err, loc);
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.set_text(&msg);
                                st_done.set_tooltip_text(Some(&msg));
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
}
