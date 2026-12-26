//! `Spatial Rail` Start Zone: Brand/Omni-Ray sigil trigger and Niri Workspaces strip.
//!
//! ## What This Module Owns
//! - Brand trigger button (`brand_btn`: left-click Omni-Ray, right-click Studio Appearance,
//!   middle-click rail visibility toggle) and start-zone divider (`start_divider`).
//! - Niri Workspace pills (`workspaces_box` / `.nd-rail-workspace`) with 2D `WorkspaceColumnPips`,
//!   subtle tabular (`tnum`) window-count clarity on multi-window workspaces, fallback 1..=4
//!   indicator when Niri IPC is offline, and signature-hashed incremental rebuilds.
//! - Tactile `EventControllerScroll` (`BOTH_AXES | DISCRETE`) on `workspaces_box` with a `110ms`
//!   step gate emitting `UiEvent::StepWorkspace(±1)` cleanly across mouse wheels and touchpads.
//!
//! ## What This Module Does NOT Own
//! - Running application dock icons (`running_apps`), 4-way `DockEdge` reflow (`layout_reflow`),
//!   or compositor IPC execution (`daemon`/`backend`).

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::NiriWorkspace;
use tokio::sync::mpsc::UnboundedSender;

use super::bundled_icons::build_brand_texture;
use super::layout_reflow::RailCellDims;
use super::set_accessible_tooltip;
use crate::state::{OmniMode, ShellModel, UiEvent};
use crate::surfaces::clear_box_children;
use crate::surfaces::mpris_shared::sanitize_mpris_text;

/// Start-zone widgets and signature state for the Brand sigil and Niri Workspaces strip.
pub(super) struct WorkspacesSection {
    pub brand_btn: gtk4::Button,
    brand_picture: gtk4::Picture,
    brand_style_key: Cell<Option<(bool, bool)>>,
    pub start_divider: gtk4::Box,
    pub workspaces_box: gtk4::Box,
    workspaces_sig: Rc<Cell<u64>>,
    ui_tx: UnboundedSender<UiEvent>,
}

/// Count live Niri windows assigned to `workspace_id`.
pub(super) fn count_workspace_windows(model: &ShellModel, workspace_id: u64) -> usize {
    model
        .niri
        .windows
        .values()
        .filter(|w| w.workspace_id == Some(workspace_id))
        .count()
}

/// Resolve a discrete workspace step direction (`+1` next / `-1` previous) from scroll deltas.
/// Prioritizes vertical scroll (`dy`) and falls back to horizontal scroll (`dx`) for `Top`/`Bottom`
/// rails, ignoring sub-`0.05` micro-jitter.
pub(super) fn resolve_workspace_scroll_dir(dx: f64, dy: f64) -> Option<i8> {
    let primary = match (dx.is_finite(), dy.is_finite()) {
        (false, false) => return None,
        (true, false) => dx,
        (false, true) => dy,
        (true, true) => {
            if dy.abs() >= dx.abs() {
                dy
            } else {
                dx
            }
        }
    };
    if primary.abs() < 0.05 {
        None
    } else if primary > 0.0 {
        Some(1)
    } else {
        Some(-1)
    }
}

/// Build the Brand sigil button, divider, and scrollable Niri Workspaces strip.
pub(super) fn build(
    ui_tx: &UnboundedSender<UiEvent>,
    init_dims: RailCellDims,
    item_gap: i32,
) -> WorkspacesSection {
    let brand_btn = gtk4::Button::new();
    brand_btn.add_css_class("nd-icon-btn");
    brand_btn.set_cursor_from_name(Some("pointer"));
    brand_btn.set_size_request(init_dims.cell_dim, init_dims.cell_dim);

    let brand_picture = gtk4::Picture::new();
    brand_picture.set_content_fit(gtk4::ContentFit::Contain);
    brand_picture.set_can_shrink(true);
    if let Some(tex) = build_brand_texture(false, true) {
        brand_picture.set_paintable(Some(&tex));
    }
    brand_picture.set_size_request(40, 20);
    brand_btn.set_child(Some(&brand_picture));

    {
        let tx = ui_tx.clone();
        brand_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenOmni(OmniMode::Apps));
        });
    }
    {
        let tx = ui_tx.clone();
        let right_click = gtk4::GestureClick::new();
        right_click.set_button(3);
        right_click.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Studio(Some(StudioTab::Appearance)),
                action: SurfaceAction::Open,
            });
        });
        brand_btn.add_controller(right_click);
    }
    {
        let tx = ui_tx.clone();
        let mid_click = gtk4::GestureClick::new();
        mid_click.set_button(2);
        mid_click.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::BarToggle);
        });
        brand_btn.add_controller(mid_click);
    }

    let start_divider = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    start_divider.add_css_class("nd-rail-divider");
    start_divider.set_halign(gtk4::Align::Center);
    start_divider.set_valign(gtk4::Align::Center);

    let workspaces_box = gtk4::Box::new(gtk4::Orientation::Vertical, item_gap);
    workspaces_box.set_halign(gtk4::Align::Center);
    workspaces_box.set_valign(gtk4::Align::Center);
    {
        let tx = ui_tx.clone();
        let last_scroll = Rc::new(Cell::new(Instant::now() - Duration::from_secs(1)));
        // `DISCRETE` converts both mouse wheel notches and smooth touchpad motion into clean
        // unit wheel steps, while the 110ms gate prevents accidental multi-workspace skipping.
        let scroll = gtk4::EventControllerScroll::new(
            gtk4::EventControllerScrollFlags::BOTH_AXES
                | gtk4::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(move |_, dx, dy| {
            let Some(dir) = resolve_workspace_scroll_dir(dx, dy) else {
                return glib::Propagation::Proceed;
            };
            let now = Instant::now();
            if now.duration_since(last_scroll.get()) >= Duration::from_millis(110) {
                last_scroll.set(now);
                let _ = tx.send(UiEvent::StepWorkspace(dir));
            }
            glib::Propagation::Stop
        });
        workspaces_box.add_controller(scroll);
    }

    WorkspacesSection {
        brand_btn,
        brand_picture,
        brand_style_key: Cell::new(None),
        start_divider,
        workspaces_box,
        workspaces_sig: Rc::new(Cell::new(0)),
        ui_tx: ui_tx.clone(),
    }
}

impl WorkspacesSection {
    /// Update the crisp vector `01 | 39` brand lockup when rail orientation or dark/light changes.
    pub fn sync_brand_graphic(&self, vertical: bool, dark: bool) {
        let key = (vertical, dark);
        if self.brand_style_key.replace(Some(key)) == Some(key) {
            return;
        }
        let (log_w, log_h) = if vertical { (28, 28) } else { (40, 20) };
        if let Some(tex) = build_brand_texture(vertical, dark) {
            self.brand_picture.set_paintable(Some(&tex));
        }
        self.brand_picture.set_size_request(log_w, log_h);
    }

    /// Update localized tooltip and accessible label on the Brand/Omni-Ray trigger.
    pub fn sync_brand_tooltip(&self, loc: UiLocale) {
        let brand_tip = tr(
            loc,
            "打开 Omni-Ray (Mod+Space) · 右键打开 Studio · 中键切换显示",
            "Open Omni-Ray (Mod+Space) · Right-click for Studio · Middle-click toggle bar",
        );
        set_accessible_tooltip(&self.brand_btn, brand_tip);
    }

    /// Rebuild Niri workspace pills & 2D column pips when the workspace snapshot or layout changes.
    pub fn rebuild(&self, model: &ShellModel, horizontal: bool, rail_w: i32) {
        let loc = model.locale();
        let dims = RailCellDims::for_rail(rail_w);
        let connected = model.niri.connected;

        let mut hasher = DefaultHasher::new();
        loc.as_code().hash(&mut hasher);
        horizontal.hash(&mut hasher);
        rail_w.hash(&mut hasher);
        connected.hash(&mut hasher);
        model.niri.workspaces.len().hash(&mut hasher);
        if model.niri.workspaces.is_empty() {
            model.snapshot.active_workspace_id.hash(&mut hasher);
        } else {
            for ws in &model.niri.workspaces {
                ws.id.hash(&mut hasher);
                ws.idx.hash(&mut hasher);
                ws.name.hash(&mut hasher);
                ws.output.hash(&mut hasher);
                ws.is_urgent.hash(&mut hasher);
                ws.is_active.hash(&mut hasher);
                ws.is_focused.hash(&mut hasher);
                ws.active_window_id.is_some().hash(&mut hasher);
                count_workspace_windows(model, ws.id).hash(&mut hasher);
                if ws.is_focused || ws.is_active {
                    let pips = model.niri.workspace_column_pips(ws.id);
                    pips.total_columns.hash(&mut hasher);
                    pips.focused_column.hash(&mut hasher);
                }
            }
        }
        let sig = hasher.finish();
        if self.workspaces_sig.get() == sig {
            return;
        }
        self.workspaces_sig.set(sig);

        clear_box_children(&self.workspaces_box);

        let fallback_workspaces: Vec<NiriWorkspace>;
        let list: &[NiriWorkspace] = if model.niri.workspaces.is_empty() {
            let active_id = model.snapshot.active_workspace_id.unwrap_or(1);
            fallback_workspaces = (1..=4_u64)
                .map(|i| NiriWorkspace {
                    id: i,
                    idx: i as u8,
                    name: None,
                    output: None,
                    is_urgent: false,
                    is_active: i == active_id,
                    is_focused: i == active_id,
                    active_window_id: None,
                })
                .collect();
            &fallback_workspaces
        } else {
            &model.niri.workspaces
        };

        for ws in list {
            let win_count = if connected {
                count_workspace_windows(model, ws.id)
            } else {
                0
            };
            let is_active = ws.is_focused || ws.is_active;
            let is_occupied = ws.active_window_id.is_some() || win_count > 0;
            let is_empty = !is_active && !is_occupied && !ws.is_urgent;

            let btn = gtk4::Button::new();
            btn.add_css_class("nd-rail-workspace");
            if horizontal {
                btn.set_size_request(if is_empty { 22 } else { -1 }, dims.cell_dim);
            } else {
                btn.set_size_request(dims.cell_dim, if is_empty { 20 } else { -1 });
            }
            if !connected {
                btn.add_css_class("disconnected");
            }
            btn.set_cursor_from_name(Some("pointer"));
            if is_active {
                btn.add_css_class("active");
            } else if is_occupied {
                btn.add_css_class("occupied");
            } else {
                btn.add_css_class("empty");
            }
            if ws.is_urgent {
                btn.add_css_class("urgent");
            }

            let pill_box = gtk4::Box::new(
                if horizontal {
                    gtk4::Orientation::Horizontal
                } else {
                    gtk4::Orientation::Vertical
                },
                3,
            );
            pill_box.set_halign(gtk4::Align::Center);
            pill_box.set_valign(gtk4::Align::Center);
            if horizontal && !is_empty {
                pill_box.set_margin_start(6);
                pill_box.set_margin_end(6);
            }

            let clean_ws_name = ws
                .name
                .as_deref()
                .map(|s| sanitize_mpris_text(s, 64))
                .filter(|s| !s.is_empty());
            if is_empty {
                // Minimalist micro-dot for empty workspaces keeps the Navigation Island compact
                // so more wallpaper breathes cleanly along the monitor edge.
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("nd-ws-dot");
                dot.set_halign(gtk4::Align::Center);
                dot.set_valign(gtk4::Align::Center);
                pill_box.append(&dot);
            } else {
                let (ws_label, has_user_name) = match clean_ws_name.as_deref() {
                    Some(name) if horizontal => {
                        let short: String = name.chars().take(4).collect();
                        (format!("{:02}·{short}", ws.idx), true)
                    }
                    Some(_) => (format!("{:02}·", ws.idx), false),
                    None => (format!("{:02}", ws.idx), false),
                };
                let num_lbl = gtk4::Label::new(Some(&ws_label));
                num_lbl.add_css_class("nd-workspace-index");
                if has_user_name {
                    num_lbl.add_css_class("nd-user-content");
                }
                pill_box.append(&num_lbl);
                // Show crisp tabular (`tnum`) window count when multiple windows share a space.
                if win_count >= 2 {
                    let count_lbl = gtk4::Label::new(Some(&win_count.to_string()));
                    count_lbl.add_css_class("nd-tabular");
                    count_lbl.add_css_class("nd-overline");
                    count_lbl.add_css_class("nd-ws-count");
                    count_lbl.set_opacity(if is_active { 0.9 } else { 0.72 });
                    pill_box.append(&count_lbl);
                }
            }

            if is_active {
                let pips = model.niri.workspace_column_pips(ws.id);
                let total_cols = pips.total_columns.clamp(1, 5);
                let focused_col = pips.focused_column.unwrap_or(1).clamp(1, total_cols);
                let pips_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 2);
                pips_row.set_halign(gtk4::Align::Center);
                pips_row.set_valign(gtk4::Align::Center);
                for col_i in 1..=total_cols {
                    let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                    dot.add_css_class("nd-column-pip");
                    if col_i == focused_col {
                        dot.add_css_class("active");
                    }
                    pips_row.append(&dot);
                }
                pill_box.append(&pips_row);
            }

            btn.set_child(Some(&pill_box));
            let base_tip = match (connected, clean_ws_name.as_deref()) {
                (false, _) => match loc {
                    UiLocale::ZhCn => format!("工作区 {:02}（未连接 Niri）", ws.idx),
                    UiLocale::EnUs => format!("Workspace {:02} (Niri offline)", ws.idx),
                },
                (true, Some(name)) => format!("{:02} · {name}", ws.idx),
                (true, None) => match loc {
                    UiLocale::ZhCn => format!("工作区 {:02}", ws.idx),
                    UiLocale::EnUs => format!("Workspace {:02}", ws.idx),
                },
            };
            let ws_tip = if connected && win_count > 0 {
                match loc {
                    UiLocale::ZhCn => format!("{base_tip} · {win_count} 个窗口"),
                    UiLocale::EnUs if win_count == 1 => format!("{base_tip} · 1 window"),
                    UiLocale::EnUs => format!("{base_tip} · {win_count} windows"),
                }
            } else {
                base_tip
            };
            set_accessible_tooltip(&btn, &ws_tip);

            let ws_id = ws.id;
            let ws_idx = ws.idx;
            let tx = self.ui_tx.clone();
            btn.connect_clicked(move |_| {
                if connected {
                    let _ = tx.send(UiEvent::FocusWorkspaceId(ws_id));
                } else {
                    let _ = tx.send(UiEvent::FocusWorkspaceIndex(ws_idx));
                }
            });

            self.workspaces_box.append(&btn);
        }
    }
}
