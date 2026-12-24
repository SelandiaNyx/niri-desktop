//! Top-level `build_rail_scene_layout` sizing, anchor placement, pill emission, and
//! `RailDrawCtx` shared by `islands_nav_center` and `islands_telem_end`.

use niridesk_design::ResolvedTheme;
use niridesk_ipc::stage::StageRailState;

use super::super::telemetry_cells::{choose_compact, telem_core_span};
use super::islands_nav_center::emit_islands_nav_apps_center;
use super::islands_telem_end::emit_islands_telem_and_end;
use super::types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterBar, RailSceneLayout,
    RailTextDraw, rail_cross_thickness_px, rgb_to_f32, rgb_to_u8,
};
use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry};


pub(super) struct RailDrawOut<'a> {
    pub(super) hit_boxes: &'a mut Vec<RailHitBox>,
    pub(super) fills: &'a mut Vec<RailFillRect>,
    pub(super) texts: &'a mut Vec<RailTextDraw>,
    pub(super) icons: &'a mut Vec<RailIconDraw>,
    pub(super) meters: &'a mut Vec<RailMeterBar>,
}

pub(super) struct RailDrawCtx<'a> {
    pub(super) state: &'a StageRailState,
    pub(super) theme: &'a ResolvedTheme,
    pub(super) hovered_target: Option<&'a RailHitTarget>,
    pub(super) vertical: bool,
    pub(super) rail_w: i32,
    pub(super) track_origin_cross: i32,
    pub(super) inner_pad: i32,
    pub(super) inner_r: f32,
    pub(super) divider_span: i32,
    pub(super) ws_slide_offset: f32,
    pub(super) btn_cross: i32,
    pub(super) btn_cross_inset: i32,
    pub(super) accent_f: [f32; 4],
    pub(super) accent_soft_f: [f32; 4],
    pub(super) hover_f: [f32; 4],
    pub(super) subtle_cell_f: [f32; 4],
    pub(super) divider_f: [f32; 4],
    pub(super) muted_dot_f: [f32; 4],
    pub(super) trough_f: [f32; 4],
    pub(super) err_f: [f32; 4],
    pub(super) err_hover_f: [f32; 4],
    pub(super) warn_f: [f32; 4],
    pub(super) warn_soft_f: [f32; 4],
    pub(super) ink_u8: [u8; 4],
    pub(super) muted_u8: [u8; 4],
    pub(super) on_accent_u8: [u8; 4],
    pub(super) accent_u8: [u8; 4],
    pub(super) warn_u8: [u8; 4],
    pub(super) brand_span: i32,
    pub(super) ws_widths: &'a [i32],
    pub(super) ws_gap: i32,
    pub(super) nav_pos: i32,
    pub(super) nav_len: i32,
    pub(super) app_cell: i32,
    pub(super) app_gap: i32,
    pub(super) max_apps_budget: usize,
    pub(super) apps_pos: i32,
    pub(super) apps_len: i32,
    pub(super) show_apps_island: bool,
    pub(super) clock_inline_text: &'a str,
    pub(super) media_visible: bool,
    pub(super) media_short_title: Option<&'a str>,
    pub(super) media_span: i32,
    pub(super) cast_visible: bool,
    pub(super) center_has_activity: bool,
    pub(super) activity_span: i32,
    pub(super) center_pos: i32,
    pub(super) actual_center_len: i32,
    pub(super) ctrl_btn: i32,
    pub(super) ctrl_gap: i32,
    pub(super) batt_span: i32,
    pub(super) has_unread: bool,
    pub(super) notif_span: i32,
    pub(super) tray_cell: i32,
    pub(super) telem_compact: bool,
    pub(super) telem_has_both: bool,
    pub(super) telem_len: i32,
    pub(super) telem_pos: i32,
    pub(super) show_telem_island: bool,
    pub(super) end_pos: i32,
}

impl<'a> RailDrawCtx<'a> {
    pub(super) fn make_rect(
        &self,
        major_pos: i32,
        major_size: i32,
        cross_inset: i32,
        cross_size: i32,
    ) -> IntRect {
        if self.vertical {
            IntRect::new(
                self.track_origin_cross + cross_inset,
                major_pos,
                cross_size.max(1),
                major_size.max(1),
            )
        } else {
            IntRect::new(
                major_pos,
                self.track_origin_cross + cross_inset,
                major_size.max(1),
                cross_size.max(1),
            )
        }
    }

    pub(super) fn push_divider(&self, fills: &mut Vec<RailFillRect>, pos: i32) {
        let div_len = (self.rail_w - 22).clamp(14, 24);
        let div_inset = (self.rail_w - div_len) / 2;
        fills.push(RailFillRect {
            rect: self.make_rect(pos + self.divider_span / 2, 1, div_inset, div_len),
            radius_px: 0.5,
            rgba: self.divider_f,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_icon_button_sized(
        &self,
        fills: &mut Vec<RailFillRect>,
        icons: &mut Vec<RailIconDraw>,
        hit_boxes: &mut Vec<RailHitBox>,
        pos: i32,
        span: i32,
        icon_major: i32,
        icon_cross: i32,
        slot: &str,
        target: RailHitTarget,
        active_bg: Option<[f32; 4]>,
        hover_bg: [f32; 4],
    ) {
        let btn_rect = self.make_rect(pos, span, self.btn_cross_inset, self.btn_cross);
        let is_hovered = self.hovered_target == Some(&target);
        if is_hovered {
            fills.push(RailFillRect {
                rect: btn_rect,
                radius_px: self.inner_r,
                rgba: hover_bg,
            });
        } else if let Some(bg) = active_bg {
            fills.push(RailFillRect {
                rect: btn_rect,
                radius_px: self.inner_r,
                rgba: bg,
            });
        }
        let icon_inset = (self.rail_w - icon_cross) / 2;
        let icon_rect = self.make_rect(
            pos + (span - icon_major) / 2,
            icon_major,
            icon_inset,
            icon_cross,
        );
        if let Some(hash) = self.state.ui_icon_hash(slot) {
            icons.push(RailIconDraw {
                rect: icon_rect,
                icon_hash: hash,
                fallback_badge: false,
            });
        } else {
            let d = 6_i32;
            fills.push(RailFillRect {
                rect: self.make_rect(pos + (span - d) / 2, d, (self.rail_w - d) / 2, d),
                radius_px: 3.0,
                rgba: self.muted_dot_f,
            });
        }
        hit_boxes.push(RailHitBox {
            rect: btn_rect,
            target,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_icon_button(
        &self,
        fills: &mut Vec<RailFillRect>,
        icons: &mut Vec<RailIconDraw>,
        hit_boxes: &mut Vec<RailHitBox>,
        pos: i32,
        span: i32,
        icon_px: i32,
        slot: &str,
        target: RailHitTarget,
        active_bg: Option<[f32; 4]>,
        hover_bg: [f32; 4],
    ) {
        self.push_icon_button_sized(
            fills, icons, hit_boxes, pos, span, icon_px, icon_px, slot, target, active_bg, hover_bg,
        );
    }
}

/// Build the complete 4-edge Spatial Glass v2 optical rail geometry, hit-boxes, and UI draw lists.
#[allow(clippy::too_many_arguments)]
pub fn build_rail_scene_layout(
    state: &StageRailState,
    theme: &ResolvedTheme,
    edge: StageEdge,
    output_logical_w: i32,
    output_logical_h: i32,
    margin_px: i32,
    shadow_pad_px: i32,
    hovered_target: Option<&RailHitTarget>,
    ws_slide_offset: f32,
) -> RailSceneLayout {
    let vertical = edge.is_vertical();
    let rail_w = rail_cross_thickness_px(theme, edge);
    let margin = margin_px.max(0);
    let shadow_pad = shadow_pad_px.max(0);
    let island_gap = i32::from(theme.geometry.island_gap_px).clamp(8, 14);
    let exclusive_zone = rail_w + margin;
    let radius_px = f32::from(theme.geometry.island_radius_px).clamp(4.0, (rail_w as f32) * 0.5);
    let inner_r = (radius_px - 4.0).clamp(4.0, 10.0);
    let unified = state.rail_style == "unified_spine";

    let (surface_w, surface_h, track_origin_cross, major_len) = match edge {
        StageEdge::Left => (
            rail_w + margin + shadow_pad,
            output_logical_h.max(240),
            margin,
            output_logical_h.max(240),
        ),
        StageEdge::Right => (
            rail_w + margin + shadow_pad,
            output_logical_h.max(240),
            shadow_pad,
            output_logical_h.max(240),
        ),
        StageEdge::Top => (
            output_logical_w.max(320),
            rail_w + margin + shadow_pad,
            margin,
            output_logical_w.max(320),
        ),
        StageEdge::Bottom => (
            output_logical_w.max(320),
            rail_w + margin + shadow_pad,
            shadow_pad,
            output_logical_w.max(320),
        ),
    };
    let pad_ends = margin.max(8);

    let make_rect =
        |major_pos: i32, major_size: i32, cross_inset: i32, cross_size: i32| -> IntRect {
            if vertical {
                IntRect::new(
                    track_origin_cross + cross_inset,
                    major_pos,
                    cross_size.max(1),
                    major_size.max(1),
                )
            } else {
                IntRect::new(
                    major_pos,
                    track_origin_cross + cross_inset,
                    major_size.max(1),
                    cross_size.max(1),
                )
            }
        };

    // --- Measure exact major-axis extents for all 5 Spatial Glass v2 islands ---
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
    let ws_total: i32 =
        ws_widths.iter().sum::<i32>() + (ws_widths.len().saturating_sub(1) as i32) * ws_gap;
    let nav_len = if state.show_workspaces {
        (inner_pad * 2 + brand_span + divider_span + ws_total).min(major_len / 3)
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
        if state.clock_secondary.is_some() { 56 } else { 46 }
    } else {
        let est_w: i32 = clock_inline_text
            .chars()
            .map(|c| if c.is_ascii() { 8 } else { 12 })
            .sum();
        (est_w + 20).clamp(82, 212)
    };
    let mut activity_span = 0_i32;
    let media_visible =
        state.show_media_capsule && (state.media_present || state.media_playing);
    let media_short_title: Option<String> = if media_visible && !vertical {
        state
            .media_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let mut chars = s.chars();
                let head: String = chars.by_ref().take(12).collect();
                if chars.next().is_some() {
                    format!("{head}…")
                } else {
                    head
                }
            })
    } else {
        None
    };
    let media_span = if !media_visible {
        0
    } else if let Some(ref short) = media_short_title {
        // Estimate CJK chars (~12px) vs ASCII (~7px) for balanced pill sizing without clipping.
        let text_w: i32 = short
            .chars()
            .map(|c| if c.is_ascii() { 7 } else { 12 })
            .sum();
        (28 + text_w).clamp(72, 164)
    } else {
        28
    };
    if state.recording_active {
        activity_span += if vertical { 24 } else { 62 };
    }
    let cast_visible = state.active_cast_count > 0;
    if cast_visible {
        activity_span += if vertical { 26 } else { 66 };
    }
    if state.focus_timer_label.is_some() {
        activity_span += if vertical { 34 } else { 58 };
    }
    if media_visible {
        activity_span += media_span + 2;
    }
    if state.show_activity_dots && state.mic_muted {
        activity_span += 20;
    }
    if state.show_activity_dots && state.idle_inhibited {
        activity_span += 20;
    }
    for cap in state.custom_capsules.iter().take(4) {
        let cap_span = if vertical {
            24
        } else {
            let text_w: i32 = cap
                .text
                .chars()
                .map(|c| if c.is_ascii() { 7 } else { 11 })
                .sum();
            (text_w + 14).clamp(44, 112)
        };
        activity_span += cap_span + 2;
    }
    let center_has_activity = activity_span > 0;
    let center_len = (inner_pad * 2
        + clock_main_span
        + if center_has_activity {
            divider_span + activity_span
        } else {
            0
        })
    .min(major_len / 2);

    // Zone 5: End Island (`end` — Controls Pod + divider + Actions Pod)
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
    // Controls span derived dynamically from visible ordered slots.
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
    // Actions: optional AI Assistant + Quick Control Deck (Power unified into Quick Deck & right-click Deck).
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
    let left_floor = if apps_len > 0 {
        apps_pos + apps_len + island_gap
    } else {
        nav_pos + nav_len + island_gap
    };
    let end_pos = (major_len - pad_ends - end_len).max(left_floor + 40);

    // Zone 4: Telemetry Instrument Strip + SNI System Tray Island (`telemetry`, matching GTK4 `telemetry_window`!)
    let tray_visible_n = if state.show_tray {
        state.tray_items.len().min(8) as i32
    } else {
        0
    };
    let tray_cell = 28_i32;
    let tray_span = if tray_visible_n > 0 {
        tray_visible_n * tray_cell
    } else {
        0
    };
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
    let actual_center_len = (right_ceil - center_pos).clamp(min_center_len, center_len);

    // Emit island pill geometries for optical glass shader (`u_pills[6]`) + scanline blur + input masks.
    let mut pills = Vec::with_capacity(5);
    let show_apps_island =
        apps_len > 0 && (unified || apps_pos + apps_len + island_gap <= center_pos);
    let show_telem_island =
        telem_len > 0 && (unified || telem_pos >= center_pos + actual_center_len + island_gap);

    if unified {
        pills.push(StagePillSpec {
            id: "spine",
            rect: make_rect(pad_ends, (major_len - pad_ends * 2).max(64), 0, rail_w),
            radius_px,
        });
    } else {
        pills.push(StagePillSpec {
            id: "nav",
            rect: make_rect(nav_pos, nav_len, 0, rail_w),
            radius_px,
        });
        if show_apps_island {
            pills.push(StagePillSpec {
                id: "apps",
                rect: make_rect(apps_pos, apps_len, 0, rail_w),
                radius_px,
            });
        }
        pills.push(StagePillSpec {
            id: "center",
            rect: make_rect(center_pos, actual_center_len, 0, rail_w),
            radius_px,
        });
        if show_telem_island {
            pills.push(StagePillSpec {
                id: "telemetry",
                rect: make_rect(telem_pos, telem_len, 0, rail_w),
                radius_px,
            });
        }
        pills.push(StagePillSpec {
            id: "end",
            rect: make_rect(end_pos, end_len, 0, rail_w),
            radius_px,
        });
    }

    // --- Semantic color tokens derived directly from ResolvedTheme ---
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let accent_f = rgb_to_f32(r.accent.r, r.accent.g, r.accent.b, 0.94);
    let accent_soft_f = rgb_to_f32(
        r.accent.r,
        r.accent.g,
        r.accent.b,
        if dark { 0.18 } else { 0.15 },
    );
    let hover_f = rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.11 } else { 0.08 });
    let subtle_cell_f = rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.07 } else { 0.06 });
    let divider_f = rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.14 } else { 0.15 });
    let muted_dot_f = rgb_to_f32(r.ink_muted.r, r.ink_muted.g, r.ink_muted.b, 0.45);
    let trough_f = rgb_to_f32(r.ink.r, r.ink.g, r.ink.b, if dark { 0.15 } else { 0.13 });
    let err_f = rgb_to_f32(r.error.r, r.error.g, r.error.b, 0.94);
    let err_hover_f = rgb_to_f32(r.error.r, r.error.g, r.error.b, 0.22);
    let warn_f = rgb_to_f32(r.warning.r, r.warning.g, r.warning.b, 0.94);
    let warn_soft_f = rgb_to_f32(r.warning.r, r.warning.g, r.warning.b, 0.18);

    let ink_u8 = rgb_to_u8(r.ink.r, r.ink.g, r.ink.b, 255);
    let muted_u8 = rgb_to_u8(r.ink_muted.r, r.ink_muted.g, r.ink_muted.b, 225);
    let on_accent_u8 = rgb_to_u8(r.on_accent.r, r.on_accent.g, r.on_accent.b, 255);
    let accent_u8 = rgb_to_u8(r.accent.r, r.accent.g, r.accent.b, 255);
    let warn_u8 = rgb_to_u8(r.warning.r, r.warning.g, r.warning.b, 255);

    let mut hit_boxes = Vec::with_capacity(40);
    let mut fills = Vec::with_capacity(56);
    let mut texts = Vec::with_capacity(32);
    let mut icons = Vec::with_capacity(28);
    let mut meters = Vec::with_capacity(5);

    let btn_cross = (rail_w - 10).clamp(28, 36);
    let btn_cross_inset = (rail_w - btn_cross) / 2;


    let ctx = RailDrawCtx {
        state,
        theme,
        hovered_target,
        vertical,
        rail_w,
        track_origin_cross,
        inner_pad,
        inner_r,
        divider_span,
        ws_slide_offset,
        btn_cross,
        btn_cross_inset,
        accent_f,
        accent_soft_f,
        hover_f,
        subtle_cell_f,
        divider_f,
        muted_dot_f,
        trough_f,
        err_f,
        err_hover_f,
        warn_f,
        warn_soft_f,
        ink_u8,
        muted_u8,
        on_accent_u8,
        accent_u8,
        warn_u8,
        brand_span,
        ws_widths: &ws_widths,
        ws_gap,
        nav_pos,
        nav_len,
        app_cell,
        app_gap,
        max_apps_budget,
        apps_pos,
        apps_len,
        show_apps_island,
        clock_inline_text: &clock_inline_text,
        media_visible,
        media_short_title: media_short_title.as_deref(),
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
    };
    let mut out = RailDrawOut {
        hit_boxes: &mut hit_boxes,
        fills: &mut fills,
        texts: &mut texts,
        icons: &mut icons,
        meters: &mut meters,
    };
    emit_islands_nav_apps_center(&ctx, &mut out);
    emit_islands_telem_and_end(&ctx, &mut out);

    let geometry = StageSurfaceGeometry {
        edge,
        surface_width: surface_w,
        surface_height: surface_h,
        rail_width_px: rail_w,
        margin_px: margin,
        shadow_pad_px: shadow_pad,
        exclusive_zone,
        pills,
    };

    RailSceneLayout {
        geometry,
        hit_boxes,
        fills,
        texts,
        icons,
        meters,
    }
}
