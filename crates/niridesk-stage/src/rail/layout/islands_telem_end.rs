//! Island 4 (Telemetry instrument strip + SNI system tray) and Island 5
//! (End controls pod + wireless battery + actions pod).

use niridesk_protocol::stage::StageRailState;

use super::super::telemetry_cells::{TelemOut, TelemPalette, emit_telemetry_cells};
use super::builder::{RailDrawCtx, RailDrawOut};
use super::types::{
    RailFillRect, RailHitBox, RailHitTarget, RailIconDraw, RailMeterBar, RailTextAlign,
    RailTextDraw,
};
use crate::layout::IntRect;

pub(super) fn emit_islands_telem_and_end(ctx: &RailDrawCtx<'_>, out: &mut RailDrawOut<'_>) {
    let state: &StageRailState = ctx.state;
    let theme = ctx.theme;
    let vertical = ctx.vertical;
    let rail_w = ctx.rail_w;
    let track_origin_cross = ctx.track_origin_cross;
    let inner_pad = ctx.inner_pad;
    let inner_r = ctx.inner_r;
    let divider_span = ctx.divider_span;
    let btn_cross = ctx.btn_cross;
    let btn_cross_inset = ctx.btn_cross_inset;
    let hovered_target = ctx.hovered_target;
    let accent_f = ctx.accent_f;
    let accent_soft_f = ctx.accent_soft_f;
    let hover_f = ctx.hover_f;
    let muted_dot_f = ctx.muted_dot_f;
    let err_hover_f = ctx.err_hover_f;
    let warn_f = ctx.warn_f;
    let warn_soft_f = ctx.warn_soft_f;
    let ink_u8 = ctx.ink_u8;
    let on_accent_u8 = ctx.on_accent_u8;
    let warn_u8 = ctx.warn_u8;
    let ctrl_btn = ctx.ctrl_btn;
    let ctrl_gap = ctx.ctrl_gap;
    let batt_span = ctx.batt_span;
    let has_unread = ctx.has_unread;
    let notif_span = ctx.notif_span;
    let tray_cell = ctx.tray_cell;
    let telem_compact = ctx.telem_compact;
    let telem_has_both = ctx.telem_has_both;
    let telem_len = ctx.telem_len;
    let telem_pos = ctx.telem_pos;
    let show_telem_island = ctx.show_telem_island;
    let end_pos = ctx.end_pos;
    let make_rect = |a, b, c, d| ctx.make_rect(a, b, c, d);
    let push_divider = |fills: &mut Vec<RailFillRect>, pos: i32| ctx.push_divider(fills, pos);
    let push_icon_button = |fills: &mut Vec<RailFillRect>, icons: &mut Vec<RailIconDraw>, hit_boxes: &mut Vec<RailHitBox>, pos: i32, span: i32, ipx: i32, slot: &str, target: RailHitTarget, active_bg: Option<[f32; 4]>, hover_bg: [f32; 4]| ctx.push_icon_button(fills, icons, hit_boxes, pos, span, ipx, slot, target, active_bg, hover_bg);
    let fills: &mut Vec<RailFillRect> = &mut *out.fills;
    let texts: &mut Vec<RailTextDraw> = &mut *out.texts;
    let icons: &mut Vec<RailIconDraw> = &mut *out.icons;
    let meters: &mut Vec<RailMeterBar> = &mut *out.meters;
    let hit_boxes: &mut Vec<RailHitBox> = &mut *out.hit_boxes;

    // =========================================================================
    // ISLAND 4: TELEMETRY INSTRUMENT STRIP + DIVIDER + SNI SYSTEM TRAY
    // =========================================================================
    if show_telem_island {
        let mut tcur = telem_pos + inner_pad;

        if state.show_telemetry {
            let pal = TelemPalette::from_theme(theme);
            tcur = emit_telemetry_cells(
                TelemOut {
                    fills,
                    texts,
                    icons,
                    meters,
                    hit_boxes,
                },
                state,
                &pal,
                vertical,
                telem_compact,
                tcur,
                track_origin_cross,
                rail_w,
                inner_r,
                hovered_target,
            );
        }

        if telem_has_both {
            push_divider(fills, tcur);
            tcur += divider_span;
        }

        // Real HiDPI SNI System Tray Icons (up to 8)
        if state.show_tray {
            let tray_icon_px = 18_i32;
            let tray_icon_inset = (rail_w - tray_icon_px) / 2;
            for item in state.tray_items.iter().take(8) {
                if tcur + tray_cell > telem_pos + telem_len - inner_pad + 4 {
                    break;
                }
                let target = RailHitTarget::TrayItem(item.item_id.clone());
                let hovered = hovered_target == Some(&target);
                let slot_rect = make_rect(tcur, tray_cell - 2, btn_cross_inset, btn_cross);
                if hovered {
                    fills.push(RailFillRect {
                        rect: slot_rect,
                        radius_px: inner_r,
                        rgba: hover_f,
                    });
                }
                let icon_rect = make_rect(
                    tcur + (tray_cell - 2 - tray_icon_px) / 2,
                    tray_icon_px,
                    tray_icon_inset,
                    tray_icon_px,
                );
                if item.icon_hash != 0 {
                    icons.push(RailIconDraw {
                        rect: icon_rect,
                        icon_hash: item.icon_hash,
                        fallback_badge: false,
                    });
                } else if !item.label.is_empty() {
                    let badge = super::islands_nav_center::sanitize_rail_text(&item.label, 2);
                    if !badge.is_empty() {
                        texts.push(RailTextDraw {
                            rect: slot_rect,
                            text: badge,
                            logical_px: 10.0,
                            bold: true,
                            mono: true,
                            color_rgba: ink_u8,
                            align: RailTextAlign::Center,
                        });
                    }
                }
                hit_boxes.push(RailHitBox {
                    rect: slot_rect,
                    target,
                });
                tcur += tray_cell;
            }
        }
    }

    // =========================================================================
    // ISLAND 5: END (Symbolic Controls Pod + Divider + Symbolic Actions Pod)
    // =========================================================================
    {
        let mut ecur = end_pos + inner_pad;

        let mut emitted_controls = 0_i32;
        for slot in &state.end_controls_order {
            let needs_gap = emitted_controls > 0;
            match slot.as_str() {
                "vol" => {
                    if needs_gap {
                        ecur += ctrl_gap;
                    }
                    push_icon_button(
                        fills,
                        icons,
                        hit_boxes,
                        ecur,
                        ctrl_btn,
                        16,
                        "vol",
                        RailHitTarget::Volume,
                        state.volume_muted.then_some(warn_soft_f),
                        hover_f,
                    );
                    ecur += ctrl_btn;
                    emitted_controls += 1;
                }
                "net" => {
                    if needs_gap {
                        ecur += ctrl_gap;
                    }
                    push_icon_button(
                        fills,
                        icons,
                        hit_boxes,
                        ecur,
                        ctrl_btn,
                        16,
                        "net",
                        RailHitTarget::Network,
                        None,
                        hover_f,
                    );
                    ecur += ctrl_btn;
                    emitted_controls += 1;
                }
                "bt" => {
                    if needs_gap {
                        ecur += ctrl_gap;
                    }
                    push_icon_button(
                        fills,
                        icons,
                        hit_boxes,
                        ecur,
                        ctrl_btn,
                        16,
                        "bt",
                        RailHitTarget::Bluetooth,
                        state.bt_connected.then_some(accent_soft_f),
                        hover_f,
                    );
                    ecur += ctrl_btn;
                    emitted_controls += 1;
                }
                "batt" if state.show_wireless_battery => {
                    if let Some(pct) = state.wireless_battery_pct {
                        if needs_gap {
                            ecur += ctrl_gap;
                        }
                        let b_rect = make_rect(ecur, batt_span, btn_cross_inset, btn_cross);
                        let is_low = pct <= 20;
                        let hovered = hovered_target == Some(&RailHitTarget::WirelessBattery);
                        if hovered {
                            fills.push(RailFillRect {
                                rect: b_rect,
                                radius_px: inner_r,
                                rgba: hover_f,
                            });
                        } else if is_low {
                            fills.push(RailFillRect {
                                rect: b_rect,
                                radius_px: inner_r,
                                rgba: warn_soft_f,
                            });
                        }
                        if vertical {
                            if let Some(h) = state.ui_icon_hash("batt") {
                                icons.push(RailIconDraw {
                                    rect: IntRect::new(
                                        track_origin_cross + (rail_w - 14) / 2,
                                        ecur + 3,
                                        14,
                                        14,
                                    ),
                                    icon_hash: h,
                                    fallback_badge: false,
                                });
                            }
                            texts.push(RailTextDraw {
                                rect: IntRect::new(track_origin_cross + 2, ecur + 18, rail_w - 4, 13),
                                text: format!("{pct}%"),
                                logical_px: 9.0,
                                bold: true,
                                mono: true,
                                color_rgba: if is_low { warn_u8 } else { ink_u8 },
                                align: RailTextAlign::Center,
                            });
                        } else {
                            if let Some(h) = state.ui_icon_hash("batt") {
                                icons.push(RailIconDraw {
                                    rect: IntRect::new(
                                        ecur + 5,
                                        track_origin_cross + (rail_w - 15) / 2,
                                        15,
                                        15,
                                    ),
                                    icon_hash: h,
                                    fallback_badge: false,
                                });
                            }
                            texts.push(RailTextDraw {
                                rect: IntRect::new(
                                    ecur + 21,
                                    track_origin_cross + btn_cross_inset,
                                    batt_span - 23,
                                    btn_cross,
                                ),
                                text: format!("{pct}%"),
                                logical_px: 10.0,
                                bold: true,
                                mono: true,
                                color_rgba: if is_low { warn_u8 } else { ink_u8 },
                                align: RailTextAlign::Center,
                            });
                        }
                        hit_boxes.push(RailHitBox {
                            rect: b_rect,
                            target: RailHitTarget::WirelessBattery,
                        });
                        ecur += batt_span;
                        emitted_controls += 1;
                    }
                }
                "perf" if state.show_perf_button => {
                    if needs_gap {
                        ecur += ctrl_gap;
                    }
                    let perf_active =
                        state.perf_mode == "performance" || state.perf_mode == "gaming";
                    push_icon_button(
                        fills,
                        icons,
                        hit_boxes,
                        ecur,
                        ctrl_btn,
                        16,
                        "perf",
                        RailHitTarget::PerfMode,
                        perf_active.then_some(accent_soft_f),
                        hover_f,
                    );
                    ecur += ctrl_btn;
                    emitted_controls += 1;
                }
                "notif" => {
                    if needs_gap {
                        ecur += ctrl_gap;
                    }
                    let notif_rect = make_rect(ecur, notif_span, btn_cross_inset, btn_cross);
                    let notif_hovered = hovered_target == Some(&RailHitTarget::Notifications);
                    if notif_hovered {
                        fills.push(RailFillRect {
                            rect: notif_rect,
                            radius_px: inner_r,
                            rgba: hover_f,
                        });
                    } else if state.dnd_enabled {
                        fills.push(RailFillRect {
                            rect: notif_rect,
                            radius_px: inner_r,
                            rgba: warn_soft_f,
                        });
                    }
                    let bell_icon_rect = if has_unread && !vertical {
                        IntRect::new(ecur + 5, track_origin_cross + (rail_w - 16) / 2, 16, 16)
                    } else {
                        make_rect(ecur + (notif_span - 16) / 2, 16, (rail_w - 16) / 2, 16)
                    };
                    if let Some(h) = state.ui_icon_hash("notif") {
                        icons.push(RailIconDraw {
                            rect: bell_icon_rect,
                            icon_hash: h,
                            fallback_badge: false,
                        });
                    } else {
                        let d = 6_i32;
                        fills.push(RailFillRect {
                            rect: make_rect(ecur + (notif_span - d) / 2, d, (rail_w - d) / 2, d),
                            radius_px: 3.0,
                            rgba: if has_unread { accent_f } else { muted_dot_f },
                        });
                    }
                    if has_unread {
                        let count_txt = if state.unread_notifications > 99 {
                            "99".to_string()
                        } else {
                            state.unread_notifications.to_string()
                        };
                        let badge_w = if count_txt.len() > 1 { 18 } else { 15 };
                        let badge_rect = if vertical {
                            IntRect::new(
                                track_origin_cross + rail_w - badge_w - 3,
                                ecur + notif_span - 14,
                                badge_w,
                                13,
                            )
                        } else {
                            IntRect::new(
                                ecur + 23,
                                track_origin_cross + (rail_w - 16) / 2,
                                badge_w,
                                16,
                            )
                        };
                        fills.push(RailFillRect {
                            rect: badge_rect,
                            radius_px: 7.5,
                            rgba: if state.dnd_enabled { warn_f } else { accent_f },
                        });
                        texts.push(RailTextDraw {
                            rect: badge_rect,
                            text: count_txt,
                            logical_px: 9.0,
                            bold: true,
                            mono: true,
                            color_rgba: on_accent_u8,
                            align: RailTextAlign::Center,
                        });
                    }
                    hit_boxes.push(RailHitBox {
                        rect: notif_rect,
                        target: RailHitTarget::Notifications,
                    });
                    ecur += notif_span;
                    emitted_controls += 1;
                }
                _ => {}
            }
        }

        // Divider between Controls Pod and Actions Pod
        if emitted_controls > 0 {
            push_divider(fills, ecur);
            ecur += divider_span;
        }

        // 5g. Actions Pod: optional AI Assistant Robot + Quick Control Deck
        if state.show_ai_button {
            push_icon_button(
                fills,
                icons,
                hit_boxes,
                ecur,
                ctrl_btn,
                16,
                "ai",
                RailHitTarget::AiDrawer,
                None,
                accent_soft_f,
            );
            ecur += ctrl_btn + ctrl_gap;
        }

        push_icon_button(
            fills,
            icons,
            hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "deck",
            RailHitTarget::QuickDeck,
            None,
            hover_f,
        );
        let _ = err_hover_f;
    }

}
