//! Shared `RailDrawCtx` / `RailDrawOut` contexts and rect/divider/icon-button emitters
//! used by `islands_nav_center` and `islands_telem_end`.

use niridesk_design::ResolvedTheme;
use niridesk_protocol::stage::StageRailState;

use crate::layout::IntRect;
use crate::rail::layout::types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterBar, RailTextDraw,
};

pub(in crate::rail::layout) struct RailDrawOut<'a> {
    pub(in crate::rail::layout) hit_boxes: &'a mut Vec<RailHitBox>,
    pub(in crate::rail::layout) fills: &'a mut Vec<RailFillRect>,
    pub(in crate::rail::layout) texts: &'a mut Vec<RailTextDraw>,
    pub(in crate::rail::layout) icons: &'a mut Vec<RailIconDraw>,
    pub(in crate::rail::layout) meters: &'a mut Vec<RailMeterBar>,
}

pub(in crate::rail::layout) struct RailDrawCtx<'a> {
    pub(in crate::rail::layout) state: &'a StageRailState,
    pub(in crate::rail::layout) theme: &'a ResolvedTheme,
    pub(in crate::rail::layout) hovered_target: Option<&'a RailHitTarget>,
    pub(in crate::rail::layout) vertical: bool,
    pub(in crate::rail::layout) rail_w: i32,
    pub(in crate::rail::layout) track_origin_cross: i32,
    pub(in crate::rail::layout) inner_pad: i32,
    pub(in crate::rail::layout) inner_r: f32,
    pub(in crate::rail::layout) divider_span: i32,
    pub(in crate::rail::layout) ws_slide_offset: f32,
    pub(in crate::rail::layout) btn_cross: i32,
    pub(in crate::rail::layout) btn_cross_inset: i32,
    pub(in crate::rail::layout) accent_f: [f32; 4],
    pub(in crate::rail::layout) accent_soft_f: [f32; 4],
    pub(in crate::rail::layout) hover_f: [f32; 4],
    pub(in crate::rail::layout) subtle_cell_f: [f32; 4],
    pub(in crate::rail::layout) divider_f: [f32; 4],
    pub(in crate::rail::layout) muted_dot_f: [f32; 4],
    pub(in crate::rail::layout) trough_f: [f32; 4],
    pub(in crate::rail::layout) err_f: [f32; 4],
    pub(in crate::rail::layout) err_hover_f: [f32; 4],
    pub(in crate::rail::layout) warn_f: [f32; 4],
    pub(in crate::rail::layout) warn_soft_f: [f32; 4],
    pub(in crate::rail::layout) ink_u8: [u8; 4],
    pub(in crate::rail::layout) muted_u8: [u8; 4],
    pub(in crate::rail::layout) on_accent_u8: [u8; 4],
    pub(in crate::rail::layout) accent_u8: [u8; 4],
    pub(in crate::rail::layout) warn_u8: [u8; 4],
    pub(in crate::rail::layout) brand_span: i32,
    pub(in crate::rail::layout) ws_widths: &'a [i32],
    pub(in crate::rail::layout) ws_gap: i32,
    pub(in crate::rail::layout) nav_pos: i32,
    pub(in crate::rail::layout) nav_len: i32,
    pub(in crate::rail::layout) app_cell: i32,
    pub(in crate::rail::layout) app_gap: i32,
    pub(in crate::rail::layout) max_apps_budget: usize,
    pub(in crate::rail::layout) apps_pos: i32,
    pub(in crate::rail::layout) apps_len: i32,
    pub(in crate::rail::layout) show_apps_island: bool,
    pub(in crate::rail::layout) clock_inline_text: &'a str,
    pub(in crate::rail::layout) media_visible: bool,
    pub(in crate::rail::layout) media_short_title: Option<&'a str>,
    pub(in crate::rail::layout) media_span: i32,
    pub(in crate::rail::layout) cast_visible: bool,
    pub(in crate::rail::layout) center_has_activity: bool,
    pub(in crate::rail::layout) activity_span: i32,
    pub(in crate::rail::layout) center_pos: i32,
    pub(in crate::rail::layout) actual_center_len: i32,
    pub(in crate::rail::layout) ctrl_btn: i32,
    pub(in crate::rail::layout) ctrl_gap: i32,
    pub(in crate::rail::layout) batt_span: i32,
    pub(in crate::rail::layout) has_unread: bool,
    pub(in crate::rail::layout) notif_span: i32,
    pub(in crate::rail::layout) tray_cell: i32,
    pub(in crate::rail::layout) telem_compact: bool,
    pub(in crate::rail::layout) telem_has_both: bool,
    pub(in crate::rail::layout) telem_len: i32,
    pub(in crate::rail::layout) telem_pos: i32,
    pub(in crate::rail::layout) show_telem_island: bool,
    pub(in crate::rail::layout) end_pos: i32,
}

impl<'a> RailDrawCtx<'a> {
    pub(in crate::rail::layout) fn make_rect(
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

    pub(in crate::rail::layout) fn push_divider(&self, fills: &mut Vec<RailFillRect>, pos: i32) {
        let div_len = (self.rail_w - 22).clamp(14, 24);
        let div_inset = (self.rail_w - div_len) / 2;
        fills.push(RailFillRect {
            rect: self.make_rect(pos + self.divider_span / 2, 1, div_inset, div_len),
            radius_px: 0.5,
            rgba: self.divider_f,
        });
    }

    // Explicit split output vecs and per-button geometry/icon/target/color args for hot island builders.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::rail::layout) fn push_icon_button_sized(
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

    // Square-icon convenience wrapper forwarding to `push_icon_button_sized`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::rail::layout) fn push_icon_button(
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
