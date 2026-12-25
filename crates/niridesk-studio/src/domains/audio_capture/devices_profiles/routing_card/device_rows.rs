//! Radio-style sink and source choice rows for Domain 4 Card 1 (`"audio-master"`).
//!
//! - **Owns**: [`ROUTING_COLUMN_MIN_WIDTH`], [`rebuild_sink_cards`], [`rebuild_source_cards`],
//!   and the private `build_device_choice_row` constructor.
//! - **Does NOT own**: Master/microphone volume sliders, over-amplification switch, or snapshot
//!   subscriptions.
//! - **Safety**: Display names are sanitized via [`format_device_display_name`] and tagged with
//!   `.nd-user-content`, while raw `sink.name` / `src.name` identifiers are preserved verbatim for
//!   PipeWire/Pulse `set_default_sink` and `set_default_source` calls.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SinkInfo, SourceInfo};

use super::super::super::{build_list_note_row, clear_list_after};
use super::sanitize::format_device_display_name;
use crate::domains::{build_list_row, build_radio_dot, safe_icon};
use crate::runtime::StudioRuntime;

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

/// Rebuild output sink rows below the pinned master level row (row index 0).
pub(super) fn rebuild_sink_cards(
    container: &gtk4::Box,
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    // Row 0 is the pinned master level row; rebuild only the device rows below it.
    clear_list_after(container, 1);
    if sinks.is_empty() {
        container.append(&build_list_note_row(tr(
            locale,
            "当前未检测到 PipeWire 输出设备。",
            "No active PipeWire output devices detected.",
        )));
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

        // Preserve the raw PipeWire/Pulse sink ID verbatim for routing commands.
        let sink_name = sink.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = sink_name.clone();
            rt_c.tokio_rt.spawn(async move {
                if let Err(err) = audio_c.set_default_sink(&target).await {
                    tracing::warn!(%err, sink = %target, "failed setting default audio sink");
                }
            });
        });

        container.append(&row.root);
    }
}

/// Rebuild input source rows below the pinned microphone gain row (row index 0).
pub(super) fn rebuild_source_cards(
    container: &gtk4::Box,
    sources: &[SourceInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_list_after(container, 1);
    let phys_sources: Vec<&SourceInfo> = sources.iter().filter(|s| !s.is_monitor).collect();
    let list_to_show: Vec<&SourceInfo> = if phys_sources.is_empty() {
        sources.iter().collect()
    } else {
        phys_sources
    };
    if list_to_show.is_empty() {
        container.append(&build_list_note_row(tr(
            locale,
            "未检测到可用麦克风或音频输入设备。",
            "No microphone or audio input devices detected.",
        )));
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

        // Preserve the raw PipeWire/Pulse source ID verbatim for routing commands.
        let src_name = src.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = src_name.clone();
            rt_c.tokio_rt.spawn(async move {
                if let Err(err) = audio_c.set_default_source(&target).await {
                    tracing::warn!(%err, source = %target, "failed setting default audio source");
                }
            });
        });

        container.append(&row.root);
    }
}
