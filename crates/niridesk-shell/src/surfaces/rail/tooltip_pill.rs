//! Zero-focus, click-through Wayland Layer-Shell hover tooltip pill for `niridesk-stage-rail`.
//!
//! ## What This Module Owns
//! - [`RailTooltipSurface`]: Lightweight `Layer::Overlay` (`namespace = "niridesk-rail-tooltip"`,
//!   `KeyboardMode::None`, empty `0×0` Cairo click-through input region) positioned adjacent to
//!   the hovered `niridesk-stage` optical rail button with `200ms` initial debounce and instant
//!   glide updates when moving between adjacent rail icons.
//! - [`RailTooltipCopy`], [`format_gtk4_fallback_tooltip`], [`resolve_stage_rail_tooltip_rich`],
//!   [`resolve_running_app_identity`], [`resolve_tray_item_identity`], and
//!   [`resolve_stage_rail_tooltip`]: Pure localized (`ZhCn` / `EnUs`) tooltip identity resolvers
//!   reading desktop entries, live workspace names, running app titles, Chinese Lunar calendar
//!   date, CPU/GPU/MEM/NET telemetry, SNI tray metadata (`process_name`, `owner_pid`), wireless
//!   peripheral batteries, and control actions from [`ShellModel`].
//! - [`compute_tooltip_margins`]: Pure 4-edge screen-clamped coordinate solver ensuring tooltips
//!   never clip past screen edges from `720p` to `4K+`.
//!
//! ## What This Module Does NOT Own
//! - GTK4 fallback rail tooltips (`gtk4::Widget::set_tooltip_text` on `SpatialRailSurface`).
//! - Dynamic Island media expansion (`dynamic_island.rs` — `"media"` hover is suppressed here so
//!   no duplicate tooltip collides with the expanding Dynamic Island).
//!
//! ## Fault-Isolation & Focus Invariants
//! - Strictly `KeyboardMode::None` + `install_click_through_guard` + `can_target(false)`: NEVER
//!   steals keyboard focus, NEVER intercepts pointer clicks, and hides immediately on pointer
//!   leave, rail click, or any interactive overlay opening.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::stage::StageTooltipState;
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::{DesktopAppEntry, NiriWindow, SniItemSnapshot, gregorian_to_lunar};
use tokio::sync::mpsc::UnboundedSender;

use super::status_pills::summarize_rail_wireless_battery;
use crate::daemon::match_desktop_app_for_stage;
use crate::state::{ShellModel, UiEvent, local_clock_parts, month_en_short, weekday_short};
use crate::surfaces::{init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor};
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

/// Initial hover dwell before surfacing a tooltip from idle (`200ms` prevents casual pass-through flicker).
const TOOLTIP_SHOW_DELAY_MS: u64 = 200;
/// Warm window after a tooltip was recently active: moving to a neighboring icon updates instantly (`<= 40ms`).
const TOOLTIP_WARM_WINDOW: Duration = Duration::from_millis(800);
/// Gap between the optical rail's exclusive zone edge and the tooltip pill (`px`).
///
/// IMPORTANT: Because `niridesk-rail-tooltip` uses `Layer::Overlay` with `exclusive_zone = 0`,
/// Niri already offsets it past `niridesk-stage-rail`'s exclusive zone (`rail_w + margin`), just
/// like `niridesk-tray-menu` (`sni_tray_ui.rs`). Never add `rail_w` again here.
const TOOLTIP_RAIL_GAP_PX: i32 = 6;
/// Screen-edge safety margin preventing clipping at monitor corners (`px`).
const TOOLTIP_EDGE_CLAMP_PX: i32 = 8;
/// Maximum logical width of a 2-line tooltip card before ellipsization clamps it (`px`).
const TOOLTIP_MAX_WIDTH_PX: i32 = 520;

/// Lightweight click-through 2-line semantic hover tooltip surface paired with `niridesk-stage --role full`.
pub struct RailTooltipSurface {
    pub window: gtk4::ApplicationWindow,
    pill: gtk4::Box,
    primary_label: gtk4::Label,
    tech_id_badge: gtk4::Label,
    secondary_label: gtk4::Label,
    pending_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hover_gen: Rc<Cell<u64>>,
    visible_now: Rc<Cell<bool>>,
    last_active_at: Rc<Cell<Option<Instant>>>,
    last_edge: Rc<Cell<DockEdge>>,
    stage_delegated: Rc<Cell<bool>>,
    ui_tx: UnboundedSender<UiEvent>,
}

impl RailTooltipSurface {
    pub fn new(app: &gtk4::Application, ui_tx: UnboundedSender<UiEvent>) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("NiriDesk Rail Tooltip"));
        window.set_resizable(false);
        init_layer_window(
            &window,
            "niridesk-rail-tooltip",
            Layer::Overlay,
            KeyboardMode::None,
        );
        install_click_through_guard(&window);
        if gtk4_layer_shell::is_supported() {
            window.set_exclusive_zone(0);
        }
        window.set_can_target(false);

        let pill = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        pill.add_css_class("nd-rail-tooltip-pill");
        pill.set_can_target(false);

        let row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        row1.set_can_target(false);

        let primary_label = gtk4::Label::new(None);
        primary_label.add_css_class("nd-rail-tooltip-primary");
        primary_label.add_css_class("nd-user-content");
        primary_label.set_single_line_mode(true);
        primary_label.set_ellipsize(pango::EllipsizeMode::End);
        primary_label.set_max_width_chars(38);
        primary_label.set_halign(gtk4::Align::Start);
        primary_label.set_can_target(false);

        let tech_id_badge = gtk4::Label::new(None);
        tech_id_badge.add_css_class("nd-rail-tooltip-tech-id");
        tech_id_badge.add_css_class("nd-tabular");
        tech_id_badge.add_css_class("nd-user-content");
        tech_id_badge.set_single_line_mode(true);
        tech_id_badge.set_ellipsize(pango::EllipsizeMode::Middle);
        tech_id_badge.set_max_width_chars(24);
        tech_id_badge.set_valign(gtk4::Align::Center);
        tech_id_badge.set_can_target(false);
        tech_id_badge.set_visible(false);

        row1.append(&primary_label);
        row1.append(&tech_id_badge);

        let secondary_label = gtk4::Label::new(None);
        secondary_label.add_css_class("nd-rail-tooltip-secondary");
        secondary_label.add_css_class("nd-tabular");
        secondary_label.add_css_class("nd-user-content");
        secondary_label.set_single_line_mode(true);
        secondary_label.set_ellipsize(pango::EllipsizeMode::End);
        secondary_label.set_max_width_chars(56);
        secondary_label.set_halign(gtk4::Align::Start);
        secondary_label.set_can_target(false);
        secondary_label.set_visible(false);

        pill.append(&row1);
        pill.append(&secondary_label);
        window.set_child(Some(&pill));

        Self {
            window,
            pill,
            primary_label,
            tech_id_badge,
            secondary_label,
            pending_timer: Rc::new(RefCell::new(None)),
            hover_gen: Rc::new(Cell::new(0)),
            visible_now: Rc::new(Cell::new(false)),
            last_active_at: Rc::new(Cell::new(None)),
            last_edge: Rc::new(Cell::new(DockEdge::Top)),
            stage_delegated: Rc::new(Cell::new(false)),
            ui_tx,
        }
    }

    /// Enable or disable optical `niridesk-stage-tooltip` delegation (instant GTK4 fallback when `false`).
    pub fn set_stage_delegated(&self, delegated: bool) {
        let prev = self.stage_delegated.replace(delegated);
        if prev != delegated {
            self.hide_immediately();
        }
    }

    /// Rebind the tooltip window to the active primary monitor on display hotplug.
    pub fn sync_monitor(&self, target: Option<&gdk4::Monitor>) {
        sync_window_monitor(&self.window, target);
    }

    /// Immediately cancel any armed hover dwell timer and hide the tooltip surface.
    pub fn hide_immediately(&self) {
        self.hover_gen.set(self.hover_gen.get().wrapping_add(1));
        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        if self.visible_now.replace(false) {
            self.last_active_at.set(Some(Instant::now()));
        }
        if self.stage_delegated.get() {
            let _ = self.ui_tx.send(UiEvent::StageTooltipPush(None));
        }
        if self.window.is_visible() {
            self.window.set_visible(false);
        }
    }

    /// Process a `StageRailAction::HoverTargetChanged` event from `niridesk-stage`.
    pub fn handle_hover(
        &self,
        model: &ShellModel,
        target: Option<&str>,
        anchor_x: i32,
        anchor_y: i32,
        suppress: bool,
    ) {
        let Some(key) = target.filter(|s| !s.is_empty()) else {
            self.hide_immediately();
            return;
        };
        if suppress || !model.snapshot.rail_visible || key == "media" {
            self.hide_immediately();
            return;
        }
        let Some(copy) = resolve_stage_rail_tooltip_rich(model, key) else {
            self.hide_immediately();
            return;
        };

        let edge = model.snapshot.rail_edge;

        let is_warm = self.visible_now.get()
            || self
                .last_active_at
                .get()
                .is_some_and(|t| t.elapsed() <= TOOLTIP_WARM_WINDOW);
        if is_warm {
            // Instant glide when moving across adjacent top-bar items while active or within warm window.
            if let Some(src) = self.pending_timer.borrow_mut().take() {
                src.remove();
            }
            self.present_with_copy(&copy, edge, anchor_x, anchor_y);
            return;
        }

        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        let next_gen = self.hover_gen.get().wrapping_add(1);
        self.hover_gen.set(next_gen);

        let win = self.window.clone();
        let pill = self.pill.clone();
        let primary_lbl = self.primary_label.clone();
        let tech_lbl = self.tech_id_badge.clone();
        let secondary_lbl = self.secondary_label.clone();
        let gen_ref = Rc::clone(&self.hover_gen);
        let vis_ref = Rc::clone(&self.visible_now);
        let active_at_ref = Rc::clone(&self.last_active_at);
        let edge_ref = Rc::clone(&self.last_edge);
        let timer_ref = Rc::clone(&self.pending_timer);
        let stage_ref = Rc::clone(&self.stage_delegated);
        let tx_ref = self.ui_tx.clone();

        let src =
            glib::timeout_add_local_once(Duration::from_millis(TOOLTIP_SHOW_DELAY_MS), move || {
                *timer_ref.borrow_mut() = None;
                if gen_ref.get() != next_gen {
                    return;
                }
                if stage_ref.get() {
                    let _ = tx_ref.send(UiEvent::StageTooltipPush(Some(build_stage_tooltip_state(
                        &copy, edge, anchor_x, anchor_y,
                    ))));
                } else {
                    apply_tooltip_presentation(
                        &win,
                        &pill,
                        &primary_lbl,
                        &tech_lbl,
                        &secondary_lbl,
                        &edge_ref,
                        &copy,
                        edge,
                        anchor_x,
                        anchor_y,
                    );
                }
                vis_ref.set(true);
                active_at_ref.set(Some(Instant::now()));
            });
        *self.pending_timer.borrow_mut() = Some(src);
    }

    fn present_with_copy(
        &self,
        copy: &RailTooltipCopy,
        edge: DockEdge,
        anchor_x: i32,
        anchor_y: i32,
    ) {
        if self.stage_delegated.get() {
            let _ = self
                .ui_tx
                .send(UiEvent::StageTooltipPush(Some(build_stage_tooltip_state(
                    copy, edge, anchor_x, anchor_y,
                ))));
        } else {
            apply_tooltip_presentation(
                &self.window,
                &self.pill,
                &self.primary_label,
                &self.tech_id_badge,
                &self.secondary_label,
                &self.last_edge,
                copy,
                edge,
                anchor_x,
                anchor_y,
            );
        }
        self.visible_now.set(true);
        self.last_active_at.set(Some(Instant::now()));
    }
}

pub(crate) fn build_stage_tooltip_state(
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) -> StageTooltipState {
    let (monitor_w, monitor_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));
    StageTooltipState {
        primary: copy.primary.clone(),
        tech_id: copy.tech_id.clone(),
        secondary: copy.secondary.clone(),
        edge: edge.as_slug().to_string(),
        anchor_x,
        anchor_y,
        monitor_w,
        monitor_h,
    }
    .sanitized()
}

#[allow(clippy::too_many_arguments)]
fn apply_tooltip_presentation(
    win: &gtk4::ApplicationWindow,
    pill: &gtk4::Box,
    primary_label: &gtk4::Label,
    tech_id_badge: &gtk4::Label,
    secondary_label: &gtk4::Label,
    last_edge: &Rc<Cell<DockEdge>>,
    copy: &RailTooltipCopy,
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
) {
    primary_label.set_text(&copy.primary);
    if let Some(ref tid) = copy.tech_id {
        tech_id_badge.set_text(tid);
        tech_id_badge.set_visible(true);
    } else {
        tech_id_badge.set_text("");
        tech_id_badge.set_visible(false);
    }
    if let Some(ref sec) = copy.secondary {
        secondary_label.set_text(sec);
        secondary_label.set_visible(true);
    } else {
        secondary_label.set_text("");
        secondary_label.set_visible(false);
    }

    let (mon_w, mon_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));

    // Measure the REAL Pango/GTK4 natural dimensions of `pill` (never pass `set_default_size(1, 1)`
    // because ellipsized labels report a ~14px `"…"` minimum width and would collapse to `"..."`!).
    // Pairing `set_resizable(false)` with explicit measured natural size both displays full text
    // cleanly AND shrinks the Layer-Shell surface immediately when gliding from wide to compact tips.
    let max_w = (mon_w - 2 * TOOLTIP_EDGE_CLAMP_PX).clamp(84, TOOLTIP_MAX_WIDTH_PX);
    let (_, nat_w, _, _) = pill.measure(gtk4::Orientation::Horizontal, -1);
    let measured_w = if nat_w > 0 {
        nat_w.clamp(64, max_w)
    } else {
        estimate_tooltip_width_px_rich(copy).clamp(64, max_w)
    };
    let (_, nat_h, _, _) = pill.measure(gtk4::Orientation::Vertical, measured_w);
    let measured_h = if nat_h > 0 {
        nat_h.clamp(26, 120)
    } else if copy.secondary.is_some() {
        48
    } else {
        30
    };
    win.set_default_size(measured_w, measured_h);
    win.queue_resize();

    let (cross_margin, major_margin) = compute_tooltip_margins(
        edge,
        anchor_x,
        anchor_y,
        mon_w,
        mon_h,
        measured_w,
        measured_h,
    );

    if gtk4_layer_shell::is_supported() {
        if last_edge.replace(edge) != edge || !win.is_visible() {
            win.set_anchor(Edge::Top, false);
            win.set_anchor(Edge::Bottom, false);
            win.set_anchor(Edge::Left, false);
            win.set_anchor(Edge::Right, false);
            match edge {
                DockEdge::Top => {
                    win.set_anchor(Edge::Top, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Bottom => {
                    win.set_anchor(Edge::Bottom, true);
                    win.set_anchor(Edge::Left, true);
                }
                DockEdge::Left => {
                    win.set_anchor(Edge::Left, true);
                    win.set_anchor(Edge::Top, true);
                }
                DockEdge::Right => {
                    win.set_anchor(Edge::Right, true);
                    win.set_anchor(Edge::Top, true);
                }
            }
        }
        win.set_margin(Edge::Top, 0);
        win.set_margin(Edge::Bottom, 0);
        win.set_margin(Edge::Left, 0);
        win.set_margin(Edge::Right, 0);
        match edge {
            DockEdge::Top => {
                win.set_margin(Edge::Top, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Bottom => {
                win.set_margin(Edge::Bottom, cross_margin);
                win.set_margin(Edge::Left, major_margin);
            }
            DockEdge::Left => {
                win.set_margin(Edge::Left, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
            DockEdge::Right => {
                win.set_margin(Edge::Right, cross_margin);
                win.set_margin(Edge::Top, major_margin);
            }
        }
    }

    if !win.is_visible() {
        win.set_visible(true);
    }
    apply_empty_input_region(win);
}

fn estimate_line_text_px(text: &str, max_chars: usize) -> i32 {
    text.chars()
        .take(max_chars)
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum()
}

/// Estimate visual 2-line pill width (`px`) from Row 1 (`primary` + optional `tech_id`) and Row 2.
pub(crate) fn estimate_tooltip_width_px_rich(copy: &RailTooltipCopy) -> i32 {
    let primary_px = estimate_line_text_px(&copy.primary, 38);
    let tech_px = copy
        .tech_id
        .as_deref()
        .map(|t| estimate_line_text_px(t, 24) + 20)
        .unwrap_or(0);
    let row1_px = primary_px + tech_px;
    let row2_px = copy
        .secondary
        .as_deref()
        .map(|s| estimate_line_text_px(s, 56))
        .unwrap_or(0);
    (row1_px.max(row2_px) + 24).clamp(84, 460)
}

/// Format a structured [`RailTooltipCopy`] into a crisp 2-line string for GTK4 fallback tooltips
/// and screen-reader accessible labels.
pub(crate) fn format_gtk4_fallback_tooltip(copy: &RailTooltipCopy) -> String {
    let line1 = match copy.tech_id {
        Some(ref tid) => format!("{} ({tid})", copy.primary),
        None => copy.primary.clone(),
    };
    match copy.secondary {
        Some(ref sec) => format!("{line1}\n{sec}"),
        None => line1,
    }
}

/// Compute `(cross_edge_margin, major_axis_margin)` clamped safely within monitor bounds.
///
/// `cross_edge_margin` is strictly [`TOOLTIP_RAIL_GAP_PX`] (`6px`) because `exclusive_zone = 0`
/// already places the `Layer::Overlay` surface right outside `niridesk-stage-rail`'s exclusive zone.
pub(crate) fn compute_tooltip_margins(
    edge: DockEdge,
    anchor_x: i32,
    anchor_y: i32,
    monitor_w: i32,
    monitor_h: i32,
    pill_w: i32,
    pill_h: i32,
) -> (i32, i32) {
    let cross_margin = TOOLTIP_RAIL_GAP_PX;
    let major_margin = if edge.is_horizontal() {
        let raw = anchor_x - pill_w / 2;
        let max_left = (monitor_w - pill_w - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_left)
    } else {
        let raw = anchor_y - pill_h / 2;
        let max_top = (monitor_h - pill_h - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_top)
    };
    (cross_margin, major_margin)
}

fn format_rate_short(bytes_per_sec: u64) -> String {
    if bytes_per_sec >= 1_000_000_000 {
        format!("{:.2} GB/s", bytes_per_sec as f64 / 1_000_000_000.0)
    } else if bytes_per_sec >= 1_000_000 {
        format!("{:.1} MB/s", bytes_per_sec as f64 / 1_000_000.0)
    } else if bytes_per_sec >= 1_000 {
        format!("{} KB/s", bytes_per_sec / 1_000)
    } else {
        format!("{bytes_per_sec} B/s")
    }
}

/// Structured 2-line tooltip identity payload for `niridesk-stage` hover cards and fallback tips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RailTooltipCopy {
    /// Friendly primary name (e.g. `"Antigravity"`, `"Fcitx5 输入法"`, `"系统音量 68%"`).
    pub primary: String,
    /// Optional compact technical identifier badge (e.g. `"antigravity-app"`, `"fcitx5"`, `"azurpromilia.exe"`).
    /// Always `None` when empty or case-insensitively identical to `primary`.
    pub tech_id: Option<String>,
    /// Optional concise secondary detail / status / interaction hint line.
    pub secondary: Option<String>,
}

impl RailTooltipCopy {
    fn new(
        primary: impl Into<String>,
        tech_id: Option<String>,
        secondary: Option<String>,
    ) -> Self {
        let primary = primary.into().trim().to_string();
        let tech_id = tech_id
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(&primary));
        let secondary = secondary
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            primary,
            tech_id,
            secondary,
        }
    }

    /// Flatten into a crisp single-line string for backwards-compatible tooltip consumers.
    #[cfg(test)]
    pub(crate) fn to_single_line(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(3);
        if !self.primary.is_empty() {
            parts.push(&self.primary);
        }
        if let Some(ref tid) = self.tech_id {
            parts.push(tid);
        }
        if let Some(ref sec) = self.secondary {
            parts.push(sec);
        }
        parts.join(" · ")
    }
}

fn truncate_ellipsis(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn collapse_multiline(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn is_raw_dbus_bus_name(s: &str) -> bool {
    let t = s.trim();
    t.starts_with(':') && t.contains('.') && t[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn strip_status_icon_suffix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("_status_icon_") {
        let digits = &trimmed[pos + "_status_icon_".len()..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return &trimmed[..pos];
        }
    }
    trimmed
}

fn match_well_known_tray_app(
    candidates: &[&str],
    loc: UiLocale,
) -> Option<(String, &'static str)> {
    for raw in candidates {
        let low = raw.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low.contains("fcitx") {
            return Some((
                tr(loc, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
                "fcitx5",
            ));
        }
        if low == "steam" || low.ends_with(".steam") || low.starts_with("steam_") {
            return Some(("Steam".to_string(), "steam"));
        }
        if low == "discord" || low.contains("discordapp") {
            return Some(("Discord".to_string(), "discord"));
        }
        if low == "telegram" || low == "telegram-desktop" || low == "org.telegram.desktop" {
            return Some(("Telegram".to_string(), "telegram-desktop"));
        }
        if low == "lutris" || low == "net.lutris.lutris" {
            return Some(("Lutris".to_string(), "net.lutris.Lutris"));
        }
        if low == "obs" || low == "com.obsproject.studio" {
            return Some(("OBS Studio".to_string(), "com.obsproject.Studio"));
        }
        if low == "nm-applet" || low == "networkmanager" {
            return Some((
                tr(loc, "网络管理器", "NetworkManager").to_string(),
                "nm-applet",
            ));
        }
        if low == "blueman" || low == "blueman-applet" || low == "blueman-tray" {
            return Some((
                tr(loc, "蓝牙管理器", "Blueman").to_string(),
                "blueman-applet",
            ));
        }
        if low == "flameshot" || low == "org.flameshot.flameshot" {
            return Some(("Flameshot".to_string(), "org.flameshot.Flameshot"));
        }
        if low == "keepassxc" || low == "org.keepassxc.keepassxc" {
            return Some(("KeePassXC".to_string(), "org.keepassxc.KeePassXC"));
        }
        if low == "spotify" || low == "com.spotify.client" {
            return Some(("Spotify".to_string(), "spotify"));
        }
        if low == "wechat" || low == "weixin" {
            return Some((tr(loc, "微信", "WeChat").to_string(), "wechat"));
        }
        if low == "qq" || low == "linuxqq" {
            return Some(("QQ".to_string(), "linuxqq"));
        }
    }
    None
}

/// Resolve rich friendly identity for a running Niri window pill (`app:<wid>`).
pub(crate) fn resolve_running_app_identity(
    win: &NiriWindow,
    group_count: usize,
    ws_idx: Option<u8>,
    desktop_apps: &[DesktopAppEntry],
    loc: UiLocale,
) -> RailTooltipCopy {
    let raw_app_id = win
        .app_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_title = win
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let desktop_entry = raw_app_id.and_then(|aid| match_desktop_app_for_stage(aid, desktop_apps));
    let primary = desktop_entry
        .map(|e| e.localized_name(loc.as_code()).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| raw_app_id.map(ToOwned::to_owned))
        .or_else(|| raw_title.map(|t| truncate_ellipsis(&collapse_multiline(t), 36)))
        .unwrap_or_else(|| tr(loc, "运行中窗口", "App").to_string());

    let tech_id = raw_app_id.map(ToOwned::to_owned);

    let mut sec_parts: Vec<String> = Vec::with_capacity(4);
    if let Some(t) = raw_title {
        let clean_title = collapse_multiline(t);
        if !clean_title.is_empty()
            && !clean_title.eq_ignore_ascii_case(&primary)
            && raw_app_id.is_none_or(|a| !clean_title.eq_ignore_ascii_case(a))
        {
            sec_parts.push(truncate_ellipsis(&clean_title, 40));
        }
    }
    if let Some(idx) = ws_idx {
        sec_parts.push(match loc {
            UiLocale::ZhCn => format!("工作区 {idx:02}"),
            UiLocale::EnUs => format!("WS {idx:02}"),
        });
    }
    if group_count > 1 {
        sec_parts.push(match loc {
            UiLocale::ZhCn => format!("{group_count} 个窗口"),
            UiLocale::EnUs => format!("{group_count} windows"),
        });
    }
    sec_parts.push(tr(loc, "左键聚焦 · 中键关闭", "Click focus · Mid close").to_string());

    RailTooltipCopy::new(primary, tech_id, Some(sec_parts.join(" · ")))
}

/// Resolve rich friendly identity for an active SNI system tray item (`tray:<registered_id>`).
///
/// Always returns a non-empty `RailTooltipCopy` even if the item provides blank `title`, `id`, and
/// `tooltip` properties, falling back cleanly to `process_name`, `owner_pid`, or `bus_name`.
pub(crate) fn resolve_tray_item_identity(
    item: &SniItemSnapshot,
    desktop_apps: &[DesktopAppEntry],
    loc: UiLocale,
) -> RailTooltipCopy {
    let clean_id = strip_status_icon_suffix(&item.id);
    let clean_id_opt = (!clean_id.is_empty() && !is_raw_dbus_bus_name(clean_id)).then_some(clean_id);
    let proc_opt = item
        .process_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title_trimmed = item.title.trim();
    let title_opt = (!title_trimmed.is_empty() && !is_raw_dbus_bus_name(title_trimmed))
        .then_some(title_trimmed);

    let mut match_candidates: Vec<&str> = Vec::with_capacity(3);
    if let Some(c) = clean_id_opt {
        match_candidates.push(c);
    }
    if let Some(p) = proc_opt {
        match_candidates.push(p);
    }
    if let Some(t) = title_opt {
        match_candidates.push(t);
    }

    let is_wine_tray = clean_id_opt.is_some_and(|c| c.to_ascii_lowercase().starts_with("wine-"))
        || proc_opt.is_some_and(|p| p.to_ascii_lowercase().ends_with(".exe"));
    let is_fcitx = match_candidates
        .iter()
        .any(|c| c.to_ascii_lowercase().contains("fcitx"));

    let (primary, preferred_tech): (String, Option<String>) = if is_wine_tray {
        let wine_title = title_opt
            .filter(|t| !t.to_ascii_lowercase().starts_with("wine-"))
            .map(ToOwned::to_owned);
        let fallback_tech = proc_opt.or(clean_id_opt).map(ToOwned::to_owned);
        match wine_title {
            Some(wt) => (wt, fallback_tech),
            None => (
                proc_opt
                    .map(ToOwned::to_owned)
                    .or_else(|| clean_id_opt.map(|c| format!("Wine ({c})")))
                    .unwrap_or_else(|| tr(loc, "Wine 应用", "Wine App").to_string()),
                clean_id_opt.map(ToOwned::to_owned),
            ),
        }
    } else if is_fcitx {
        (
            tr(loc, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
            Some("fcitx5".to_string()),
        )
    } else if let Some(entry) = match_candidates
        .iter()
        .find_map(|cand| match_desktop_app_for_stage(cand, desktop_apps))
    {
        let tech = proc_opt
            .or(clean_id_opt)
            .map(ToOwned::to_owned)
            .or_else(|| {
                Some(
                    entry
                        .desktop_id
                        .strip_suffix(".desktop")
                        .unwrap_or(&entry.desktop_id)
                        .to_string(),
                )
            });
        (entry.localized_name(loc.as_code()).trim().to_string(), tech)
    } else if let Some((well_name, canonical_id)) = match_well_known_tray_app(&match_candidates, loc)
    {
        (well_name, Some(canonical_id.to_string()))
    } else if let Some(t) = title_opt {
        (t.to_string(), proc_opt.or(clean_id_opt).map(ToOwned::to_owned))
    } else if let Some(c) = clean_id_opt {
        (c.to_string(), proc_opt.map(ToOwned::to_owned))
    } else if let Some(p) = proc_opt {
        (p.to_string(), None)
    } else if let Some(pid) = item.owner_pid {
        (format!("PID {pid}"), None)
    } else if !item.bus_name.trim().is_empty() {
        (item.bus_name.trim().to_string(), None)
    } else {
        (tr(loc, "托盘应用", "Tray App").to_string(), None)
    };

    let tech_id = preferred_tech
        .or_else(|| proc_opt.map(ToOwned::to_owned))
        .or_else(|| clean_id_opt.map(ToOwned::to_owned));

    // Build concise, deduplicated live status line from `effective_tooltip_text()`.
    let raw_tip = item.effective_tooltip_text();
    let mut tip_parts: Vec<String> = Vec::new();
    for line in raw_tip.lines() {
        let seg = line.trim();
        if seg.is_empty()
            || seg.eq_ignore_ascii_case(&primary)
            || is_raw_dbus_bus_name(seg)
            || clean_id_opt.is_some_and(|c| seg.eq_ignore_ascii_case(c))
            || tip_parts.iter().any(|existing| existing.eq_ignore_ascii_case(seg))
        {
            continue;
        }
        tip_parts.push(seg.to_string());
    }

    let mut sec_parts: Vec<String> = Vec::with_capacity(2);
    if !tip_parts.is_empty() {
        sec_parts.push(truncate_ellipsis(&tip_parts.join(" · "), 64));
    }
    sec_parts.push(tr(loc, "左键打开 · 右键菜单", "Click open · Right-click menu").to_string());

    RailTooltipCopy::new(primary, tech_id, Some(sec_parts.join(" · ")))
}

/// Resolve structured rich tooltip identity for any Stage rail hit-target key.
pub(crate) fn resolve_stage_rail_tooltip_rich(
    model: &ShellModel,
    target: &str,
) -> Option<RailTooltipCopy> {
    let loc = model.locale();
    match target {
        "launcher" => Some(RailTooltipCopy::new(
            tr(loc, "Omni-Ray 搜索启动器", "Omni-Ray Launcher"),
            None,
            Some(
                tr(
                    loc,
                    "Mod+Space · 右键打开 Studio",
                    "Mod+Space · Right-click Studio",
                )
                .to_string(),
            ),
        )),
        "clock" => {
            let (y, m, d, dow, _, _) = local_clock_parts();
            let wd = weekday_short(dow, loc);
            match loc {
                UiLocale::ZhCn => {
                    let lunar = gregorian_to_lunar(y, m, d)
                        .map(|l| format!("农历{}{} · ", l.month_name, l.day_name))
                        .unwrap_or_default();
                    Some(RailTooltipCopy::new(
                        format!("{m:02}月{d:02}日 {wd}"),
                        None,
                        Some(format!("{lunar}日历与通知 (Mod+N)")),
                    ))
                }
                UiLocale::EnUs => Some(RailTooltipCopy::new(
                    format!("{wd}, {} {d:02}", month_en_short(m)),
                    None,
                    Some("Calendar & Notifications (Mod+N)".to_string()),
                )),
            }
        }
        "recording" => Some(RailTooltipCopy::new(
            tr(loc, "屏幕录制进行中", "Screen recording active"),
            None,
            Some(tr(loc, "点击停止录制", "Click to stop").to_string()),
        )),
        "cast" => {
            let count = model.niri.casts.len();
            let is_dyn = model.niri.has_dynamic_cast();
            let primary = match (loc, is_dyn) {
                (UiLocale::ZhCn, true) => format!("活跃投屏 {count} 路（动态目标）"),
                (UiLocale::ZhCn, false) => format!("活跃投屏 {count} 路（固定目标）"),
                (UiLocale::EnUs, true) => format!("{count} active cast(s) (dynamic)"),
                (UiLocale::EnUs, false) => format!("{count} active cast(s) (fixed)"),
            };
            let hint = tr(
                loc,
                "点击管理或切换投屏目标",
                "Click to manage or switch target",
            );
            Some(RailTooltipCopy::new(primary, None, Some(hint.to_string())))
        }
        "telem_cpu" | "telem_sys" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = t.cpu.usage_percent.clamp(0.0, 100.0);
                let temp = match t.cpu.package_temp_c {
                    Some(c) => format!("{c:.0}°C"),
                    None => tr(loc, "无温度传感器", "No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("处理器占用 {pct:.0}%"),
                        None,
                        Some(format!("{temp} · 点击打开性能面板")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("CPU {pct:.0}%"),
                        None,
                        Some(format!("{temp} · Click for Studio")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "处理器监控", "CPU Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_gpu" => {
            if let Some(g) = model.telemetry.as_ref().and_then(|t| t.primary_gpu()) {
                let pct = g.busy_percent.clamp(0.0, 100.0);
                let temp = match g.pkg_temp_c {
                    Some(c) => format!("{c:.0}°C"),
                    None => tr(loc, "无温度传感器", "No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("显卡占用 {pct:.0}%"),
                        None,
                        Some(format!("{temp} · 点击打开性能面板")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("GPU {pct:.0}%"),
                        None,
                        Some(format!("{temp} · Click for Studio")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "显卡监控", "GPU Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_mem" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = t.memory.usage_percent.clamp(0.0, 100.0);
                let used = t.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total = t.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let temp = match t.memory_temp_c() {
                    Some(c) => format!("{c:.0}°C"),
                    None => tr(loc, "无温度传感器", "No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("内存 {pct:.0}%"),
                        None,
                        Some(format!(
                            "{used:.1}GiB / {total:.1}GiB · {temp} · 点击打开性能面板"
                        )),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Memory {pct:.0}%"),
                        None,
                        Some(format!(
                            "{used:.1} GiB / {total:.1} GiB · {temp} · Click for Studio"
                        )),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "内存监控", "Memory Monitor"),
                    None,
                    Some(tr(loc, "点击打开性能面板", "Click for Studio").to_string()),
                ))
            }
        }
        "telem_net" => {
            if let Some(t) = model.telemetry.as_ref() {
                let rx = format_rate_short(t.network.rx_bytes_per_sec);
                let tx = format_rate_short(t.network.tx_bytes_per_sec);
                let ip = t
                    .network
                    .ipv4
                    .as_deref()
                    .map(|ip| format!(" · {ip}"))
                    .unwrap_or_default();
                Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "网络监控",
                        None,
                        Some(format!("下行 {rx} · 上行 {tx}{ip}")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Network",
                        None,
                        Some(format!("Down {rx} · Up {tx}{ip}")),
                    ),
                })
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "网络监控", "Network Monitor"),
                    None,
                    Some(tr(loc, "点击打开网络设置", "Click for Studio").to_string()),
                ))
            }
        }
        "vol" => {
            let pct = model.snapshot.audio_volume_percent;
            Some(if model.snapshot.audio_muted {
                RailTooltipCopy::new(
                    tr(loc, "音频已静音", "Audio Muted"),
                    None,
                    Some(
                        tr(
                            loc,
                            "左键混音 · 中键取消静音 · 滚轮调节",
                            "Click Mixer · Middle-click Unmute · Scroll",
                        )
                        .to_string(),
                    ),
                )
            } else {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("系统音量 {pct}%"),
                        None,
                        Some("左键混音 · 中键静音 · 滚轮调节".to_string()),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Volume {pct}%"),
                        None,
                        Some("Click Mixer · Middle-click Mute · Scroll".to_string()),
                    ),
                }
            })
        }
        "net" => Some(match model.network_status.as_ref() {
            Some(st) if !st.connected => RailTooltipCopy::new(
                tr(loc, "网络未连接", "Network Offline"),
                None,
                Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
            ),
            Some(st) => {
                if let Some(ref ssid) = st.active_ssid
                    && !ssid.trim().is_empty()
                {
                    RailTooltipCopy::new(
                        tr(loc, "无线网络", "Wi-Fi"),
                        None,
                        Some(ssid.trim().to_string()),
                    )
                } else {
                    RailTooltipCopy::new(
                        tr(loc, "有线网络已连接", "Wired Network Connected"),
                        None,
                        Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
                    )
                }
            }
            None => RailTooltipCopy::new(
                tr(loc, "网络连接", "Network"),
                None,
                Some(tr(loc, "点击管理网络", "Click to manage").to_string()),
            ),
        }),
        "bt" => {
            let enabled = model.bluetooth.adapter.as_ref().is_some_and(|a| a.powered);
            let connected: Vec<&str> = model
                .bluetooth
                .devices
                .iter()
                .filter(|d| d.connected)
                .map(|d| d.name.as_str())
                .collect();
            Some(if !enabled {
                RailTooltipCopy::new(
                    tr(loc, "蓝牙已关闭", "Bluetooth Off"),
                    None,
                    Some(tr(loc, "点击管理", "Click to manage").to_string()),
                )
            } else if connected.is_empty() {
                RailTooltipCopy::new(
                    tr(loc, "蓝牙已开启", "Bluetooth On"),
                    None,
                    Some(tr(loc, "点击连接设备", "Click to connect").to_string()),
                )
            } else {
                let joined = connected
                    .into_iter()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(tr(loc, "、", ", "));
                RailTooltipCopy::new(
                    tr(loc, "蓝牙已连接", "Bluetooth Connected"),
                    None,
                    Some(joined),
                )
            })
        }
        "batt" => {
            if let Some(summary) =
                summarize_rail_wireless_battery(&model.wireless_batteries.devices, loc)
            {
                let mut parts = summary.tooltip.splitn(2, " · ");
                let first = parts.next().unwrap_or(&summary.tooltip).to_string();
                let rest = parts.next().map(ToOwned::to_owned);
                Some(RailTooltipCopy::new(first, None, rest))
            } else {
                Some(RailTooltipCopy::new(
                    tr(loc, "无线外设电量", "Wireless Battery"),
                    None,
                    Some(
                        tr(
                            loc,
                            "左键控制舱 · 右键外设管理",
                            "Click Deck · Right-click Studio",
                        )
                        .to_string(),
                    ),
                ))
            }
        }
        "perf" => {
            let mode_lbl = model.snapshot.perf_mode.label(loc);
            Some(match loc {
                UiLocale::ZhCn => RailTooltipCopy::new(
                    format!("性能档位 · {mode_lbl}"),
                    None,
                    Some("点击循环切换".to_string()),
                ),
                UiLocale::EnUs => RailTooltipCopy::new(
                    format!("Performance · {mode_lbl}"),
                    None,
                    Some("Click to cycle".to_string()),
                ),
            })
        }
        "notif" => {
            let unread = model.snapshot.unread_notifications;
            Some(if model.snapshot.dnd_enabled {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "通知中心",
                        None,
                        Some(format!("勿扰已开 · {unread} 未读 · 中键关勿扰")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Notifications",
                        None,
                        Some(format!("DND On · {unread} Unread · Mid Toggle")),
                    ),
                }
            } else {
                match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        "通知与日历",
                        None,
                        Some(format!("{unread} 未读 · 中键勿扰")),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        "Notifications & Calendar",
                        None,
                        Some(format!("{unread} Unread · Mid DND")),
                    ),
                }
            })
        }
        "ai" => Some(RailTooltipCopy::new(
            tr(loc, "AI 智能助手 (Mod+A)", "AI Assistant (Mod+A)"),
            None,
            None,
        )),
        "deck" => Some(RailTooltipCopy::new(
            tr(loc, "快捷控制舱与电源面板", "Quick Control Deck & Power"),
            None,
            Some(
                tr(
                    loc,
                    "Mod+Shift+A · 滚轮调亮度",
                    "Mod+Shift+A · Scroll Brightness",
                )
                .to_string(),
            ),
        )),
        "power" => Some(RailTooltipCopy::new(
            tr(loc, "电源控制面板", "Power Menu"),
            None,
            Some("Mod+Shift+Escape".to_string()),
        )),
        other => {
            if let Some(ws_str) = other.strip_prefix("ws:")
                && let Ok(idx) = ws_str.parse::<u8>()
            {
                let ws_name = model
                    .niri
                    .workspaces
                    .iter()
                    .find(|w| w.idx == idx)
                    .and_then(|w| w.name.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                return Some(match loc {
                    UiLocale::ZhCn => RailTooltipCopy::new(
                        format!("工作区 {idx:02}"),
                        None,
                        Some(ws_name.unwrap_or("滚轮切换").to_string()),
                    ),
                    UiLocale::EnUs => RailTooltipCopy::new(
                        format!("Workspace {idx:02}"),
                        None,
                        Some(ws_name.unwrap_or("Scroll to switch").to_string()),
                    ),
                });
            }
            if let Some(win_str) = other.strip_prefix("app:")
                && let Ok(wid) = win_str.parse::<u64>()
                && let Some(win) = model.niri.windows.get(&wid)
            {
                let app_key = win
                    .app_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let group_count = match app_key {
                    Some(k) => model
                        .niri
                        .windows
                        .values()
                        .filter(|w| {
                            w.app_id
                                .as_deref()
                                .map(str::trim)
                                .is_some_and(|a| a.eq_ignore_ascii_case(k))
                        })
                        .count()
                        .max(1),
                    None => 1,
                };
                let ws_idx = win.workspace_id.and_then(|ws_id| {
                    model
                        .niri
                        .workspaces
                        .iter()
                        .find(|w| w.id == ws_id)
                        .map(|w| w.idx)
                });
                return Some(resolve_running_app_identity(
                    win,
                    group_count,
                    ws_idx,
                    &model.desktop_apps,
                    loc,
                ));
            }
            if let Some(item_id) = other.strip_prefix("tray:")
                && let Some(item) = model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
            {
                return Some(resolve_tray_item_identity(item, &model.desktop_apps, loc));
            }
            if let Some(cap_id) = other.strip_prefix("capsule:")
                && let Some(cap) = model
                    .evaluated_rail_capsules
                    .iter()
                    .find(|c| c.id == cap_id)
            {
                return Some(RailTooltipCopy::new(
                    cap.label.clone(),
                    None,
                    Some(cap.tooltip.clone()),
                ));
            }
            None
        }
    }
}

/// Resolve human-readable, strictly localized tooltip copy for any Stage rail hit-target key.
#[cfg(test)]
pub(crate) fn resolve_stage_rail_tooltip(model: &ShellModel, target: &str) -> Option<String> {
    resolve_stage_rail_tooltip_rich(model, target).map(|copy| copy.to_single_line())
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{StateStore, UserDesktopState};

    use super::*;

    #[test]
    fn tooltip_margins_clamp_cleanly_across_all_4_edges() {
        // Top bar left edge clamp (cross_margin = 6px because exclusive_zone = 0 already clears rail)
        let (top_m, left_m) =
            compute_tooltip_margins(DockEdge::Top, 12, 22, 1920, 1080, 200, 48);
        assert_eq!(top_m, TOOLTIP_RAIL_GAP_PX);
        assert_eq!(left_m, TOOLTIP_EDGE_CLAMP_PX);

        // Top bar centered under icon
        let (top_center, center_left) =
            compute_tooltip_margins(DockEdge::Top, 300, 22, 1920, 1080, 200, 48);
        assert_eq!(top_center, TOOLTIP_RAIL_GAP_PX);
        assert_eq!(center_left, 200);

        // Top bar right edge clamp
        let (_, right_clamped) =
            compute_tooltip_margins(DockEdge::Top, 1910, 22, 1920, 1080, 200, 48);
        assert_eq!(right_clamped, 1920 - 200 - TOOLTIP_EDGE_CLAMP_PX);

        // Left vertical rail bottom clamp
        let (left_cross, bot_clamped) =
            compute_tooltip_margins(DockEdge::Left, 24, 1075, 1920, 1080, 200, 48);
        assert_eq!(left_cross, TOOLTIP_RAIL_GAP_PX);
        assert_eq!(bot_clamped, 1080 - 48 - TOOLTIP_EDGE_CLAMP_PX);
    }

    #[test]
    fn resolve_stage_rail_tooltip_covers_core_targets_in_both_locales() {
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.locale = UiLocale::ZhCn;
        assert!(
            resolve_stage_rail_tooltip(&model, "ai")
                .unwrap()
                .contains("AI")
        );
        assert!(
            resolve_stage_rail_tooltip(&model, "clock")
                .unwrap()
                .contains("农历")
        );
        assert!(
            resolve_stage_rail_tooltip(&model, "deck")
                .unwrap()
                .contains("快捷控制舱")
        );
        assert!(
            resolve_stage_rail_tooltip(&model, "ws:2")
                .unwrap()
                .contains("02")
        );

        model.snapshot.locale = UiLocale::EnUs;
        assert_eq!(
            resolve_stage_rail_tooltip(&model, "ai").as_deref(),
            Some("AI Assistant (Mod+A)")
        );
        assert!(
            resolve_stage_rail_tooltip(&model, "clock")
                .unwrap()
                .contains("Calendar")
        );
    }

    fn make_desktop_app(
        desktop_id: &str,
        name_en: &str,
        name_zh: Option<&str>,
        wm_class: Option<&str>,
    ) -> DesktopAppEntry {
        DesktopAppEntry {
            desktop_id: desktop_id.to_string(),
            desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{desktop_id}")),
            name_en: name_en.to_string(),
            name_zh: name_zh.map(ToOwned::to_owned),
            generic_name: None,
            comment_en: None,
            comment_zh: None,
            icon: None,
            exec_raw: desktop_id.to_string(),
            exec_argv: vec![],
            working_dir: None,
            terminal: false,
            categories: vec![],
            keywords: vec![],
            startup_wm_class: wm_class.map(ToOwned::to_owned),
            prefers_dgpu: false,
        }
    }

    fn make_tray(
        registered_id: &str,
        id: &str,
        title: &str,
        tooltip_title: &str,
        tooltip_desc: &str,
        owner_pid: Option<u32>,
        process_name: Option<&str>,
    ) -> SniItemSnapshot {
        use niridesk_sys::{SniItemCategory, SniItemStatus, SniToolTip};
        SniItemSnapshot {
            registered_id: registered_id.to_string(),
            bus_name: registered_id
                .split('/')
                .next()
                .unwrap_or(":1.99")
                .to_string(),
            object_path: "/StatusNotifierItem".to_string(),
            interface_name: "org.kde.StatusNotifierItem".to_string(),
            id: id.to_string(),
            title: title.to_string(),
            status: SniItemStatus::Active,
            category: SniItemCategory::ApplicationStatus,
            icon_name: String::new(),
            icon_theme_path: None,
            icon_pixmap: None,
            label: None,
            overlay_icon_name: None,
            attention_icon_name: None,
            tooltip: if tooltip_title.is_empty() && tooltip_desc.is_empty() {
                None
            } else {
                Some(SniToolTip {
                    icon_name: String::new(),
                    title: tooltip_title.to_string(),
                    description: tooltip_desc.to_string(),
                })
            },
            item_is_menu: false,
            menu_path: Some("/MenuBar".to_string()),
            owner_pid,
            process_name: process_name.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn running_app_identity_resolves_friendly_name_and_tech_id_for_antigravity() {
        use niridesk_sys::NiriWindowLayout;

        let apps = vec![make_desktop_app(
            "antigravity.desktop",
            "Antigravity",
            None,
            Some("antigravity-app"),
        )];
        let win = NiriWindow {
            id: 7,
            title: Some(
                "tooltip_pill.rs — NiriDesk workspace with a very long document title for ellipsis"
                    .to_string(),
            ),
            app_id: Some("antigravity-app".to_string()),
            pid: Some(1234),
            workspace_id: Some(10),
            is_focused: true,
            is_floating: false,
            is_urgent: false,
            layout: NiriWindowLayout::default(),
            focus_timestamp: None,
        };

        let zh = resolve_running_app_identity(&win, 2, Some(1), &apps, UiLocale::ZhCn);
        assert_eq!(zh.primary, "Antigravity");
        assert_eq!(zh.tech_id.as_deref(), Some("antigravity-app"));
        let zh_sec = zh.secondary.as_deref().unwrap();
        assert!(zh_sec.contains("tooltip_pill.rs"));
        assert!(zh_sec.contains("工作区 01"));
        assert!(zh_sec.contains("2 个窗口"));
        assert!(zh_sec.contains("左键聚焦 · 中键关闭"));

        let en = resolve_running_app_identity(&win, 1, Some(3), &apps, UiLocale::EnUs);
        assert_eq!(en.primary, "Antigravity");
        assert_eq!(en.tech_id.as_deref(), Some("antigravity-app"));
        let en_sec = en.secondary.as_deref().unwrap();
        assert!(en_sec.contains("WS 03"));
        assert!(en_sec.contains("Click focus · Mid close"));
        assert!(!en_sec.contains("windows"));
    }

    #[test]
    fn tray_identity_resolves_fcitx5_wine_status_icon_suffix_and_empty_fallbacks() {
        let apps = vec![
            make_desktop_app("org.fcitx.Fcitx5.desktop", "Fcitx 5", Some("Fcitx 5"), None),
            make_desktop_app("net.lutris.Lutris.desktop", "Lutris", Some("Lutris 游戏库"), None),
        ];

        // 1. Fcitx5 with layout tooltip
        let fcitx = make_tray(
            ":1.50/StatusNotifierItem",
            "Fcitx",
            "输入法",
            "键盘 - 英语（美国）",
            "",
            Some(500),
            Some("fcitx5"),
        );
        let f_zh = resolve_tray_item_identity(&fcitx, &apps, UiLocale::ZhCn);
        assert_eq!(f_zh.primary, "Fcitx5 输入法");
        assert_eq!(f_zh.tech_id.as_deref(), Some("fcitx5"));
        let f_zh_sec = f_zh.secondary.as_deref().unwrap();
        assert!(f_zh_sec.contains("键盘 - 英语（美国）"));
        assert!(f_zh_sec.contains("左键打开 · 右键菜单"));

        let f_en = resolve_tray_item_identity(&fcitx, &apps, UiLocale::EnUs);
        assert_eq!(f_en.primary, "Fcitx5 Input Method");
        assert_eq!(f_en.tech_id.as_deref(), Some("fcitx5"));
        assert!(f_en.secondary.as_deref().unwrap().contains("Click open · Right-click menu"));

        // 2. Wine tray icon
        let wine = make_tray(
            ":1.61/StatusNotifierItem",
            "wine-0x100e6-3",
            "蓝色星原：旅谣",
            "",
            "",
            Some(610),
            Some("azurpromilia.exe"),
        );
        let w_zh = resolve_tray_item_identity(&wine, &apps, UiLocale::ZhCn);
        assert_eq!(w_zh.primary, "蓝色星原：旅谣");
        assert_eq!(w_zh.tech_id.as_deref(), Some("azurpromilia.exe"));
        assert!(w_zh.secondary.as_deref().unwrap().contains("左键打开 · 右键菜单"));

        // 3. `*_status_icon_<digits>` suffix stripped cleanly
        let steam = make_tray(
            ":1.70/StatusNotifierItem",
            "steam_status_icon_0",
            "",
            "Steam",
            "2 位好友在线",
            Some(700),
            Some("steam"),
        );
        let s_zh = resolve_tray_item_identity(&steam, &apps, UiLocale::ZhCn);
        assert_eq!(s_zh.primary, "Steam");
        assert_eq!(s_zh.tech_id, None); // identical case-insensitively to primary
        assert!(s_zh.secondary.as_deref().unwrap().contains("2 位好友在线"));

        // 4. Desktop app lookup via `process_name` / stripped ID
        let lutris = make_tray(
            ":1.71/StatusNotifierItem",
            "net.lutris.Lutris_status_icon_2",
            "",
            "",
            "",
            Some(710),
            None,
        );
        let l_zh = resolve_tray_item_identity(&lutris, &apps, UiLocale::ZhCn);
        assert_eq!(l_zh.primary, "Lutris 游戏库");
        assert_eq!(l_zh.tech_id.as_deref(), Some("net.lutris.Lutris"));

        // 5. Cryptic/empty tray item falls back to `process_name`
        let proc_only = make_tray(
            ":1.80/StatusNotifierItem",
            "",
            "",
            "",
            "",
            Some(800),
            Some("mystery-daemon"),
        );
        let p_zh = resolve_tray_item_identity(&proc_only, &apps, UiLocale::ZhCn);
        assert_eq!(p_zh.primary, "mystery-daemon");
        assert_eq!(p_zh.tech_id, None);

        // 6. Completely empty tray item falls back to `PID <n>`
        let pid_only = make_tray(":1.81/StatusNotifierItem", ":1.81", ":1.81", "", "", Some(812), None);
        let pid_en = resolve_tray_item_identity(&pid_only, &apps, UiLocale::EnUs);
        assert_eq!(pid_en.primary, "PID 812");

        // 7. Even without PID, falls back to bus_name (never empty)
        let bus_only = make_tray(":1.82/StatusNotifierItem", "", "", "", "", None, None);
        let bus_en = resolve_tray_item_identity(&bus_only, &apps, UiLocale::EnUs);
        assert_eq!(bus_en.primary, ":1.82");
    }

    #[test]
    fn resolve_stage_rail_tooltip_rich_handles_tray_and_app_targets_end_to_end() {
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.snapshot.locale = UiLocale::ZhCn;
        model.tray_items = vec![make_tray(
            ":1.50/StatusNotifierItem",
            "Fcitx",
            "输入法",
            "键盘 - 英语（美国）",
            "",
            Some(500),
            Some("fcitx5"),
        )];

        let rich = resolve_stage_rail_tooltip_rich(&model, "tray::1.50/StatusNotifierItem")
            .expect("rich tray tooltip");
        assert_eq!(rich.primary, "Fcitx5 输入法");
        assert_eq!(rich.tech_id.as_deref(), Some("fcitx5"));
        let flat = resolve_stage_rail_tooltip(&model, "tray::1.50/StatusNotifierItem")
            .expect("flat tray tooltip");
        assert!(flat.contains("Fcitx5 输入法"));
        assert!(flat.contains("fcitx5"));
        assert!(flat.contains("键盘 - 英语（美国）"));

        // Built-in buttons expose crisp copy in both locales
        for key in [
            "launcher", "clock", "recording", "cast", "telem_cpu", "telem_gpu", "telem_mem",
            "telem_net", "vol", "net", "bt", "batt", "perf", "notif", "ai", "deck", "power",
            "ws:1",
        ] {
            let copy = resolve_stage_rail_tooltip_rich(&model, key)
                .unwrap_or_else(|| panic!("missing tooltip for {key}"));
            assert!(!copy.primary.is_empty(), "empty primary for {key}");
        }
    }

    #[test]
    fn format_gtk4_fallback_tooltip_formats_two_line_and_single_line_cleanly() {
        let with_both = RailTooltipCopy::new(
            "Antigravity",
            Some("antigravity-app".into()),
            Some("WS 01 · Click focus · Mid close".into()),
        );
        assert_eq!(
            format_gtk4_fallback_tooltip(&with_both),
            "Antigravity (antigravity-app)\nWS 01 · Click focus · Mid close"
        );

        let primary_only = RailTooltipCopy::new("AI Assistant (Mod+A)", None, None);
        assert_eq!(
            format_gtk4_fallback_tooltip(&primary_only),
            "AI Assistant (Mod+A)"
        );

        let primary_and_sec =
            RailTooltipCopy::new("System Audio", None, Some("Click Mixer".into()));
        assert_eq!(
            format_gtk4_fallback_tooltip(&primary_and_sec),
            "System Audio\nClick Mixer"
        );
    }

    #[test]
    fn tooltip_surface_builds_two_line_semantic_widgets_with_200ms_delay() {
        assert_eq!(TOOLTIP_SHOW_DELAY_MS, 200);
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.TooltipTwoLineUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let (ui_tx, _ui_rx) = tokio::sync::mpsc::unbounded_channel();
            let surface = RailTooltipSurface::new(&app, ui_tx);

            assert!(!surface.window.can_target());
            assert!(!surface.window.is_resizable());
            assert!(surface.primary_label.has_css_class("nd-rail-tooltip-primary"));
            assert!(surface.tech_id_badge.has_css_class("nd-rail-tooltip-tech-id"));
            assert!(surface.secondary_label.has_css_class("nd-rail-tooltip-secondary"));
            assert!(!surface.tech_id_badge.property::<bool>("visible"));
            assert!(!surface.secondary_label.property::<bool>("visible"));

            let copy = RailTooltipCopy::new(
                "Fcitx5 输入法",
                Some("fcitx5".into()),
                Some("键盘 - 英语（美国） · 左键打开 · 右键菜单".into()),
            );
            apply_tooltip_presentation(
                &surface.window,
                &surface.pill,
                &surface.primary_label,
                &surface.tech_id_badge,
                &surface.secondary_label,
                &surface.last_edge,
                &copy,
                DockEdge::Top,
                320,
                24,
            );
            assert_eq!(surface.primary_label.text().as_str(), "Fcitx5 输入法");
            assert_eq!(surface.tech_id_badge.text().as_str(), "fcitx5");
            assert!(surface.tech_id_badge.property::<bool>("visible"));
            assert_eq!(
                surface.secondary_label.text().as_str(),
                "键盘 - 英语（美国） · 左键打开 · 右键菜单"
            );
            assert!(surface.secondary_label.property::<bool>("visible"));

            // Regression guard: window default size MUST reflect full measured natural width,
            // never collapsing ellipsized labels to `(1, 1)` / `"..."`.
            let (wide_w, wide_h) = surface.window.default_size();
            assert!(
                wide_w >= 140,
                "expected readable 2-line tooltip width >= 140px (not collapsed ellipsis), got {wide_w}px"
            );
            assert!(wide_h >= 26, "expected readable 2-line tooltip height, got {wide_h}px");

            // Gliding to a compact primary-only item hides tech_id & secondary and shrinks cleanly.
            let compact = RailTooltipCopy::new("AI 助手", None, None);
            apply_tooltip_presentation(
                &surface.window,
                &surface.pill,
                &surface.primary_label,
                &surface.tech_id_badge,
                &surface.secondary_label,
                &surface.last_edge,
                &compact,
                DockEdge::Top,
                480,
                24,
            );
            assert!(!surface.tech_id_badge.property::<bool>("visible"));
            assert!(!surface.secondary_label.property::<bool>("visible"));
            let (compact_w, _) = surface.window.default_size();
            assert!(
                compact_w >= 64 && compact_w < wide_w,
                "expected compact tooltip ({compact_w}px) to shrink cleanly below wide tooltip ({wide_w}px)"
            );
            surface.hide_immediately();
        });
    }
}
