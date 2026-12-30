//! Scoped color picker and swatch-ring tasks for the shared recognition card.
//! Recognition and clipboard preferences live in recognition.rs. No scan result
//! is ever passed to the SQLite or JSON color history writer.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    StateStore, default_color_swatches_json_path, default_state_db_path, load_swatches_json,
    record_picked_color_swatch,
};

use super::copy_and_sanitize::{
    MAX_HEX_CHARS, PickColorErr, format_pick_color_error, format_swatch_count_badge,
    sanitize_ocr_display_text,
};
use super::swatch_detail::{SwatchDetail, populate_swatch_flow};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Borrowed handles to widgets wired in [`wire_ocr_colors_widgets`].
pub(super) struct OcrColorsWidgets<'a> {
    pub(super) pick_color_btn: &'a gtk4::Button,
    pub(super) detail: &'a SwatchDetail,
    pub(super) swatch_flow: &'a gtk4::FlowBox,
    pub(super) swatch_count_badge: &'a gtk4::Label,
    pub(super) status_lbl: &'a gtk4::Label,
}

/// Connect all signals and scoped background tasks for `"capture-ocr-swatches"` using weak GTK
/// references exclusively.
pub(super) fn wire_ocr_colors_widgets(
    w: &OcrColorsWidgets<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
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
