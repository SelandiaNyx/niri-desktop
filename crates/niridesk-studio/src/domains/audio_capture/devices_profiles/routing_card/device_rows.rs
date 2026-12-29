//! Radio-style sink and source choice rows for Domain 4 Card 1 (`"audio-master"`).
//!
//! - **Owns**: [`ROUTING_COLUMN_MIN_WIDTH`], [`rebuild_sink_cards`], [`rebuild_source_cards`],
//!   and the private `build_device_choice_row` constructor.
//! - **Does NOT own**: Master/microphone volume sliders, over-amplification switch, or snapshot
//!   subscriptions.
//! - **Safety**: Display names are sanitized via [`format_device_display_name`] and tagged with
//!   `.nd-user-content`, while raw `sink.name` / `src.name` identifiers are preserved verbatim for
//!   the reviewed output or input selection.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, audio::AudioAction};

use super::super::super::routing_action::AudioDispatch;
use super::super::super::{build_list_note_row, clear_list_after};
use super::sanitize::format_device_display_name;
use crate::domains::{build_list_row, build_radio_dot, safe_icon};

/// Minimum width of each Output / Input routing column before the tile grid reflows to 1 column.
pub(super) const ROUTING_COLUMN_MIN_WIDTH: i32 = 340;

/// Natural-width cap (chars) for device titles so the 2-column routing grid can form.
const DEVICE_TITLE_MAX_CHARS: i32 = 26;

/// Build one radio-style device choice row: `[● dot] [device icon] [name …] → [mono volume%]`.
/// The default device carries `.selected` (accent tint + spine) instead of a full outline box.
fn build_device_choice_row(
    icon: &gtk4::Image,
    name: &str,
    is_default: bool,
    volume_percent: u16,
) -> crate::domains::ListRow {
    let row = build_list_row(None, name, None, true);
    row.title.add_css_class("nd-user-content");
    // Cap the title's *natural* width: `FlowBox` picks its column count from children's natural
    // widths, so an uncapped ellipsizing title (natural == full text) would collapse the
    // Output | Input grid to one column on roomy windows. Long names still ellipsize + tooltip.
    row.title.set_max_width_chars(DEVICE_TITLE_MAX_CHARS);
    if let Some(inner) = row
        .button
        .as_ref()
        .and_then(|b| b.child())
        .and_downcast::<gtk4::Box>()
    {
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        icon.set_valign(gtk4::Align::Center);
        inner.prepend(icon);
        inner.prepend(&build_radio_dot(is_default));
    }
    if is_default {
        row.root.add_css_class("selected");
    }
    let vol = gtk4::Label::new(Some(&format!("{volume_percent}%")));
    vol.add_css_class("nd-metric-sm");
    vol.add_css_class("nd-tabular");
    row.trailing.append(&vol);
    row
}

// No verified server means no evidence about which devices are present.
fn unavailable_row(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "音频服务不可用。连接恢复后请刷新。",
        "Audio service unavailable. Refresh after reconnecting.",
    )
}

/// Rebuild output sink rows below the pinned master level row (row index 0).
pub(super) fn rebuild_sink_cards(
    container: &gtk4::Box,
    snap: &AudioSnapshot,
    dispatch: &AudioDispatch,
    locale: UiLocale,
) {
    // Row 0 is the pinned master level row; rebuild only the device rows below it.
    clear_list_after(container, 1);
    let sinks = &snap.sinks;
    if sinks.is_empty() {
        let note = if snap.connected() {
            tr(locale, "未检测到输出设备。", "No audio outputs detected.")
        } else {
            unavailable_row(locale)
        };
        container.append(&build_list_note_row(note));
        return;
    }

    for (idx, sink) in sinks.iter().enumerate() {
        let icon = safe_icon(sink.icon_name.as_deref(), "audio-speakers-symbolic");
        let disp_name = format_device_display_name(&sink.description, false, idx, locale);
        let row = build_device_choice_row(&icon, &disp_name, sink.is_default, sink.volume_percent);
        let Some(btn) = row.button else {
            continue;
        };
        btn.update_property(&[gtk4::accessible::Property::Label(&disp_name)]);

        let intent = snap.prepare_audio(AudioAction::SelectOutput(sink.name.clone()));
        btn.set_sensitive(dispatch.writable() && intent.is_ok());
        let dispatch = dispatch.clone();
        btn.connect_clicked(move |_| dispatch.submit(intent.clone()));
        container.append(&row.root);
    }
}

/// Rebuild input source rows below the pinned microphone gain row (row index 0).
pub(super) fn rebuild_source_cards(
    container: &gtk4::Box,
    snap: &AudioSnapshot,
    dispatch: &AudioDispatch,
    locale: UiLocale,
) {
    clear_list_after(container, 1);
    let list_to_show: Vec<_> = snap.sources.iter().filter(|s| !s.is_monitor).collect();
    if list_to_show.is_empty() {
        let note = if !snap.connected() {
            unavailable_row(locale)
        } else if snap.sources.is_empty() {
            tr(locale, "未检测到输入设备。", "No audio inputs detected.")
        } else {
            tr(
                locale,
                "只有回放监听源，无法控制麦克风。",
                "Only playback monitors are available. Microphone controls are disabled.",
            )
        };
        container.append(&build_list_note_row(note));
        return;
    }

    for (idx, src) in list_to_show.into_iter().enumerate() {
        let icon = safe_icon(
            Some("audio-input-microphone-symbolic"),
            "audio-input-microphone-symbolic",
        );
        let disp_name = format_device_display_name(&src.description, true, idx, locale);
        let row = build_device_choice_row(&icon, &disp_name, src.is_default, src.volume_percent);
        let Some(btn) = row.button else {
            continue;
        };
        btn.update_property(&[gtk4::accessible::Property::Label(&disp_name)]);

        let intent = snap.prepare_audio(AudioAction::SelectInput(src.name.clone()));
        btn.set_sensitive(dispatch.writable() && intent.is_ok());
        let dispatch = dispatch.clone();
        btn.connect_clicked(move |_| dispatch.submit(intent.clone()));
        container.append(&row.root);
    }
}
