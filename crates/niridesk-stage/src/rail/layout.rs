//! Spatial Glass v2 5-island (`FloatingIslands`) & `UnifiedSpine` optical rail layout across all 4 edges.
//!
//! # Responsibilities
//! - Mirrors `niridesk-shell`'s GTK4 5-island Spatial Glass v2 visual hierarchy pixel-for-pixel
//!   inside a single zero-GTK Wayland layer surface (`niridesk-stage-rail`):
//!   1. `nav`: 20×20 themed brand SVG emblem + hairline divider + fluid workspace strip with
//!      occupied numbers, compact empty micro-dots, and 2D `WorkspaceColumnPips`.
//!   2. `apps`: Elastic running applications dock with real 20×20 HiDPI `.desktop` app icons,
//!      focused accent glow/underline, and `1..=4` multi-window indicator pips (hidden when empty).
//!   3. `center`: Centered Dynamic Island (`HH:MM · Day` inline on horizontal rails, `HH / MM / Day`
//!      stacked on vertical rails) + conditional activity capsule (recording pill, focus timer,
//!      MPRIS play/pause icon, DND/mic-muted/awake micro-icons).
//!   4. `telemetry`: Instrument Strip (`CPU`/`GPU`/`MEM` 16×16 symbolic glyphs + right-aligned
//!      tabular stack + axis-aware level gauge; `NET` dual-row `↓`/`↑` activity) + hairline
//!      divider + up to 8 real HiDPI SNI system tray icons.
//!   5. `end`: Full symbolic SVG icon Controls Pod (Volume, Network, Bluetooth, optional Wireless
//!      Battery capsule, Performance Mode, Notification Bell + compact unread badge) + hairline
//!      divider + Actions Pod (AI Drawer, Quick Deck with brightness scroll, Power Menu).
//! - Computes exact [`StageSurfaceGeometry`] (`exclusive_zone = rail_cross + margin_px`, strictly
//!   excluding `shadow_pad_px`), concentric inner radii (`R_inner = max(3, R_outer - 4)`), and
//!   non-overlapping island placement across `Left`, `Right`, `Top`, and `Bottom` edges.
//!
//! # Non-Responsibilities
//! - Does NOT call Wayland or OpenGL APIs directly.

use niridesk_design::ResolvedTheme;
use niridesk_ipc::stage::StageRailState;

use super::telemetry_cells::{
    TelemOut, TelemPalette, choose_compact, emit_telemetry_cells, telem_core_span,
};
use crate::cli::StageEdge;
use crate::layout::{IntRect, StagePillSpec, StageSurfaceGeometry};

/// Interactive hit-target classification inside the Stage optical rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailHitTarget {
    Launcher,
    Workspace(u8),
    AppWindow(u64),
    Clock,
    Recording,
    CastPill,
    MediaCapsule,
    TelemetryCpu,
    TelemetryGpu,
    TelemetryMem,
    TelemetryNet,
    TrayItem(String),
    Volume,
    Network,
    Bluetooth,
    WirelessBattery,
    PerfMode,
    Notifications,
    AiDrawer,
    QuickDeck,
}

impl RailHitTarget {
    /// Stable tooltip lookup key sent to `niridesk-shell` via `StageRailAction::HoverTargetChanged`.
    pub fn tooltip_key(&self) -> String {
        match self {
            Self::Launcher => "launcher".to_string(),
            Self::Workspace(idx) => format!("ws:{idx}"),
            Self::AppWindow(wid) => format!("app:{wid}"),
            Self::Clock => "clock".to_string(),
            Self::Recording => "recording".to_string(),
            Self::CastPill => "cast".to_string(),
            Self::MediaCapsule => "media".to_string(),
            Self::TelemetryCpu => "telem_cpu".to_string(),
            Self::TelemetryGpu => "telem_gpu".to_string(),
            Self::TelemetryMem => "telem_mem".to_string(),
            Self::TelemetryNet => "telem_net".to_string(),
            Self::TrayItem(id) => format!("tray:{id}"),
            Self::Volume => "vol".to_string(),
            Self::Network => "net".to_string(),
            Self::Bluetooth => "bt".to_string(),
            Self::WirelessBattery => "batt".to_string(),
            Self::PerfMode => "perf".to_string(),
            Self::Notifications => "notif".to_string(),
            Self::AiDrawer => "ai".to_string(),
            Self::QuickDeck => "deck".to_string(),
        }
    }
}

/// Horizontal text alignment inside [`RailTextDraw::rect`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RailTextAlign {
    #[default]
    Center,
    Left,
    Right,
}

/// Interactive hit-box inside surface-local logical coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailHitBox {
    pub rect: IntRect,
    pub target: RailHitTarget,
}

/// Solid/translucent rounded UI pill, hairline divider, hover highlight, or indicator dot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RailFillRect {
    pub rect: IntRect,
    pub radius_px: f32,
    pub rgba: [f32; 4],
}

/// Text label placement rasterized via [`crate::ffi::text_atlas::TextAtlas`].
#[derive(Debug, Clone, PartialEq)]
pub struct RailTextDraw {
    pub rect: IntRect,
    pub text: String,
    pub logical_px: f32,
    pub bold: bool,
    pub mono: bool,
    pub color_rgba: [u8; 4],
    pub align: RailTextAlign,
}

/// HiDPI RGBA8 icon placement sampled from [`super::icon_cache::TrayIconCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RailIconDraw {
    pub rect: IntRect,
    pub icon_hash: u64,
    pub fallback_badge: bool,
}

/// Fill direction for [`RailMeterBar`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RailMeterAxis {
    #[default]
    Horizontal,
    VerticalUp,
}

/// Axis-aware level gauge or media progress bar inside the optical rail.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RailMeterBar {
    pub track_rect: IntRect,
    pub fill_fraction: f32,
    pub fill_rgba: [f32; 4],
    pub track_rgba: [f32; 4],
    pub axis: RailMeterAxis,
}

/// Complete per-frame logical layout + UI draw lists for `niridesk-stage --role full`.
#[derive(Debug, Clone)]
pub struct RailSceneLayout {
    pub geometry: StageSurfaceGeometry,
    pub hit_boxes: Vec<RailHitBox>,
    pub fills: Vec<RailFillRect>,
    pub texts: Vec<RailTextDraw>,
    pub icons: Vec<RailIconDraw>,
    pub meters: Vec<RailMeterBar>,
}

impl RailSceneLayout {
    /// Locate the interactive hit-box containing logical coordinate `(px, py)`.
    pub fn hit_box_at(&self, px: f64, py: f64) -> Option<&RailHitBox> {
        self.hit_boxes.iter().find(|b| b.rect.contains(px, py))
    }

    /// Locate the interactive sub-element containing logical coordinate `(px, py)`.
    pub fn hit_target(&self, px: f64, py: f64) -> Option<&RailHitTarget> {
        self.hit_box_at(px, py).map(|b| &b.target)
    }
}

/// Resolve the authoritative cross-axis thickness of the rail matching GTK4 Spatial Glass v2:
/// horizontal rails (`Top`/`Bottom`) use a sleek `44px` height; vertical rails use the archetype's
/// `rail_width_px` (`48` / `52` / `44`).
pub fn rail_cross_thickness_px(theme: &ResolvedTheme, edge: StageEdge) -> i32 {
    if edge.is_vertical() {
        i32::from(theme.geometry.rail_width_px).clamp(44, 56)
    } else {
        44
    }
}

/// Resolve screen-edge margin matching `theme.geometry.island_margin_px` (`6..=10px`).
pub fn rail_edge_margin_px(theme: &ResolvedTheme) -> i32 {
    i32::from(theme.geometry.island_margin_px).clamp(6, 10)
}

fn rgb_to_f32(r: u8, g: u8, b: u8, a: f32) -> [f32; 4] {
    [
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        a,
    ]
}

fn rgb_to_u8(r: u8, g: u8, b: u8, a: u8) -> [u8; 4] {
    [r, g, b, a]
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

    let ws_widths: Vec<i32> = state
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
        .collect();
    let ws_gap = 3_i32;
    let ws_total: i32 =
        ws_widths.iter().sum::<i32>() + (ws_widths.len().saturating_sub(1) as i32) * ws_gap;
    let nav_len = (inner_pad * 2 + brand_span + divider_span + ws_total).min(major_len / 3);

    // Zone 2: Running Applications Dock (`apps`)
    let app_cell = 34_i32;
    let app_gap = 2_i32;
    let max_apps_budget = 8_usize;
    let apps_count = state.apps.len().min(max_apps_budget) as i32;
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
        56
    } else {
        let approx = (clock_inline_text.chars().count() as i32) * 9 + 20;
        approx.clamp(82, 148)
    };
    let mut activity_span = 0_i32;
    let media_visible = state.media_present || state.media_playing;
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
    if state.mic_muted {
        activity_span += 20;
    }
    if state.idle_inhibited {
        activity_span += 20;
    }
    let center_has_activity = activity_span > 0;
    let center_len = (inner_pad * 2
        + clock_main_span
        + if center_has_activity {
            divider_span + activity_span
        } else {
            0
        })
    .min(major_len / 3);

    // Zone 5: End Island (`end` — Controls Pod + divider + Actions Pod)
    let ctrl_btn = 30_i32;
    let ctrl_gap = 2_i32;
    let has_wireless_batt = state.wireless_battery_pct.is_some();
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
    // Controls: vol + net + bt + [batt] + perf + notif
    let controls_count = 5 + i32::from(has_wireless_batt);
    let controls_span = ctrl_btn * 4 + notif_span + batt_span + (controls_count - 1) * ctrl_gap;
    // Actions: AI Assistant + Quick Control Deck (Power unified into Quick Deck & right-click Deck).
    let actions_span = ctrl_btn * 2 + ctrl_gap;
    let end_len =
        (inner_pad * 2 + controls_span + divider_span + actions_span).min((major_len * 2) / 5);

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
    let tray_visible_n = state.tray_items.len().min(8) as i32;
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
    let actual_center_len = (right_ceil - center_pos).clamp(56, center_len);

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

    let push_divider = |fills: &mut Vec<RailFillRect>, pos: i32| {
        let div_len = (rail_w - 22).clamp(14, 24);
        let div_inset = (rail_w - div_len) / 2;
        fills.push(RailFillRect {
            rect: make_rect(pos + divider_span / 2, 1, div_inset, div_len),
            radius_px: 0.5,
            rgba: divider_f,
        });
    };

    // Helper: draw a centered icon button (`icon_major × icon_cross` symbolic/brand icon from hash cache).
    let push_icon_button_sized = |fills: &mut Vec<RailFillRect>,
                                  icons: &mut Vec<RailIconDraw>,
                                  hit_boxes: &mut Vec<RailHitBox>,
                                  pos: i32,
                                  span: i32,
                                  icon_major: i32,
                                  icon_cross: i32,
                                  slot: &str,
                                  target: RailHitTarget,
                                  active_bg: Option<[f32; 4]>,
                                  hover_bg: [f32; 4]| {
        let btn_rect = make_rect(pos, span, btn_cross_inset, btn_cross);
        let is_hovered = hovered_target == Some(&target);
        if is_hovered {
            fills.push(RailFillRect {
                rect: btn_rect,
                radius_px: inner_r,
                rgba: hover_bg,
            });
        } else if let Some(bg) = active_bg {
            fills.push(RailFillRect {
                rect: btn_rect,
                radius_px: inner_r,
                rgba: bg,
            });
        }
        let icon_inset = (rail_w - icon_cross) / 2;
        let icon_rect = make_rect(
            pos + (span - icon_major) / 2,
            icon_major,
            icon_inset,
            icon_cross,
        );
        if let Some(hash) = state.ui_icon_hash(slot) {
            icons.push(RailIconDraw {
                rect: icon_rect,
                icon_hash: hash,
                fallback_badge: false,
            });
        } else {
            // Subtle geometric ring dot fallback when running standalone without Shell icon uploads.
            let d = 6_i32;
            fills.push(RailFillRect {
                rect: make_rect(pos + (span - d) / 2, d, (rail_w - d) / 2, d),
                radius_px: 3.0,
                rgba: muted_dot_f,
            });
        }
        hit_boxes.push(RailHitBox {
            rect: btn_rect,
            target,
        });
    };

    let push_icon_button = |fills: &mut Vec<RailFillRect>,
                            icons: &mut Vec<RailIconDraw>,
                            hit_boxes: &mut Vec<RailHitBox>,
                            pos: i32,
                            span: i32,
                            icon_px: i32,
                            slot: &str,
                            target: RailHitTarget,
                            active_bg: Option<[f32; 4]>,
                            hover_bg: [f32; 4]| {
        push_icon_button_sized(
            fills, icons, hit_boxes, pos, span, icon_px, icon_px, slot, target, active_bg, hover_bg,
        );
    };

    // =========================================================================
    // ISLAND 1: NAV (Brand SVG Emblem + Divider + Workspaces + Column Pips)
    // =========================================================================
    let mut cur = nav_pos + inner_pad;
    let (brand_major, brand_cross) = if vertical { (28, 28) } else { (40, 20) };
    push_icon_button_sized(
        &mut fills,
        &mut icons,
        &mut hit_boxes,
        cur,
        brand_span,
        brand_major,
        brand_cross,
        "brand",
        RailHitTarget::Launcher,
        None,
        accent_soft_f,
    );
    cur += brand_span;
    push_divider(&mut fills, cur);
    cur += divider_span;

    for (ws, &w_span) in state.workspaces.iter().take(10).zip(ws_widths.iter()) {
        if cur + w_span > nav_pos + nav_len - inner_pad + 2 {
            break;
        }
        let target = RailHitTarget::Workspace(ws.idx);
        let hovered = hovered_target == Some(&target);
        let is_empty = !ws.active && !ws.occupied;
        let cell_rect = make_rect(cur, w_span, btn_cross_inset, btn_cross);

        if ws.active {
            let slide_px = (ws_slide_offset * 4.0).round() as i32;
            let active_rect = make_rect(cur + slide_px, w_span, btn_cross_inset, btn_cross);
            fills.push(RailFillRect {
                rect: active_rect,
                radius_px: inner_r,
                rgba: accent_f,
            });
            let has_pips = ws.column_count > 1;
            let lbl_rect = if !vertical && has_pips {
                make_rect(cur + slide_px + 2, w_span - 12, btn_cross_inset, btn_cross)
            } else if vertical && has_pips {
                make_rect(cur + slide_px + 1, w_span - 8, btn_cross_inset, btn_cross)
            } else {
                active_rect
            };
            texts.push(RailTextDraw {
                rect: lbl_rect,
                text: match ws.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(name) if !vertical => {
                        let short: String = name.chars().take(3).collect();
                        format!("{}·{short}", ws.idx)
                    }
                    Some(_) => format!("{}·", ws.idx),
                    None => ws.idx.to_string(),
                },
                logical_px: 12.0,
                bold: true,
                mono: true,
                color_rgba: on_accent_u8,
                align: RailTextAlign::Center,
            });
            if has_pips {
                let pip_n = i32::from(ws.column_count.min(4));
                let pip_color = rgb_to_f32(r.on_accent.r, r.on_accent.g, r.on_accent.b, 0.85);
                if vertical {
                    let row_w = pip_n * 3 + (pip_n - 1) * 2;
                    let sx = track_origin_cross + (rail_w - row_w) / 2;
                    let py = cur + slide_px + w_span - 7;
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(sx + p * 5, py, 3, 3),
                            radius_px: 1.5,
                            rgba: pip_color,
                        });
                    }
                } else {
                    let col_h = pip_n * 3 + (pip_n - 1) * 2;
                    let sy = track_origin_cross + (rail_w - col_h) / 2;
                    let px = cur + slide_px + w_span - 9;
                    for p in 0..pip_n {
                        fills.push(RailFillRect {
                            rect: IntRect::new(px, sy + p * 5, 3, 3),
                            radius_px: 1.5,
                            rgba: pip_color,
                        });
                    }
                }
            }
        } else if !is_empty || hovered {
            fills.push(RailFillRect {
                rect: cell_rect,
                radius_px: inner_r,
                rgba: if hovered { hover_f } else { subtle_cell_f },
            });
            texts.push(RailTextDraw {
                rect: cell_rect,
                text: match ws.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(_) => format!("{}·", ws.idx),
                    None => ws.idx.to_string(),
                },
                logical_px: 11.5,
                bold: false,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
        } else {
            let dot_d = 6_i32;
            let dot_rect = make_rect(
                cur + (w_span - dot_d) / 2,
                dot_d,
                (rail_w - dot_d) / 2,
                dot_d,
            );
            fills.push(RailFillRect {
                rect: dot_rect,
                radius_px: 3.0,
                rgba: muted_dot_f,
            });
        }

        hit_boxes.push(RailHitBox {
            rect: cell_rect,
            target,
        });
        cur += w_span + ws_gap;
    }

    // =========================================================================
    // ISLAND 2: RUNNING APPLICATIONS DOCK (Real HiDPI `.desktop` App Icons!)
    // =========================================================================
    if show_apps_island {
        let mut acur = apps_pos + inner_pad;
        let app_icon_px = 20_i32;
        for app in state.apps.iter().take(max_apps_budget) {
            if acur + app_cell > apps_pos + apps_len - inner_pad + 2 {
                break;
            }
            let target = RailHitTarget::AppWindow(app.window_id);
            let hovered = hovered_target == Some(&target);
            let app_rect = make_rect(acur, app_cell, btn_cross_inset, btn_cross);

            if app.focused || hovered {
                fills.push(RailFillRect {
                    rect: app_rect,
                    radius_px: inner_r,
                    rgba: if app.focused { accent_soft_f } else { hover_f },
                });
            }

            // Center the 20×20 real HiDPI app icon slightly shifted to leave crisp room for pips.
            let icon_cross_inset = if vertical {
                (rail_w - app_icon_px) / 2
            } else {
                (rail_w - app_icon_px) / 2 - 2
            };
            let icon_rect = make_rect(
                acur + (app_cell - app_icon_px) / 2,
                app_icon_px,
                icon_cross_inset,
                app_icon_px,
            );
            if let Some(hash) = app.icon_hash.filter(|&h| h != 0) {
                icons.push(RailIconDraw {
                    rect: icon_rect,
                    icon_hash: hash,
                    fallback_badge: false,
                });
            } else {
                let monogram = if app.label.is_empty() {
                    app.app_id
                        .chars()
                        .next()
                        .map(|c| c.to_ascii_uppercase().to_string())
                        .unwrap_or_else(|| "·".to_string())
                } else {
                    app.label.clone()
                };
                texts.push(RailTextDraw {
                    rect: icon_rect,
                    text: monogram,
                    logical_px: 10.5,
                    bold: app.focused,
                    mono: true,
                    color_rgba: if app.focused { accent_u8 } else { ink_u8 },
                    align: RailTextAlign::Center,
                });
            }

            // Focused indicator bar OR multi-window pips (`1..=4` dots matching `running_apps.rs`).
            let pip_count = i32::from(app.window_count.clamp(1, 4));
            if pip_count > 1 {
                let total_w = pip_count * 3 + (pip_count - 1) * 2;
                let base_major = acur + (app_cell - total_w) / 2;
                for p in 0..pip_count {
                    let pip_rect = if vertical {
                        IntRect::new(track_origin_cross + 3, base_major + p * 5, 3, 3)
                    } else {
                        IntRect::new(base_major + p * 5, track_origin_cross + rail_w - 6, 3, 3)
                    };
                    fills.push(RailFillRect {
                        rect: pip_rect,
                        radius_px: 1.5,
                        rgba: if app.focused && p == 0 {
                            accent_f
                        } else {
                            muted_dot_f
                        },
                    });
                }
            } else if app.focused {
                let bar_rect = if vertical {
                    IntRect::new(track_origin_cross + 3, acur + 10, 3, 14)
                } else {
                    IntRect::new(acur + 11, track_origin_cross + rail_w - 6, 12, 3)
                };
                fills.push(RailFillRect {
                    rect: bar_rect,
                    radius_px: 1.5,
                    rgba: accent_f,
                });
            }

            hit_boxes.push(RailHitBox {
                rect: app_rect,
                target,
            });
            acur += app_cell + app_gap;
        }
    }

    // =========================================================================
    // ISLAND 3: CENTER DYNAMIC ISLAND (Clock + Recording / Focus / MPRIS / Dots)
    // =========================================================================
    {
        let mut ccur = center_pos + inner_pad;
        let clock_span = (actual_center_len
            - inner_pad * 2
            - if center_has_activity {
                divider_span + activity_span
            } else {
                0
            })
        .max(48);
        let clk_rect = make_rect(ccur, clock_span, btn_cross_inset, btn_cross);
        if hovered_target == Some(&RailHitTarget::Clock) {
            fills.push(RailFillRect {
                rect: clk_rect,
                radius_px: inner_r,
                rgba: hover_f,
            });
        }
        if vertical {
            // Classic 3-line stacked vertical clock: HH / MM / Day
            let (hh, mm) = state
                .clock_primary
                .split_once(':')
                .unwrap_or((&state.clock_primary, ""));
            let hh_rect = IntRect::new(track_origin_cross + 2, ccur + 2, rail_w - 4, 18);
            let mm_rect = IntRect::new(track_origin_cross + 2, ccur + 19, rail_w - 4, 16);
            texts.push(RailTextDraw {
                rect: hh_rect,
                text: hh.to_string(),
                logical_px: 13.0,
                bold: true,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
            if !mm.is_empty() {
                texts.push(RailTextDraw {
                    rect: mm_rect,
                    text: mm.to_string(),
                    logical_px: 12.0,
                    bold: false,
                    mono: true,
                    color_rgba: muted_u8,
                    align: RailTextAlign::Center,
                });
            }
            if let Some(ref sec) = state.clock_secondary {
                let day_rect = IntRect::new(track_origin_cross + 2, ccur + 36, rail_w - 4, 14);
                texts.push(RailTextDraw {
                    rect: day_rect,
                    text: sec.clone(),
                    logical_px: 9.0,
                    bold: false,
                    mono: false,
                    color_rgba: muted_u8,
                    align: RailTextAlign::Center,
                });
            }
        } else {
            // Sleek horizontal inline clock: `HH:MM · Day`
            texts.push(RailTextDraw {
                rect: clk_rect,
                text: clock_inline_text,
                logical_px: 12.5,
                bold: true,
                mono: true,
                color_rgba: ink_u8,
                align: RailTextAlign::Center,
            });
        }
        hit_boxes.push(RailHitBox {
            rect: clk_rect,
            target: RailHitTarget::Clock,
        });
        ccur += clock_span;

        if center_has_activity {
            push_divider(&mut fills, ccur);
            ccur += divider_span;

            if state.recording_active {
                let rec_span = if vertical { 24 } else { 60 };
                let rec_rect = make_rect(ccur, rec_span, btn_cross_inset + 2, btn_cross - 4);
                fills.push(RailFillRect {
                    rect: rec_rect,
                    radius_px: (btn_cross as f32 - 4.0) * 0.5,
                    rgba: err_f,
                });
                let rec_txt = match state.recording_label.as_deref() {
                    Some(lbl) if !vertical => format!("● {lbl}"),
                    _ => "●".to_string(),
                };
                texts.push(RailTextDraw {
                    rect: rec_rect,
                    text: rec_txt,
                    logical_px: 10.0,
                    bold: true,
                    mono: true,
                    color_rgba: [255, 255, 255, 255],
                    align: RailTextAlign::Center,
                });
                hit_boxes.push(RailHitBox {
                    rect: rec_rect,
                    target: RailHitTarget::Recording,
                });
                ccur += rec_span + 2;
            }

            if cast_visible {
                let cast_span = if vertical { 24 } else { 64 };
                let cast_rect = make_rect(ccur, cast_span, btn_cross_inset + 2, btn_cross - 4);
                let is_hovered = hovered_target == Some(&RailHitTarget::CastPill);
                let cast_bg = if state.active_cast_dynamic {
                    if is_hovered { accent_f } else { accent_soft_f }
                } else if is_hovered {
                    warn_f
                } else {
                    warn_soft_f
                };
                fills.push(RailFillRect {
                    rect: cast_rect,
                    radius_px: (btn_cross as f32 - 4.0) * 0.5,
                    rgba: cast_bg,
                });
                let cast_fg = if is_hovered {
                    on_accent_u8
                } else if state.active_cast_dynamic {
                    accent_u8
                } else {
                    warn_u8
                };
                let cast_txt = if vertical {
                    state.active_cast_count.min(9).to_string()
                } else if let Some(lbl) = state.active_cast_label.as_deref() {
                    lbl.to_string()
                } else {
                    format!("CAST {}", state.active_cast_count)
                };
                texts.push(RailTextDraw {
                    rect: cast_rect,
                    text: cast_txt,
                    logical_px: 10.0,
                    bold: true,
                    mono: true,
                    color_rgba: cast_fg,
                    align: RailTextAlign::Center,
                });
                hit_boxes.push(RailHitBox {
                    rect: cast_rect,
                    target: RailHitTarget::CastPill,
                });
                ccur += cast_span + 2;
            }

            if let Some(ref timer) = state.focus_timer_label {
                let tm_span = if vertical { 32 } else { 56 };
                let tm_rect = make_rect(ccur, tm_span, btn_cross_inset, btn_cross);
                fills.push(RailFillRect {
                    rect: tm_rect,
                    radius_px: inner_r,
                    rgba: accent_soft_f,
                });
                texts.push(RailTextDraw {
                    rect: tm_rect,
                    text: timer.clone(),
                    logical_px: 10.0,
                    bold: true,
                    mono: true,
                    color_rgba: accent_u8,
                    align: RailTextAlign::Center,
                });
                hit_boxes.push(RailHitBox {
                    rect: tm_rect,
                    target: RailHitTarget::QuickDeck,
                });
                ccur += tm_span + 2;
            }

            if media_visible {
                let max_rem = (center_pos + actual_center_len - inner_pad - ccur).max(24);
                let pill_span = media_span.min(max_rem);
                let pill_rect = make_rect(ccur, pill_span, btn_cross_inset, btn_cross);
                let is_hovered = hovered_target == Some(&RailHitTarget::MediaCapsule);
                let fill_rgba = if state.media_island_open || state.media_playing {
                    accent_soft_f
                } else if is_hovered {
                    hover_f
                } else {
                    subtle_cell_f
                };
                fills.push(RailFillRect {
                    rect: pill_rect,
                    radius_px: inner_r,
                    rgba: fill_rgba,
                });

                let icon_px = 14_i32;
                let has_prog = state.media_progress_permille.is_some();
                let vertical_shift = if has_prog && !vertical { -2 } else { 0 };
                let icon_cross_inset = ((rail_w - icon_px) / 2 + vertical_shift).max(2);

                if !vertical && pill_span >= 54 {
                    let icon_rect = make_rect(ccur + 7, icon_px, icon_cross_inset, icon_px);
                    if let Some(h) = state.ui_icon_hash("media") {
                        icons.push(RailIconDraw {
                            rect: icon_rect,
                            icon_hash: h,
                            fallback_badge: false,
                        });
                    }
                    if let Some(ref short) = media_short_title {
                        let txt_x = ccur + 24;
                        let txt_w = (pill_span - 30).max(16);
                        let txt_rect =
                            make_rect(txt_x, txt_w, btn_cross_inset, (btn_cross - 3).max(14));
                        texts.push(RailTextDraw {
                            rect: txt_rect,
                            text: short.clone(),
                            logical_px: 10.5,
                            bold: state.media_playing,
                            mono: false,
                            color_rgba: if state.media_playing {
                                ink_u8
                            } else {
                                muted_u8
                            },
                            align: RailTextAlign::Center,
                        });
                    }
                } else {
                    let icon_rect = make_rect(
                        ccur + (pill_span - icon_px) / 2,
                        icon_px,
                        (rail_w - icon_px) / 2,
                        icon_px,
                    );
                    if let Some(h) = state.ui_icon_hash("media") {
                        icons.push(RailIconDraw {
                            rect: icon_rect,
                            icon_hash: h,
                            fallback_badge: false,
                        });
                    }
                }

                if let Some(permille) = state.media_progress_permille {
                    let bar_rect = if vertical {
                        let bar_w = (btn_cross - 10).max(14);
                        IntRect::new(
                            track_origin_cross + (rail_w - bar_w) / 2,
                            ccur + pill_span - 5,
                            bar_w,
                            2,
                        )
                    } else {
                        let bar_w = (pill_span - 16).max(14);
                        IntRect::new(
                            ccur + 8,
                            track_origin_cross + btn_cross_inset + btn_cross - 4,
                            bar_w,
                            2,
                        )
                    };
                    meters.push(RailMeterBar {
                        track_rect: bar_rect,
                        fill_fraction: f32::from(permille.min(1000)) / 1000.0,
                        fill_rgba: if state.media_playing {
                            accent_f
                        } else {
                            muted_dot_f
                        },
                        track_rgba: trough_f,
                        axis: RailMeterAxis::Horizontal,
                    });
                }

                hit_boxes.push(RailHitBox {
                    rect: pill_rect,
                    target: RailHitTarget::MediaCapsule,
                });
                ccur += pill_span + 2;
            }

            if state.mic_muted {
                let ic = 14_i32;
                if let Some(h) = state.ui_icon_hash("mic_muted") {
                    icons.push(RailIconDraw {
                        rect: make_rect(ccur + 2, ic, (rail_w - ic) / 2, ic),
                        icon_hash: h,
                        fallback_badge: false,
                    });
                }
                ccur += 20;
            }

            if state.idle_inhibited {
                let ic = 14_i32;
                if let Some(h) = state.ui_icon_hash("awake") {
                    icons.push(RailIconDraw {
                        rect: make_rect(ccur + 2, ic, (rail_w - ic) / 2, ic),
                        icon_hash: h,
                        fallback_badge: false,
                    });
                }
            }
        }
    }

    // =========================================================================
    // ISLAND 4: TELEMETRY INSTRUMENT STRIP + DIVIDER + SNI SYSTEM TRAY
    // =========================================================================
    if show_telem_island {
        let mut tcur = telem_pos + inner_pad;

        if state.show_telemetry {
            let pal = TelemPalette::from_theme(theme);
            tcur = emit_telemetry_cells(
                TelemOut {
                    fills: &mut fills,
                    texts: &mut texts,
                    icons: &mut icons,
                    meters: &mut meters,
                    hit_boxes: &mut hit_boxes,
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
            push_divider(&mut fills, tcur);
            tcur += divider_span;
        }

        // Real HiDPI SNI System Tray Icons (up to 8)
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
                texts.push(RailTextDraw {
                    rect: slot_rect,
                    text: item.label.chars().take(2).collect(),
                    logical_px: 10.0,
                    bold: true,
                    mono: true,
                    color_rgba: ink_u8,
                    align: RailTextAlign::Center,
                });
            }
            hit_boxes.push(RailHitBox {
                rect: slot_rect,
                target,
            });
            tcur += tray_cell;
        }
    }

    // =========================================================================
    // ISLAND 5: END (Symbolic Controls Pod + Divider + Symbolic Actions Pod)
    // =========================================================================
    {
        let mut ecur = end_pos + inner_pad;

        // 5a. Volume symbolic icon (click -> QuickDeck Audio, mid -> Mute, scroll -> ±5%)
        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "vol",
            RailHitTarget::Volume,
            state.volume_muted.then_some(warn_soft_f),
            hover_f,
        );
        ecur += ctrl_btn + ctrl_gap;

        // 5b. Network symbolic icon (click -> QuickDeck Wi-Fi)
        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "net",
            RailHitTarget::Network,
            None,
            hover_f,
        );
        ecur += ctrl_btn + ctrl_gap;

        // 5c. Bluetooth symbolic icon (click -> QuickDeck Bluetooth)
        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "bt",
            RailHitTarget::Bluetooth,
            state.bt_connected.then_some(accent_soft_f),
            hover_f,
        );
        ecur += ctrl_btn + ctrl_gap;

        // 5d. Optional Wireless Peripheral Battery pill (mouse icon + percentage)
        if let Some(pct) = state.wireless_battery_pct {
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
            ecur += batt_span + ctrl_gap;
        }

        // 5e. Performance Mode symbolic icon (click -> CyclePerfMode)
        let perf_active = state.perf_mode == "performance" || state.perf_mode == "gaming";
        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "perf",
            RailHitTarget::PerfMode,
            perf_active.then_some(accent_soft_f),
            hover_f,
        );
        ecur += ctrl_btn + ctrl_gap;

        // 5f. Notification Bell symbolic icon + crisp compact unread badge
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

        // Divider between Controls Pod and Actions Pod
        push_divider(&mut fills, ecur);
        ecur += divider_span;

        // 5g. Actions Pod: AI Assistant Robot + Quick Control Deck (Power unified inside Deck + right-click Deck)
        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
            ecur,
            ctrl_btn,
            16,
            "ai",
            RailHitTarget::AiDrawer,
            None,
            accent_soft_f,
        );
        ecur += ctrl_btn + ctrl_gap;

        push_icon_button(
            &mut fills,
            &mut icons,
            &mut hit_boxes,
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

#[cfg(test)]
mod tests {
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};
    use niridesk_ipc::stage::{
        StageRailApp, StageRailState, StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
    };

    use super::*;

    fn sample_state(style: &str, edge: &str) -> StageRailState {
        StageRailState {
            rail_visible: true,
            rail_style: style.to_string(),
            dock_edge: edge.to_string(),
            locale: "zh_CN".to_string(),
            workspaces: vec![
                StageRailWorkspace {
                    id: 1,
                    idx: 1,
                    name: None,
                    active: true,
                    occupied: true,
                    column_count: 3,
                },
                StageRailWorkspace {
                    id: 2,
                    idx: 2,
                    name: None,
                    active: false,
                    occupied: true,
                    column_count: 1,
                },
                StageRailWorkspace {
                    id: 3,
                    idx: 3,
                    name: None,
                    active: false,
                    occupied: false,
                    column_count: 0,
                },
            ],
            apps: vec![StageRailApp {
                window_id: 77,
                app_id: "Alacritty".to_string(),
                title: "fish".to_string(),
                label: "AL".to_string(),
                focused: true,
                window_count: 2,
                icon_hash: Some(0x1111_2222),
            }],
            clock_primary: "12:34".to_string(),
            clock_secondary: Some("周日".to_string()),
            show_telemetry: true,
            cpu_pct: 32,
            cpu_temp_c: Some(54),
            gpu_pct: 18,
            gpu_temp_c: Some(46),
            mem_pct: 45,
            mem_temp_c: Some(38),
            net_pct: 12,
            net_label: Some("1.2M".to_string()),
            net_rx_label: Some("1.2M".to_string()),
            net_tx_label: Some("240K".to_string()),
            tray_items: vec![
                StageRailTrayItem {
                    item_id: ":1.10/StatusNotifierItem".to_string(),
                    label: "Fcitx5".to_string(),
                    has_menu: true,
                    icon_hash: 0xAA01,
                },
                StageRailTrayItem {
                    item_id: ":1.11/StatusNotifierItem".to_string(),
                    label: "Steam".to_string(),
                    has_menu: true,
                    icon_hash: 0xAA02,
                },
            ],
            tray_total_count: 2,
            volume_pct: 75,
            wireless_battery_pct: Some(88),
            unread_notifications: 3,
            ui_icons: vec![
                StageRailUiIcon {
                    slot: "brand".to_string(),
                    icon_hash: 0xB001,
                },
                StageRailUiIcon {
                    slot: "vol".to_string(),
                    icon_hash: 0xB002,
                },
                StageRailUiIcon {
                    slot: "net".to_string(),
                    icon_hash: 0xB003,
                },
                StageRailUiIcon {
                    slot: "bt".to_string(),
                    icon_hash: 0xB004,
                },
                StageRailUiIcon {
                    slot: "batt".to_string(),
                    icon_hash: 0xB005,
                },
                StageRailUiIcon {
                    slot: "perf".to_string(),
                    icon_hash: 0xB006,
                },
                StageRailUiIcon {
                    slot: "notif".to_string(),
                    icon_hash: 0xB007,
                },
                StageRailUiIcon {
                    slot: "ai".to_string(),
                    icon_hash: 0xB008,
                },
                StageRailUiIcon {
                    slot: "deck".to_string(),
                    icon_hash: 0xB009,
                },
                StageRailUiIcon {
                    slot: "telem_cpu".to_string(),
                    icon_hash: 0xB00A,
                },
                StageRailUiIcon {
                    slot: "telem_gpu".to_string(),
                    icon_hash: 0xB00B,
                },
                StageRailUiIcon {
                    slot: "telem_mem".to_string(),
                    icon_hash: 0xB00C,
                },
            ],
            ..StageRailState::default()
        }
    }

    fn verify_layout_mode(mode: ColorMode) {
        let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        for edge in [
            StageEdge::Left,
            StageEdge::Right,
            StageEdge::Top,
            StageEdge::Bottom,
        ] {
            let expected_cross = rail_cross_thickness_px(&theme, edge);
            let fi = build_rail_scene_layout(
                &sample_state("floating_islands", edge.as_str()),
                &theme,
                edge,
                3072,
                1728,
                margin,
                14,
                None,
                0.0,
            );
            assert_eq!(fi.geometry.exclusive_zone, expected_cross + margin);
            assert_eq!(fi.geometry.pills.len(), 5, "all 5 islands on {edge:?}");
            // 12 symbolic/brand + 1 app + 2 tray = 15 real HiDPI icon sprites.
            assert_eq!(fi.icons.len(), 15, "expected all HiDPI icons on {edge:?}");
            assert_eq!(
                fi.meters.len(),
                3,
                "expected 3 hardware level gauges on {edge:?}"
            );
            // Verify Instrument Strip renders temperatures and dual NET arrows.
            assert!(fi.texts.iter().any(|t| t.text == "54°"));
            assert!(fi.texts.iter().any(|t| t.text.contains('↓')));
            assert!(fi.texts.iter().any(|t| t.text.contains('↑')));
            // Verify horizontal 40×20 brand emblem aspect ratio vs vertical 28×28 lockup.
            let brand_icon = fi.icons[0].rect;
            if edge.is_vertical() {
                assert_eq!((brand_icon.width, brand_icon.height), (28, 28));
            } else {
                assert_eq!((brand_icon.width, brand_icon.height), (40, 20));
            }

            // Verify zero overlap between adjacent pills along major axis.
            for pair in fi.geometry.pills.windows(2) {
                let a = pair[0].rect;
                let b = pair[1].rect;
                if edge.is_vertical() {
                    assert!(a.y + a.height < b.y, "vertical pill overlap on {edge:?}");
                } else {
                    assert!(a.x + a.width < b.x, "horizontal pill overlap on {edge:?}");
                }
            }

            let us = build_rail_scene_layout(
                &sample_state("unified_spine", edge.as_str()),
                &theme,
                edge,
                3072,
                1728,
                margin,
                14,
                None,
                0.0,
            );
            assert_eq!(us.geometry.pills.len(), 1, "unified spine on {edge:?}");
            assert_eq!(us.geometry.exclusive_zone, expected_cross + margin);
        }
    }

    #[test]
    fn floating_islands_and_unified_spine_preserve_exclusive_zone_and_non_overlap_all_4_edges() {
        verify_layout_mode(ColorMode::Dark);
    }

    #[test]
    fn floating_islands_light_mode_renders_cleanly() {
        verify_layout_mode(ColorMode::Light);
    }

    #[test]
    fn telemetry_meter_axis_follows_edge() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        for edge in [StageEdge::Top, StageEdge::Bottom] {
            let scene = build_rail_scene_layout(
                &sample_state("floating_islands", edge.as_str()),
                &theme,
                edge,
                3072,
                1728,
                margin,
                14,
                None,
                0.0,
            );
            assert_eq!(scene.meters.len(), 3);
            for m in &scene.meters {
                assert_eq!(m.axis, RailMeterAxis::VerticalUp);
                assert_eq!((m.track_rect.width, m.track_rect.height), (3, 22));
            }
        }
        for edge in [StageEdge::Left, StageEdge::Right] {
            let scene = build_rail_scene_layout(
                &sample_state("floating_islands", edge.as_str()),
                &theme,
                edge,
                3072,
                1728,
                margin,
                14,
                None,
                0.0,
            );
            assert_eq!(scene.meters.len(), 3);
            for m in &scene.meters {
                assert_eq!(m.axis, RailMeterAxis::Horizontal);
                assert_eq!((m.track_rect.width, m.track_rect.height), (28, 2));
            }
        }
    }

    #[test]
    fn telemetry_missing_temp_centers_single_line() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        let mut st = sample_state("floating_islands", "top");
        st.gpu_temp_c = None;
        st.mem_temp_c = None;
        st.mem_used_label = Some("9.6G".to_string());
        let scene = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        let gpu_txt = scene
            .texts
            .iter()
            .find(|t| t.text == "18%")
            .expect("gpu pct");
        assert_eq!(gpu_txt.rect.y, margin + 14);
        assert_eq!(gpu_txt.rect.height, 17);

        assert!(scene.texts.iter().any(|t| t.text == "9.6G"));
        let mem_txt = scene
            .texts
            .iter()
            .find(|t| t.text == "45%")
            .expect("mem pct");
        assert_eq!(mem_txt.rect.y, margin + 8);

        st.mem_used_label = None;
        let scene_no_mem = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        let mem_txt_centered = scene_no_mem
            .texts
            .iter()
            .find(|t| t.text == "45%")
            .expect("mem pct centered");
        assert_eq!(mem_txt_centered.rect.y, margin + 14);
    }

    #[test]
    fn telemetry_severity_color_policy() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let pal = TelemPalette::from_theme(&theme);
        let margin = rail_edge_margin_px(&theme);
        let mut st = sample_state("floating_islands", "top");
        st.cpu_temp_c = Some(93);
        st.gpu_pct = 99;
        st.gpu_temp_c = Some(50);
        st.mem_pct = 94;

        let scene = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        let cpu_box = scene
            .hit_boxes
            .iter()
            .find(|b| b.target == RailHitTarget::TelemetryCpu)
            .expect("cpu hitbox");
        assert!(
            scene
                .fills
                .iter()
                .any(|f| f.rect == cpu_box.rect && f.rgba == pal.telem_hot_chip_f),
            "expected hot danger backdrop on CPU cell"
        );
        assert_eq!(scene.meters[0].fill_rgba, pal.err_f);
        assert_eq!(scene.meters[1].fill_rgba, pal.accent_f);
        let gpu_txt = scene
            .texts
            .iter()
            .find(|t| t.text == "99%")
            .expect("gpu 99%");
        assert_eq!(gpu_txt.color_rgba, pal.ink_u8);
        let mem_txt = scene
            .texts
            .iter()
            .find(|t| t.text == "94%")
            .expect("mem 94%");
        assert_eq!(mem_txt.color_rgba, pal.err_u8);
    }

    #[test]
    fn telemetry_island_visible_on_1280_and_1366() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        let mut st = sample_state("floating_islands", "top");
        st.media_present = true;
        st.media_label = Some("Song".to_string());
        st.tray_items = (0..8)
            .map(|i| StageRailTrayItem {
                item_id: format!(":1.{i}/StatusNotifierItem"),
                label: format!("T{i}"),
                has_menu: true,
                icon_hash: 0xAA01 + i as u64,
            })
            .collect();
        st.tray_total_count = 8;

        for w in [1280, 1366] {
            let scene =
                build_rail_scene_layout(&st, &theme, StageEdge::Top, w, 800, margin, 14, None, 0.0);
            assert!(
                scene.geometry.pills.iter().any(|p| p.id == "telemetry"),
                "telemetry island hidden at width {w}"
            );
            for pair in scene.geometry.pills.windows(2) {
                let a = pair[0].rect;
                let b = pair[1].rect;
                assert!(a.x + a.width < b.x, "pill overlap at width {w}");
            }
            let center_pill = scene
                .geometry
                .pills
                .iter()
                .find(|p| p.id == "center")
                .expect("center pill");
            assert!(center_pill.rect.width >= 56);
        }
    }

    #[test]
    fn telemetry_compact_drops_gauges_when_room_tight() {
        assert_eq!(telem_core_span(false, true), 232);
        assert_eq!(telem_core_span(false, false), 250);
        assert_eq!(telem_core_span(true, false), 208);
        assert_eq!(telem_core_span(true, true), 208);
        assert!(choose_compact(496, 497));
        assert!(!choose_compact(497, 497));

        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        let mut st = sample_state("floating_islands", "top");
        // 4 apps + 8 tray items puts 1280px `telem_room` cleanly between compact (479) and full (497).
        st.apps = (0..4)
            .map(|i| StageRailApp {
                window_id: 100 + i,
                app_id: format!("App{i}"),
                title: format!("App{i}"),
                label: format!("A{i}"),
                focused: i == 0,
                window_count: 1,
                icon_hash: Some(0x2000 + i),
            })
            .collect();
        st.tray_items = (0..8)
            .map(|i| StageRailTrayItem {
                item_id: format!(":1.{i}/StatusNotifierItem"),
                label: format!("T{i}"),
                has_menu: true,
                icon_hash: 0xAA01 + i as u64,
            })
            .collect();
        st.tray_total_count = 8;

        let scene = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1280,
            800,
            margin,
            14,
            None,
            0.0,
        );
        assert!(scene.geometry.pills.iter().any(|p| p.id == "telemetry"));
        assert!(
            scene.meters.is_empty(),
            "compact mode should drop telemetry level gauges when room is tight"
        );
    }

    #[test]
    fn telemetry_net_activity_and_offline_state() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let pal = TelemPalette::from_theme(&theme);
        let margin = rail_edge_margin_px(&theme);
        let mut st = sample_state("floating_islands", "top");
        st.net_rx_active = true;
        st.net_tx_active = false;
        let scene = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        let down = scene
            .texts
            .iter()
            .find(|t| t.text == "↓")
            .expect("down arrow");
        let up = scene
            .texts
            .iter()
            .find(|t| t.text == "↑")
            .expect("up arrow");
        assert_eq!(down.color_rgba, pal.accent_u8);
        assert_eq!(up.color_rgba, pal.muted_u8);

        st.net_connected = false;
        st.locale = "zh_CN".to_string();
        let off_scene = build_rail_scene_layout(
            &st,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        assert!(off_scene.texts.iter().any(|t| t.text == "离线"));
        assert!(!off_scene.texts.iter().any(|t| t.text == "↓"));
    }

    #[test]
    fn cast_pill_has_zero_footprint_when_idle_and_renders_when_active() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        let margin = rail_edge_margin_px(&theme);
        let idle = sample_state("floating_islands", "top");
        let idle_scene = build_rail_scene_layout(
            &idle,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        assert!(
            !idle_scene
                .hit_boxes
                .iter()
                .any(|b| b.target == RailHitTarget::CastPill),
            "cast pill must have zero footprint when active_cast_count == 0"
        );

        let mut active = idle;
        active.active_cast_count = 1;
        active.active_cast_dynamic = true;
        active.active_cast_label = Some("WIN".to_string());
        let active_scene = build_rail_scene_layout(
            &active,
            &theme,
            StageEdge::Top,
            1920,
            1080,
            margin,
            14,
            None,
            0.0,
        );
        assert!(
            active_scene
                .hit_boxes
                .iter()
                .any(|b| b.target == RailHitTarget::CastPill),
            "cast pill hit-box must exist when active_cast_count > 0"
        );
        assert!(active_scene.texts.iter().any(|t| t.text == "WIN"));
    }
}
