//! Zero-focus, click-through Wayland Layer-Shell hover tooltip pill for `niridesk-stage-rail`.
//!
//! ## What This Module Owns
//! - [`RailTooltipSurface`]: Lightweight `Layer::Overlay` (`namespace = "niridesk-rail-tooltip"`,
//!   `KeyboardMode::None`, empty `0×0` Cairo click-through input region) positioned adjacent to
//!   the hovered `niridesk-stage` optical rail button with `240ms` initial debounce and instant
//!   glide updates when moving between adjacent rail icons.
//! - [`resolve_stage_rail_tooltip`]: Pure localized (`ZhCn` / `EnUs`) tooltip copy resolver
//!   reading live workspace names, running app titles, Chinese Lunar calendar date, CPU/GPU/MEM/NET
//!   telemetry, SNI tray labels, wireless peripheral batteries, and control actions from [`ShellModel`].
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
use niridesk_ipc::{DockEdge, UiLocale};
use niridesk_sys::gregorian_to_lunar;

use super::status_pills::summarize_rail_wireless_battery;
use crate::state::{ShellModel, local_clock_parts, month_en_short, weekday_short};
use crate::surfaces::{init_layer_window, resolve_primary_gdk_monitor, sync_window_monitor};
use crate::wayland_bridge::{apply_empty_input_region, install_click_through_guard};

/// Initial hover dwell before surfacing a tooltip from idle (`480ms` prevents casual pass-through flicker).
const TOOLTIP_SHOW_DELAY_MS: u64 = 480;
/// Warm window after a tooltip was recently active: moving to a neighboring icon updates instantly (`<= 40ms`).
const TOOLTIP_WARM_WINDOW: Duration = Duration::from_millis(800);
/// Gap between the optical rail edge and the tooltip pill (`px`).
const TOOLTIP_RAIL_GAP_PX: i32 = 8;
/// Screen-edge safety margin preventing clipping at monitor corners (`px`).
const TOOLTIP_EDGE_CLAMP_PX: i32 = 8;

/// Lightweight click-through hover tooltip surface paired with `niridesk-stage --role full`.
pub struct RailTooltipSurface {
    pub window: gtk4::ApplicationWindow,
    label: gtk4::Label,
    pending_timer: Rc<RefCell<Option<glib::SourceId>>>,
    hover_gen: Rc<Cell<u64>>,
    visible_now: Rc<Cell<bool>>,
    last_active_at: Rc<Cell<Option<Instant>>>,
    last_edge: Rc<Cell<DockEdge>>,
}

impl RailTooltipSurface {
    pub fn new(app: &gtk4::Application) -> Self {
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some("NiriDesk Rail Tooltip"));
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

        let pill = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        pill.add_css_class("nd-rail-tooltip-pill");
        pill.set_can_target(false);

        let label = gtk4::Label::new(None);
        label.add_css_class("nd-caption");
        label.add_css_class("nd-tabular");
        label.add_css_class("nd-user-content");
        label.set_single_line_mode(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_max_width_chars(56);
        label.set_can_target(false);
        pill.append(&label);

        window.set_child(Some(&pill));

        Self {
            window,
            label,
            pending_timer: Rc::new(RefCell::new(None)),
            hover_gen: Rc::new(Cell::new(0)),
            visible_now: Rc::new(Cell::new(false)),
            last_active_at: Rc::new(Cell::new(None)),
            last_edge: Rc::new(Cell::new(DockEdge::Top)),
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
        let Some(text) = resolve_stage_rail_tooltip(model, key) else {
            self.hide_immediately();
            return;
        };

        let edge = model.snapshot.rail_edge;
        let rail_cross = if edge.is_vertical() {
            i32::from(model.theme.geometry.rail_width_px).clamp(44, 56)
        } else {
            44
        };
        let rail_margin = i32::from(model.theme.geometry.island_margin_px).clamp(6, 10);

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
            self.present_with_text(&text, edge, rail_cross, rail_margin, anchor_x, anchor_y);
            return;
        }

        if let Some(src) = self.pending_timer.borrow_mut().take() {
            src.remove();
        }
        let next_gen = self.hover_gen.get().wrapping_add(1);
        self.hover_gen.set(next_gen);

        let win = self.window.clone();
        let lbl = self.label.clone();
        let gen_ref = Rc::clone(&self.hover_gen);
        let vis_ref = Rc::clone(&self.visible_now);
        let active_at_ref = Rc::clone(&self.last_active_at);
        let edge_ref = Rc::clone(&self.last_edge);
        let timer_ref = Rc::clone(&self.pending_timer);

        let src =
            glib::timeout_add_local_once(Duration::from_millis(TOOLTIP_SHOW_DELAY_MS), move || {
                *timer_ref.borrow_mut() = None;
                if gen_ref.get() != next_gen {
                    return;
                }
                apply_tooltip_presentation(
                    &win,
                    &lbl,
                    &edge_ref,
                    &text,
                    edge,
                    rail_cross,
                    rail_margin,
                    anchor_x,
                    anchor_y,
                );
                vis_ref.set(true);
                active_at_ref.set(Some(Instant::now()));
            });
        *self.pending_timer.borrow_mut() = Some(src);
    }

    fn present_with_text(
        &self,
        text: &str,
        edge: DockEdge,
        rail_cross: i32,
        rail_margin: i32,
        anchor_x: i32,
        anchor_y: i32,
    ) {
        apply_tooltip_presentation(
            &self.window,
            &self.label,
            &self.last_edge,
            text,
            edge,
            rail_cross,
            rail_margin,
            anchor_x,
            anchor_y,
        );
        self.visible_now.set(true);
        self.last_active_at.set(Some(Instant::now()));
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_tooltip_presentation(
    win: &gtk4::ApplicationWindow,
    label: &gtk4::Label,
    last_edge: &Rc<Cell<DockEdge>>,
    text: &str,
    edge: DockEdge,
    rail_cross: i32,
    rail_margin: i32,
    anchor_x: i32,
    anchor_y: i32,
) {
    label.set_text(text);
    let (mon_w, mon_h) = gdk4::Display::default()
        .and_then(|d| resolve_primary_gdk_monitor(&d))
        .map(|m| {
            let g = m.geometry();
            (g.width().max(640), g.height().max(480))
        })
        .unwrap_or((1920, 1080));

    let est_w = estimate_tooltip_width_px(text);
    let est_h = 30;
    let (cross_margin, major_margin) = compute_tooltip_margins(
        edge,
        rail_cross,
        rail_margin,
        anchor_x,
        anchor_y,
        mon_w,
        mon_h,
        est_w,
        est_h,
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

/// Estimate visual pill width (`px`) from CJK vs ASCII character count plus horizontal padding.
pub(crate) fn estimate_tooltip_width_px(text: &str) -> i32 {
    let text_px: i32 = text
        .chars()
        .take(56)
        .map(|c| if c.is_ascii() { 7 } else { 13 })
        .sum();
    (text_px + 24).clamp(64, 440)
}

/// Compute `(cross_edge_margin, major_axis_margin)` clamped safely within monitor bounds.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_tooltip_margins(
    edge: DockEdge,
    rail_cross: i32,
    rail_margin: i32,
    anchor_x: i32,
    anchor_y: i32,
    monitor_w: i32,
    monitor_h: i32,
    est_w: i32,
    est_h: i32,
) -> (i32, i32) {
    let cross_margin = (rail_cross + rail_margin + TOOLTIP_RAIL_GAP_PX).max(12);
    let major_margin = if edge.is_horizontal() {
        let raw = anchor_x - est_w / 2;
        let max_left = (monitor_w - est_w - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
        raw.clamp(TOOLTIP_EDGE_CLAMP_PX, max_left)
    } else {
        let raw = anchor_y - est_h / 2;
        let max_top = (monitor_h - est_h - TOOLTIP_EDGE_CLAMP_PX).max(TOOLTIP_EDGE_CLAMP_PX);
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

/// Resolve human-readable, strictly localized tooltip copy for any Stage rail hit-target key.
pub(crate) fn resolve_stage_rail_tooltip(model: &ShellModel, target: &str) -> Option<String> {
    let loc = model.locale();
    match target {
        "launcher" => Some(
            tr(
                loc,
                "Omni-Ray 搜索启动器 (Mod+Space) · 右键打开 Studio",
                "Omni-Ray Launcher (Mod+Space) · Right-click Studio",
            )
            .to_string(),
        ),
        "clock" => {
            let (y, m, d, dow, _, _) = local_clock_parts();
            let wd = weekday_short(dow, loc);
            match loc {
                UiLocale::ZhCn => {
                    let lunar = gregorian_to_lunar(y, m, d)
                        .map(|l| format!(" · 农历{}{}", l.month_name, l.day_name))
                        .unwrap_or_default();
                    Some(format!("{m:02}月{d:02}日 {wd}{lunar} · 日历与通知 (Mod+N)"))
                }
                UiLocale::EnUs => Some(format!(
                    "{wd}, {} {d:02} · Calendar & Notifications (Mod+N)",
                    month_en_short(m)
                )),
            }
        }
        "recording" => Some(
            tr(
                loc,
                "屏幕录制进行中 · 点击停止录制",
                "Screen recording active · Click to stop",
            )
            .to_string(),
        ),
        "telem_cpu" | "telem_sys" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = t.cpu.usage_percent.clamp(0.0, 100.0);
                let temp = match t.cpu.package_temp_c {
                    Some(c) => format!(" · {c:.0}°C"),
                    None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => format!("处理器占用 {pct:.0}%{temp} · 点击打开性能面板"),
                    UiLocale::EnUs => format!("CPU {pct:.0}%{temp} · Click for Studio"),
                })
            } else {
                Some(
                    tr(
                        loc,
                        "处理器监控 · 点击打开性能面板",
                        "CPU Monitor · Click for Studio",
                    )
                    .to_string(),
                )
            }
        }
        "telem_gpu" => {
            if let Some(g) = model.telemetry.as_ref().and_then(|t| t.primary_gpu()) {
                let pct = g.busy_percent.clamp(0.0, 100.0);
                let temp = match g.pkg_temp_c {
                    Some(c) => format!(" · {c:.0}°C"),
                    None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => format!("显卡占用 {pct:.0}%{temp} · 点击打开性能面板"),
                    UiLocale::EnUs => format!("GPU {pct:.0}%{temp} · Click for Studio"),
                })
            } else {
                Some(
                    tr(
                        loc,
                        "显卡监控 · 点击打开性能面板",
                        "GPU Monitor · Click for Studio",
                    )
                    .to_string(),
                )
            }
        }
        "telem_mem" => {
            if let Some(t) = model.telemetry.as_ref() {
                let pct = t.memory.usage_percent.clamp(0.0, 100.0);
                let used = t.memory.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let total = t.memory.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                let temp = match t.memory_temp_c() {
                    Some(c) => format!(" · {c:.0}°C"),
                    None => tr(loc, " · 无温度传感器", " · No temp sensor").to_string(),
                };
                Some(match loc {
                    UiLocale::ZhCn => {
                        format!(
                            "内存 {pct:.0}% ({used:.1}GiB / {total:.1}GiB){temp} · 点击打开性能面板"
                        )
                    }
                    UiLocale::EnUs => {
                        format!(
                            "Memory {pct:.0}% ({used:.1} GiB / {total:.1} GiB){temp} · Click for Studio"
                        )
                    }
                })
            } else {
                Some(
                    tr(
                        loc,
                        "内存监控 · 点击打开性能面板",
                        "Memory Monitor · Click for Studio",
                    )
                    .to_string(),
                )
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
                    UiLocale::ZhCn => format!("网络 下行 {rx} · 上行 {tx}{ip}"),
                    UiLocale::EnUs => format!("Network Down {rx} · Up {tx}{ip}"),
                })
            } else {
                Some(
                    tr(
                        loc,
                        "网络监控 · 点击打开网络设置",
                        "Network Monitor · Click for Studio",
                    )
                    .to_string(),
                )
            }
        }
        "vol" => {
            let pct = model.snapshot.audio_volume_percent;
            Some(if model.snapshot.audio_muted {
                tr(
                    loc,
                    "音频已静音 · 左键混音 · 中键取消静音 · 滚轮调节",
                    "Audio Muted · Click Mixer · Middle-click Unmute · Scroll",
                )
                .to_string()
            } else {
                match loc {
                    UiLocale::ZhCn => {
                        format!("系统音量 {pct}% · 左键混音 · 中键静音 · 滚轮调节")
                    }
                    UiLocale::EnUs => {
                        format!("Volume {pct}% · Click Mixer · Middle-click Mute · Scroll")
                    }
                }
            })
        }
        "net" => {
            let detail = match model.network_status.as_ref() {
                Some(st) if !st.connected => tr(loc, "网络未连接", "Network Offline").to_string(),
                Some(st) => {
                    if let Some(ref ssid) = st.active_ssid
                        && !ssid.trim().is_empty()
                    {
                        match loc {
                            UiLocale::ZhCn => format!("无线网络 · {ssid}"),
                            UiLocale::EnUs => format!("Wi-Fi · {ssid}"),
                        }
                    } else {
                        tr(loc, "有线网络已连接", "Wired Network Connected").to_string()
                    }
                }
                None => tr(loc, "网络连接", "Network").to_string(),
            };
            Some(detail)
        }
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
                tr(
                    loc,
                    "蓝牙已关闭 · 点击管理",
                    "Bluetooth Off · Click to manage",
                )
                .to_string()
            } else if connected.is_empty() {
                tr(
                    loc,
                    "蓝牙已开启 · 点击连接设备",
                    "Bluetooth On · Click to connect",
                )
                .to_string()
            } else {
                let joined = connected.into_iter().take(2).collect::<Vec<_>>().join("、");
                match loc {
                    UiLocale::ZhCn => format!("蓝牙已连接 · {joined}"),
                    UiLocale::EnUs => format!("Bluetooth Connected · {joined}"),
                }
            })
        }
        "batt" => summarize_rail_wireless_battery(&model.wireless_batteries.devices, loc)
            .map(|s| s.tooltip)
            .or_else(|| {
                Some(
                    tr(
                        loc,
                        "无线外设电量 · 左键控制舱 · 右键外设管理",
                        "Wireless Battery · Click Deck · Right-click Studio",
                    )
                    .to_string(),
                )
            }),
        "perf" => {
            let mode_lbl = model.snapshot.perf_mode.label(loc);
            Some(match loc {
                UiLocale::ZhCn => format!("性能档位 · {mode_lbl} · 点击循环切换"),
                UiLocale::EnUs => format!("Performance · {mode_lbl} · Click to cycle"),
            })
        }
        "notif" => {
            let unread = model.snapshot.unread_notifications;
            Some(if model.snapshot.dnd_enabled {
                match loc {
                    UiLocale::ZhCn => format!("通知中心（勿扰已开 · {unread} 未读 · 中键关勿扰）"),
                    UiLocale::EnUs => {
                        format!("Notifications (DND On · {unread} Unread · Mid Toggle)")
                    }
                }
            } else {
                match loc {
                    UiLocale::ZhCn => format!("通知与日历（{unread} 未读 · 中键勿扰）"),
                    UiLocale::EnUs => {
                        format!("Notifications & Calendar ({unread} Unread · Mid DND)")
                    }
                }
            })
        }
        "ai" => Some(tr(loc, "AI 智能助手 (Mod+A)", "AI Assistant (Mod+A)").to_string()),
        "deck" => Some(
            tr(
                loc,
                "快捷控制舱与电源面板 (Mod+Shift+A · 滚轮调亮度)",
                "Quick Control Deck & Power (Mod+Shift+A · Scroll Brightness)",
            )
            .to_string(),
        ),
        "power" => Some(
            tr(
                loc,
                "电源控制面板 (Mod+Shift+Escape)",
                "Power Menu (Mod+Shift+Escape)",
            )
            .to_string(),
        ),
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
                return Some(match (loc, ws_name) {
                    (UiLocale::ZhCn, Some(n)) => format!("工作区 {idx:02} · {n}"),
                    (UiLocale::ZhCn, None) => format!("工作区 {idx:02} · 滚轮切换"),
                    (UiLocale::EnUs, Some(n)) => format!("Workspace {idx:02} · {n}"),
                    (UiLocale::EnUs, None) => format!("Workspace {idx:02} · Scroll to switch"),
                });
            }
            if let Some(win_str) = other.strip_prefix("app:")
                && let Ok(wid) = win_str.parse::<u64>()
                && let Some(win) = model.niri.windows.get(&wid)
            {
                let title = win
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(win.app_id.as_deref())
                    .unwrap_or("App");
                let short: String = title.chars().take(36).collect();
                return Some(match loc {
                    UiLocale::ZhCn => format!("{short} · 右键/中键关闭"),
                    UiLocale::EnUs => format!("{short} · Right/Middle-click close"),
                });
            }
            if let Some(item_id) = other.strip_prefix("tray:")
                && let Some(item) = model
                    .tray_items
                    .iter()
                    .find(|it| it.registered_id == item_id)
            {
                let tip = item.effective_tooltip_text();
                let label = if !tip.trim().is_empty() {
                    tip
                } else if !item.title.trim().is_empty() {
                    item.title.trim().to_string()
                } else {
                    item.id.clone()
                };
                if !label.trim().is_empty() {
                    return Some(label);
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{StateStore, UserDesktopState};

    use super::*;

    #[test]
    fn tooltip_margins_clamp_cleanly_across_all_4_edges() {
        // Top bar left edge clamp
        let (top_m, left_m) =
            compute_tooltip_margins(DockEdge::Top, 44, 8, 12, 22, 1920, 1080, 200, 30);
        assert_eq!(top_m, 60);
        assert_eq!(left_m, TOOLTIP_EDGE_CLAMP_PX);

        // Top bar right edge clamp
        let (_, right_clamped) =
            compute_tooltip_margins(DockEdge::Top, 44, 8, 1910, 22, 1920, 1080, 200, 30);
        assert_eq!(right_clamped, 1920 - 200 - TOOLTIP_EDGE_CLAMP_PX);

        // Left vertical rail bottom clamp
        let (left_cross, bot_clamped) =
            compute_tooltip_margins(DockEdge::Left, 48, 8, 24, 1075, 1920, 1080, 200, 30);
        assert_eq!(left_cross, 64);
        assert_eq!(bot_clamped, 1080 - 30 - TOOLTIP_EDGE_CLAMP_PX);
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
}
