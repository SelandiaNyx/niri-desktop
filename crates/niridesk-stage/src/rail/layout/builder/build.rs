//! Top-level `build_rail_scene_layout` semantic palette resolution, pill emission, and draw-list
//! assembly.

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::StageRailState;

use super::ctx::{RailDrawCtx, RailDrawOut};
use super::measure::{measure_rail_metrics, sanitize_ws_slide_offset};
use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry};
use crate::rail::layout::islands_nav_center::emit_islands_nav_apps_center;
use crate::rail::layout::islands_telem_end::emit_islands_telem_and_end;
use crate::rail::layout::types::{RailHitTarget, RailSceneLayout, rgb_to_f32, rgb_to_u8};

/// Build the complete 4-edge Spatial Glass v2 optical rail geometry, hit-boxes, and UI draw lists.
// Public scene-builder entry point taking explicit layout, padding, hover, and spring-slide inputs.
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
    let m = measure_rail_metrics(
        state,
        theme,
        edge,
        output_logical_w,
        output_logical_h,
        margin_px,
        shadow_pad_px,
    );
    let safe_ws_slide = sanitize_ws_slide_offset(ws_slide_offset);

    let make_rect =
        |major_pos: i32, major_size: i32, cross_inset: i32, cross_size: i32| -> IntRect {
            if m.vertical {
                IntRect::new(
                    m.track_origin_cross + cross_inset,
                    major_pos,
                    cross_size.max(1),
                    major_size.max(1),
                )
            } else {
                IntRect::new(
                    major_pos,
                    m.track_origin_cross + cross_inset,
                    major_size.max(1),
                    cross_size.max(1),
                )
            }
        };

    // Emit island pill geometries for optical glass shader (`u_pills[6]`) + scanline blur + input masks.
    let mut pills = Vec::with_capacity(5);
    if m.unified {
        pills.push(StagePillSpec {
            id: "spine",
            rect: make_rect(m.pad_ends, (m.major_len - m.pad_ends * 2).max(64), 0, m.rail_w),
            radius_px: m.radius_px,
        });
    } else {
        pills.push(StagePillSpec {
            id: "nav",
            rect: make_rect(m.nav_pos, m.nav_len, 0, m.rail_w),
            radius_px: m.radius_px,
        });
        if m.show_apps_island {
            pills.push(StagePillSpec {
                id: "apps",
                rect: make_rect(m.apps_pos, m.apps_len, 0, m.rail_w),
                radius_px: m.radius_px,
            });
        }
        pills.push(StagePillSpec {
            id: "center",
            rect: make_rect(m.center_pos, m.actual_center_len, 0, m.rail_w),
            radius_px: m.radius_px,
        });
        if m.show_telem_island {
            pills.push(StagePillSpec {
                id: "telemetry",
                rect: make_rect(m.telem_pos, m.telem_len, 0, m.rail_w),
                radius_px: m.radius_px,
            });
        }
        pills.push(StagePillSpec {
            id: "end",
            rect: make_rect(m.end_pos, m.end_len, 0, m.rail_w),
            radius_px: m.radius_px,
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

    let btn_cross = (m.rail_w - 10).clamp(28, 36);
    let btn_cross_inset = (m.rail_w - btn_cross) / 2;

    let ctx = RailDrawCtx {
        state,
        theme,
        hovered_target,
        vertical: m.vertical,
        rail_w: m.rail_w,
        track_origin_cross: m.track_origin_cross,
        inner_pad: m.inner_pad,
        inner_r: m.inner_r,
        divider_span: m.divider_span,
        ws_slide_offset: safe_ws_slide,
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
        brand_span: m.brand_span,
        ws_widths: &m.ws_widths,
        ws_gap: m.ws_gap,
        nav_pos: m.nav_pos,
        nav_len: m.nav_len,
        app_cell: m.app_cell,
        app_gap: m.app_gap,
        max_apps_budget: m.max_apps_budget,
        apps_pos: m.apps_pos,
        apps_len: m.apps_len,
        show_apps_island: m.show_apps_island,
        clock_inline_text: &m.clock_inline_text,
        media_visible: m.media_visible,
        media_short_title: m.media_short_title.as_deref(),
        media_span: m.media_span,
        cast_visible: m.cast_visible,
        center_has_activity: m.center_has_activity,
        activity_span: m.activity_span,
        center_pos: m.center_pos,
        actual_center_len: m.actual_center_len,
        ctrl_btn: m.ctrl_btn,
        ctrl_gap: m.ctrl_gap,
        batt_span: m.batt_span,
        has_unread: m.has_unread,
        notif_span: m.notif_span,
        tray_cell: m.tray_cell,
        telem_compact: m.telem_compact,
        telem_has_both: m.telem_has_both,
        telem_len: m.telem_len,
        telem_pos: m.telem_pos,
        show_telem_island: m.show_telem_island,
        end_pos: m.end_pos,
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
        surface_width: m.surface_w,
        surface_height: m.surface_h,
        rail_width_px: m.rail_w,
        margin_px: m.margin,
        shadow_pad_px: m.shadow_pad,
        exclusive_zone: m.exclusive_zone,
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
