//! Bounded dimension/offset/text measurement helpers and 5-island major-axis anchor solver
//! for `rail::layout::builder`.

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::StageRailState;

use crate::cli::StageEdge;
use crate::rail::layout::types::rail_cross_thickness_px;
use crate::rail::telemetry_cells::{choose_compact, telem_core_span};
use crate::sanitize::is_bidi_or_invisible_format;

pub(super) const MAX_RAIL_OUTPUT_DIM: i32 = 16_384;
pub(super) const MAX_RAIL_PAD: i32 = 64;
pub(super) const MAX_TEXT_MEASURE_CHARS: usize = 64;

pub(super) fn sanitize_ws_slide_offset(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.clamp(-512.0, 512.0)
    } else {
        0.0
    }
}

pub(super) fn estimate_text_span_px(text: &str, ascii_px: i32, wide_px: i32) -> i32 {
    text.chars()
        .filter(|&c| !c.is_control() && !is_bidi_or_invisible_format(c))
        .take(MAX_TEXT_MEASURE_CHARS)
        .fold(0_i32, |acc, c| {
            acc.saturating_add(if c.is_ascii() { ascii_px } else { wide_px })
        })
}

/// Collapse whitespace (including CR/LF/TAB/VT/FF/NEL) to single ASCII spaces before stripping
/// remaining control and Unicode invisible/BOM/Bidi formatting chars, trim, and cap strictly to
/// `<= max_chars` Unicode scalars (returning `None` for `max_chars == 0` or empty text, reserving
/// 1 scalar for `'…'` when truncating for `max_chars >= 1`).
pub(super) fn truncate_media_title(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut out_len, mut pending_space, mut truncated) = (0_usize, false, false);
    for c in raw.chars() {
        // Collapse whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL separate tokens cleanly.
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() || is_bidi_or_invisible_format(c) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(c);
        out_len += 1;
    }
    if out.is_empty() && !truncated {
        return None;
    }
    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    Some(out)
}

pub(super) struct RailMetrics {
    pub vertical: bool,
    pub rail_w: i32,
    pub margin: i32,
    pub shadow_pad: i32,
    pub exclusive_zone: i32,
    pub radius_px: f32,
    pub inner_r: f32,
    pub unified: bool,
    pub surface_w: i32,
    pub surface_h: i32,
    pub track_origin_cross: i32,
    pub major_len: i32,
    pub pad_ends: i32,
    pub inner_pad: i32,
    pub brand_span: i32,
    pub divider_span: i32,
    pub ws_widths: Vec<i32>,
    pub ws_gap: i32,
    pub nav_pos: i32,
    pub nav_len: i32,
    pub app_cell: i32,
    pub app_gap: i32,
    pub max_apps_budget: usize,
    pub apps_pos: i32,
    pub apps_len: i32,
    pub show_apps_island: bool,
    pub clock_inline_text: String,
    pub media_visible: bool,
    pub media_short_title: Option<String>,
    pub media_span: i32,
    pub cast_visible: bool,
    pub center_has_activity: bool,
    pub activity_span: i32,
    pub center_pos: i32,
    pub actual_center_len: i32,
    pub ctrl_btn: i32,
    pub ctrl_gap: i32,
    pub batt_span: i32,
    pub has_unread: bool,
    pub notif_span: i32,
    pub tray_cell: i32,
    pub telem_compact: bool,
    pub telem_has_both: bool,
    pub telem_len: i32,
    pub telem_pos: i32,
    pub show_telem_island: bool,
    pub end_pos: i32,
    pub end_len: i32,
}

pub(super) fn measure_rail_metrics(
    state: &StageRailState,
    theme: &ResolvedTheme,
    edge: StageEdge,
    output_logical_w: i32,
    output_logical_h: i32,
    margin_px: i32,
    shadow_pad_px: i32,
) -> RailMetrics {
    let vertical = edge.is_vertical();
    let rail_w = rail_cross_thickness_px(theme, edge);
    let margin = margin_px.clamp(0, MAX_RAIL_PAD);
    let shadow_pad = shadow_pad_px.clamp(0, MAX_RAIL_PAD);
    let island_gap = i32::from(theme.geometry.island_gap_px).clamp(8, 14);
    let exclusive_zone = rail_w + margin;
    let radius_px = f32::from(theme.geometry.island_radius_px).clamp(4.0, (rail_w as f32) * 0.5);
    let inner_r = (radius_px - 4.0).clamp(4.0, 10.0);
    let unified = state.rail_style == "unified_spine";

    let safe_w = output_logical_w.clamp(320, MAX_RAIL_OUTPUT_DIM);
    let safe_h = output_logical_h.clamp(240, MAX_RAIL_OUTPUT_DIM);

    let (surface_w, surface_h, track_origin_cross, major_len) = match edge {
        StageEdge::Left => (rail_w + margin + shadow_pad, safe_h, margin, safe_h),
        StageEdge::Right => (rail_w + margin + shadow_pad, safe_h, shadow_pad, safe_h),
        StageEdge::Top => (safe_w, rail_w + margin + shadow_pad, margin, safe_w),
        StageEdge::Bottom => (safe_w, rail_w + margin + shadow_pad, shadow_pad, safe_w),
    };
    let pad_ends = margin.max(8);

    let inner_pad = if vertical { 5 } else { 7 };
    // Horizontal: 40×20 vector lockup inside 48px pill; Vertical: 28×28 stacked lockup inside 34px pill.
    let brand_span = if vertical { 34_i32 } else { 48_i32 };
    let divider_span = 9_i32;

    let ws_widths: Vec<i32> = if state.show_workspaces {
        state
            .workspaces
            .iter()
            .take(10)
            .map(|ws| {
                let is_empty = !ws.active && !ws.occupied;
                if vertical {
                    if is_empty {
                        18
                    } else if ws.active && ws.column_count > 1 {
                        36
                    } else {
                        30
                    }
                } else if is_empty {
                    20
                } else if ws.active && ws.column_count > 1 {
                    if ws.name.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        64
                    } else {
                        40
                    }
                } else if ws.active {
                    if ws.name.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        54
                    } else {
                        32
                    }
                } else {
                    28
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let ws_gap = 3_i32;
    let ws_total: i32 = ws_widths
        .iter()
        .fold(0_i32, |acc, &w| acc.saturating_add(w))
        .saturating_add((ws_widths.len().saturating_sub(1) as i32).saturating_mul(ws_gap));
    let nav_len = if state.show_workspaces {
        (inner_pad * 2 + brand_span + divider_span)
            .saturating_add(ws_total)
            .min(major_len / 3)
    } else {
        inner_pad * 2 + brand_span
    };

    // Zone 2: Running Applications Dock (`apps`)
    let app_cell = 34_i32;
    let app_gap = 2_i32;
    let max_apps_budget = 8_usize;
    let apps_count = if state.show_running_apps {
        state.apps.len().min(max_apps_budget) as i32
    } else {
        0
    };
    let apps_len = if apps_count > 0 {
        (inner_pad * 2 + apps_count * app_cell + (apps_count - 1).max(0) * app_gap)
            .min(major_len / 4)
    } else {
        0
    };

    // Zone 3: Center Dynamic Island (`center`)
    let clock_inline_text = match state.clock_secondary.as_deref() {
        Some(sec) if !sec.is_empty() => format!("{} · {}", state.clock_primary, sec),
        _ => state.clock_primary.clone(),
    };
    let clock_main_span = if vertical {
        if state.clock_secondary.as_deref().is_some_and(|s| !s.is_empty()) {
            56
        } else {
            46
        }
    } else {
        let est_w = estimate_text_span_px(&clock_inline_text, 8, 12);
        est_w.saturating_add(20).clamp(82, 212)
    };
    let mut activity_span = 0_i32;
    let media_visible =
        state.show_media_capsule && (state.media_present || state.media_playing);
    let media_short_title = if media_visible && !vertical {
        state
            .media_label
            .as_deref()
            .and_then(|s| truncate_media_title(s, 12))
    } else {
        None
    };
    let media_span = if !media_visible {
        0
    } else if let Some(ref short) = media_short_title {
        let text_w = estimate_text_span_px(short, 7, 12);
        text_w.saturating_add(28).clamp(72, 164)
    } else {
        28
    };
    if state.recording_active {
        activity_span = activity_span.saturating_add(if vertical { 24 } else { 62 });
    }
    let cast_visible = state.active_cast_count > 0;
    if cast_visible {
        activity_span = activity_span.saturating_add(if vertical { 26 } else { 66 });
    }
    if state.focus_timer_label.is_some() {
        activity_span = activity_span.saturating_add(if vertical { 34 } else { 58 });
    }
    if media_visible {
        activity_span = activity_span.saturating_add(media_span + 2);
    }
    if state.show_activity_dots && state.mic_muted {
        activity_span = activity_span.saturating_add(20);
    }
    if state.show_activity_dots && state.idle_inhibited {
        activity_span = activity_span.saturating_add(20);
    }
    for cap in state.custom_capsules.iter().take(4) {
        let cap_span = if vertical {
            24
        } else {
            let text_w = estimate_text_span_px(&cap.text, 7, 11);
            text_w.saturating_add(14).clamp(44, 112)
        };
        activity_span = activity_span.saturating_add(cap_span + 2);
    }
    let center_has_activity = activity_span > 0;
    let center_len = (inner_pad * 2)
        .saturating_add(clock_main_span)
        .saturating_add(if center_has_activity {
            divider_span.saturating_add(activity_span)
        } else {
            0
        })
        .min(major_len / 2)
        .max(1);

    // Zone 5: End Island (`end`)
    let ctrl_btn = 30_i32;
    let ctrl_gap = 2_i32;
    let has_wireless_batt = state.show_wireless_battery && state.wireless_battery_pct.is_some();
    let batt_span = if has_wireless_batt {
        if vertical { 34 } else { 52 }
    } else {
        0
    };
    let has_unread = state.unread_notifications > 0;
    let notif_span = if has_unread && !vertical {
        44
    } else {
        ctrl_btn
    };
    let mut controls_count = 0_i32;
    let mut controls_span = 0_i32;
    for slot in &state.end_controls_order {
        let slot_span = match slot.as_str() {
            "vol" | "net" | "bt" => ctrl_btn,
            "batt" if has_wireless_batt => batt_span,
            "perf" if state.show_perf_button => ctrl_btn,
            "notif" => notif_span,
            _ => continue,
        };
        if controls_count > 0 {
            controls_span += ctrl_gap;
        }
        controls_span += slot_span;
        controls_count += 1;
    }
    let actions_span = if state.show_ai_button {
        ctrl_btn * 2 + ctrl_gap
    } else {
        ctrl_btn
    };
    let end_div = if controls_count > 0 { divider_span } else { 0 };
    let end_len =
        (inner_pad * 2 + controls_span + end_div + actions_span).min((major_len * 2) / 5);

    // --- Non-overlapping 5-island major-axis anchor bounds ---
    let nav_pos = pad_ends;
    let apps_pos = nav_pos + nav_len + island_gap;
    let left_floor_no_apps = nav_pos + nav_len + island_gap;
    let left_floor_with_apps = apps_pos + apps_len + island_gap;
    // Drop optional running-apps island on ultra-narrow outputs when keeping it would collide
    // with `center` or push `end` off the screen edge.
    let apps_fits = apps_len > 0
        && major_len - pad_ends - end_len >= left_floor_with_apps + 56 + island_gap;
    let left_floor = if apps_fits {
        left_floor_with_apps
    } else {
        left_floor_no_apps
    };
    // Clamp `end_pos` within `[0, major_len - end_len]` so large padding on ultra-narrow outputs
    // never pushes the end island past `major_len`.
    let end_max = (major_len - end_len).max(0);
    let end_pos = (major_len - pad_ends - end_len)
        .max(left_floor + 40)
        .clamp(0, end_max);

    // Zone 4: Telemetry Instrument Strip + SNI System Tray Island
    let tray_visible_n = if state.show_tray {
        state.tray_items.len().min(8) as i32
    } else {
        0
    };
    let tray_cell = 28_i32;
    let tray_span = tray_visible_n * tray_cell;
    let telem_core_full = if state.show_telemetry {
        telem_core_span(vertical, false)
    } else {
        0
    };
    let telem_has_both = telem_core_full > 0 && tray_span > 0;
    let telem_len_full = if telem_core_full > 0 || tray_span > 0 {
        inner_pad * 2 + telem_core_full + if telem_has_both { divider_span } else { 0 } + tray_span
    } else {
        0
    };
    let center_min = inner_pad * 2 + clock_main_span;
    let telem_room = end_pos - island_gap - center_min - island_gap - left_floor;
    let telem_compact =
        state.show_telemetry && !vertical && choose_compact(telem_room, telem_len_full);
    let telem_core_span_active = if state.show_telemetry {
        telem_core_span(vertical, telem_compact)
    } else {
        0
    };
    let telem_len = if telem_core_span_active > 0 || tray_span > 0 {
        (inner_pad * 2
            + telem_core_span_active
            + if telem_has_both { divider_span } else { 0 }
            + tray_span)
            .min((major_len * 2) / 5)
    } else {
        0
    };

    let telem_pos = if telem_len > 0 {
        (end_pos - island_gap - telem_len).max(left_floor)
    } else {
        end_pos
    };
    let right_ceil = if telem_len > 0 {
        telem_pos - island_gap
    } else {
        end_pos - island_gap
    };
    let center_pos_raw = (major_len - center_len) / 2;
    let center_pos = center_pos_raw
        .max(left_floor)
        .min((right_ceil - center_len).max(left_floor));
    let min_center_len = 56.min(center_len);
    let max_center_fit = (right_ceil - center_pos).max(1);
    let actual_center_len = max_center_fit.clamp(min_center_len.min(max_center_fit), center_len);

    let show_apps_island =
        apps_len > 0 && (unified || (apps_fits && apps_pos + apps_len + island_gap <= center_pos));
    let show_telem_island =
        telem_len > 0 && (unified || telem_pos >= center_pos + actual_center_len + island_gap);

    RailMetrics {
        vertical,
        rail_w,
        margin,
        shadow_pad,
        exclusive_zone,
        radius_px,
        inner_r,
        unified,
        surface_w,
        surface_h,
        track_origin_cross,
        major_len,
        pad_ends,
        inner_pad,
        brand_span,
        divider_span,
        ws_widths,
        ws_gap,
        nav_pos,
        nav_len,
        app_cell,
        app_gap,
        max_apps_budget,
        apps_pos,
        apps_len,
        show_apps_island,
        clock_inline_text,
        media_visible,
        media_short_title,
        media_span,
        cast_visible,
        center_has_activity,
        activity_span,
        center_pos,
        actual_center_len,
        ctrl_btn,
        ctrl_gap,
        batt_span,
        has_unread,
        notif_span,
        tray_cell,
        telem_compact,
        telem_has_both,
        telem_len,
        telem_pos,
        show_telem_island,
        end_pos,
        end_len,
    }
}
